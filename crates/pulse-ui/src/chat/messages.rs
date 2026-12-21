//! The messages of the open conversation. Package P2.
//! Text from Wren, tools and files is untrusted: text nodes, or Markdown sanitised in Rust.

pub(super) mod body;

use super::cards::{ApprovalBox, PagesOpened, ToolCalls, changes, from_plugin};
use super::composer::Attachments;
use super::state::use_chat;
use super::voice::ReadAloud;
use crate::components::*;
use crate::habits_ui::use_ctx;
use body::{LinkSheet, Markdown, copy, tapped};
use leptos::prelude::*;
use leptos_icons::Icon;
use pulse_types::{ChatEntry, ChatFile, ToolCall};

/// Distance from the end of the page that still counts as "at the bottom", in pixels.
const NEAR: f64 = 96.0;
/// Distance from the top at which older messages are fetched, in pixels.
const TOP: f64 = 400.0;

/// Whether the page is scrolled to (nearly) the end.
fn at_bottom() -> bool {
    let (Some(root), h) = (document().document_element(), window()) else {
        return true;
    };
    let seen = h.scroll_y().unwrap_or(0.0)
        + h.inner_height()
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
    f64::from(root.scroll_height()) - seen <= NEAR
}

fn scroll_to_end() {
    request_animation_frame(|| {
        let h = document().body().map_or(0, |b| b.scroll_height());
        window().scroll_to_with_x_and_y(0.0, f64::from(h));
    });
}

/// The ids of the newest owner entry and the newest finished answer: the ones that may be
/// edited or asked for again.
pub fn last_ids(log: &[ChatEntry]) -> (Option<i64>, Option<i64>) {
    let owner = log.iter().rev().find(|e| e.role == "owner").map(|e| e.id);
    let wren = log
        .iter()
        .rev()
        .find(|e| e.role == "wren")
        .filter(|e| e.done && owner.is_none_or(|o| e.id > o))
        .map(|e| e.id);
    (owner, wren)
}

/// What a redo replaces: everything after the newest owner entry.
pub fn replaced(log: &[ChatEntry]) -> &[ChatEntry] {
    match log.iter().rposition(|e| e.role == "owner") {
        Some(i) => &log[i + 1..],
        None => &[],
    }
}

/// The open conversation, or the demo Wren's messages while unpaired.
#[component]
pub fn Messages() -> impl IntoView {
    let chat = use_chat();
    let sticky = RwSignal::new(true);
    // Stay at the bottom only when the reader is there. Fetch older messages near the top.
    let scroll = window_event_listener(leptos::ev::scroll, move |_| {
        let Some(was_near) = sticky.try_get_untracked() else {
            return;
        };
        let near = at_bottom();
        if was_near != near {
            sticky.set(near);
        }
        if window().scroll_y().unwrap_or(f64::MAX) < TOP {
            chat.older();
        }
    });
    on_cleanup(move || scroll.remove());
    let follow = Callback::new(move |()| {
        if sticky.try_get_untracked() == Some(true) {
            scroll_to_end();
        }
    });
    Effect::new(move |_| {
        chat.msgs.track();
        chat.log.track();
        // Content that shrinks (another chat opened) sends no scroll event: look again.
        request_animation_frame(move || {
            if sticky.try_get_untracked() == Some(false) && at_bottom() {
                sticky.set(true);
            }
        });
        follow.run(());
    });
    // A short conversation shows no scroll bar, so the scroll listener alone would never ask.
    Effect::new(move |_| {
        if chat.more.get()
            && !document()
                .document_element()
                .is_some_and(|r| r.scroll_height() > r.client_height() + 400)
        {
            chat.older();
        }
    });
    let (owner, wren) = {
        let ids = Memo::new(move |_| chat.log.with(|l| last_ids(l)));
        (
            Memo::new(move |_| ids.get().0),
            Memo::new(move |_| ids.get().1),
        )
    };
    let shown = RwSignal::new(None::<i64>);
    let link = RwSignal::new(None::<String>);
    let redo = Redo::new();
    view! {
        <Show when=move || chat.paired() fallback=DemoMsgs>
            <ol class="msgs" aria-label="Messages">
                <For each=move || chat.log.with(|l| l.iter().map(|e| (e.id, key_of(e))).collect::<Vec<_>>())
                    key=|k| k.clone()
                    children=move |(id, _)| entry_view(id, owner, wren, shown, link, redo, follow)/>
            </ol>
            <Show when=move || !sticky.get()>
                <button type="button" class="jump" on:click=move |_| { sticky.set(true); scroll_to_end(); }>
                    <Icon icon=icondata::LuArrowDown/>
                    <span>"Latest"</span>
                </button>
            </Show>
            <LinkSheet link=link/>
            <redo::RedoSheets redo=redo/>
        </Show>
    }
}

