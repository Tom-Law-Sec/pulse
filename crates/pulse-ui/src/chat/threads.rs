//! The conversation list: switch, search, pin, rename, delete, and cron threads. Package P2.
//! Titles and snippets are untrusted: text nodes only.

use super::state::use_chat;
use crate::components::*;
use crate::ipc;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_icons::Icon;
use pulse_types::{ChatHit, Conversation, ConversationNew, ConversationPatch};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;

const SEEN_KEY: &str = "wren-seen";
/// Pause after the last key before searching.
const TYPING: Duration = Duration::from_millis(300);

/// The title to show.
pub fn title(c: &Conversation) -> String {
    match (c.title.trim(), c.id.as_str()) {
        ("", "main") => "Main chat".into(),
        ("", _) => "New chat".into(),
        (t, _) => t.into(),
    }
}

/// The conversations in three sections: pinned, chats, and scheduled or background runs. Each
/// keeps the hub's order.
pub fn sections(all: &[Conversation]) -> [Vec<Conversation>; 3] {
    let mut out: [Vec<Conversation>; 3] = Default::default();
    for c in all {
        let i = match (c.kind.as_str(), c.pinned_at.is_some()) {
            ("cron" | "background", _) => 2,
            (_, true) => 0,
            _ => 1,
        };
        out[i].push(c.clone());
    }
    out
}

/// Something new arrived in a conversation that is not open, since it was last looked at.
pub fn unread(c: &Conversation, current: &str, seen: &HashMap<String, String>) -> bool {
    c.id != current
        && c.last_entry_at
            .as_ref()
            .is_some_and(|at| seen.get(&c.id).is_none_or(|s| at > s))
}

/// `text` in pieces, each with whether it matches `query` (ASCII letters in either case, like the
/// hub's search).
pub fn highlight(text: &str, query: &str) -> Vec<(String, bool)> {
    let (lower, q) = (text.to_ascii_lowercase(), query.trim().to_ascii_lowercase());
    if q.is_empty() {
        return vec![(text.into(), false)];
    }
    let (mut out, mut at) = (Vec::new(), 0);
    while let Some(i) = lower[at..].find(&q) {
        let (start, end) = (at + i, at + i + q.len());
        if start > at {
            out.push((text[at..start].to_string(), false));
        }
        out.push((text[start..end].to_string(), true));
        at = end;
    }
    if at < text.len() {
        out.push((text[at..].to_string(), false));
    }
    out
}

/// "19 Dec" from an ISO timestamp.
pub fn day(iso: &str) -> String {
    const M: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = iso.get(5..7).and_then(|m| m.parse::<usize>().ok());
    match (iso.get(8..10).and_then(|d| d.parse::<u32>().ok()), month) {
        (Some(d), Some(m)) if (1..=12).contains(&m) => format!("{d} {}", M[m - 1]),
        _ => String::new(),
    }
}

fn load_seen() -> Option<HashMap<String, String>> {
    let s = window()
        .local_storage()
        .ok()
        .flatten()?
        .get_item(SEEN_KEY)
        .ok()
        .flatten()?;
    serde_json::from_str(&s).ok()
}

fn save_seen(seen: &HashMap<String, String>) {
    if let (Some(s), Ok(j)) = (
        window().local_storage().ok().flatten(),
        serde_json::to_string(seen),
    ) {
        let _ = s.set_item(SEEN_KEY, &j);
    }
}

#[derive(Clone, PartialEq)]
enum Mode {
    List,
    Manage(String),
    Delete(String),
}

