//! Notes tab: list with instant search, folders/tags and sorting; the editor (toolbar,
//! autosave, sanitised preview); and links between notes and habits from either side.
//!
//! Rendered note HTML comes only from pulse-core (pulldown-cmark → ammonia). It is the one
//! place the UI uses `inner_html`. Search highlights arrive as U+0002/U+0003 markers and are
//! turned into text and `<mark>` nodes here, never into HTML.

use crate::components::*;
use crate::habits_ui::{Ctx, Toast, use_ctx};
use crate::ipc;
use crate::nav::{Screen, use_nav};
use icondata::Icon as IconData;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_icons::Icon;
use pulse_types::*;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::JsCast;

const AUTOSAVE: Duration = Duration::from_millis(700);

fn display_title(t: &str) -> String {
    if t.trim().is_empty() {
        "Untitled".into()
    } else {
        t.to_string()
    }
}

fn short_date(rfc3339: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .map(|d| d.format("%-d %b %Y").to_string())
        .unwrap_or_default()
}

/// Under "Recent", pinned notes come first and the rest are headed by day, so no row repeats
/// its date. Other sorts stay one list with dates.
fn grouped(notes: Vec<NoteSummary>, sort: NoteSort) -> AnyView {
    if sort != NoteSort::Updated {
        return view! { <div class="list">{notes.into_iter().map(|n| view! { <NoteRow n=n dated=true/> }).collect_view()}</div> }.into_any();
    }
    let today = chrono::Local::now().format("%-d %b %Y").to_string();
    let mut groups: Vec<(String, Vec<NoteSummary>)> = Vec::new();
    for n in notes {
        let day = short_date(&n.updated_at);
        let name = if n.pinned {
            "Pinned".to_string()
        } else if day == today {
            "Today".to_string()
        } else {
            day
        };
        match groups.last_mut() {
            Some(g) if g.0 == name => g.1.push(n),
            _ => groups.push((name, vec![n])),
        }
    }
    groups
        .into_iter()
        .map(|(name, notes)| view! {
            <section class="section">
                <h2 class="section-title">{name}</h2>
                <div class="list">{notes.into_iter().map(|n| view! { <NoteRow n=n/> }).collect_view()}</div>
            </section>
        })
        .collect_view()
        .into_any()
}

fn now_ms() -> f64 {
    window().performance().map(|p| p.now()).unwrap_or(0.0)
}

/// Text with U+0002…U+0003 match markers → text and `<mark>` nodes.
fn marked(s: &str) -> Vec<AnyView> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for c in s.chars() {
        match c {
            '\u{2}' => {
                if !buf.is_empty() {
                    out.push(std::mem::take(&mut buf).into_any());
                }
            }
            '\u{3}' => out.push(view! { <mark>{std::mem::take(&mut buf)}</mark> }.into_any()),
            c => buf.push(c),
        }
    }
    if !buf.is_empty() {
        out.push(buf.into_any());
    }
    out
}

