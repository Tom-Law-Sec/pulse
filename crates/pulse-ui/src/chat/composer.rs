//! Writing to Wren: the message field with its draft, attachments, commands and options, and the
//! files shown in a message. Package P3.
//!
//! The page reads a picked file, redraws pictures smaller (which drops where they were taken) and
//! hands the bytes to Rust, which uploads them. Uploading starts at once; the message refers to
//! the file by its id.

use super::state::{Chat, use_chat};
use super::voice::MicButton;
use crate::components::*;
use crate::habits_ui::{Ctx, Toast, use_ctx};
use crate::ipc;
use crate::wren::WrenState;
use icondata::Icon as IconData;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_icons::Icon;
use pulse_types::{
    ChatFile, ChatHit, ChatModel, Conversation, ConversationNew, ConversationPatch, SendRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

/// The hub's limits.
const MAX_FILE: f64 = 25.0 * 1024.0 * 1024.0;
const MAX_FILES: usize = 10;
const MAX_TEXT: usize = 8000;
/// Longest side of a picture that is sent, in pixels, and its JPEG quality.
const SIDE: f64 = 2048.0;
const QUALITY: f64 = 0.85;
/// The hub drops an unsent upload after seven days.
const KEPT_MS: f64 = 6.0 * 24.0 * 3600.0 * 1000.0;
const DRAFT: &str = "pulse.draft.";
const NO_PICTURE: &str = "Pulse can't open this kind of picture. Save it as a JPEG first.";
const NO_PHOTO: &str =
    "No photo taken. If the camera didn't open, allow Camera for Pulse in Android's settings.";

/// Hints for Wren: the hub passes them on with the message.
const TOOLS: [(&str, &str); 3] = [
    ("web_search", "Search the web"),
    ("image", "Make an image"),
    ("code", "Write and run code"),
];

// ---------- attachments ----------

#[derive(Clone, PartialEq)]
enum Step {
    Preparing,
    Uploading,
    /// On the hub since `at` (ms since 1970).
    Ready {
        file: ChatFile,
        at: f64,
    },
    Failed(String),
}

#[derive(Clone, PartialEq)]
struct Item {
    key: u32,
    conversation: String,
    name: String,
    /// A `data:` URL, for pictures picked in this run of the app.
    thumb: Option<String>,
    step: Step,
}

thread_local! {
    // Outside the component: an upload goes on while another screen is open.
    static ITEMS: ArcRwSignal<Vec<Item>> = ArcRwSignal::new(Vec::new());
    /// What was picked, for trying again.
    static PICKED: RefCell<HashMap<u32, web_sys::File>> = RefCell::default();
    /// Conversations whose stored attachments are in `ITEMS`.
    static LOADED: RefCell<HashSet<String>> = RefCell::default();
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

fn items() -> ArcRwSignal<Vec<Item>> {
    ITEMS.with(Clone::clone)
}

fn next_key() -> u32 {
    NEXT.set(NEXT.get() + 1);
    NEXT.get()
}

fn set_item(key: u32, f: impl FnOnce(&mut Item)) {
    items().update(|l| {
        if let Some(i) = l.iter_mut().find(|i| i.key == key) {
            f(i)
        }
    });
}

fn remove_item(key: u32) {
    items().update(|l| l.retain(|i| i.key != key));
    PICKED.with_borrow_mut(|p| p.remove(&key));
}

/// Adds picked files to a conversation's draft. False if some were over the limit of ten.
#[allow(clippy::explicit_counter_loop)] // `have` starts from the draft's existing count
fn add(conversation: &str, files: web_sys::FileList, photo: bool) -> bool {
    let mut have =
        items().with_untracked(|l| l.iter().filter(|i| i.conversation == conversation).count());
    for f in (0..files.length()).filter_map(|i| files.get(i)) {
        if have == MAX_FILES {
            return false;
        }
        have += 1;
        let key = next_key();
        items().update(|l| {
            l.push(Item {
                key,
                conversation: conversation.into(),
                name: if photo {
                    photo_name(f.last_modified())
                } else {
                    f.name()
                },
                thumb: None,
                step: Step::Preparing,
            })
        });
        PICKED.with_borrow_mut(|p| p.insert(key, f));
        upload(key);
    }
    true
}

/// Prepares and uploads a picked file; also for trying again.
fn upload(key: u32) {
    let Some(file) = PICKED.with_borrow(|p| p.get(&key).cloned()) else {
        return;
    };
    let name = items().with_untracked(|l| l.iter().find(|i| i.key == key).map(|i| i.name.clone()));
    set_item(key, |i| i.step = Step::Preparing);
    spawn_local(async move {
        let done = async {
            let p = prepare(&file, name.unwrap_or_else(|| file.name())).await?;
            let args = json!({ "name": &p.name, "mime": p.mime, "data": p.data });
            set_item(key, |i| {
                i.name = p.name;
                i.thumb = p.thumb;
                i.step = Step::Uploading;
            });
            ipc::call::<_, ChatFile>("chat_file_upload", &args).await
        };
        let step = match done.await {
            Ok(file) => Step::Ready {
                file,
                at: js_sys::Date::now(),
            },
            Err(e) => Step::Failed(e),
        };
        // Removed meanwhile: the hub drops what no message refers to.
        set_item(key, |i| i.step = step);
    });
}

struct Prepared {
    name: String,
    mime: String,
    /// Base64.
    data: String,
    thumb: Option<String>,
}

/// A photo, as opposed to a drawing (SVG), which is a file like any other.
fn is_photo(mime: &str, name: &str) -> bool {
    const ENDS: [&str; 9] = [
        "jpg", "jpeg", "png", "webp", "gif", "heic", "heif", "avif", "bmp",
    ];
    match mime {
        "image/svg+xml" => false,
        m => m.starts_with("image/") || ENDS.contains(&ending(name).as_str()),
    }
}

fn ending(name: &str) -> String {
    name.rsplit_once('.')
        .map_or(String::new(), |(_, e)| e.to_ascii_lowercase())
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// What a camera or gallery picture is called: "Photo 19 Dec 10.42.jpg" (the phone's own names
/// are numbers). `at` is the file's time in ms, read in the phone's time zone.
fn photo_name(at: f64) -> String {
    let d = js_sys::Date::new(&at.into());
    named(d.get_date(), d.get_month(), d.get_hours(), d.get_minutes())
}

fn named(day: u32, month0: u32, hour: u32, minute: u32) -> String {
    let month = MONTHS[(month0 as usize).min(11)];
    format!("Photo {day} {month} {hour:02}.{minute:02}.jpg")
}

/// The redrawn picture is a JPEG, whatever it was.
fn jpeg_name(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    format!("{}.jpg", if stem.is_empty() { "photo" } else { stem })
}

/// The size to draw a picture at: at most [`SIDE`] on its longest side, never bigger than it is.
fn fit(w: f64, h: f64) -> (f64, f64) {
    let k = (SIDE / w.max(h)).min(1.0);
    ((w * k).round().max(1.0), (h * k).round().max(1.0))
}

async fn prepare(file: &web_sys::File, name: String) -> Result<Prepared, String> {
    let mime = file.type_();
    if file.size() == 0.0 {
        return Err("This file is empty.".into());
    }
    if is_photo(&mime, &name) {
        let url = redraw(file).await.ok_or(NO_PICTURE)?;
        return Ok(Prepared {
            name: jpeg_name(&name),
            mime: "image/jpeg".into(),
            data: url.split_once(',').ok_or(NO_PICTURE)?.1.into(),
            thumb: Some(url),
        });
    }
    if file.size() > MAX_FILE {
        return Err("Too large: 25 MB at most.".into());
    }
    let url = data_url(file).await.ok_or("The file couldn't be read.")?;
    Ok(Prepared {
        name,
        mime,
        data: url.split_once(',').map_or("", |(_, d)| d).into(),
        thumb: None,
    })
}

/// A picture as a small JPEG `data:` URL, with nothing but its pixels.
async fn redraw(file: &web_sys::File) -> Option<String> {
    let bitmap = window().create_image_bitmap_with_blob(file).ok()?;
    let bitmap: web_sys::ImageBitmap = JsFuture::from(bitmap).await.ok()?.unchecked_into();
    let (w, h) = fit(bitmap.width().into(), bitmap.height().into());
    let canvas = document().create_element("canvas").ok()?;
    let canvas: web_sys::HtmlCanvasElement = canvas.unchecked_into();
    canvas.set_width(w as u32);
    canvas.set_height(h as u32);
    let ctx: web_sys::CanvasRenderingContext2d = canvas.get_context("2d").ok()??.unchecked_into();
    ctx.set_fill_style_str("white"); // JPEG has no see-through parts
    ctx.fill_rect(0.0, 0.0, w, h);
    ctx.draw_image_with_image_bitmap_and_dw_and_dh(&bitmap, 0.0, 0.0, w, h)
        .ok()?;
    bitmap.close();
    canvas
        .to_data_url_with_type_and_encoder_options("image/jpeg", &QUALITY.into())
        .ok()
        .filter(|u| u.starts_with("data:image/jpeg"))
}

pub(crate) async fn data_url(file: &web_sys::File) -> Option<String> {
    let r = web_sys::FileReader::new().ok()?;
    let done = js_sys::Promise::new(&mut |ok, _| r.set_onloadend(Some(&ok)));
    r.read_as_data_url(file).ok()?;
    JsFuture::from(done).await.ok()?;
    r.result().ok()?.as_string()
}

// ---------- drafts ----------

/// What is being written in one conversation, kept in the WebView's storage.
#[derive(Default, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
struct Draft {
    text: String,
    tools: Vec<String>,
    files: Vec<Kept>,
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Kept {
    name: String,
    /// On the hub since; None for both if it never got there.
    at: Option<f64>,
    file: Option<ChatFile>,
}

impl Kept {
    /// After a restart, an unfinished or expired upload is shown as lost, not left out.
    fn step(self, now: f64) -> Step {
        match (self.file, self.at) {
            (Some(file), Some(at)) if now - at < KEPT_MS => Step::Ready { file, at },
            (Some(_), _) => Step::Failed("Too old to send. Attach it again.".into()),
            _ => Step::Failed("Pulse closed before this was uploaded. Attach it again.".into()),
        }
    }
}

fn storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

fn load(conversation: &str) -> Draft {
    storage()
        .and_then(|s| s.get_item(&format!("{DRAFT}{conversation}")).ok()?)
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default()
}

fn store(conversation: &str, text: String, tools: Vec<String>) {
    let files = items().with_untracked(|l| {
        l.iter()
            .filter(|i| i.conversation == conversation)
            .map(|i| {
                let (file, at) = match &i.step {
                    Step::Ready { file, at } => (Some(file.clone()), Some(*at)),
                    _ => (None, None),
                };
                Kept {
                    name: i.name.clone(),
                    at,
                    file,
                }
            })
            .collect()
    });
    let d = Draft { text, tools, files };
    let key = format!("{DRAFT}{conversation}");
    if let Some(s) = storage() {
        let _ = match d == Draft::default() {
            true => s.remove_item(&key),
            false => s.set_item(&key, &serde_json::to_string(&d).unwrap_or_default()),
        };
    }
}

/// Unpaired: drafts and uploads belong to the hub that is gone.
fn forget_all() {
    if let Some(s) = storage() {
        let keys: Vec<String> = (0..s.length().unwrap_or(0))
            .filter_map(|i| s.key(i).ok().flatten())
            .filter(|k| k.starts_with(DRAFT))
            .collect();
        for k in keys {
            let _ = s.remove_item(&k);
        }
    }
    items().set(Vec::new());
    PICKED.with_borrow_mut(HashMap::clear);
    LOADED.with_borrow_mut(HashSet::clear);
}

// ---------- commands ----------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Command {
    Access,
    New,
    Search,
    Stop,
    Emergency,
}

// Wren's skills join this list once the hub offers them.
const COMMANDS: [(Command, &str, &str); 5] = [
    (Command::Access, "/access", "Wren permissions"),
    (Command::New, "/new", "New chat"),
    (Command::Search, "/search", "Search your chats"),
    (Command::Stop, "/stop", "Stop Wren's reply"),
    (
        Command::Emergency,
        "/emergency-stop",
        "Block all work on your servers",
    ),
];

/// What the list shows while `text` is being typed: nothing once it is more than one word.
fn matching(text: &str) -> Vec<(Command, &'static str, &'static str)> {
    let text = if text.trim_end() == "/access" {
        "/access"
    } else {
        text
    };
    let Some(q) = text
        .strip_prefix('/')
        .filter(|q| !q.contains(char::is_whitespace))
    else {
        return vec![];
    };
    let q = q.to_lowercase();
    COMMANDS
        .into_iter()
        .filter(|(_, name, about)| name[1..].contains(&q) || about.to_lowercase().contains(&q))
        .collect()
}

/// Sent as a message, this is a command; `/new phone?` is just text.
fn exact(text: &str) -> Option<Command> {
    COMMANDS.iter().find(|c| c.1 == text.trim()).map(|c| c.0)
}

// ---------- the composer ----------

/// Wren is working on a reply in the open conversation.
fn working(chat: Chat) -> bool {
    use WrenState::*;
    let busy = matches!(
        chat.state.get(),
        Thinking | Reading | Searching | Remembering | Talking | Asking
    );
    let writing = || {
        chat.log
            .with(|l| l.iter().any(|e| e.role == "wren" && !e.done))
    };
    chat.paired() && (busy || writing())
}

/// Why the message can't go yet.
fn blocked(text: &str, steps: &[Step]) -> Option<&'static str> {
    if text.len() > MAX_TEXT {
        return Some("Too long to send: about 8,000 characters at most.");
    }
    if steps.iter().any(|s| matches!(s, Step::Failed(_))) {
        return Some("One file isn't uploaded. Try it again or remove it, then send.");
    }
    steps
        .iter()
        .any(|s| matches!(s, Step::Preparing | Step::Uploading))
        .then_some("You can send once the upload is done.")
}

fn toast(ctx: Ctx, msg: &str) {
    ctx.toast.set(Some(Toast {
        msg: msg.into(),
        undo: None,
    }));
}

/// Runs when a send is over: the callback that holds it is dropped, called or not.
struct Over(RwSignal<bool>);
impl Drop for Over {
    fn drop(&mut self) {
        self.0.try_set(false);
    }
}

#[component]
pub fn Composer() -> impl IntoView {
    let chat = use_chat();
    let ctx = use_ctx();
    let hub = crate::hub_ui::use_hub();
    let (draft, typing) = (chat.draft, chat.typing);
    let tools = RwSignal::new(Vec::<String>::new());
    let access = RwSignal::new(false);
    let (options, searching) = (RwSignal::new(false), RwSignal::new(false));
    let sending = RwSignal::new(false);
    // The conversation whose draft is in the field; follows `current` a moment later.
    let shown = RwSignal::new(None::<String>);
    let all = items();
    let here = Memo::new(move |_| {
        let c = shown.get();
        all.with(|l| {
            l.iter()
                .filter(|i| Some(&i.conversation) == c.as_ref())
                .cloned()
                .collect::<Vec<_>>()
        })
    });

    Effect::new(move |_| {
        // Not while the status is still unknown, right after the start.
        if hub.0.with(|h| h.as_ref().is_some_and(|h| !h.paired)) {
            forget_all();
            shown.set(None);
        }
    });
    Effect::new(move |_| {
        let c = chat.current.get();
        let before = shown.get_untracked();
        if !chat.paired() || before.as_ref() == Some(&c) {
            return;
        }
        let d = load(&c);
        // On arrival the field may already hold text that another screen put there.
        if before.is_some() || draft.with_untracked(String::is_empty) {
            draft.set(d.text);
        }
        tools.set(d.tools);
        if LOADED.with_borrow_mut(|l| l.insert(c.clone())) {
            let now = js_sys::Date::now();
            items().update(|l| {
                l.extend(d.files.into_iter().map(|k| Item {
                    key: next_key(),
                    conversation: c.clone(),
                    name: k.name.clone(),
                    thumb: None,
                    step: k.step(now),
                }))
            });
        }
        shown.set(Some(c));
    });
    Effect::new(move |_| {
        here.track();
        let (text, t) = (draft.get(), tools.get());
        if let Some(c) = shown.get() {
            store(&c, text, t);
        }
    });
    on_cleanup(move || {
        draft.set(String::new()); // stored above
        typing.set(false);
    });

    let run = move |c: Command| {
        draft.set(String::new());
        match c {
            Command::New => chat.create(ConversationNew::default()),
            Command::Access => access.set(true),
            Command::Search => searching.set(true),
            Command::Stop => stop(chat),
            Command::Emergency => spawn_local(async move {
                match ipc::call::<_, bool>("ops_stop_set", &json!({ "on": true })).await {
                    Ok(_) => toast(ctx, "Emergency stop is on. Turn it off in Settings."),
                    Err(e) => ctx.error(e),
                }
            }),
        }
    };
    let why = move || {
        let steps: Vec<Step> = here.with(|l| l.iter().map(|i| i.step.clone()).collect());
        draft.with(|d| blocked(d.trim(), &steps))
    };
    let nothing = move || draft.with(|d| d.trim().is_empty()) && here.with(Vec::is_empty);
    let stops = Memo::new(move |_| nothing() && working(chat));
    let send = move || {
        let text = draft.get_untracked().trim().to_string();
        let files = here.get_untracked();
        if sending.get_untracked() || untrack(nothing) || untrack(why).is_some() {
            return;
        }
        let Some(c) = shown.get_untracked() else {
            // The demo Wren, or the hub's status isn't known yet.
            chat.send(text, move || {
                draft.set(String::new());
                typing.set(false);
            });
            return;
        };
        if let Some(cmd) = exact(&text).filter(|_| files.is_empty()) {
            return run(cmd);
        }
        sending.set(true);
        let over = Over(sending);
        let keys: Vec<u32> = files.iter().map(|i| i.key).collect();
        let request = SendRequest {
            file_ids: files
                .into_iter()
                .filter_map(|i| match i.step {
                    Step::Ready { file, .. } => Some(file.id),
                    _ => None,
                })
                .collect(),
            tool_hints: tools.get_untracked(),
            ..SendRequest::new(&c, &text)
        };
        chat.send_request(request, move || {
            let _over = over;
            for k in keys {
                remove_item(k);
            }
            // The owner may have typed on, opened another conversation or left the screen.
            if shown.try_get_untracked().flatten().as_ref() == Some(&c) {
                if draft.with_untracked(|d| d.trim() == text) {
                    draft.set(String::new());
                    typing.set(false);
                }
                tools.set(vec![]);
            } else {
                let left = load(&c).text;
                store(
                    &c,
                    if left.trim() == text {
                        String::new()
                    } else {
                        left
                    },
                    vec![],
                );
            }
        });
    };

    let bar = NodeRef::<html::Form>::new();
    follow_height(bar);
    view! {
        <form class="composer" node_ref=bar on:submit=move |ev| { ev.prevent_default(); send(); }>
            {move || Some(draft.with(|d| matching(d))).filter(|l| chat.paired() && !l.is_empty()).map(|l| view! {
                <ul class="commands" aria-label="Commands">
                    {l.into_iter().map(|(c, name, about)| view! {
                        <li><button type="button" class="row" on:click=move |_| run(c)>
                            <span class="mono">{name}</span><span class="muted">{about}</span>
                        </button></li>
                    }).collect_view()}
                </ul>
            })}
            <Show when=move || here.with(|l| !l.is_empty()) || tools.with(|t| !t.is_empty())>
                <ul class="attached" aria-label="Goes with your message">
                    <For each=move || here.get() key=|i| (i.key, i.name.clone(), step_key(&i.step)) children=item_view/>
                    {move || TOOLS.iter().filter(|(id, _)| tools.with(|t| t.iter().any(|x| x == id))).map(|(id, label)| view! {
                        <li class="attachment">
                            <span class="attachment-text">{format!("Ask Wren to: {}", label.to_lowercase())}</span>
                            <RemoveButton label=format!("Don't ask to {}", label.to_lowercase())
                                on_click=Callback::new(move |_| tools.update(|t| t.retain(|x| x != id)))/>
                        </li>
                    }).collect_view()}
                </ul>
            </Show>
            {move || why().map(|w| view! { <p class="composer-note" role="status">{w}</p> })}
            <div class="composer-row">
                <Show when=move || chat.paired()>
                    <IconButton icon=icondata::LuPlus label="Access, attachments, tools and model" on_click=Callback::new(move |_| options.set(true))/>
                </Show>
                <textarea rows="1" placeholder="Message" aria-label="Message Wren"
                    prop:value=move || draft.get()
                    on:input=move |ev| { let v = event_target_value(&ev); typing.set(!v.is_empty()); draft.set(v); }
                    on:keydown=move |ev| if ev.key() == "Enter" && (ev.ctrl_key() || ev.meta_key()) { ev.prevent_default(); send(); }
                    on:blur=move |_| typing.set(false)></textarea>
                <MicButton/>
                {move || match stops.get() {
                    true => view! {
                        <button type="button" class="icon-btn composer-send" aria-label="Stop Wren's reply" title="Stop Wren's reply" on:click=move |_| stop(chat)>
                            <Icon icon=icondata::LuSquare/>
                        </button>
                    }.into_any(),
                    false => view! {
                        <button type="submit" class="icon-btn composer-send" class:spin=move || sending.get() aria-label="Send" title="Send"
                            aria-busy=move || sending.get().then_some("true")
                            disabled=move || sending.get() || nothing() || why().is_some()>
                            {move || view! { <Icon icon=if sending.get() { icondata::LuLoaderCircle } else { icondata::LuArrowUp }/> }}
                        </button>
                    }.into_any(),
                }}
            </div>
        </form>
        <Options open=options shown=shown tools=tools access=access/>
        <AccessPicker open=access/>
        <Search open=searching/>
    }
}

/// Stops the reply. A run that had said nothing yet may end without a last entry, so the mood is
/// put back here; if Wren goes on after all, the next words change it again.
fn stop(chat: Chat) {
    chat.stop();
    chat.state.set(WrenState::Idle);
}

/// Keeps `--composer-h` at the composer's height, so nothing ends up behind it, and the newest
/// message in view while the composer grows.
fn follow_height(bar: NodeRef<html::Form>) {
    let root = || {
        document()
            .document_element()
            .map(|e| e.unchecked_into::<web_sys::HtmlElement>())
    };
    let watch = StoredValue::new_local(None::<(web_sys::ResizeObserver, Closure<dyn FnMut()>)>);
    Effect::new(move |_| {
        let Some(el) = bar.get() else { return };
        let measured: web_sys::HtmlElement = el.clone().unchecked_into();
        let cb = Closure::<dyn FnMut()>::new(move || {
            let Some(root) = root() else { return };
            let below = root.scroll_height() - root.client_height() - root.scroll_top();
            let h = format!("{}px", measured.offset_height());
            let _ = root.style().set_property("--composer-h", &h);
            if below < 80 {
                root.set_scroll_top(root.scroll_height());
            }
        });
        if let Ok(o) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
            o.observe(&el);
            watch.set_value(Some((o, cb)));
        }
    });
    on_cleanup(move || {
        watch.try_update_value(|w| {
            if let Some((o, _)) = w {
                o.disconnect();
            }
        });
        if let Some(r) = root() {
            let _ = r.style().remove_property("--composer-h");
        }
    });
}

/// Changes when the chip has to be drawn anew.
fn step_key(s: &Step) -> u8 {
    match s {
        Step::Preparing => 0,
        Step::Uploading => 1,
        Step::Ready { .. } => 2,
        Step::Failed(_) => 3,
    }
}

#[component]
fn RemoveButton(label: String, on_click: Callback<()>) -> impl IntoView {
    view! {
        <button type="button" class="icon-btn" aria-label=label.clone() title=label on:click=move |_| on_click.run(())>
            <Icon icon=icondata::LuX/>
        </button>
    }
}

/// One attachment above the message field.
fn item_view(i: Item) -> impl IntoView {
    let key = i.key;
    let busy = matches!(i.step, Step::Preparing | Step::Uploading);
    let failed = matches!(i.step, Step::Failed(_));
    let again = failed && PICKED.with_borrow(|p| p.contains_key(&key));
    let status = match &i.step {
        Step::Preparing => "Preparing…".to_string(),
        Step::Uploading => "Uploading…".into(),
        Step::Ready { file, .. } => size(file.bytes),
        Step::Failed(e) => e.clone(),
    };
    view! {
        <li class="attachment" class:failed=failed>
            {match (busy, i.thumb) {
                (true, _) => view! { <span class="spin"><Icon icon=icondata::LuLoaderCircle/></span> }.into_any(),
                (_, Some(src)) => view! { <img src=src alt="" width="36" height="36"/> }.into_any(),
                _ => view! { <Icon icon=if failed { icondata::LuTriangleAlert } else { icondata::LuFile }/> }.into_any(),
            }}
            <span class="attachment-text">
                <span class="attachment-name">{i.name.clone()}</span>
                <span class="attachment-status" role=failed.then_some("alert")>{status}</span>
            </span>
            {again.then(|| view! {
                <IconButton icon=icondata::LuRefreshCw label="Try again" on_click=Callback::new(move |_| upload(key))/>
            })}
            <RemoveButton label=format!("Remove {}", i.name) on_click=Callback::new(move |_| remove_item(key))/>
        </li>
    }
}

const ACCESS: [(&str, &str, &str); 4] = [
    ("ask", "Ask", "Confirm each server plan and tracker change."),
    ("review", "Review", "Preview changes. No server plans run."),
    (
        "automatic",
        "Automatic",
        "Run routine checks and reviewed repairs. Ask about other changes.",
    ),
    (
        "full",
        "Full access",
        "Allow supported actions, bulk tracker deletes and untimed file reads. Secrets and unrestricted root stay blocked.",
    ),
];

async fn access_status() -> Result<(usize, String), String> {
    let v = ipc::call0::<serde_json::Value>("wren_access").await?;
    let i = ACCESS
        .iter()
        .position(|m| v["mode"] == m.0)
        .ok_or("Unknown access mode")?;
    let note = if v["emergency_stop"] == true {
        " · Emergency stop on"
    } else if v["server_automation_enabled"] == false {
        " · Server automation disabled"
    } else {
        ""
    };
    Ok((i, format!("Current · {}{note}", ACCESS[i].1)))
}

#[component]
fn AccessPicker(open: RwSignal<bool>) -> impl IntoView {
    let chat = use_chat();
    let ctx = use_ctx();
    let current = RwSignal::new(None::<usize>);
    let choice = RwSignal::new(None::<usize>);
    let busy = RwSignal::new(false);
    let note = RwSignal::new(String::new());
    let generation = RwSignal::new(0_u64);
    Effect::new(move |_| {
        generation.update(|g| *g += 1);
        let id = generation.get_untracked();
        if !open.get() {
            return;
        }
        current.set(None);
        choice.set(None);
        note.set("Checking access…".into());
        spawn_local(async move {
            let result = access_status().await;
            if generation.try_get_untracked() != Some(id) {
                return;
            }
            match result {
                Ok((i, label)) => {
                    current.set(Some(i));
                    choice.set(Some(i));
                    note.set(label);
                }
                Err(_) => {
                    note.set("Access unavailable. Check your connection and hub version.".into())
                }
            }
        });
    });
    let apply = move |_| {
        let Some(i) = choice.get_untracked() else {
            return;
        };
        if busy.get_untracked()
            || current.get_untracked().is_none()
            || current.get_untracked() == Some(i)
        {
            return;
        }
        busy.set(true);
        let request = SendRequest::new(
            &chat.current.get_untracked(),
            &format!("/access {}", ACCESS[i].0),
        );
        spawn_local(async move {
            let sent = ipc::call::<_, i64>("wren_send", &json!({"request":request})).await;
            let result = access_status().await;
            if busy.try_set(false).is_some() {
                return;
            }
            if let Ok((actual, label)) = result {
                current.set(Some(actual));
                choice.set(Some(actual));
                note.set(label);
                if sent.is_ok() && actual == i {
                    open.set(false);
                    toast(ctx, ACCESS[i].1);
                    return;
                }
            } else {
                current.set(None);
                note.set("Reopen Access to check the current mode.".into());
            }
            ctx.error(
                sent.err()
                    .unwrap_or_else(|| "Change unconfirmed. Check Access before retrying.".into()),
            );
        });
    };
    view! {
        <Sheet open=open title="Wren access">
            <div class="stack">
                <strong role="status">{move || note.get()}</strong>
                <p class="muted t-sm">"Applies to all Wren chats until you change it."</p>
                {ACCESS.into_iter().enumerate().map(|(i,(_,label,hint))| view! {
                    <button class="access-option" type="button" aria-pressed=move || (choice.get()==Some(i)).to_string()
                        disabled=move || busy.get() || current.get().is_none() on:click=move |_| choice.set(Some(i))>
                        <strong>{label}</strong><span>{hint}</span>
                    </button>
                }).collect_view()}
                <button class="access-option" type="button" disabled=move || busy.get() || current.get().is_none() || choice.get()==current.get()
                    on:click=apply>{move || if busy.get() {"Checking…".to_string()} else {choice.get().map_or_else(|| "Apply".into(),|i|format!("Apply {}",ACCESS[i].1))}}</button>
            </div>
        </Sheet>
    }
}

// ---------- options ----------

#[component]
fn Options(
    access: RwSignal<bool>,
    open: RwSignal<bool>,
    shown: RwSignal<Option<String>>,
    tools: RwSignal<Vec<String>>,
) -> impl IntoView {
    let ctx = use_ctx();
    let [camera, photos, files] = [(); 3].map(|_| NodeRef::<html::Input>::new());
    let picked = move |from: NodeRef<html::Input>, photo: bool| {
        let (Some(el), Some(c)) = (from.get_untracked(), shown.get_untracked()) else {
            return;
        };
        if let Some(l) = el.files()
            && !add(&c, l, photo)
        {
            ctx.error(format!("A message takes {MAX_FILES} files at most."));
        }
        el.set_value(""); // so the same file can be picked again
    };
    let pick = move |from: NodeRef<html::Input>| {
        open.set(false);
        if let Some(el) = from.get_untracked() {
            el.click();
        }
    };
    let source = move |icon: IconData, label: &'static str, from| {
        view! {
            <button type="button" class="source" on:click=move |_| pick(from)><Icon icon=icon/><span>{label}</span></button>
        }
    };
    view! {
        // Outside the sheet: they have to be there when the picker comes back.
        <input node_ref=camera type="file" accept="image/*" capture="environment" hidden on:change=move |_| picked(camera, true)
            on:cancel=move |_: web_sys::Event| ctx.error(NO_PHOTO.into())/>
        <input node_ref=photos type="file" accept="image/*" multiple hidden on:change=move |_| picked(photos, true)/>
        <input node_ref=files type="file" multiple hidden on:change=move |_| picked(files, false)/>
        <Sheet open=open title="Add to your message">
            <div class="stack">
                <button type="button" class="access-option" on:click=move |_| { open.set(false); access.set(true); }>
                    <strong>"Access"</strong><span>"Permissions for all Wren chats ›"</span>
                </button>
                <div class="sources">
                    {source(icondata::LuCamera, "Camera", camera)}
                    {source(icondata::LuImage, "Photos", photos)}
                    {source(icondata::LuFile, "Files", files)}
                </div>
                <p class="muted t-sm">"Photos are sent smaller and without their location. Files up to 25 MB."</p>
                <h3 class="t-md">"Ask Wren to"</h3>
                <div class="chips options">
                    {TOOLS.iter().map(|(id, label)| view! {
                        <Chip label=label.to_string() selected=Signal::derive(move || tools.with(|t| t.iter().any(|x| x == id)))
                            on_click=Callback::new(move |_| tools.update(|t| match t.iter().position(|x| x == id) {
                                Some(i) => { t.remove(i); }
                                None => t.push(id.to_string()),
                            }))/>
                    }).collect_view()}
                </div>
                <p class="muted t-sm">"A hint with your next message. Wren decides which tools it uses."</p>
                <Models/>
            </div>
        </Sheet>
    }
}