/// The key of an entry in the list: its id, and for a card its state, so only a card that
/// changed is drawn again. A message that streams keeps its place and its rendering.
fn key_of(e: &ChatEntry) -> String {
    match &e.card {
        Some(c) => format!(
            "{}:{}:{}",
            e.id,
            c.state,
            c.result.as_ref().map_or(0, |r| r.len())
        ),
        None => e.id.to_string(),
    }
}

use redo::Redo;

mod redo {
    //! Asking again: the confirmation when the turn changed something, and the editor.
    use super::*;
    use crate::chat::state::use_chat;

    #[derive(Clone, Copy)]
    pub struct Redo {
        /// Text of the edit, or None for asking again as it was.
        pub text: RwSignal<Option<String>>,
        pub confirm: RwSignal<bool>,
        pub edit: RwSignal<bool>,
        pub draft: RwSignal<String>,
    }

    impl Redo {
        pub fn new() -> Redo {
            Redo {
                text: RwSignal::new(None),
                confirm: RwSignal::new(false),
                edit: RwSignal::new(false),
                draft: RwSignal::new(String::new()),
            }
        }

        /// Asks again; first asks the owner when the turn it replaces changed something.
        pub fn go(self, text: Option<String>) {
            let chat = use_chat();
            if chat.log.with_untracked(|l| changes(replaced(l)).is_empty()) {
                chat.regenerate(text);
            } else {
                self.text.set(text);
                self.confirm.set(true);
            }
        }
    }

    #[component]
    pub fn RedoSheets(redo: Redo) -> impl IntoView {
        let chat = use_chat();
        let list = move || chat.log.with(|l| changes(replaced(l)));
        view! {
            <Sheet open=redo.confirm title="Ask again?">
                <div class="chat-sheet">
                    <p>"Wren changed things in the answer this replaces:"</p>
                    <ul class="plain-list">
                        {move || list().into_iter().map(|c| view! { <li>{c}</li> }).collect_view()}
                    </ul>
                    <p class="muted t-sm">"Pulse can't undo them. Wren may do them again."</p>
                    <div class="row-wrap">
                        <Button on_click=Callback::new(move |_| {
                            redo.confirm.set(false);
                            chat.regenerate(redo.text.get_untracked());
                        })>"Ask again"</Button>
                        <Button variant=Variant::Secondary on_click=Callback::new(move |_| redo.confirm.set(false))>"Cancel"</Button>
                    </div>
                </div>
            </Sheet>
            <Sheet open=redo.edit title="Edit your message">
                <div class="chat-sheet">
                    <textarea class="edit-box" rows="5" aria-label="Your message"
                        prop:value=move || redo.draft.get()
                        on:input=move |ev| redo.draft.set(event_target_value(&ev))></textarea>
                    <div class="row-wrap">
                        <Button disabled=Signal::derive(move || redo.draft.with(|d| d.trim().is_empty()))
                            on_click=Callback::new(move |_| {
                                redo.edit.set(false);
                                redo.go(Some(redo.draft.get_untracked()));
                            })>"Send again"</Button>
                        <Button variant=Variant::Secondary on_click=Callback::new(move |_| redo.edit.set(false))>"Cancel"</Button>
                    </div>
                </div>
            </Sheet>
        }
    }
}

// The hub also sends Wren a system note with the raw result of longer plans.
fn plan_note(text: &str) -> Option<&'static str> {
    if !text.starts_with("Plan ") {
        return None;
    }
    Some(if text.contains("; result: failed") {
        "Command report · Failed"
    } else if text.contains("; result: done") {
        "Command report · Completed"
    } else {
        "Plan details"
    })
}

#[cfg(test)]
#[test]
fn command_reports_are_folded_without_hiding_alerts() {
    assert_eq!(
        plan_note("Plan abc on host [df]; result: done\nraw output"),
        Some("Command report · Completed")
    );
    assert_eq!(
        plan_note("Plan abc; result: failed\nerror"),
        Some("Command report · Failed")
    );
    assert_eq!(plan_note("Storage warning"), None);
}