fn split_tags(s: &str) -> Vec<String> {
    s.split([',', ' '])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn export(ctx: Ctx, ids: Option<Vec<String>>) {
    spawn_local(async move {
        match ipc::call::<_, Option<u32>>("notes_export", &json!({ "ids": ids })).await {
            Ok(Some(n)) => ctx.toast.set(Some(Toast {
                msg: format!("Exported {n} note{}", if n == 1 { "" } else { "s" }),
                undo: None,
            })),
            Ok(None) => {}
            Err(e) => ctx.error(e),
        }
    });
}

// ---------------------------------------------------------------- rows

#[component]
fn NoteRow(n: NoteSummary, #[prop(optional)] dated: bool) -> impl IntoView {
    let nav = use_nav();
    let id = n.id.clone();
    let mut meta: Vec<String> = Vec::new();
    if let Some(f) = &n.folder {
        meta.push(f.clone());
    }
    if !n.tags.is_empty() {
        meta.push(
            n.tags
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    if dated {
        meta.push(short_date(&n.updated_at));
    }
    view! {
        <button type="button" class="note-row" on:click=move |_| nav.push(Screen::Note(Some(id.clone()), None))>
            <span class="note-title">
                {n.pinned.then(|| view! { <Icon icon=icondata::LuPin/> })}
                {display_title(&n.title)}
            </span>
            {(!n.excerpt.is_empty()).then(|| view! { <span class="note-excerpt">{n.excerpt.clone()}</span> })}
            {(!meta.is_empty()).then(|| view! { <span class="note-meta">{meta.join(" · ")}</span> })}
        </button>
    }
}

#[component]
fn HitRow(h: SearchHit, #[prop(optional)] on_pick: Option<Callback<String>>) -> impl IntoView {
    let nav = use_nav();
    let id = h.id.clone();
    let title = if h.title.trim().is_empty() {
        "Untitled".to_string()
    } else {
        h.title.clone()
    };
    let meta = [
        h.folder.clone().unwrap_or_default(),
        short_date(&h.updated_at),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    view! {
        <button type="button" class="note-row" on:click=move |_| match on_pick {
            Some(cb) => cb.run(id.clone()),
            None => nav.push(Screen::Note(Some(id.clone()), None)),
        }>
            <span class="note-title">{marked(&title)}</span>
            {(!h.snippet.is_empty()).then(|| view! { <span class="note-excerpt">{marked(&h.snippet)}</span> })}
            <span class="note-meta">{meta}</span>
        </button>
    }
}

/// Search box with a short debounce; `query` gets the settled text.
#[component]
fn SearchBox(
    query: RwSignal<String>,
    #[prop(default = "Search notes")] label: &'static str,
) -> impl IntoView {
    let raw = RwSignal::new(query.get_untracked());
    let generation = StoredValue::new(0u32);
    view! {
        <label class="search">
            <Icon icon=icondata::LuSearch/>
            <input type="search" placeholder=label aria-label=label enterkeyhint="search"
                prop:value=move || raw.get()
                on:input=move |e| {
                    let v = event_target_value(&e);
                    raw.set(v.clone());
                    generation.update_value(|g| *g += 1);
                    let mine = generation.get_value();
                    set_timeout(move || {
                        if generation.try_get_value() == Some(mine) {
                            query.try_set(v);
                        }
                    }, Duration::from_millis(120));
                }/>
        </label>
    }
}

/// Search results for a settled query. Logs the round-trip time (counts only, no query text).
fn search_resource(
    query: RwSignal<String>,
    ctx: Ctx,
) -> LocalResource<Result<Option<Vec<SearchHit>>, String>> {
    LocalResource::new(move || {
        ctx.refresh.track();
        let q = query.get();
        async move {
            if q.trim().is_empty() {
                return Ok(None);
            }
            let t0 = now_ms();
            let hits = ipc::call::<_, Vec<SearchHit>>("notes_search", &json!({ "q": q })).await?;
            leptos::logging::log!(
                "notes search: {} hits in {:.1} ms (round trip)",
                hits.len(),
                now_ms() - t0
            );
            Ok(Some(hits))
        }
    })
}

// ---------------------------------------------------------------- Notes tab

#[component]
pub fn NotesScreen() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let query = RwSignal::new(String::new());
    let filter = RwSignal::new(NoteFilter::default());
    let facets = LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call0::<NoteFacets>("notes_facets").await }
    });
    let list = LocalResource::new(move || {
        ctx.refresh.track();
        let f = filter.get();
        async move { ipc::call::<_, Vec<NoteSummary>>("notes_list", &json!({ "filter": f })).await }
    });
    let hits = search_resource(query, ctx);
    let new_note = Callback::new(move |_| nav.push(Screen::Note(None, None)));

    let browse = move || {
        let chips = move || {
            facets.get().and_then(Result::ok).map(|fc| {
                let any = !fc.folders.is_empty() || !fc.tags.is_empty();
                any.then(|| view! {
                    <div class="chip-row" role="group" aria-label="Filter">
                        <Chip label="All".into()
                            selected=Signal::derive(move || { let f = filter.get(); f.folder.is_none() && f.tag.is_none() })
                            on_click=Callback::new(move |_| filter.update(|f| { f.folder = None; f.tag = None; }))/>
                        {fc.folders.into_iter().map(|x| {
                            let (n1, n2) = (x.name.clone(), x.name.clone());
                            view! { <Chip label=format!("{} ({})", x.name, x.count)
                                selected=Signal::derive(move || filter.get().folder.as_deref() == Some(n1.as_str()))
                                on_click=Callback::new(move |_| filter.update(|f| { f.folder = Some(n2.clone()); f.tag = None; }))/> }
                        }).collect_view()}
                        {fc.tags.into_iter().map(|x| {
                            let (n1, n2) = (x.name.clone(), x.name.clone());
                            view! { <Chip label=format!("#{} ({})", x.name, x.count)
                                selected=Signal::derive(move || filter.get().tag.as_deref() == Some(n1.as_str()))
                                on_click=Callback::new(move |_| filter.update(|f| { f.tag = Some(n2.clone()); f.folder = None; }))/> }
                        }).collect_view()}
                    </div>
                })
            })
        };
        view! {
            {chips}
            {move || match list.get() {
                None => view! { <Loading rows=4/> }.into_any(),
                Some(Err(e)) => view! { <ErrorState message=e on_retry=Callback::new(move |_| ctx.refresh.update(|n| *n += 1))/> }.into_any(),
                Some(Ok(v)) if v.is_empty() && filter.with(|f| f.folder.is_none() && f.tag.is_none()) => view! {
                    <EmptyState icon=icondata::LuNotebookPen title="No notes yet"
                        body="Write in Markdown, tag and file your notes, and link them to habits."
                        action=("New note", new_note)/>
                }.into_any(),
                Some(Ok(v)) if v.is_empty() => view! { <p class="muted">"No notes match this filter."</p> }.into_any(),
                Some(Ok(v)) => view! {
                    {grouped(v, filter.get().sort)}
                }.into_any(),
            }}
        }
    };

    view! {
        <div class="stack">
            <div class="search-row">
                <SearchBox query=query/>
                <select class="sort-pick" aria-label="Sort notes" on:change=move |e| {
                    let s = match event_target_value(&e).as_str() {
                        "created" => NoteSort::Created,
                        "title" => NoteSort::Title,
                        _ => NoteSort::Updated,
                    };
                    filter.update(|f| f.sort = s);
                }>
                    <option value="recent" selected=move || filter.get_untracked().sort == NoteSort::Updated>"Recent"</option>
                    <option value="created" selected=move || filter.get_untracked().sort == NoteSort::Created>"Created"</option>
                    <option value="title" selected=move || filter.get_untracked().sort == NoteSort::Title>"A–Z"</option>
                </select>
            </div>
            {move || if query.with(|q| q.trim().is_empty()) {
                browse().into_any()
            } else {
                match hits.get() {
                    None => view! { <Loading rows=3/> }.into_any(),
                    Some(Err(e)) => view! { <ErrorState message=e/> }.into_any(),
                    Some(Ok(None)) => ().into_any(),
                    Some(Ok(Some(h))) if h.is_empty() => view! { <p class="muted">"No notes match."</p> }.into_any(),
                    Some(Ok(Some(h))) => view! {
                        <p class="muted t-sm">{format!("{} result{}", h.len(), if h.len() == 1 { "" } else { "s" })}</p>
                        <div class="list">{h.into_iter().map(|h| view! { <HitRow h=h/> }).collect_view()}</div>
                    }.into_any(),
                }
            }}
        </div>
    }
}