/// Whether a conversation uses this model.
fn uses(c: &Conversation, m: &ChatModel) -> bool {
    c.model.as_ref() == Some(&m.id) && c.provider.as_ref().is_none_or(|p| *p == m.provider)
}

/// The open conversation's model, and its effort if the model takes one.
#[component]
fn Models() -> impl IntoView {
    let chat = use_chat();
    let list = RwSignal::new(None::<Result<Vec<ChatModel>, String>>);
    let fetch = move || {
        list.set(None);
        spawn_local(async move {
            let r = ipc::call0("wren_models").await;
            list.try_set(Some(r)); // the sheet may be closed
        });
    };
    fetch();
    let now = Memo::new(move |_| {
        let id = chat.current.get();
        chat.conversations
            .with(|l| l.iter().find(|c| c.id == id).cloned())
    });
    let patch = move |p: ConversationPatch| chat.patch(chat.current.get_untracked(), p);
    let choose = move |model: String, provider: String| {
        patch(ConversationPatch {
            model: Some(model),
            provider: Some(provider),
            effort: Some(String::new()), // the old one may not exist here
            ..Default::default()
        });
    };
    let effort = move |e: String| {
        patch(ConversationPatch {
            effort: Some(e),
            ..Default::default()
        });
    };
    let choice = move |label: String, on: Signal<bool>, pick: Callback<()>| {
        view! {
            <button type="button" class="row" role="radio" aria-checked=move || on.get().to_string() on:click=move |_| pick.run(())>
                <span class="row-text">{label}</span>
                {move || on.get().then(|| view! { <Icon icon=icondata::LuCheck/> })}
            </button>
        }
    };
    view! {
        <h3 class="t-md">"Model for this chat"</h3>
        {move || match list.get() {
            None => view! { <Loading rows=2/> }.into_any(),
            Some(Err(e)) => view! {
                <div class="row-wrap">
                    <p class="muted t-sm">{e}</p>
                    <Button variant=Variant::Secondary small=true on_click=Callback::new(move |_| fetch())>"Try again"</Button>
                </div>
            }.into_any(),
            Some(Ok(l)) => {
                let usual = l.iter().find(|m| m.default).map_or("The usual one".into(), |m| format!("The usual one ({})", m.name));
                let models = l.clone();
                view! {
                    <div class="list" role="radiogroup" aria-label="Model for this chat">
                        {choice(usual, Signal::derive(move || now.with(|c| c.as_ref().is_none_or(|c| c.model.is_none()))),
                            Callback::new(move |_| choose(String::new(), String::new())))}
                        // Wren's default is the first row already.
                        {l.into_iter().filter(|m| !m.default).map(|m| {
                            let (a, b) = (m.clone(), m.clone());
                            choice(m.name, Signal::derive(move || now.with(|c| c.as_ref().is_some_and(|c| uses(c, &a)))),
                                Callback::new(move |_| choose(b.id.clone(), b.provider.clone())))
                        }).collect_view()}
                    </div>
                    {move || now.get().and_then(|c| {
                        let efforts = models.iter().find(|m| uses(&c, m)).map(|m| m.efforts.clone()).filter(|e| !e.is_empty())?;
                        let set = c.effort.clone();
                        Some(view! {
                            <h3 class="t-md">"Effort"</h3>
                            <div class="chips options">
                                <Chip label="Usual".to_string() selected=Signal::from(set.is_none()) on_click=Callback::new(move |_| effort(String::new()))/>
                                {efforts.into_iter().map(|e| {
                                    let (pick, on) = (e.clone(), set.as_ref() == Some(&e));
                                    view! { <Chip label=e selected=Signal::from(on) on_click=Callback::new(move |_| effort(pick.clone()))/> }
                                }).collect_view()}
                            </div>
                        })
                    })}
                }.into_any()
            }
        }}
    }
}