/// One entry of the hub's chat, followed by its id so a delta changes the text, not the list.
fn entry_view(
    id: i64,
    owner: Memo<Option<i64>>,
    wren: Memo<Option<i64>>,
    shown: RwSignal<Option<i64>>,
    link: RwSignal<Option<String>>,
    redo: Redo,
    follow: Callback<()>,
) -> AnyView {
    let chat = use_chat();
    let entry = Memo::new(move |_| chat.log.with(|l| l.iter().find(|e| e.id == id).cloned()));
    let Some(e) = entry.get_untracked() else {
        return ().into_any();
    };
    let field = |f: fn(&ChatEntry) -> String| {
        Signal::derive(move || entry.with(|e| e.as_ref().map(f).unwrap_or_default()))
    };
    let text = field(|e| e.text.clone());
    let done = Signal::derive(move || entry.with(|e| e.as_ref().is_none_or(|e| e.done)));
    let tools =
        Memo::new(move |_| entry.with(|e| e.as_ref().map(|e| e.tools.clone()).unwrap_or_default()));
    let files =
        Memo::new(move |_| entry.with(|e| e.as_ref().map(|e| e.files.clone()).unwrap_or_default()));
    let open_link = Callback::new(move |u: String| link.set(Some(u)));
    match (e.role.as_str(), e.card) {
        ("card", Some(c)) => {
            // Hermes's reason for a command lives in the entry text, not the card.
            let why = (!e.text.is_empty() && e.text != c.summary).then(|| e.text.clone());
            if let Some(line) = super::cards::activity_line(&c) {
                return view! { <li id=format!("approval-{id}") class="msg wren card-msg"><super::cards::Activity card=c line=line reason=why/></li> }.into_any();
            }
            let (about, why) = match from_plugin(&c) {
                true => (why, None),
                false => (None, why),
            };
            view! { <li id=format!("approval-{id}") class="msg wren card-msg">{why.map(|t| view! { <p class="card-why">{t}</p> })}<ApprovalBox card=c about=about/></li> }.into_any()
        }
        ("owner", _) => {
            let mine = Memo::new(move |_| owner.get() == Some(id));
            let edit = move || {
                redo.draft.set(text.get_untracked());
                redo.edit.set(true);
            };
            view! {
                <li class="msg me" class:open=move || shown.get() == Some(id)
                    on:click=move |ev| toggle(&ev, id, shown, link)>
                    <p class="own-text">{move || text.get()}</p>
                    {move || { let f: Vec<ChatFile> = files.get(); view! { <Attachments files=f/> } }}
                    <Show when=move || mine.get() || shown.get() == Some(id)>
                        <div class="acts">
                            <ActButton icon=icondata::LuCopy label="Copy message" on_click=Callback::new(move |_| copy(use_ctx(), text.get_untracked()))/>
                            <Show when=move || mine.get() && !chat.busy.get()>
                                <ActButton icon=icondata::LuPencil label="Edit message" on_click=Callback::new(move |_| edit())/>
                            </Show>
                        </div>
                    </Show>
                </li>
            }
            .into_any()
        }
        ("error", _) => {
            view! { <li class="msg sys error-text" role="alert"><p>{move || text.get()}</p></li> }
                .into_any()
        }
        ("system", _) if plan_note(&e.text).is_some() => {
            let label = plan_note(&e.text).unwrap_or_default();
            view! { <li class="msg sys muted"><details class="wren-activity"><summary>{label}</summary><pre class="step-cmd">{move || text.get()}</pre></details></li> }.into_any()
        }
        ("system", _) => {
            view! { <li class="msg sys muted"><p>{move || text.get()}</p></li> }.into_any()
        }
        _ => {
            let last = Memo::new(move |_| wren.get() == Some(id));
            let model = field(|e| e.model.clone().unwrap_or_default());
            let waiting = Memo::new(move |_| {
                !done.get() && text.with(|t| t.is_empty()) && tools.with(Vec::is_empty)
            });
            view! {
                <li class="msg wren" class:open=move || shown.get() == Some(id)
                    on:click=move |ev| toggle(&ev, id, shown, link)>
                    <ToolCalls tools=tools/>
                    <Show when=move || waiting.get()>
                        <p class="muted t-sm" role="status">"Wren is writing…"</p>
                    </Show>
                    <Markdown text=text done=done drawn=follow/>
                    <PagesOpened tools=Signal::derive(move || tools.get() as Vec<ToolCall>) on_open=open_link/>
                    {move || { let f: Vec<ChatFile> = files.get(); view! { <Attachments files=f/> } }}
                    <Show when=move || done.get() && (last.get() || shown.get() == Some(id))>
                        <div class="acts">
                            <ActButton icon=icondata::LuCopy label="Copy answer" on_click=Callback::new(move |_| copy(use_ctx(), text.get_untracked()))/>
                            <Show when=move || last.get() && !chat.busy.get()>
                                <ActButton icon=icondata::LuRefreshCw label="Ask again" on_click=Callback::new(move |_| redo.go(None))/>
                            </Show>
                            <ReadAloud text=text.get_untracked()/>
                            <Show when=move || !model.get().is_empty()>
                                <span class="model-tag">{move || model.get()}</span>
                            </Show>
                        </div>
                    </Show>
                </li>
            }
            .into_any()
        }
    }
}