// ---------------------------------------------------------------- editor

#[derive(Default)]
struct SaveState {
    id: Option<String>,
    pending: Option<NoteInput>,
    busy: bool,
    /// Entity to link once a new note first saves (note created from that entity's screen).
    link_to: Option<(EntityKind, String)>,
    deleted: bool,
}

/// Saves whatever is pending, one request at a time, until nothing is left.
/// Returns the note id once it exists. Runs even after the screen is gone (Back mid-typing).
async fn flush(st: Rc<RefCell<SaveState>>) -> Result<Option<String>, String> {
    loop {
        let (id, input, link) = {
            let mut s = st.borrow_mut();
            if s.busy || s.deleted {
                return Ok(None);
            }
            let Some(input) = s.pending.take() else {
                return Ok(s.id.clone());
            };
            s.busy = true;
            (s.id.clone(), input, s.link_to.clone())
        };
        let r = match &id {
            Some(id) => {
                ipc::call::<_, Note>("note_update", &json!({ "id": id, "input": input })).await
            }
            None => ipc::call::<_, Note>("note_create", &json!({ "input": input })).await,
        };
        let note = {
            st.borrow_mut().busy = false;
            r?
        };
        if id.is_none() {
            st.borrow_mut().id = Some(note.id.clone());
            if let Some((kind, target)) = link {
                ipc::call::<_, ()>(
                    "note_link",
                    &json!({ "note_id": note.id, "kind": kind, "target_id": target }),
                )
                .await?;
                st.borrow_mut().link_to = None;
            }
        }
    }
}

#[derive(Clone, PartialEq)]
enum Status {
    Idle,
    Saving,
    Saved,
    Failed,
}

// UTF-16 (DOM selection) ↔ byte offsets.
fn u16_to_byte(s: &str, u: u32) -> usize {
    let mut n = 0usize;
    for (i, c) in s.char_indices() {
        if n >= u as usize {
            return i;
        }
        n += c.len_utf16();
    }
    s.len()
}