/// The bar above the chat, and the list it opens.
#[component]
pub fn ThreadBar() -> impl IntoView {
    let chat = use_chat();
    let open = RwSignal::new(false);
    let mode = RwSignal::new(Mode::List);
    let query = RwSignal::new(String::new());
    let seen = RwSignal::new(load_seen().unwrap_or_default());
    // Everything that exists when this first runs counts as read, or every old chat would be new.
    let first = load_seen().is_none();
    Effect::new(move |seeded: Option<bool>| {
        let all = chat.conversations.get();
        let cur = chat.current.get();
        let mut seeded = seeded.unwrap_or(!first);
        if !all.is_empty() && !std::mem::replace(&mut seeded, true) {
            seen.update(|s| {
                s.extend(
                    all.iter()
                        .filter_map(|c| Some((c.id.clone(), c.last_entry_at.clone()?))),
                )
            });
        }
        if let Some(at) = all
            .iter()
            .find(|c| c.id == cur)
            .and_then(|c| c.last_entry_at.clone())
        {
            seen.update(|s| {
                s.insert(cur, at);
            });
        }
        seeded
    });
    // An empty map is never written: it would tell the next start that nothing is new.
    Effect::new(move |_| {
        seen.with(|s| {
            if !s.is_empty() {
                save_seen(s)
            }
        })
    });
    Effect::new(move |_| {
        if !open.get() {
            mode.set(Mode::List);
            query.set(String::new());
        }
    });
    let find = move |id: &str| {
        chat.conversations
            .with(|l| l.iter().find(|c| c.id == id).cloned())
    };
    let current_title = move || {
        let cur = chat.current.get();
        chat.conversations
            .with(|l| l.iter().find(|c| c.id == cur).map(title))
            .unwrap_or_else(|| "Chats".into())
    };
    let others = Memo::new(move |_| {
        let cur = chat.current.get();
        chat.conversations.with(|l| {
            let s = seen.get();
            l.iter().filter(|c| unread(c, &cur, &s)).count() + chat.asks.with(Vec::len)
        })
    });
    let new_chat = move |_| {
        chat.create(ConversationNew::default());
        open.set(false);
    };
    let sheet_title = Signal::derive(move || match mode.get() {
        Mode::List => "Chats".to_string(),
        Mode::Manage(id) => find(&id).map_or("Chat".into(), |c| title(&c)),
        Mode::Delete(_) => "Delete this chat?".into(),
    });
    view! {
        <div class="thread-bar">
            <button type="button" class="thread-open" aria-haspopup="dialog" on:click=move |_| open.set(true)>
                <span class="thread-title">{current_title}</span>
                <Show when=move || others.get() != 0>
                    <span class="dot" aria-hidden="true"></span>
                    <span class="sr-only">{move || format!("{} elsewhere need you", others.get())}</span>
                </Show>
                <Icon icon=icondata::LuChevronDown/>
            </button>
            <button type="button" class="icon-btn" aria-label="New chat" title="New chat" on:click=new_chat>
                <Icon icon=icondata::LuSquarePen/>
            </button>
        </div>
        <Sheet open=open title=sheet_title>
            {move || match mode.get() {
                Mode::List => view! { <List open=open mode=mode query=query seen=seen/> }.into_any(),
                Mode::Manage(id) => view! { <Manage id=id mode=mode/> }.into_any(),
                Mode::Delete(id) => view! { <ConfirmDelete id=id mode=mode open=open/> }.into_any(),
            }}
        </Sheet>
    }
}

