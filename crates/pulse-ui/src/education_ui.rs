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
    let editing = RwSignal::new(false);
    let draft = RwSignal::new(String::new());
    let err = RwSignal::new(None::<String>);
    spawn_local(async move {
        if let Ok(u) = ipc::call0::<Option<String>>("education_get").await {
            editing.set(u.is_none());
            url.set(u);
        }
    });
    let save = move |_| {
        spawn_local(async move {
            let r =
                ipc::call::<_, String>("education_set", &json!({ "url": draft.get_untracked() }))
                    .await;
            match r {
                Ok(u) => {
                    err.set(None);
                    editing.set(u.is_empty());
                    url.set((!u.is_empty()).then_some(u));
                }
                Err(e) => err.set(Some(e)),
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
                <p class="t-sm muted">"Your notebooks, sources, study guides, quizzes and flashcards. Opens inside Pulse over NetBird. Sign in to Vela the first time."</p>
                {move || if editing.get() {
                    view! {
                        <TextField label="Notebook address" value=draft placeholder="https://…/notebook/" input_type="url" inputmode="url" error=Signal::derive(move || err.get())/>
                        <div class="row-wrap">
                            <Button on_click=Callback::new(save)>"Save"</Button>
                            {url.get().is_some().then(|| view! { <Button variant=Variant::Ghost on_click=Callback::new(move |_| editing.set(false))>"Cancel"</Button> })}
                        </div>
                    }.into_any()
                } else {
                    view! {
                        <p class="t-sm mono">{url.get().unwrap_or_default()}</p>
                        <div class="row-wrap">
                            <Button icon=icondata::LuBookOpen on_click=Callback::new(open)>"Open Vela Notebook"</Button>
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