fn byte_to_u16(s: &str, b: usize) -> u32 {
    s[..b].encode_utf16().count() as u32
}

#[derive(Clone, Copy)]
enum Insert {
    Wrap(&'static str, &'static str, &'static str),
    Line(&'static str),
}

/// Applies a toolbar action at the cursor; returns the new text.
fn apply(ta: &web_sys::HtmlTextAreaElement, how: Insert) -> String {
    let v = ta.value();
    let a = u16_to_byte(&v, ta.selection_start().ok().flatten().unwrap_or(0));
    let b = u16_to_byte(&v, ta.selection_end().ok().flatten().unwrap_or(0)).max(a);
    let (new, sel_a, sel_b) = match how {
        Insert::Wrap(pre, post, placeholder) => {
            let inner = if a == b { placeholder } else { &v[a..b] };
            let new = format!("{}{pre}{inner}{post}{}", &v[..a], &v[b..]);
            let start = a + pre.len();
            (new, start, start + inner.len())
        }
        Insert::Line(prefix) => {
            let line = v[..a].rfind('\n').map_or(0, |i| i + 1);
            let new = format!("{}{prefix}{}", &v[..line], &v[line..]);
            (new, a + prefix.len(), b + prefix.len())
        }
    };
    ta.set_value(&new);
    let _ = ta.set_selection_range(byte_to_u16(&new, sel_a), byte_to_u16(&new, sel_b));
    let _ = ta.focus();
    new
}

const TOOLS: [(IconData, &str, Insert); 8] = [
    (icondata::LuBold, "Bold", Insert::Wrap("**", "**", "bold")),
    (
        icondata::LuItalic,
        "Italic",
        Insert::Wrap("_", "_", "italic"),
    ),
    (icondata::LuHeading2, "Heading", Insert::Line("## ")),
    (icondata::LuList, "Bulleted list", Insert::Line("- ")),
    (icondata::LuListChecks, "Checklist", Insert::Line("- [ ] ")),
    (icondata::LuCode, "Code", Insert::Wrap("`", "`", "code")),
    (
        icondata::LuLink,
        "Web link",
        Insert::Wrap("[", "](https://)", "text"),
    ),
    (
        icondata::LuBrackets,
        "Link to a habit or note",
        Insert::Wrap("[[habit:", "]]", "Name"),
    ),
];

#[component]
pub fn NoteScreen(id: Option<String>, link_to: Option<(EntityKind, String)>) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let is_new = id.is_none();
    let title = RwSignal::new(String::new());
    let body = RwSignal::new(String::new());
    let folder = RwSignal::new(String::new());
    let tags = RwSignal::new(String::new());
    let pinned = RwSignal::new(false);
    let loaded = RwSignal::new(is_new);
    let load_error = RwSignal::new(None::<String>);
    let preview = RwSignal::new(!is_new);
    let status = RwSignal::new(Status::Idle);
    let note_id = RwSignal::new(id.clone());
    let links_rev = RwSignal::new(0u32);
    let st = StoredValue::new_local(Rc::new(RefCell::new(SaveState {
        id: id.clone(),
        link_to,
        ..Default::default()
    })));
    let ta = NodeRef::<leptos::html::Textarea>::new();

    let snapshot = move || NoteInput {
        title: title.get(),
        body_md: body.get(),
        folder: Some(folder.get()).filter(|f| !f.trim().is_empty()),
        pinned: pinned.get(),
        tags: split_tags(&tags.get()),
    };
    let baseline = StoredValue::new(None::<NoteInput>);

    // Load once. Deliberately not tied to ctx.refresh: a refresh mid-typing must not reset text.
    if let Some(id) = id.clone() {
        spawn_local(async move {
            match ipc::call::<_, NoteDetail>("note_detail", &json!({ "id": id })).await {
                Ok(d) => {
                    let n = d.note;
                    title.try_set(n.title);
                    body.try_set(n.body_md);
                    folder.try_set(n.folder.unwrap_or_default());
                    tags.try_set(n.tags.join(", "));
                    pinned.try_set(n.pinned);
                    if loaded.try_get_untracked().is_some() {
                        baseline
                            .set_value(Some(snapshot_untracked(title, body, folder, tags, pinned)));
                        loaded.set(true);
                    }
                }
                Err(e) => {
                    load_error.try_set(Some(e));
                }
            }
        });
    }

    Effect::new(move |_| {
        let t = title.get();
        ctx.title.set(Some(if t.trim().is_empty() {
            if is_new {
                "New note".into()
            } else {
                "Untitled".into()
            }
        } else {
            t
        }));
    });

    let generation = StoredValue::new(0u32);
    let save_now = move || {
        let rc = st.get_value();
        status.set(Status::Saving);
        spawn_local(async move {
            match flush(rc).await {
                Ok(Some(id)) => {
                    let first = note_id.try_get_untracked().flatten().is_none();
                    note_id.try_set(Some(id));
                    if first {
                        links_rev.try_update(|n| *n += 1);
                    }
                    status.try_set(Status::Saved);
                }
                Ok(None) => {}
                Err(e) => {
                    status.try_set(Status::Failed);
                    ctx.error(format!("Note not saved: {e}"));
                }
            }
        });
    };

    // Autosave: queue every real change, write after a short pause.
    Effect::new(move |_| {
        let input = snapshot();
        if !loaded.get() || baseline.with_value(|b| b.as_ref() == Some(&input)) {
            return;
        }
        baseline.set_value(Some(input.clone()));
        if input.title.trim().is_empty() && input.body_md.trim().is_empty() {
            return;
        }
        st.with_value(|s| s.borrow_mut().pending = Some(input));
        status.set(Status::Idle);
        generation.update_value(|g| *g += 1);
        let mine = generation.get_value();
        set_timeout(
            move || {
                if generation.try_get_value() == Some(mine) {
                    save_now();
                }
            },
            AUTOSAVE,
        );
    });

    // Leaving the screen saves what's pending (cleanups run before this screen's signals go).
    on_cleanup(move || {
        let rc = st.get_value();
        let pending = rc.borrow().pending.is_some();
        if pending {
            spawn_local(async move {
                if let Err(e) = flush(rc).await {
                    ctx.error(format!("Note not saved: {e}"));
                }
                ctx.refresh.update(|n| *n += 1);
            });
        }
    });

    let html = LocalResource::new(move || {
        let on = preview.get();
        let md = body.get();
        async move {
            if !on {
                return Ok(String::new());
            }
            ipc::call::<_, String>("render_markdown", &json!({ "md": md })).await
        }
    });

    // Every link click is handled here; the WebView itself never navigates (nav guard too).
    let on_md_click = move |ev: web_sys::MouseEvent| {
        let Some(a) = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|e| e.closest("a").ok().flatten())
        else {
            return;
        };
        ev.prevent_default();
        let href = a.get_attribute("href").unwrap_or_default();
        if let Some(id) = href.strip_prefix("#habit/") {
            nav.push(Screen::HabitDetail(id.into()));
        } else if let Some(id) = href.strip_prefix("#note/") {
            nav.push(Screen::Note(Some(id.into()), None));
        } else if let Some(k) = href.strip_prefix("#broken/") {
            ctx.error(match k {
                "habit" | "note" => format!("No {k} has that name."),
                k => format!("Links to a {k} work once that module exists."),
            });
        } else if !href.is_empty() {
            ctx.error(format!("Pulse doesn't open web pages. Link: {href}"));
        }
    };