#[component]
fn List(
    open: RwSignal<bool>,
    mode: RwSignal<Mode>,
    query: RwSignal<String>,
    seen: RwSignal<HashMap<String, String>>,
) -> impl IntoView {
    let chat = use_chat();
    let hits = RwSignal::new(None::<Result<Vec<ChatHit>, String>>);
    // Only the newest search may answer.
    let latest = StoredValue::new(0u32);
    Effect::new(move |_| {
        let q = query.get();
        let n = latest
            .try_update_value(|n| {
                *n += 1;
                *n
            })
            .unwrap_or(0);
        if q.trim().is_empty() {
            hits.set(None);
            return;
        }
        set_timeout(
            move || {
                if latest.try_get_value() != Some(n) {
                    return;
                }
                spawn_local(async move {
                    let r =
                        ipc::call::<_, Vec<ChatHit>>("wren_search", &json!({ "text": q.trim() }))
                            .await;
                    if latest.try_get_value() == Some(n) {
                        hits.try_set(Some(r));
                    }
                });
            },
            TYPING,
        );
    });
    let go = move |id: String| {
        chat.open(&id);
        open.set(false);
    };
    let results = move || match hits.get() {
        None => view! { <Loading rows=2/> }.into_any(),
        Some(Err(e)) => {
            view! { <p class="muted t-sm" role="alert">{search_error(&e)}</p> }.into_any()
        }
        Some(Ok(h)) if h.is_empty() => {
            view! { <p class="muted">"Nothing matches that."</p> }.into_any()
        }
        Some(Ok(h)) => {
            let q = query.get_untracked();
            view! {
                <ul class="thread-list">
                    {h.into_iter().map(|h| {
                        let id = h.conversation_id.clone();
                        view! { <li><button type="button" class="thread-row" on:click=move |_| go(id.clone())>
                            <span class="thread-name">{marked(&h.title, &q)}</span>
                            <span class="thread-sub">{marked(&h.snippet, &q)}</span>
                        </button></li> }
                    }).collect_view()}
                </ul>
            }.into_any()
        }
    };
    let list = move || {
        let all = chat.conversations.get();
        if all.is_empty() {
            return view! { <Loading rows=3/> }.into_any();
        }
        let cur = chat.current.get();
        let s = seen.get();
        let asks: Vec<String> = chat
            .asks
            .with(|a| a.iter().map(|e| e.conversation_id.clone()).collect());
        let [pinned, chats, scheduled] = sections(&all);
        let section = |name: &'static str, items: Vec<Conversation>| {
            (!items.is_empty()).then(|| view! {
                <h3 class="thread-head">{name}</h3>
                <ul class="thread-list">
                    {items.into_iter().map(|c| {
                        let (id, id2) = (c.id.clone(), c.id.clone());
                        let sub = if asks.contains(&c.id) { "Waiting for your answer".to_string() } else { c.last_entry_at.as_deref().map(day).unwrap_or_default() };
                        let (is_unread, is_cur) = (unread(&c, &cur, &s), c.id == cur);
                        view! { <li class="thread-item" class:current=is_cur>
                            <button type="button" class="thread-row" aria-current=is_cur.then_some("true") on:click=move |_| go(id.clone())>
                                <span class="thread-name">{title(&c)}</span>
                                <span class="thread-sub">{sub}</span>
                                {is_unread.then(|| view! { <span class="dot" aria-hidden="true"></span><span class="sr-only">"Unread"</span> })}
                            </button>
                            <button type="button" class="icon-btn" aria-label=format!("Options for {}", title(&c)) on:click=move |_| mode.set(Mode::Manage(id2.clone()))>
                                <Icon icon=icondata::LuEllipsis/>
                            </button>
                        </li> }
                    }).collect_view()}
                </ul>
            })
        };
        view! {
            {section("Pinned", pinned)}
            {section("Chats", chats)}
            {section("Scheduled and background", scheduled)}
        }
        .into_any()
    };
    view! {
        <div class="chat-sheet">
            <div class="field">
                <label for="thread-search">"Search chats"</label>
                <input id="thread-search" type="search" enterkeyhint="search" autocomplete="off"
                    prop:value=move || query.get() on:input=move |ev| query.set(event_target_value(&ev))/>
            </div>
            {move || if query.with(|q| q.trim().is_empty()) { list() } else { results() }}
        </div>
    }
}

/// What a failed search says. 501: a hub from before search.
fn search_error(e: &str) -> String {
    if e.contains("501") {
        "Your server is too old to search chats. Update it first.".into()
    } else {
        format!("Search failed: {e}")
    }
}

fn marked(text: &str, q: &str) -> impl IntoView + use<> {
    highlight(text, q)
        .into_iter()
        .map(|(t, hit)| {
            if hit {
                view! { <mark>{t}</mark> }.into_any()
            } else {
                t.into_any()
            }
        })
        .collect_view()
}

#[component]
fn Manage(id: String, mode: RwSignal<Mode>) -> impl IntoView {
    let chat = use_chat();
    let Some(c) = chat
        .conversations
        .with_untracked(|l| l.iter().find(|c| c.id == id).cloned())
    else {
        mode.set(Mode::List);
        return ().into_any();
    };
    let name = RwSignal::new(c.title.clone());
    let pinned = c.pinned_at.is_some();
    let main = c.id == "main";
    let (a, b) = (id.clone(), id.clone());
    let rename = move |_| {
        chat.patch(
            a.clone(),
            ConversationPatch {
                title: Some(name.get_untracked().trim().into()),
                ..Default::default()
            },
        );
        mode.set(Mode::List);
    };
    let pin = move |_| {
        chat.patch(
            b.clone(),
            ConversationPatch {
                pinned: Some(!pinned),
                ..Default::default()
            },
        );
        mode.set(Mode::List);
    };
    view! {
        <div class="chat-sheet">
            <TextField label="Name" value=name placeholder="Name this chat"/>
            <div class="row-wrap">
                <Button on_click=Callback::new(rename)>"Save name"</Button>
                <Button variant=Variant::Secondary on_click=Callback::new(pin)>{if pinned { "Unpin" } else { "Pin to the top" }}</Button>
                {(!main).then(|| { let id = id.clone(); view! {
                    <Button variant=Variant::Danger on_click=Callback::new(move |_| mode.set(Mode::Delete(id.clone())))>"Delete"</Button>
                }})}
            </div>
            <Button variant=Variant::Ghost on_click=Callback::new(move |_| mode.set(Mode::List))>"Back"</Button>
        </div>
    }
    .into_any()
}