// ---------- search ----------

#[component]
fn Search(open: RwSignal<bool>) -> impl IntoView {
    let chat = use_chat();
    let text = RwSignal::new(String::new());
    let hits = RwSignal::new(None::<Result<Vec<ChatHit>, String>>);
    let busy = RwSignal::new(false);
    let find = move || {
        let q = text.get_untracked().trim().to_string();
        if q.is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let r = ipc::call("wren_search", &json!({ "text": q })).await;
            hits.try_set(Some(r));
            busy.try_set(false);
        });
    };
    let hit = move |h: ChatHit| {
        let title = match h.title.is_empty() {
            true => "Untitled chat".to_string(),
            false => h.title,
        };
        let id = h.conversation_id;
        view! {
            <ListRow title=title subtitle=h.snippet chevron=true on_click=Callback::new(move |_| {
                open.set(false);
                chat.open(&id);
            })/>
        }
    };
    view! {
        <Sheet open=open title="Search your chats">
            <form class="stack" on:submit=move |ev| { ev.prevent_default(); find(); }>
                <TextField label="Words to find" value=text/>
                <Button busy=busy.into() on_click=Callback::new(move |_| find())>"Search"</Button>
                {move || hits.get().map(|r| match r {
                    Err(e) => view! { <p class="error-text t-sm" role="alert">{e}</p> }.into_any(),
                    Ok(l) if l.is_empty() => view! { <p class="muted t-sm" role="status">"Nothing found."</p> }.into_any(),
                    Ok(l) => view! { <div class="list">{l.into_iter().map(hit).collect_view()}</div> }.into_any(),
                })}
            </form>
        </Sheet>
    }
}

