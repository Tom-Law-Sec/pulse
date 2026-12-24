//! Chat with Wren. Unpaired, the demo Wren in `pulse_core::wren_mock` answers (`wren_chat`);
//! paired, the hub's real Wren does (`wren_log`, `wren_send`, `wren_stream`, `wren_answer`).

use crate::DbState;
use crate::habits_cmd::with;
use chrono::NaiveDate;
use pulse_core::hub_client::{HubClient, HubError};
use pulse_core::wren_mock::{Facts, reply};
use pulse_types::{
    ApprovalCard, ChatEntry, ChatEvent, ChatHit, ChatLive, ChatModel, Conversation,
    ConversationNew, ConversationPatch, RegenerateRequest, SendRequest, WrenMood,
};
use std::time::Duration;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

#[tauri::command(rename_all = "snake_case")]
pub fn wren_chat(
    db: State<'_, DbState>,
    message: String,
    today: NaiveDate,
    tz: String,
    on_event: Channel<ChatEvent>,
) -> Result<(), String> {
    let day = today.to_string();
    let facts = with(&db, |d| {
        let habits_left = d
            .overview(today, 1)?
            .habits
            .into_iter()
            .filter(|h| h.is_task() && !h.done)
            .map(|h| h.habit.name)
            .collect();
        let events = d
            .events_in_range(&day, &day, &tz)?
            .into_iter()
            .map(|e| (e.start_hm, e.summary))
            .collect();
        Ok(Facts {
            habits_left,
            events,
        })
    })?;
    let events = reply(&message, &facts);
    // Paced like a real stream so the UI's states are visible; never blocks the command.
    std::thread::spawn(move || {
        for e in events {
            let pause = match &e {
                ChatEvent::Mood {
                    mood: WrenMood::Talking,
                } => 150,
                ChatEvent::Mood { .. } => 700,
                ChatEvent::Delta { .. } => 45,
                _ => 0,
            };
            std::thread::sleep(Duration::from_millis(pause));
            if on_event.send(e).is_err() {
                return; // the screen was closed
            }
        }
    });
    Ok(())
}

// The real Wren, once paired: the hub's conversations (Pulse and Vela see the same ones). The UI
// fetches `wren_log` after its cursor, then holds one `wren_stream` open; on error it does both
// again. Unpaired phones keep the demo above.

/// Ends the open `wren_stream` when a new one starts, so only one feeds the UI.
#[derive(Default)]
pub struct WrenFeed(std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>);

/// Ends the open `wren_stream`, if any (unpairing).
pub(crate) fn end_feed(app: &AppHandle) {
    let feed = app.state::<WrenFeed>();
    if let Some(tx) = feed.0.lock().ok().and_then(|mut f| f.take()) {
        let _ = tx.send(());
    }
}

pub(crate) fn hub(app: &AppHandle) -> Result<HubClient, String> {
    crate::hub_cmd::client(app)?.ok_or_else(|| "This phone isn't paired with Wren's hub.".into())
}

/// One page of a conversation, oldest first (see `HubClient::chat_log`).
#[tauri::command(rename_all = "snake_case")]
pub async fn wren_log(
    app: AppHandle,
    conversation: String,
    after: i64,
    before: Option<i64>,
    limit: Option<u32>,
) -> Result<Vec<ChatEntry>, String> {
    hub(&app)?
        .chat_log(&conversation, after, before, limit)
        .await
        .map_err(|e| e.to_string())
}

