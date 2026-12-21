//! Chat with Wren. Messages stream in; Wren's sprite follows what it's doing.
//! Unpaired: the demo Wren in Rust answers (`wren_chat`), nothing is stored.
//! Paired: the hub's real Wren, in conversations shared with Vela, with Wren's plans and
//! questions as cards answered here. Who owns which file: docs/CHAT_API.md.

mod cards;
mod composer;
mod messages;
mod state;
mod threads;
mod voice;

use crate::components::*;
use crate::ipc;
use crate::wren::{Wren, WrenState};
use leptos::prelude::*;
use leptos::task::spawn_local;
pub use state::{Chat, use_chat};

#[component]
pub fn ChatScreen() -> impl IntoView {
    let chat = use_chat();
    let typing = chat.typing;
    let paired = Signal::derive(move || chat.paired());
    // Listening while the user types, unless Wren is busy answering.
    let mood = crate::hub_ui::wren_mood(chat.state);
    let shown = Signal::derive(move || {
        let s = mood.get();
        if typing.get() && !chat.busy.get() && s == WrenState::Idle {
            WrenState::Listening
        } else {
            s
        }
    });
    // Tells the phone which conversation is on screen, so its notifications stay quiet.
    Effect::new(move |_| {
        let c = chat.current.get();
        spawn_local(async move {
            let _ = ipc::call::<_, ()>("wren_on_screen", &serde_json::json!({ "conversation": c }))
                .await;
        });
    });
    on_cleanup(|| {
        spawn_local(async {
            let _ = ipc::call::<_, ()>(
                "wren_on_screen",
                &serde_json::json!({ "conversation": null }),
            )
            .await;
        });
    });
    let empty = move || {
        if paired.get() {
            chat.log.with(Vec::is_empty)
        } else {
            chat.msgs.with(Vec::is_empty)
        }
    };
    view! {
        <div class="chat">
            <crate::hub_ui::HubBanner/>
            {move || paired.get().then(|| chat.feed_err.get()).flatten().map(|e| view! {
                <Banner tone=Tone::Info>{format!("Live chat paused: {e} Retrying…")}</Banner>
            })}
            <threads::ThreadBar/>
            <div class="chat-head">
                <Wren state=shown size=64 label=true/>
                <div>
                    <p class="t-md"><b>"Wren"</b></p>
                    <p class="muted t-sm">{move || match shown.get() {
                        WrenState::Listening => "Listening…",
                        WrenState::Thinking => "Thinking…",
                        WrenState::Reading => "Reading your data…",
                        WrenState::Talking => "Typing…",
                        WrenState::Searching if paired.get() => "Working…",
                        WrenState::Asking => "Waiting for your answer",
                        WrenState::Error => "Something went wrong",
                        WrenState::Offline => "Offline · can't reach your server",
                        _ if paired.get() => "On your server",
                        _ => "Demo Wren · not connected to your server yet",
                    }}</p>
                </div>
            </div>
            <Show when=empty>
                <p class="muted t-sm chat-empty">"Ask what's left today, or say \"did I train today?\""</p>
            </Show>
            <messages::Messages/>
            <div class="chips quick-replies">
                {move || chat.replies.get().into_iter().map(|r| {
                    let r2 = r.clone();
                    view! { <Chip label=r on_click=Callback::new(move |_| chat.send(r2.clone(), || ()))/> }
                }).collect_view()}
            </div>
            <Show when=move || paired.get() && chat.log.with(|l| state::waiting(l))>
                <p class="waiting t-sm" role="status">"Wren is waiting for your answer"</p>
            </Show>
            <composer::Composer/>
            <voice::VoiceMode/>
        </div>
    }
}

#[cfg(test)]
mod fixtures {
    use pulse_types::{ApprovalCard, ChatEntry};

    pub fn card(kind: &str, state: &str, steps: &[&str]) -> ApprovalCard {
        ApprovalCard {
            id: "a1".into(),
            kind: kind.into(),
            host: Some("home-server".into()),
            summary: "Jellyfin is down".into(),
            steps: steps.iter().map(|s| s.to_string()).collect(),
            shell_steps: vec![],
            risk: Some("high".into()),
            undo: Some("nothing".into()),
            state: state.into(),
            answer_text: None,
            result: None,
            auto: false,
        }
    }

    pub fn entry(id: i64, role: &str, text: &str, c: Option<ApprovalCard>) -> ChatEntry {
        ChatEntry {
            id,
            role: role.into(),
            text: text.into(),
            done: true,
            card: c,
            created_at: "2026-12-16T10:00:00Z".into(),
            conversation_id: "main".into(),
            tools: vec![],
            files: vec![],
            model: None,
        }
    }
}