// ---------- files in a message ----------

fn size(bytes: i64) -> String {
    match bytes {
        b if b < 1000 => format!("{b} B"),
        b if b < 1_000_000 => format!("{} kB", b / 1000),
        b => format!("{:.1} MB", b as f64 / 1e6),
    }
}

/// What to say before a file of Wren's that could run is saved. The hub makes the ending tell the
/// truth (`SCRIPTS` and `PAGES` in its files.rs).
fn caution(f: &ChatFile) -> Option<&'static str> {
    if f.direction != "out" {
        return None;
    }
    match ending(&f.name).as_str() {
        "html" | "htm" | "xhtml" | "svg" => {
            Some("This is a web page made by Wren. Open it only if you asked for it.")
        }
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "py" | "sh" | "bash" | "zsh" | "fish"
        | "rb" | "pl" | "php" | "lua" | "luau" => {
            Some("This is a script made by Wren. Run it only if you asked for it.")
        }
        _ => None,
    }
}

/// Pictures and files of one message. Only these four types are ever shown; everything else,
/// web pages and scripts above all, can only be saved.
#[component]
pub fn Attachments(files: Vec<ChatFile>) -> impl IntoView {
    const SHOWN: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
    (!files.is_empty()).then(|| {
        view! {
            <ul class="files">
                {files.into_iter().map(|f| match SHOWN.contains(&f.mime.as_str()) {
                    true => view! { <li><Picture file=f/></li> }.into_any(),
                    false => view! { <li><FileRow file=f/></li> }.into_any(),
                }).collect_view()}
            </ul>
        }
    })
}

