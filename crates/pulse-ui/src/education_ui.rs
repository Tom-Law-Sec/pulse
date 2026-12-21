//! Education: the user's Vela Notebook (opened inside Pulse in its own native WebView screen,
//! never in this webview, D50) and how to study with Wren's exam tutor.

use crate::components::{Button, Card, TextField};
use crate::habits_ui::Ctx;
use crate::ipc;
use crate::nav::{Nav, Screen, use_nav};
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

/// Launch the isolated native notebook over the current Pulse screen. Only
/// first-time setup needs a navigation entry, so exiting never reveals a launcher.
pub fn open_notebook(nav: Nav, ctx: Ctx) {
    let source = nav.current();
    spawn_local(async move {
        let saved = ipc::call0::<Option<String>>("education_get").await;
        if nav.current() != source {
            return;
        }
        match saved {
            Ok(Some(_)) => {
                if let Err(e) = ipc::call0::<()>("education_open").await {
                    ctx.error(e);
                }
            }
            Ok(None) => nav.push(Screen::Education),
            Err(e) => ctx.error(e),
        }
    });
}

#[component]
pub fn EducationScreen() -> impl IntoView {
    let nav = use_nav();
    let draft = RwSignal::new(String::new());
    let busy = RwSignal::new(true);
    let err = RwSignal::new(None::<String>);
    spawn_local(async move {
        match ipc::call0::<Option<String>>("education_get").await {
            Ok(u) => {
                draft.try_set(u.unwrap_or_default());
            }
            Err(e) => {
                err.try_set(Some(e));
            }
        }
        busy.try_set(false);
    });
    let save = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let address = draft.get_untracked();
        spawn_local(async move {
            let result = ipc::call::<_, String>("education_set", &json!({ "url": address })).await;
            if busy.is_disposed() || nav.current() != Screen::Education {
                return;
            }
            let result = match result {
                Ok(url) if !url.is_empty() => ipc::call0::<()>("education_open").await,
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            };
            if busy.try_set(false).is_none() && nav.current() == Screen::Education {
                match result {
                    Ok(()) => nav.back(),
                    Err(e) => {
                        err.try_set(Some(e));
                    }
                }
            }
        });
    };
    view! {
        <div class="stack-lg">
            <Card title="Vela Notebook">
                <div class="study-guide">
                            <h3>"Connect your notebook"</h3>
                            <p>"1. Set up a self-hosted notebook such as Open Notebook on your server, or ask your administrator for access."</p>
                            <p>"2. Open it in your phone browser over HTTPS. If the server is private, connect to its VPN first."</p>
                            <p>"3. Paste the working notebook address below, without login details. Sign in on the notebook page."</p>
                        </div>
                        <TextField label="Notebook address" value=draft placeholder="https://…/notebook/" input_type="url" inputmode="url" error=Signal::derive(move || err.get())/>
                        <Button disabled=Signal::derive(move || busy.get()) on_click=Callback::new(save)>"Save and open"</Button>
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