    let facets =
        LocalResource::new(move || async move { ipc::call0::<NoteFacets>("notes_facets").await });
    let delete = move || {
        let Some(id) = note_id.get_untracked() else {
            st.with_value(|s| s.borrow_mut().deleted = true);
            nav.back();
            return;
        };
        st.with_value(|s| {
            let mut s = s.borrow_mut();
            s.pending = None;
            s.deleted = true;
        });
        ctx.act::<()>("note_delete", json!({ "id": id.clone() }), move |_| {
            nav.back();
            let undo = Callback::new(move |_| {
                ctx.toast.set(None);
                ctx.act::<()>("note_restore", json!({ "id": id.clone() }), |_| ());
            });
            ctx.toast.set(Some(Toast {
                msg: "Note deleted".into(),
                undo: Some(undo),
            }));
        });
    };

    view! {
        {move || load_error.get().map(|e| view! { <ErrorState message=e/> })}
        <div class="stack note-editor">
            <div class="note-bar">
                <div class="chip-row" role="group" aria-label="Mode">
                    <Chip label="Edit".into() selected=Signal::derive(move || !preview.get()) on_click=Callback::new(move |_| preview.set(false))/>
                    <Chip label="Preview".into() selected=Signal::derive(move || preview.get()) on_click=Callback::new(move |_| preview.set(true))/>
                </div>
                <span class="muted t-sm" role="status">{move || match status.get() {
                    Status::Idle => "",
                    Status::Saving => "Saving…",
                    Status::Saved => "Saved",
                    Status::Failed => "Not saved",
                }}</span>
                <button type="button" class="icon-btn" class:on=move || pinned.get()
                    aria-pressed=move || pinned.get().to_string()
                    aria-label=move || if pinned.get() { "Unpin note" } else { "Pin note" }
                    on:click=move |_| pinned.update(|p| *p = !*p)>
                    {move || if pinned.get() { view! { <Icon icon=icondata::LuPin/> } } else { view! { <Icon icon=icondata::LuPinOff/> } }}
                </button>
            </div>
            <Show when=move || loaded.get() fallback=|| view! { <Loading rows=4/> }>
                <Show when=move || !preview.get() fallback=move || view! {
                    <article class="md-wrap">
                        <h2 class="md-title">{move || display_title(&title.get())}</h2>
                        <div class="md" on:click=on_md_click
                            inner_html=move || html.get().and_then(Result::ok).unwrap_or_default()></div>
                        <Show when=move || body.with(|b| b.trim().is_empty())>
                            <p class="muted">"Nothing written yet. Tap Edit."</p>
                        </Show>
                    </article>
                }>
                    <input class="note-title-input" placeholder="Title" aria-label="Title" maxlength="200"
                        prop:value=move || title.get() on:input=move |e| title.set(event_target_value(&e))/>
                    <div class="toolbar" role="toolbar" aria-label="Formatting">
                        {TOOLS.iter().map(|(icon, label, how)| {
                            let how = *how;
                            view! {
                                <button type="button" class="icon-btn" aria-label=*label title=*label
                                    on:mousedown=|e| e.prevent_default()
                                    on:click=move |_| if let Some(el) = ta.get() { body.set(apply(&el, how)) }>
                                    <Icon icon=*icon/>
                                </button>
                            }
                        }).collect_view()}
                    </div>
                    <textarea node_ref=ta class="note-body" aria-label="Note text" placeholder="Write in Markdown… Link with [[habit:Name]] or [[Note title]]."
                        prop:value=move || body.get() on:input=move |e| body.set(event_target_value(&e))></textarea>
                    <TextField label="Folder" value=folder placeholder="None"/>
                    {move || facets.get().and_then(Result::ok).filter(|f| !f.folders.is_empty()).map(|f| view! {
                        <div class="chip-row" role="group" aria-label="Existing folders">
                            {f.folders.into_iter().map(|x| {
                                let (n1, n2) = (x.name.clone(), x.name.clone());
                                view! { <Chip label=x.name selected=Signal::derive(move || folder.get() == n1)
                                    on_click=Callback::new(move |_| folder.set(n2.clone()))/> }
                            }).collect_view()}
                        </div>
                    })}
                    <TextField label="Tags" value=tags placeholder="gym, plan" hint="Separate with commas or spaces"/>
                </Show>
            </Show>
            <NoteLinks note_id=note_id rev=links_rev/>
            <div class="row-wrap">
                <Button variant=Variant::Secondary icon=icondata::LuDownload
                    disabled=Signal::derive(move || note_id.get().is_none())
                    on_click=Callback::new(move |_| if let Some(id) = note_id.get_untracked() { export(ctx, Some(vec![id])) })>"Export"</Button>
                <Button variant=Variant::Danger icon=icondata::LuTrash2 on_click=Callback::new(move |_| delete())>"Delete"</Button>
            </div>
        </div>
    }
}