/// The file is fetched only now.
#[component]
fn SaveButton(file: ChatFile) -> impl IntoView {
    let ctx = use_ctx();
    let busy = RwSignal::new(false);
    let save = move |_| {
        let args = json!({ "id": file.id, "name": file.name });
        busy.set(true);
        spawn_local(async move {
            match ipc::call::<_, bool>("chat_file_save", &args).await {
                Ok(true) => toast(ctx, "Saved."),
                Ok(false) => {} // cancelled
                Err(e) => ctx.error(e),
            }
            busy.try_set(false);
        });
    };
    view! { <Button variant=Variant::Secondary busy=busy.into() on_click=Callback::new(save)>"Save"</Button> }
}

#[component]
fn FileRow(file: ChatFile) -> impl IntoView {
    // Never open an attachment automatically or treat a file name as a path.
    let programme = (ending(&file.name) == "json" && (1..=2_097_152).contains(&file.bytes)).then(|| {
        let nav = crate::nav::use_nav();
        let source = (file.id.clone(), file.name.clone());
        view! {
            <Button icon=icondata::LuDumbbell variant=Variant::Secondary small=true
                on_click=Callback::new(move |_| nav.push(crate::nav::Screen::ProgrammeImport(Some(source.clone()))))>
                "Preview in Workouts"
            </Button>
        }
    });
    view! {
        {caution(&file).map(|c| view! { <p class="file-caution">{c}</p> })}
        <div class="file">
            <Icon icon=icondata::LuFile/>
            <span class="attachment-text">
                <span class="file-name">{file.name.clone()}</span>
                <span class="attachment-status">{size(file.bytes)}</span>
            </span>
            <SaveButton file=file/>
        </div>
        {programme}
    }
}