/// Sends the owner's message to Wren. A busy hub's message comes back as the error.
#[tauri::command(rename_all = "snake_case")]
pub async fn wren_send(app: AppHandle, request: SendRequest) -> Result<i64, String> {
    hub(&app)?
        .chat_send(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wren_stop(app: AppHandle, conversation: String) -> Result<bool, String> {
    hub(&app)?
        .chat_stop(&conversation)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wren_regenerate(app: AppHandle, request: RegenerateRequest) -> Result<i64, String> {
    hub(&app)?
        .chat_regenerate(&request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wren_models(app: AppHandle) -> Result<Vec<ChatModel>, String> {
    hub(&app)?.chat_models().await.map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wren_search(app: AppHandle, text: String) -> Result<Vec<ChatHit>, String> {
    hub(&app)?
        .chat_search(&text)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wren_conversations(app: AppHandle) -> Result<Vec<Conversation>, String> {
    hub(&app)?.conversations().await.map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wren_conversation_create(
    app: AppHandle,
    conversation: ConversationNew,
) -> Result<Conversation, String> {
    hub(&app)?
        .conversation_create(&conversation)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wren_conversation_update(
    app: AppHandle,
    id: String,
    patch: ConversationPatch,
) -> Result<Conversation, String> {
    hub(&app)?
        .conversation_update(&id, &patch)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn wren_conversation_delete(app: AppHandle, id: String) -> Result<(), String> {
    hub(&app)?
        .conversation_delete(&id)
        .await
        .map_err(|e| e.to_string())
}

/// Replays `conversation` after `after`, then forwards live changes until it breaks (an error: fetch the log and call
/// again) or a newer `wren_stream` replaces it (`Ok`).
#[tauri::command(rename_all = "snake_case")]
pub async fn wren_stream(
    app: AppHandle,
    feed: State<'_, WrenFeed>,
    conversation: String,
    after: i64,
    on_event: Channel<ChatLive>,
) -> Result<(), String> {
    let (tx, mut replaced) = tokio::sync::oneshot::channel();
    if let Some(old) = feed.0.lock().map_err(|_| "feed lock")?.replace(tx) {
        let _ = old.send(());
    }
    let mut s = hub(&app)?
        .chat_stream(&conversation, after)
        .await
        .map_err(|e| e.to_string())?;
    loop {
        tokio::select! {
            r = s.next() => {
                let ev = r.map_err(|e| e.to_string())?;
                on_event.send(ev).map_err(|e| e.to_string())?;
            }
            _ = &mut replaced => return Ok(()),
        }
    }
}

/// The owner answers a card: `approve`, `deny` or `detail` with `text`. Answered elsewhere
/// first: the card as it is now, so the UI shows that answer.
#[tauri::command(rename_all = "snake_case")]
pub async fn wren_answer(
    app: AppHandle,
    id: String,
    choice: String,
    text: Option<String>,
) -> Result<ApprovalCard, String> {
    match hub(&app)?
        .answer_approval(&id, &choice, text.as_deref())
        .await
    {
        Ok(c) => Ok(c),
        Err(HubError::Conflict(c)) => Ok(*c),
        Err(e) => Err(e.to_string()),
    }
}

/// Whether the emergency stop is on (approved plans can't run).
#[tauri::command(rename_all = "snake_case")]
pub async fn ops_stop_get(app: AppHandle) -> Result<bool, String> {
    hub(&app)?.ops_stop(None).await.map_err(|e| e.to_string())
}

/// Turns the emergency stop on or off. Returns the hub's state after.
#[tauri::command(rename_all = "snake_case")]
pub async fn ops_stop_set(app: AppHandle, on: bool) -> Result<bool, String> {
    hub(&app)?
        .ops_stop(Some(on))
        .await
        .map_err(|e| e.to_string())
}

/// The conversation open on screen (`None`: not the chat), so what concerns it doesn't pop up as a
/// banner. Android only.
#[tauri::command(rename_all = "snake_case")]
pub fn wren_on_screen(app: AppHandle, conversation: Option<String>) {
    let _ = crate::wren_call::<()>(
        &app,
        "onScreen",
        serde_json::json!({ "conversation": conversation }),
    );
}

/// A screen a tapped notification asked for ("chat"), once. Android only.
#[tauri::command(rename_all = "snake_case")]
pub fn wren_open_pending(app: AppHandle) -> Option<String> {
    crate::wren_call::<serde_json::Value>(&app, "takeOpen", serde_json::json!({}))
        .ok()
        .and_then(|v| v["screen"].as_str().map(String::from))
}

#[tauri::command]
pub async fn wren_access(app: AppHandle) -> Result<serde_json::Value, String> {
    hub(&app)?.wren_access().await.map_err(|e| e.to_string())
}
