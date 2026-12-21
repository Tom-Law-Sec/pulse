//! Education: the user's Vela Notebook (opened inside Pulse in its own native WebView screen,
//! never in this webview, D50) and how to study with Wren's exam tutor.

use crate::components::{Button, Card, TextField, Variant};
use crate::habits_ui::use_ctx;
use crate::ipc;
use crate::nav::{Screen, use_nav};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

/// What to say to Wren (the exam-tutor skill on the hub).
const COMMANDS: [(&str, &str); 6] = [
    (
        "practice exam",
        "a new exam in your professor's style, timed, no hints until you hand it in",
    ),
    (
        "send photos of your work",
        "graded with partial credit, every mistake labelled, then a worked solution",
    ),
    ("bucket", "topics you keep missing, weakest first"),
    (
        "drill",
        "one problem at a time from your Missed Bucket until you get it right",
    ),
    (
        "explain [topic]",
        "simple first, then the way your notes do it, with one worked example",
    ),
    (
        "predict",
        "what's most likely on the next exam, and what to study first",
    ),
];

#[component]
pub fn EducationScreen() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let url = RwSignal::new(None::<String>);
    let editing = RwSignal::new(true);
    let draft = RwSignal::new(String::new());
    let err = RwSignal::new(None::<String>);
    spawn_local(async move {
        if let Ok(u) = ipc::call0::<Option<String>>("education_get").await {
            let saved = u.is_some();
            editing.try_set(!saved);
            if url.try_set(u).is_none()
                && saved
                && let Err(e) = ipc::call0::<()>("education_open").await
            {
                err.try_set(Some(e));
            }
        }
    });
    let save = move |_| {
        let address = draft.get_untracked();
        spawn_local(async move {
            let r = ipc::call::<_, String>("education_set", &json!({ "url": address })).await;
            match r {
                Ok(u) => {
                    err.try_set(None);
                    editing.try_set(u.is_empty());
                    let saved = !u.is_empty();
                    if url.try_set(saved.then_some(u)).is_none()
                        && saved
                        && let Err(e) = ipc::call0::<()>("education_open").await
                    {
                        err.try_set(Some(e));
                    }
                }
                Err(e) => {
                    err.try_set(Some(e));
                }
            }
        })
    };
    let open = move |_| {
        spawn_local(async move {
            if let Err(e) = ipc::call0::<()>("education_open").await {
                ctx.error(e);
            }
        })
    };
    let change = move |_| {
        draft.set(url.get_untracked().unwrap_or_default());
        editing.set(true);
    };
    view! {
        <div class="stack-lg">
            <Card title="Vela Notebook">
                {move ||err.get().filter(|_|!editing.get()).map(|e|view!{<p role="alert">{e}</p>})}
                {move || if editing.get() {
                    view! {
                        <div class="study-guide">
                            <h3>"Connect your notebook"</h3>
                            <p>"1. Set up a self-hosted notebook such as Open Notebook on your server, or ask your administrator for access."</p>
                            <p>"2. Open it in your phone browser over HTTPS. If the server is private, connect to its VPN first."</p>
                            <p>"3. Paste the working notebook address below, without login details. Sign in on the notebook page."</p>
                        </div>
                        <TextField label="Notebook address" value=draft placeholder="https://…/notebook/" input_type="url" inputmode="url" error=Signal::derive(move || err.get())/>
                        <div class="row-wrap">
                            <Button on_click=Callback::new(save)>"Save and open"</Button>
                            {url.get().is_some().then(|| view! { <Button variant=Variant::Ghost on_click=Callback::new(move |_| editing.set(false))>"Cancel"</Button> })}
                        </div>
                    }.into_any()
                } else {
                    view! {
                        <p class="t-sm mono">{url.get().unwrap_or_default()}</p>
                        <div class="row-wrap">
                            <Button icon=icondata::LuBookOpen on_click=Callback::new(open)>"Return to notebook"</Button>
                            <Button variant=Variant::Ghost on_click=Callback::new(change)>"Change address"</Button>
                        </div>
                    }.into_any()
                }}
            </Card>
            <Card title="Exam tutor with Wren">
                <p class="t-sm muted">"Put lecture notes, past exams, homework and the textbook in Nextcloud under Study/<course>. Past exams matter most. Then tell Wren:"</p>
                <div class="list">
                    {COMMANDS.iter().map(|(say, does)| view! {
                        <div class="row"><span class="row-text"><span class="row-title">{format!("\u{201c}{say}\u{201d}")}</span><span class="row-sub">{*does}</span></span></div>
                    }).collect_view()}
                </div>
                <p class="t-sm muted">"Your Missed Bucket is kept as a note in Pulse. Practice only: never for graded work you must do on your own."</p>
                <Button icon=icondata::LuMessageCircle on_click=Callback::new(move |_| nav.push(Screen::Chat))>"Study with Wren"</Button>
            </Card>
        </div>
    }
}