fn snapshot_untracked(
    title: RwSignal<String>,
    body: RwSignal<String>,
    folder: RwSignal<String>,
    tags: RwSignal<String>,
    pinned: RwSignal<bool>,
) -> NoteInput {
    NoteInput {
        title: title.get_untracked(),
        body_md: body.get_untracked(),
        folder: Some(folder.get_untracked()).filter(|f| !f.trim().is_empty()),
        pinned: pinned.get_untracked(),
        tags: split_tags(&tags.get_untracked()),
    }
}

fn kind_icon(k: EntityKind) -> IconData {
    match k {
        EntityKind::Habit => icondata::LuCircleCheck,
        EntityKind::Note => icondata::LuNotebookPen,
        EntityKind::Workout => icondata::LuDumbbell,
        EntityKind::Event => icondata::LuCalendar,
        EntityKind::Transaction => icondata::LuWallet,
        EntityKind::Meal => icondata::LuApple,
    }
}

fn kind_label(k: EntityKind) -> &'static str {
    match k {
        EntityKind::Habit => "Habit",
        EntityKind::Note => "Note",
        EntityKind::Workout => "Workout",
        EntityKind::Event => "Event",
        EntityKind::Transaction => "Spending",
        EntityKind::Meal => "Meal",
    }
}

/// Opens a linked entity's screen. Meals have no screen of their own.
fn open_entity(nav: crate::nav::Nav, kind: EntityKind, id: String) {
    match kind {
        EntityKind::Habit => nav.push(Screen::HabitDetail(id)),
        EntityKind::Note => nav.push(Screen::Note(Some(id), None)),
        EntityKind::Workout => nav.push(Screen::Workout(id)),
        EntityKind::Event => nav.push(Screen::EventEdit(Some(id), None)),
        EntityKind::Transaction => nav.push(Screen::TxEdit(Some(id))),
        EntityKind::Meal => {}
    }
}