/// A tap on a message shows or hides its actions, unless it was on a link, button or card.
fn toggle(
    ev: &web_sys::MouseEvent,
    id: i64,
    shown: RwSignal<Option<i64>>,
    link: RwSignal<Option<String>>,
) {
    if tapped(use_ctx(), ev, link) {
        return;
    }
    shown.update(|s| *s = if *s == Some(id) { None } else { Some(id) });
}

#[component]
fn ActButton(icon: icondata::Icon, label: &'static str, on_click: Callback<()>) -> impl IntoView {
    view! {
        <button type="button" class="act" aria-label=label title=label on:click=move |ev| { ev.stop_propagation(); on_click.run(()) }>
            <Icon icon=icon/>
        </button>
    }
}

/// The demo Wren's messages (unpaired).
#[component]
fn DemoMsgs() -> impl IntoView {
    let chat = use_chat();
    view! {
        <ol class="msgs" aria-live="polite">
            {move || chat.msgs.get().into_iter().map(|m| {
                let card = m.card.clone();
                view! {
                    <li class="msg" class:wren=m.from_wren class:me=!m.from_wren>
                        {(!m.text.is_empty()).then(|| view! { <p>{m.text.clone()}</p> })}
                        {card.map(|c| view! {
                            <div class="action-card">
                                <p class="t-md"><b>{c.title}</b></p>
                                <p class="muted t-sm">{c.body}</p>
                                <div class="row-wrap">
                                    {c.actions.into_iter().map(|a| {
                                        let a2 = a.clone();
                                        view! { <Button variant=Variant::Secondary disabled=Signal::derive(move || chat.busy.get())
                                            on_click=Callback::new(move |_| chat.send(a2.clone(), || ()))>{a}</Button> }
                                    }).collect_view()}
                                </div>
                            </div>
                        })}
                    </li>
                }
            }).collect_view()}
        </ol>
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::entry;
    use super::*;

    fn log() -> Vec<ChatEntry> {
        vec![
            entry(1, "owner", "hi", None),
            entry(2, "wren", "hello", None),
            entry(3, "owner", "again", None),
            entry(4, "wren", "sure", None),
        ]
    }

    #[test]
    fn only_the_newest_pair_can_be_redone() {
        assert_eq!(last_ids(&log()), (Some(3), Some(4)));
        let mut l = log();
        l[3].done = false;
        assert_eq!(last_ids(&l), (Some(3), None), "not while it streams");
        l.pop();
        assert_eq!(last_ids(&l).1, None, "an answer to an older message");
        assert_eq!(last_ids(&[]), (None, None));
    }

    #[test]
    fn a_redo_replaces_what_followed_the_last_owner_entry() {
        let l = log();
        assert_eq!(replaced(&l).iter().map(|e| e.id).collect::<Vec<_>>(), [4]);
        assert!(replaced(&[]).is_empty());
    }

    #[test]
    fn keys_ignore_text_but_not_cards() {
        let mut a = entry(2, "wren", "he", None);
        let k = key_of(&a);
        a.text.push_str("llo");
        assert_eq!(key_of(&a), k);
        let c = super::super::fixtures::card("plan", "pending", &["ls"]);
        let mut e = entry(5, "card", "", Some(c));
        let k = key_of(&e);
        e.card.as_mut().unwrap().state = "approved".into();
        assert_ne!(key_of(&e), k);
    }
}
