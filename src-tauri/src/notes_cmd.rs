//! Thin wrappers around the pulse-core notes API, plus zip export through the system save
//! dialog (the file is written from Rust; the webview never sees a path).

use crate::DbState;
use crate::habits_cmd::with;
use pulse_core::Source;
use pulse_types::{
    EntityKind, Note, NoteDetail, NoteFacets, NoteFilter, NoteInput, NoteSummary, SearchHit,
};
use tauri::{AppHandle, Manager, State};

#[tauri::command(rename_all = "snake_case")]
pub fn notes_list(db: State<'_, DbState>, filter: NoteFilter) -> Result<Vec<NoteSummary>, String> {
    with(&db, |d| d.list_notes(&filter))
}

#[tauri::command(rename_all = "snake_case")]
pub fn notes_search(db: State<'_, DbState>, q: String) -> Result<Vec<SearchHit>, String> {
    with(&db, |d| d.search_notes(&q, 50))
}

#[tauri::command(rename_all = "snake_case")]
pub fn notes_facets(db: State<'_, DbState>) -> Result<NoteFacets, String> {
    with(&db, |d| d.note_facets())
}

#[tauri::command(rename_all = "snake_case")]
pub fn note_detail(db: State<'_, DbState>, id: String) -> Result<NoteDetail, String> {
    with(&db, |d| d.note_detail(&id))
}

/// Preview of unsaved editor text. Same pipeline (and sanitiser) as saved notes.
#[tauri::command(rename_all = "snake_case")]
pub fn render_markdown(db: State<'_, DbState>, md: String) -> Result<String, String> {
    if md.len() > 1_000_000 {
        return Err("This note is too long (1 MB limit).".into());
    }
    with(&db, |d| Ok(d.render_markdown(&md)))
}

#[tauri::command(rename_all = "snake_case")]
pub fn note_create(db: State<'_, DbState>, input: NoteInput) -> Result<Note, String> {
    with(&db, |d| d.create_note(&input, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn note_update(db: State<'_, DbState>, id: String, input: NoteInput) -> Result<Note, String> {
    with(&db, |d| d.update_note(&id, &input, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn note_set_pinned(db: State<'_, DbState>, id: String, pinned: bool) -> Result<(), String> {
    with(&db, |d| d.set_note_pinned(&id, pinned, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn note_delete(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.delete_note(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn note_restore(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.restore_note(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn note_link(
    db: State<'_, DbState>,
    note_id: String,
    kind: EntityKind,
    target_id: String,
) -> Result<(), String> {
    with(&db, |d| d.link_note(&note_id, kind, &target_id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn note_unlink(
    db: State<'_, DbState>,
    note_id: String,
    kind: EntityKind,
    target_id: String,
) -> Result<(), String> {
    with(&db, |d| {
        d.unlink_note(&note_id, kind, &target_id, Source::Ui)
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn notes_linked_to(
    db: State<'_, DbState>,
    kind: EntityKind,
    id: String,
) -> Result<Vec<NoteSummary>, String> {
    with(&db, |d| d.notes_linked_to(kind, &id))
}

/// Asks where to save, then writes the zip there. `Ok(None)` = the user cancelled.
/// Async so the blocking dialog wait runs off the main thread.
#[tauri::command(rename_all = "snake_case")]
pub async fn notes_export(app: AppHandle, ids: Option<Vec<String>>) -> Result<Option<u32>, String> {
    use std::io::Write;
    use tauri_plugin_dialog::{DialogExt, FilePath};
    use tauri_plugin_fs::{FsExt, OpenOptions};

    let name = match &ids {
        Some(v) if v.len() == 1 => "pulse-note.zip".to_string(),
        _ => format!(
            "pulse-notes-{}.zip",
            chrono::Local::now().format("%Y-%m-%d")
        ),
    };
    let Some(path) = app
        .dialog()
        .file()
        .set_file_name(&name)
        .add_filter("Zip archive", &["zip"])
        .blocking_save_file()
    else {
        return Ok(None);
    };
    // D13: on Android, write only to a grant the system picker just gave us.
    if cfg!(target_os = "android") && !matches!(&path, FilePath::Url(u) if u.scheme() == "content")
    {
        return Err("Choose a location in the system file picker.".into());
    }
    let (bytes, count) = {
        let db = app.state::<DbState>();
        with(&db, |d| d.export_notes_zip(ids.as_deref()))?
    };
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    app.fs()
        .open(path, opts)
        .and_then(|mut f| f.write_all(&bytes).and_then(|_| f.flush()))
        .map_err(|e| format!("Couldn't save the file: {e}"))?;
    log::info!("exported {count} notes, {} bytes", bytes.len());
    Ok(Some(count))
}

/// Debug builds only: one Open Food Facts product read, to prove TLS (rustls + ring) works on
/// the device. Fixed public barcode; returns the product name and energy.
#[tauri::command(rename_all = "snake_case")]
pub async fn dev_off_probe() -> Result<String, String> {
    if !cfg!(debug_assertions) {
        return Err("Only available in debug builds.".into());
    }
    let started = std::time::Instant::now();
    let client = pulse_core::off::OffClient::new(None).map_err(|e| e.to_string())?;
    let r = client
        .product("3017620422003")
        .await
        .map_err(|e| e.to_string())?;
    let ms = started.elapsed().as_millis();
    log::info!(
        "off probe: {} in {ms} ms",
        if r.is_some() { "found" } else { "not found" }
    );
    Ok(match r {
        Some((f, _)) => format!(
            "OFF OK in {ms} ms: {} · {:?} kcal/100 g",
            f.name, f.per_100g.kcal
        ),
        None => format!("OFF reachable in {ms} ms, product not found"),
    })
}
