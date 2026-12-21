//! Wren's messages for the webview: Markdown made safe, and links opened outside Pulse.

use pulse_core::markdown;
use tauri::AppHandle;

/// A message as sanitised HTML, one string per block. `live`: it is still being written.
/// Async, so that a long message never blocks the main thread.
#[tauri::command(rename_all = "snake_case")]
pub async fn chat_markdown(text: String, live: bool) -> Vec<String> {
    markdown::chat(&text, live)
}

/// Opens a web address in the phone's browser, after the owner saw its host and agreed.
#[tauri::command(rename_all = "snake_case")]
pub async fn chat_link_open(app: AppHandle, url: String) -> Result<(), String> {
    let url = markdown::web_url(&url).ok_or("Pulse only opens ordinary web addresses.")?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::wren_call::<()>(
            &app,
            "openUrl",
            serde_json::json!({ "url": url.to_string() }),
        )
    })
    .await
    .map_err(|_| "internal error".to_string())?
}
