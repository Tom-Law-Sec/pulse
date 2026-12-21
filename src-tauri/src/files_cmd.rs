//! Files in the chat. The webview picks them (`<input type="file">`, which also offers the
//! camera), shrinks pictures and hands the bytes over; all HTTP stays in Rust.

use crate::wren_cmd::hub;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use pulse_core::hub_client::HubError;
use pulse_types::ChatFile;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Manager};

/// The hub's own limit.
const MAX: usize = 25 * 1024 * 1024;
const OLD_HUB: &str = "Your hub is too old for files. Update pulse-hub, then try again.";

/// A hub from before files answers 404 without words, or 501.
fn said(e: HubError) -> String {
    match e {
        HubError::Http(404 | 405) | HubError::Http(501) | HubError::Said(501, _) => OLD_HUB.into(),
        e => e.to_string(),
    }
}

/// The pictures the app shows, by content. Anything else is only ever saved.
fn picture(b: &[u8]) -> Option<&'static str> {
    match () {
        _ if b.starts_with(b"\x89PNG\r\n\x1a\n") => Some("image/png"),
        _ if b.starts_with(b"\xff\xd8\xff") => Some("image/jpeg"),
        _ if b.starts_with(b"GIF8") => Some("image/gif"),
        _ if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") => Some("image/webp"),
        _ => None,
    }
}

/// A picture that may still say where it was taken. The page redraws every picture, which drops
/// that; this catches one that slipped past, e.g. a photo without a picture's name.
fn may_tell_place(b: &[u8]) -> bool {
    const MARKS: [&[u8]; 4] = [b"Exif\0\0", b"eXIf", b"EXIF", b"http://ns.adobe.com/xap"];
    let heic = b.get(4..8) == Some(b"ftyp")
        && matches!(
            b.get(8..12),
            Some(b"heic" | b"heix" | b"heif" | b"mif1" | b"msf1" | b"avif")
        );
    let tiff = b.starts_with(b"II*\0") || b.starts_with(b"MM\0*"); // camera raw files too
    heic || tiff
        || picture(b).is_some() && MARKS.iter().any(|m| b.windows(m.len()).any(|w| w == *m))
}

/// The WebView leaves each camera shot, full size and with its place, in the app's own folder.
/// Ten minutes spares one being taken right now.
fn clear_shots(app: &AppHandle) {
    let Ok(dir) = app.path().picture_dir() else {
        return;
    };
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        let old = f
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > Duration::from_secs(600));
        if old && name.starts_with("JPEG_") && name.ends_with(".jpg") {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// Uploads a picked file (`data` is base64) and returns it for the next message.
#[tauri::command(rename_all = "snake_case")]
pub async fn chat_file_upload(
    app: AppHandle,
    name: String,
    mime: String,
    data: String,
) -> Result<ChatFile, String> {
    if cfg!(target_os = "android") {
        clear_shots(&app); // never on a computer: there it is the user's Pictures folder
    }
    let bytes = B64
        .decode(data)
        .map_err(|_| "The file couldn't be read.".to_string())?;
    if bytes.len() > MAX {
        return Err("Too large: 25 MB at most.".into());
    }
    if may_tell_place(&bytes) {
        return Err(
            "This picture may say where it was taken, and Pulse couldn't remove that. Save it as a JPEG first."
                .into(),
        );
    }
    let mime = match mime.is_empty() {
        true => "application/octet-stream",
        false => &mime,
    };
    hub(&app)?.file_put(&name, mime, bytes).await.map_err(said)
}

/// A picture from the chat as a `data:` URL, the only form the CSP lets the page show.
#[tauri::command(rename_all = "snake_case")]
pub async fn chat_file_url(app: AppHandle, id: String) -> Result<String, String> {
    let (_, bytes) = hub(&app)?.file_get(&id).await.map_err(said)?;
    let mime = picture(&bytes).ok_or("This isn't a picture Pulse can show.")?;
    Ok(format!("data:{mime};base64,{}", B64.encode(bytes)))
}

/// Saves a chat file where the user chooses. False if they cancelled.
#[tauri::command(rename_all = "snake_case")]
pub async fn chat_file_save(app: AppHandle, id: String, name: String) -> Result<bool, String> {
    use std::io::Write;
    use tauri_plugin_dialog::{DialogExt, FilePath};
    use tauri_plugin_fs::{FsExt, OpenOptions};

    // Fetched first: a failed download must not leave an empty file behind.
    let (_, bytes) = hub(&app)?.file_get(&id).await.map_err(said)?;
    let name = name.rsplit(['/', '\\']).next().unwrap_or("file");
    let Some(path) = app.dialog().file().set_file_name(name).blocking_save_file() else {
        return Ok(false);
    };
    // D13: on Android, write only to a grant the system picker just gave us.
    if cfg!(target_os = "android") && !matches!(&path, FilePath::Url(u) if u.scheme() == "content")
    {
        return Err("Choose a location in the system file picker.".into());
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    app.fs()
        .open(path, opts)
        .and_then(|mut f| f.write_all(&bytes).and_then(|_| f.flush()))
        .map_err(|e| format!("Couldn't save the file: {e}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_with_its_place_is_caught() {
        let jpeg = |tail: &[u8]| [b"\xff\xd8\xff\xe0", tail].concat();
        assert!(!may_tell_place(&jpeg(b"JFIF and pixels")));
        assert!(may_tell_place(&jpeg(b"\xff\xe1\0\x20Exif\0\0GPS")));
        assert!(may_tell_place(&jpeg(b"http://ns.adobe.com/xap/1.0/")));
        assert!(may_tell_place(b"\x89PNG\r\n\x1a\n....eXIf...."));
        assert!(may_tell_place(b"\0\0\0\x18ftypheic"));
        assert!(may_tell_place(b"II*\0"));
        // Not a picture: a text about Exif is fine.
        assert!(!may_tell_place(b"What EXIF means"));
        assert!(!may_tell_place(b""));
    }

    #[test]
    fn an_old_hub_is_named() {
        for e in [HubError::Http(404), HubError::Said(501, "later".into())] {
            assert_eq!(said(e), OLD_HUB);
        }
        // This hub has files, but not that one.
        assert_eq!(
            said(HubError::Said(404, "no such file".into())),
            "no such file"
        );
    }

    #[test]
    fn only_four_kinds_are_shown() {
        assert_eq!(picture(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(picture(b"<svg onload='x()'/>"), None);
        assert_eq!(picture(b"<html>"), None);
    }
}