/// Everything a note links to (and notes linking to it), with unlink, plus "Link".
#[component]
fn NoteLinks(note_id: RwSignal<Option<String>>, rev: RwSignal<u32>) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let picker = RwSignal::new(false);
    let kind = RwSignal::new(EntityKind::Habit);
    let query = RwSignal::new(String::new());
    let links = LocalResource::new(move || {
        rev.track();
        let id = note_id.get();
        async move {
            match id {
                None => Ok(Vec::new()),
                Some(id) => ipc::call::<_, NoteDetail>("note_detail", &json!({ "id": id }))
                    .await
                    .map(|d| d.links),
            }
        }
    });
    let candidates = LocalResource::new(move || {
        let (open, k, q) = (picker.get(), kind.get(), query.get());
        async move {
            if !open {
                return Ok(Vec::new());
            }
            ipc::call::<_, Vec<LinkedEntity>>("link_candidates", &json!({ "kind": k, "query": q }))
                .await
        }
    });
    let link = move |k: EntityKind, target: String| {
        let Some(id) = note_id.get_untracked() else {
            return;
        };
        ctx.act::<()>(
            "note_link",
            json!({ "note_id": id, "kind": k, "target_id": target }),
            move |_| {
                picker.set(false);
                rev.update(|n| *n += 1);
            },
        );
    };

    view! {
        <section class="section">
            <div class="section-head">
                <h2 class="section-title">"Linked"</h2>
                <Button variant=Variant::Ghost icon=icondata::LuLink
                    disabled=Signal::derive(move || note_id.get().is_none())
                    on_click=Callback::new(move |_| picker.set(true))>"Link"</Button>
            </div>
            {move || match links.get() {
                Some(Ok(v)) if !v.is_empty() => view! {
                    <div class="list">
                        {v.into_iter().map(|l| {
                            let (kind, id, id2) = (l.kind, l.id.clone(), l.id.clone());
                            let label = l.label.clone().unwrap_or_else(|| format!("Deleted {}", kind.as_str()));
                            let alive = l.label.is_some();
                            view! {
                                <div class="link-row">
                                    <button type="button" class="link-main" disabled=!alive on:click=move |_| open_entity(nav, kind, id.clone())>
                                        <Icon icon=kind_icon(kind)/><span>{label}</span>
                                    </button>
                                    <IconButton icon=icondata::LuUnlink label="Unlink" on_click=Callback::new(move |_| {
                                        let Some(nid) = note_id.get_untracked() else { return };
                                        // A backlink (another note → this one) is stored on the other note.
                                        let args = json!({ "note_id": nid, "kind": kind, "target_id": id2.clone() });
                                        let rev_args = json!({ "note_id": id2.clone(), "kind": EntityKind::Note, "target_id": nid });
                                        spawn_local(async move {
                                            let r = match ipc::call::<_, ()>("note_unlink", &args).await {
                                                Err(_) if kind == EntityKind::Note => ipc::call::<_, ()>("note_unlink", &rev_args).await,
                                                r => r,
                                            };
                                            match r {
                                                Ok(()) => rev.update(|n| *n += 1),
                                                Err(e) => ctx.error(e),
                                            }
                                        });
                                    })/>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }.into_any(),
                Some(Ok(_)) => view! { <p class="muted t-sm">{move || if note_id.get().is_some() {
                    "Not linked to anything. Tap Link, or use [[habit:Name]] in the text."
                } else {
                    "Write something first, then link it."
                }}</p> }.into_any(),
                Some(Err(e)) => view! { <p class="muted t-sm">{e}</p> }.into_any(),
                None => ().into_any(),
            }}
        </section>
        <Sheet open=picker title="Link to…">
            <div class="stack">
                <div class="row-wrap">
                    {EntityKind::ALL.into_iter().filter(|k| *k != EntityKind::Note).map(|k| view! {
                        <Chip label=kind_label(k).to_string() selected=Signal::derive(move || kind.get() == k)
                            on_click=Callback::new(move |_| kind.set(k))/>
                    }).collect_view()}
                </div>
                <SearchBox query=query/>
                {move || match candidates.get() {
                    Some(Ok(v)) if !v.is_empty() => view! {
                        <div class="list">
                            {v.into_iter().map(|c| {
                                let (k, id) = (c.kind, c.id.clone());
                                view! { <ListRow title=c.label.clone().unwrap_or_default() icon=kind_icon(k)
                                    on_click=Callback::new(move |_| link(k, id.clone()))/> }
                            }).collect_view()}
                        </div>
                    }.into_any(),
                    Some(Ok(_)) => view! { <p class="muted">"Nothing to link here yet."</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="muted">{e}</p> }.into_any(),
                    None => view! { <Loading rows=3/> }.into_any(),
                }}
            </div>
        </Sheet>
    }
}

// ---------------------------------------------------------------- habit side

/// "Notes" section on an entity's screen (habit, event, workout, transaction): linked notes,
/// new note, link an existing one.
#[component]
pub fn EntityNotes(kind: EntityKind, id: String) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let picker = RwSignal::new(false);
    let query = RwSignal::new(String::new());
    let hid = StoredValue::new(id);
    let notes = LocalResource::new(move || {
        ctx.refresh.track();
        let id = hid.get_value();
        async move {
            ipc::call::<_, Vec<NoteSummary>>("notes_linked_to", &json!({ "kind": kind, "id": id }))
                .await
        }
    });
    let hits = search_resource(query, ctx);
    let recent = LocalResource::new(move || {
        let open = picker.get();
        async move {
            if !open {
                return Ok(Vec::new());
            }
            ipc::call::<_, Vec<NoteSummary>>(
                "notes_list",
                &json!({ "filter": NoteFilter::default() }),
            )
            .await
        }
    });
    let pick = Callback::new(move |note_id: String| {
        ctx.act::<()>(
            "note_link",
            json!({ "note_id": note_id, "kind": kind, "target_id": hid.get_value() }),
            move |_| picker.set(false),
        );
    });

    view! {
        <section class="section">
            <div class="section-head">
                <h2 class="section-title">"Notes"</h2>
                <div class="row-wrap">
                    <Button variant=Variant::Ghost icon=icondata::LuLink on_click=Callback::new(move |_| picker.set(true))>"Link"</Button>
                    <Button variant=Variant::Ghost icon=icondata::LuPlus on_click=Callback::new(move |_| nav.push(Screen::Note(None, Some((kind, hid.get_value())))))>"New"</Button>
                </div>
            </div>
            {move || match notes.get() {
                Some(Ok(v)) if !v.is_empty() => view! {
                    <div class="list">{v.into_iter().map(|n| view! { <NoteRow n=n dated=true/> }).collect_view()}</div>
                }.into_any(),
                Some(Ok(_)) => view! { <p class="muted t-sm">"No linked notes."</p> }.into_any(),
                Some(Err(e)) => view! { <p class="muted t-sm">{e}</p> }.into_any(),
                None => ().into_any(),
            }}
        </section>
        <Sheet open=picker title="Link a note">
            <div class="stack">
                <SearchBox query=query/>
                {move || if query.with(|q| q.trim().is_empty()) {
                    match recent.get() {
                        Some(Ok(v)) if !v.is_empty() => view! {
                            <div class="list">{v.into_iter().take(20).map(|n| {
                                let id = n.id.clone();
                                view! { <ListRow title=display_title(&n.title) subtitle=n.excerpt.clone()
                                    on_click=Callback::new(move |_| pick.run(id.clone()))/> }
                            }).collect_view()}</div>
                        }.into_any(),
                        Some(Ok(_)) => view! { <p class="muted">"No notes yet."</p> }.into_any(),
                        _ => ().into_any(),
                    }
                } else {
                    match hits.get() {
                        Some(Ok(Some(h))) if !h.is_empty() => view! {
                            <div class="list">{h.into_iter().map(|h| view! { <HitRow h=h on_pick=pick/> }).collect_view()}</div>
                        }.into_any(),
                        Some(Ok(Some(_))) => view! { <p class="muted">"No notes match."</p> }.into_any(),
                        _ => ().into_any(),
                    }
                }}
            </div>
        </Sheet>
    }
}