type SeenFn = Closure<dyn FnMut(js_sys::Array)>;

/// A picture, fetched when it is about to be seen. Tap for the whole one and to save it.
#[component]
fn Picture(file: ChatFile) -> impl IntoView {
    let src = RwSignal::new(None::<Result<String, String>>);
    let open = RwSignal::new(false);
    let file = StoredValue::new(file);
    let name = move || file.with_value(|f| f.name.clone());
    let fetch = move || {
        src.set(None);
        let args = json!({ "id": file.with_value(|f| f.id.clone()) });
        spawn_local(async move {
            let r = ipc::call("chat_file_url", &args).await;
            src.try_set(Some(r));
        });
    };
    let frame = NodeRef::<html::Div>::new();
    let seen = StoredValue::new_local(None::<(web_sys::IntersectionObserver, SeenFn)>);
    let unwatch = move || {
        seen.try_update_value(|s| {
            if let Some((o, _)) = s {
                o.disconnect();
            }
        });
    };
    Effect::new(move |_| {
        let Some(el) = frame.get() else { return };
        let cb = SeenFn::new(move |entries: js_sys::Array| {
            let visible = entries.iter().any(|e| {
                e.unchecked_into::<web_sys::IntersectionObserverEntry>()
                    .is_intersecting()
            });
            if visible {
                unwatch();
                fetch();
            }
        });
        if let Ok(o) = web_sys::IntersectionObserver::new(cb.as_ref().unchecked_ref()) {
            o.observe(&el);
            seen.set_value(Some((o, cb)));
        }
    });
    on_cleanup(unwatch);
    view! {
        <div class="picture" node_ref=frame>
            {move || match src.get() {
                None => view! { <span class="picture-wait" role="status" aria-label="Loading the picture"></span> }.into_any(),
                Some(Err(e)) => view! {
                    <p class="muted t-sm">{format!("{}: {e}", name())}</p>
                    <Button variant=Variant::Secondary small=true on_click=Callback::new(move |_| fetch())>"Try again"</Button>
                }.into_any(),
                Some(Ok(url)) => view! {
                    <button type="button" class="picture-open" aria-label=format!("Open {}", name()) on:click=move |_| open.set(true)>
                        <img src=url alt=name()/>
                    </button>
                }.into_any(),
            }}
        </div>
        <Sheet open=open title=Signal::derive(name)>
            <div class="stack">
                {move || src.get().and_then(Result::ok).map(|url| view! { <img class="picture-full" src=url alt=name()/> })}
                <SaveButton file=file.get_value()/>
            </div>
        </Sheet>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_named_by_its_time() {
        assert_eq!(named(19, 11, 10, 42), "Photo 19 Dec 10.42.jpg");
        assert_eq!(named(3, 0, 9, 5), "Photo 3 Jan 09.05.jpg");
        assert_eq!(
            jpeg_name("Photo 19 Dec 10.42.jpg"),
            "Photo 19 Dec 10.42.jpg"
        );
    }

    fn file(name: &str, direction: &str) -> ChatFile {
        ChatFile {
            id: "f".into(),
            name: name.into(),
            mime: "text/plain".into(),
            bytes: 1,
            direction: direction.into(),
        }
    }

    #[test]
    fn commands_filter_and_text_stays_text() {
        let names = |t: &str| matching(t).iter().map(|c| c.1).collect::<Vec<_>>();
        assert_eq!(names("/").len(), 5);
        assert_eq!(names("/access "), ["/access"]);
        assert_eq!(exact("/access"), Some(Command::Access));
        assert!(names("/access full").is_empty());
        assert_eq!(names("/ST"), ["/stop", "/emergency-stop"]);
        assert_eq!(names("/sea"), ["/search"]);
        for text in [
            "",
            "new",
            "/etc/fstab looks odd",
            "/search x",
            " /new",
            "/zzz",
        ] {
            assert!(names(text).is_empty(), "{text}");
        }
        assert_eq!(exact("/new "), Some(Command::New));
        assert_eq!(exact("/new phone?"), None);
        assert_eq!(exact("/etc/hosts"), None);
    }

    #[test]
    fn pictures_are_told_from_files() {
        assert!(is_photo("image/heic", "x"));
        assert!(is_photo("", "IMG_1.JPG"));
        assert!(!is_photo("image/svg+xml", "logo.svg"));
        assert!(!is_photo("application/pdf", "scan.pdf"));
        assert!(!is_photo("", "jpg"));
        assert_eq!(jpeg_name("my.cat.HEIC"), "my.cat.jpg");
        assert_eq!(jpeg_name(".png"), "photo.jpg");
        assert_eq!(fit(4000.0, 3000.0), (2048.0, 1536.0));
        assert_eq!(fit(100.0, 50.0), (100.0, 50.0));
        assert_eq!(fit(100_000.0, 1.0), (2048.0, 1.0));
    }

    #[test]
    fn sending_waits_for_every_file() {
        let ready = Step::Ready {
            file: file("a.txt", "in"),
            at: 0.0,
        };
        assert_eq!(blocked("hi", std::slice::from_ref(&ready)), None);
        assert!(blocked("hi", &[ready, Step::Uploading]).is_some());
        assert!(
            blocked("hi", &[Step::Uploading, Step::Failed("x".into())])
                .unwrap()
                .contains("isn't uploaded")
        );
        assert!(blocked(&"é".repeat(4001), &[]).is_some());
    }

    #[test]
    fn a_restart_keeps_uploads_and_names_the_lost_ones() {
        let step = |at, kept: bool, now_days: f64| {
            let k = Kept {
                name: "a.txt".into(),
                at,
                file: kept.then(|| file("a.txt", "in")),
            };
            k.step(now_days * 24.0 * 3600.0 * 1000.0)
        };
        assert!(matches!(step(Some(0.0), true, 5.0), Step::Ready { .. }));
        assert!(matches!(step(Some(0.0), true, 6.5), Step::Failed(e) if e.contains("Too old")));
        assert!(matches!(step(None, false, 0.0), Step::Failed(e) if e.contains("closed")));
        // Drafts from a later version still open.
        let d: Draft = serde_json::from_str(r#"{"text":"hi","new":1}"#).unwrap();
        assert_eq!((d.text.as_str(), d.files.len()), ("hi", 0));
    }

    #[test]
    fn wrens_pages_and_scripts_come_with_a_caution() {
        let c = |name: &str, d: &str| caution(&file(name, d));
        assert!(c("a.HTML", "out").unwrap().contains("web page"));
        assert!(c("logo.svg", "out").unwrap().contains("web page"));
        assert!(c("fix.sh", "out").unwrap().contains("script"));
        assert_eq!(c("a.pdf", "out"), None);
        assert_eq!(c("mine.js", "in"), None);
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(
            [size(12), size(48_200), size(2_340_000)],
            ["12 B", "48 kB", "2.3 MB"]
        );
    }
}
