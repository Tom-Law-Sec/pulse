//! The webview can request a picker, never supply a path. Keep one bounded file in
//! memory so changing the local start date never requires a second Android grant.
use crate::DbState;
use crate::habits_cmd::with;
use chrono::NaiveDate;
use pulse_core::{MAX_PROGRAM_FILE_BYTES, Source};
use pulse_types::{ProgrammePreview, ProgrammeStatus};
use std::io::Read;
use std::sync::Mutex;
use tauri::{AppHandle, State};

const STALE: &str = "This selection has changed. Choose the programme file again.";

#[derive(Default)]
struct Pending {
    selection: u32,
    bytes: Option<Vec<u8>>,
    preview: Option<(NaiveDate, String)>,
}

impl Pending {
    fn select(&mut self, bytes: Vec<u8>) -> u32 {
        self.selection = self.selection.wrapping_add(1);
        self.bytes = Some(bytes);
        self.preview = None;
        self.selection
    }

    fn bytes(&self, selection: u32) -> Result<&[u8], String> {
        self.bytes
            .as_deref()
            .filter(|_| selection == self.selection)
            .ok_or_else(|| STALE.to_string())
    }

    fn confirmed(
        &self,
        selection: u32,
        start: NaiveDate,
        fingerprint: &str,
    ) -> Result<&[u8], String> {
        if !self
            .preview
            .as_ref()
            .is_some_and(|(date, fp)| *date == start && fp == fingerprint)
        {
            return Err("Preview these dates and exercise matches again before saving.".into());
        }
        self.bytes(selection)
    }

    fn clear(&mut self, selection: u32) {
        if selection == self.selection {
            self.bytes = None;
            self.preview = None;
        }
    }
}

#[derive(Default)]
pub struct ProgrammeFile(Mutex<Pending>);

fn read_programme(file: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    file.take(MAX_PROGRAM_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Couldn't read the programme file.")?;
    if bytes.len() > MAX_PROGRAM_FILE_BYTES {
        return Err("Choose a programme file up to 2 MiB.".into());
    }
    Ok(bytes)
}

#[tauri::command]
pub async fn program_file_pick(
    app: AppHandle,
    state: State<'_, ProgrammeFile>,
) -> Result<Option<u32>, String> {
    use tauri_plugin_dialog::{DialogExt, FilePath};
    use tauri_plugin_fs::{FsExt, OpenOptions};

    let Some(path) = app.dialog().file().blocking_pick_file() else {
        return Ok(None);
    };
    if cfg!(target_os = "android") && !matches!(&path, FilePath::Url(u) if u.scheme() == "content")
    {
        return Err("Choose the programme in the system file picker.".into());
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    let file = app
        .fs()
        .open(path, opts)
        .map_err(|_| "Couldn't open the programme file.")?;
    let bytes = tauri::async_runtime::spawn_blocking(move || read_programme(file))
        .await
        .map_err(|_| "Couldn't read the programme file.")??;
    Ok(Some(state.0.lock().map_err(|_| STALE)?.select(bytes)))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn program_file_preview(
    db: State<'_, DbState>,
    state: State<'_, ProgrammeFile>,
    selection: u32,
    start_date: NaiveDate,
) -> Result<ProgrammePreview, String> {
    let mut file = state.0.lock().map_err(|_| STALE)?;
    file.bytes(selection)?;
    file.preview = None;
    let bytes = file.bytes(selection)?;
    let preview = with(&db, |d| d.preview_program_file(bytes, start_date))?;
    file.preview = Some((start_date, preview.fingerprint.clone()));
    Ok(preview)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn program_file_confirm(
    db: State<'_, DbState>,
    state: State<'_, ProgrammeFile>,
    selection: u32,
    start_date: NaiveDate,
    fingerprint: String,
) -> Result<String, String> {
    let mut file = state.0.lock().map_err(|_| STALE)?;
    let bytes = file.confirmed(selection, start_date, &fingerprint)?;
    let id = with(&db, |d| {
        d.confirm_program_file(bytes, start_date, &fingerprint, Source::Ui)
    })?;
    file.clear(selection);
    Ok(id)
}

#[tauri::command]
pub fn program_file_cancel(state: State<'_, ProgrammeFile>, selection: u32) -> Result<(), String> {
    state.0.lock().map_err(|_| STALE)?.clear(selection);
    Ok(())
}

#[tauri::command]
pub fn programme_status(
    db: State<'_, DbState>,
    date: NaiveDate,
) -> Result<Vec<ProgrammeStatus>, String> {
    with(&db, |d| d.programme_status(date))
}

#[tauri::command(rename_all = "snake_case")]
pub fn programme_result(
    db: State<'_, DbState>,
    workout_id: String,
    item_id: String,
    result: String,
) -> Result<(), String> {
    with(&db, |d| {
        d.record_programme_result(&workout_id, &item_id, &result, Source::Ui)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_retains_original_bytes_and_rejects_oversize_streams() {
        let bytes = [0xff, b'{', 0, b'}'];
        assert_eq!(read_programme(bytes.as_slice()).unwrap(), bytes);
        assert!(read_programme(std::io::repeat(0)).is_err());
        let limit = vec![b' '; MAX_PROGRAM_FILE_BYTES];
        assert_eq!(read_programme(limit.as_slice()).unwrap(), limit);
    }

    #[test]
    fn confirmation_needs_the_current_preview_and_preserves_a_new_selection() {
        let mut f = Pending::default();
        let first = f.select(vec![1]);
        let start = NaiveDate::from_ymd_opt(2026, 3, 28).unwrap();
        assert!(f.confirmed(first, start, "fp").is_err());
        f.preview = Some((start, "fp".into()));
        assert_eq!(f.confirmed(first, start, "fp").unwrap(), &[1]);
        assert!(f.confirmed(first, start.succ_opt().unwrap(), "fp").is_err());
        assert!(f.confirmed(first, start, "other").is_err());
        let next = f.select(vec![2]);
        f.clear(first);
        assert_eq!(f.bytes(next).unwrap(), &[2]);
        assert!(f.confirmed(first, start, "fp").is_err());
        assert!(f.confirmed(next, start, "fp").is_err());
        f.clear(next);
        assert!(f.bytes(next).is_err());
    }
}
