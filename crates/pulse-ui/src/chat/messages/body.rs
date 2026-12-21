//! One message's text: Markdown rendered and sanitised in Rust (`chat_markdown`), links that ask
//! before they leave Pulse, and copying.

use super::super::cards::host_of;
use crate::components::*;
use crate::habits_ui::{Ctx, Toast, use_ctx};
use crate::ipc;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;
use wasm_bindgen::prelude::*;

/// Pause between two renderings of a reply that is being written.
const THROTTLE: Duration = Duration::from_millis(120);
/// Finished messages kept rendered, so that coming back to the chat shows them at once.
const CACHED: usize = 200;

thread_local! {
    static RENDERED: RefCell<HashMap<String, Vec<String>>> = RefCell::default();
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["navigator", "clipboard"], js_name = writeText, catch)]
    async fn write_text(text: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_namespace = document, js_name = execCommand, catch)]
    fn exec_command(command: &str) -> Result<bool, JsValue>;
}

/// Copies text. Android's WebView may refuse the clipboard API, hence the old way as well.
async fn copy_text(text: &str) -> bool {
    if write_text(text).await.is_ok() {
        return true;
    }
    let old_way = || {
        let el = document().create_element("textarea").ok()?;
        let area: web_sys::HtmlTextAreaElement = el.dyn_into().ok()?;
        area.set_class_name("offscreen");
        area.set_value(text);
        let body = document().body()?;
        body.append_child(&area).ok()?;
        area.select();
        let ok = exec_command("copy").ok();
        let _ = body.remove_child(&area);
        ok
    };
    old_way().unwrap_or(false)
}

pub fn copy(ctx: Ctx, text: String) {
    spawn_local(async move {
        let msg = match copy_text(&text).await {
            true => "Copied",
            false => "Couldn't copy. Select the text and copy it from there.",
        };
        ctx.toast.set(Some(Toast {
            msg: msg.into(),
            undo: None,
        }));
    });
}

/// What one message's renderings share.
#[derive(Clone, Copy)]
struct Drawing {
    text: Signal<String>,
    done: Signal<bool>,
    blocks: RwSignal<Option<Vec<String>>>,
    /// One rendering at a time; what arrives meanwhile is picked up by the next.
    busy: StoredValue<bool>,
    dirty: StoredValue<bool>,
    drawn: Callback<()>,
}

impl Drawing {
    fn render(self) {
        let (Some(text), Some(done)) =
            (self.text.try_get_untracked(), self.done.try_get_untracked())
        else {
            return; // the message is gone
        };
        self.dirty.try_set_value(false);
        spawn_local(async move {
            let args = json!({ "text": text, "live": !done });
            if let Ok(b) = ipc::call::<_, Vec<String>>("chat_markdown", &args).await {
                if done {
                    RENDERED.with_borrow_mut(|c| {
                        if c.len() >= CACHED {
                            c.clear();
                        }
                        c.insert(text, b.clone());
                    });
                }
                if self.blocks.try_set(Some(b)).is_none() {
                    self.drawn.try_run(());
                }
            }
            set_timeout(
                move || match self.dirty.try_get_value() {
                    Some(true) => self.render(),
                    _ => {
                        self.busy.try_set_value(false);
                    }
                },
                THROTTLE,
            );
        });
    }
}

/// Markdown, redrawn block by block as it grows. `drawn` runs after each change on screen.
/// Until the first rendering, and if it fails, the text shows as it is.
#[component]
pub fn Markdown(
    #[prop(into)] text: Signal<String>,
    #[prop(into)] done: Signal<bool>,
    drawn: Callback<()>,
) -> impl IntoView {
    let blocks =
        RwSignal::new(text.with_untracked(|t| RENDERED.with_borrow(|c| c.get(t).cloned())));
    let drawing = Drawing {
        text,
        done,
        blocks,
        busy: StoredValue::new(false),
        dirty: StoredValue::new(false),
        drawn,
    };
    Effect::new(move |before: Option<()>| {
        text.track();
        done.track();
        if before.is_none() && blocks.with_untracked(Option::is_some) {
            return; // from the cache
        }
        if drawing.busy.get_value() {
            drawing.dirty.set_value(true);
        } else {
            drawing.busy.set_value(true);
            drawing.render();
        }
    });
    let count = Memo::new(move |_| blocks.with(|b| b.as_ref().map_or(0, Vec::len)));
    let raw = Memo::new(move |_| blocks.with(Option::is_none));
    view! {
        <div class="prose">
            // While it streams, the first rendering is a moment away.
            <Show when=move || raw.get() && done.get()><p class="plain-text">{text}</p></Show>
            <For each=move || 0..count.get() key=|i| *i children=move |i| {
                let html = Memo::new(move |_| {
                    blocks.with(|b| b.as_ref().and_then(|b| b.get(i)).cloned().unwrap_or_default())
                });
                view! { <div class="md" inner_html=move || html.get()></div> }
            }/>
        </div>
    }
}

/// Handles a tap inside a message. True if it was on something that does its own thing.
pub fn tapped(ctx: Ctx, ev: &web_sys::MouseEvent, link: RwSignal<Option<String>>) -> bool {
    let closest = |sel: &str| {
        ev.target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|e| e.closest(sel).ok().flatten())
    };
    if let Some(a) = closest("a") {
        ev.prevent_default(); // the WebView itself never navigates
        link.set(a.get_attribute("href"));
        return true;
    }
    if let Some(b) = closest(".code-copy") {
        let code = b
            .closest(".code")
            .ok()
            .flatten()
            .and_then(|c| c.query_selector("pre").ok().flatten())
            .and_then(|p| p.text_content())
            .unwrap_or_default();
        copy(ctx, code);
        return true;
    }
    closest("button, summary, details, input, textarea, label, .files, .scrim, .sheet").is_some()
}

/// Asks before a link leaves Pulse, with the host it really leads to.
#[component]
pub fn LinkSheet(link: RwSignal<Option<String>>) -> impl IntoView {
    let ctx = use_ctx();
    let open = RwSignal::new(false);
    Effect::new(move |_| {
        if link.with(Option::is_some) {
            open.set(true);
        }
    });
    Effect::new(move |_| {
        if !open.get() {
            link.set(None);
        }
    });
    let go = move |_| {
        let url = link.get_untracked();
        open.set(false);
        spawn_local(async move {
            if let Err(e) = ipc::call::<_, ()>("chat_link_open", &json!({ "url": url })).await {
                ctx.error(e);
            }
        });
    };
    view! {
        <Sheet open=open title="Open this link?">
            {move || link.get().map(|url| {
                let host = host_of(&url);
                let known = host.is_some();
                let address = url.clone();
                view! {
                    <div class="chat-sheet">
                        <p class="muted t-sm">"It opens in your browser, outside Pulse. It leads to:"</p>
                        <p class="link-host">{host.unwrap_or_else(|| "an address Pulse can't read".into())}</p>
                        <p class="link-url">{url}</p>
                        <div class="row-wrap">
                            {known.then(|| view! { <Button on_click=Callback::new(go)>"Open"</Button> })}
                            <Button variant=Variant::Secondary
                                on_click=Callback::new(move |_| { copy(ctx, address.clone()); open.set(false); })>"Copy address"</Button>
                        </div>
                    </div>
                }
            })}
        </Sheet>
    }
}