#[component]
fn ConfirmDelete(id: String, mode: RwSignal<Mode>, open: RwSignal<bool>) -> impl IntoView {
    let chat = use_chat();
    let id2 = id.clone();
    view! {
        <div class="chat-sheet">
            <p>"This removes the chat from Pulse and from Vela. It can't be brought back."</p>
            <p class="muted t-sm">"A chat can't be deleted while Wren is answering in it."</p>
            <div class="row-wrap">
                <Button variant=Variant::Danger on_click=Callback::new(move |_| {
                    chat.delete(id.clone());
                    open.set(false);
                })>"Delete"</Button>
                <Button variant=Variant::Secondary on_click=Callback::new(move |_| mode.set(Mode::Manage(id2.clone())))>"Keep it"</Button>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(id: &str, kind: &str, pinned: bool, last: Option<&str>) -> Conversation {
        Conversation {
            id: id.into(),
            title: String::new(),
            kind: kind.into(),
            model: None,
            provider: None,
            effort: None,
            pinned_at: pinned.then(|| "2026-12-01T00:00:00Z".into()),
            last_entry_at: last.map(Into::into),
            created_at: "2026-12-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn three_sections_keep_the_hubs_order() {
        let all = [
            conv("a", "chat", true, None),
            conv("b", "chat", false, None),
            conv("c", "cron", true, None),
            conv("d", "background", false, None),
            conv("e", "chat", false, None),
        ];
        let ids = |v: &Vec<Conversation>| {
            v.iter()
                .map(|c| c.id.as_str().to_owned())
                .collect::<Vec<_>>()
        };
        let s2 = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let [p, c, s] = sections(&all);
        assert_eq!(
            (ids(&p), ids(&c), ids(&s)),
            (s2(&["a"]), s2(&["b", "e"]), s2(&["c", "d"]))
        );
    }

    #[test]
    fn unread_is_news_in_a_chat_that_is_not_open() {
        let c = conv("a", "chat", false, Some("2026-12-19T10:00:00Z"));
        let mut seen = HashMap::new();
        assert!(unread(&c, "main", &seen));
        assert!(!unread(&c, "a", &seen), "open");
        seen.insert("a".into(), "2026-12-19T10:00:00Z".into());
        assert!(!unread(&c, "main", &seen));
        seen.insert("a".into(), "2026-12-19T09:00:00Z".into());
        assert!(unread(&c, "main", &seen));
        assert!(!unread(
            &conv("b", "chat", false, None),
            "main",
            &HashMap::new()
        ));
    }

    #[test]
    fn matches_are_marked_whatever_the_case() {
        let p = highlight("Backup done, backups ok", "BACKUP");
        let hit: Vec<_> = p.iter().filter(|x| x.1).map(|x| x.0.as_str()).collect();
        assert_eq!(hit, ["Backup", "backup"]);
        assert_eq!(
            p.iter().map(|x| x.0.as_str()).collect::<String>(),
            "Backup done, backups ok"
        );
        assert_eq!(highlight("a<b>", ""), vec![("a<b>".to_string(), false)]);
        // Non-ASCII text around a match must not split a character.
        let p = highlight("café ok", "ok");
        assert_eq!(
            p,
            vec![("café ".to_string(), false), ("ok".to_string(), true)]
        );
        assert_eq!(highlight("É", "é").len(), 1);
    }

    #[test]
    fn titles_and_days_are_plain() {
        assert_eq!(title(&conv("main", "chat", false, None)), "Main chat");
        assert_eq!(title(&conv("x", "chat", false, None)), "New chat");
        assert_eq!(day("2026-12-09T10:00:00Z"), "9 Dec");
        assert_eq!(day("nonsense"), "");
        assert!(search_error("hub said 501").contains("too old"));
    }
}
