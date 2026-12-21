//! Thin wrappers around the pulse-core workouts API: exercise library, programs, schedules,
//! session logging, the Health day, and the Gadgetbridge import.
//!
//! A picked Gadgetbridge file is streamed to the app cache (exports can be hundreds of MB) and
//! read off the main thread; the parsed data waits in `GbState` between preview and commit, and
//! the cache copies are deleted after commit or cancel.

use crate::DbState;
use crate::finance_cmd::display_name;
use crate::habits_cmd::with;
use chrono::{NaiveDate, Utc};
use pulse_core::gadgetbridge::{self, GbData};
use pulse_core::{Source, StartFrom};
use pulse_types::{
    Exercise, ExerciseFilter, ExerciseInput, ExerciseSummary, Feel, GbPreview, GbResult, HealthDay,
    ImportBatch, ParsedProgram, Program, ProgramInput, ScheduleInput, ScheduledSession, SetInput,
    WorkoutDetail, WorkoutSchedule, WorkoutSummary,
};
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};

// ---- exercise library ----

#[tauri::command(rename_all = "snake_case")]
pub fn exercises_search(
    db: State<'_, DbState>,
    filter: ExerciseFilter,
) -> Result<Vec<ExerciseSummary>, String> {
    with(&db, |d| d.exercises(&filter))
}

#[tauri::command(rename_all = "snake_case")]
pub fn exercise_get(db: State<'_, DbState>, id: String) -> Result<Exercise, String> {
    with(&db, |d| d.exercise(&id))
}

#[tauri::command(rename_all = "snake_case")]
pub fn exercise_create(db: State<'_, DbState>, input: ExerciseInput) -> Result<Exercise, String> {
    with(&db, |d| d.create_exercise(&input, Source::Ui))
}

// ---- programs and schedules ----

#[tauri::command(rename_all = "snake_case")]
pub fn program_parse(db: State<'_, DbState>, text: String) -> Result<ParsedProgram, String> {
    with(&db, |d| d.parse_program(&text))
}

#[tauri::command(rename_all = "snake_case")]
pub fn program_save(db: State<'_, DbState>, input: ProgramInput) -> Result<String, String> {
    with(&db, |d| d.save_program(&input, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn programs_list(db: State<'_, DbState>) -> Result<Vec<Program>, String> {
    with(&db, |d| d.programs())
}

#[tauri::command(rename_all = "snake_case")]
pub fn program_get(db: State<'_, DbState>, id: String) -> Result<Program, String> {
    with(&db, |d| d.program(&id))
}

#[tauri::command(rename_all = "snake_case")]
pub fn program_delete(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.delete_program(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn schedule_set(
    db: State<'_, DbState>,
    input: ScheduleInput,
) -> Result<WorkoutSchedule, String> {
    with(&db, |d| d.set_schedule(&input, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn session_skip(db: State<'_, DbState>, session: ScheduledSession) -> Result<(), String> {
    with(&db, |d| d.skip_session(&session, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn session_unskip(db: State<'_, DbState>, session: ScheduledSession) -> Result<(), String> {
    with(&db, |d| d.unskip_session(&session, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn session_move(
    db: State<'_, DbState>,
    session: ScheduledSession,
    to: NaiveDate,
) -> Result<(), String> {
    with(&db, |d| d.move_session(&session, to, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn session_add(db: State<'_, DbState>, day_id: String, date: NaiveDate) -> Result<(), String> {
    with(&db, |d| d.add_session(&day_id, date, Source::Ui))
}

// ---- logging ----

/// Starts (or resumes) a workout from a scheduled session, a program day, or empty.
#[tauri::command(rename_all = "snake_case")]
pub fn workout_start(
    db: State<'_, DbState>,
    session: Option<ScheduledSession>,
    day_id: Option<String>,
    date: NaiveDate,
) -> Result<String, String> {
    let from = match (&session, &day_id) {
        (Some(s), _) => StartFrom::Session(s),
        (None, Some(d)) => StartFrom::Day(d),
        (None, None) => StartFrom::Empty,
    };
    with(&db, |d| d.start_workout(from, date, Utc::now(), Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn workout_detail(db: State<'_, DbState>, id: String) -> Result<WorkoutDetail, String> {
    with(&db, |d| d.workout_detail(&id))
}

#[tauri::command(rename_all = "snake_case")]
pub fn workout_add_exercise(
    db: State<'_, DbState>,
    workout_id: String,
    exercise_id: String,
) -> Result<(), String> {
    with(&db, |d| {
        d.add_exercise_to_workout(&workout_id, &exercise_id, Source::Ui)
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn workout_remove_exercise(
    db: State<'_, DbState>,
    workout_id: String,
    exercise_id: String,
) -> Result<(), String> {
    with(&db, |d| {
        d.remove_exercise_from_workout(&workout_id, &exercise_id, Source::Ui)
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_add(
    db: State<'_, DbState>,
    workout_id: String,
    exercise_id: String,
    warmup: bool,
) -> Result<String, String> {
    with(&db, |d| {
        d.add_set(&workout_id, &exercise_id, warmup, Source::Ui)
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_update(db: State<'_, DbState>, id: String, input: SetInput) -> Result<(), String> {
    with(&db, |d| d.update_set(&id, &input, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_delete(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.delete_set(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn workout_finish(
    db: State<'_, DbState>,
    id: String,
    feel: Feel,
) -> Result<WorkoutSummary, String> {
    with(&db, |d| {
        d.finish_workout(&id, &feel, Utc::now(), Source::Ui)
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn workout_delete(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.delete_workout(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn workout_history(db: State<'_, DbState>) -> Result<Vec<WorkoutSummary>, String> {
    with(&db, |d| d.workout_history(100))
}

#[tauri::command(rename_all = "snake_case")]
pub fn activity_merge(
    db: State<'_, DbState>,
    activity_id: String,
    workout_id: String,
) -> Result<(), String> {
    with(&db, |d| {
        d.merge_activity(&activity_id, &workout_id, Source::Ui)
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn activity_unmerge(db: State<'_, DbState>, activity_id: String) -> Result<(), String> {
    with(&db, |d| d.unmerge_activity(&activity_id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn health_day(db: State<'_, DbState>, date: NaiveDate) -> Result<HealthDay, String> {
    with(&db, |d| d.health_day(date))
}

// ---- Gadgetbridge ----

/// The picked file's parsed data and cache copies, between preview and commit.
#[derive(Default)]
pub struct GbState(Mutex<Option<(String, GbData, Vec<PathBuf>)>>);

fn clear(st: &GbState) {
    if let Some((_, _, files)) = st.0.lock().ok().and_then(|mut g| g.take()) {
        for f in files {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Opens the system picker (no type filter: Android has no MIME type for a bare `Gadgetbridge`
/// file), streams the file to the cache, and reads it off the main thread.
/// `utc_offset_s` is the device's offset east of UTC, from the webview's clock.
#[tauri::command(rename_all = "snake_case")]
pub async fn gb_pick(app: AppHandle, utc_offset_s: i32) -> Result<Option<GbPreview>, String> {
    use tauri_plugin_dialog::{DialogExt, FilePath};
    use tauri_plugin_fs::{FsExt, OpenOptions};

    if !(-14 * 3600..=14 * 3600).contains(&utc_offset_s) {
        return Err("The device time zone looks wrong.".into());
    }
    clear(&app.state::<GbState>());
    let Some(path) = app.dialog().file().blocking_pick_file() else {
        return Ok(None);
    };
    if cfg!(target_os = "android") && !matches!(&path, FilePath::Url(u) if u.scheme() == "content")
    {
        return Err("Choose the file in the system file picker.".into());
    }
    let name = display_name(&path);
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|_| "No cache folder.")?
        .join("gadgetbridge");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't prepare the cache: {e}"))?;
    let mut opts = OpenOptions::new();
    opts.read(true);
    let mut src = app
        .fs()
        .open(path, opts)
        .map_err(|e| format!("Couldn't open the file: {e}"))?;
    let app2 = app.clone();
    let (preview_data, files) = tauri::async_runtime::spawn_blocking(move || {
        let copy = dir.join("picked");
        let mut out =
            std::fs::File::create(&copy).map_err(|e| format!("Couldn't copy the file: {e}"))?;
        let bytes = std::io::copy(&mut src, &mut out)
            .map_err(|e| format!("Couldn't read the file: {e}"))?;
        drop(out);
        if bytes <= 4 * 1024 * 1024 {
            let raw = std::fs::read(&copy).map_err(|_| "Cannot read the selected file.")?;
            if raw.get(8..12) == Some(b".FIT") {
                let _ = std::fs::remove_file(&copy);
                return crate::garmin::decode(&raw, utc_offset_s).map(|d| (d, vec![]));
            }
        }
        let mut files = vec![copy.clone()];
        let db_path = match gadgetbridge::prepare(&copy, &dir) {
            Ok(p) => p,
            Err(e) => {
                let _ = std::fs::remove_file(&copy);
                return Err(e.to_string());
            }
        };
        if db_path != copy {
            files.push(db_path.clone());
        }
        let data = gadgetbridge::read(&db_path, utc_offset_s).map_err(|e| {
            for f in &files {
                let _ = std::fs::remove_file(f);
            }
            e.to_string()
        })?;
        log::info!(
            "gadgetbridge picked: {bytes} bytes, {} activities, {} step days, {} other tables",
            data.activities.len(),
            data.daily_steps.len(),
            data.other_tables.len()
        );
        Ok::<_, String>((data, files))
    })
    .await
    .map_err(|_| "The import stopped unexpectedly.".to_string())??;
    let preview = {
        let db = app2.state::<DbState>();
        with(&db, |d| d.gb_preview(&preview_data, &name))?
    };
    *app2
        .state::<GbState>()
        .0
        .lock()
        .map_err(|_| "internal error")? = Some((name, preview_data, files));
    Ok(Some(preview))
}

#[tauri::command(rename_all = "snake_case")]
pub fn gb_commit(db: State<'_, DbState>, st: State<'_, GbState>) -> Result<GbResult, String> {
    let r = {
        let g = st.0.lock().map_err(|_| "internal error")?;
        let (name, data, _) = g.as_ref().ok_or("Pick the file again.")?;
        with(&db, |d| d.gb_commit(data, name, Source::Import))?
    };
    clear(&st);
    Ok(r)
}

#[tauri::command(rename_all = "snake_case")]
pub fn gb_cancel(st: State<'_, GbState>) {
    clear(&st);
}

#[tauri::command(rename_all = "snake_case")]
pub fn gb_batches(db: State<'_, DbState>) -> Result<Vec<ImportBatch>, String> {
    with(&db, |d| d.import_batches("gadgetbridge"))
}

// ---- Gadgetbridge auto-import (D48) ----

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct GbLinkStatus {
    pub linked: bool,
    #[serde(default)]
    pub folder: Option<String>,
    /// When an automatic import last found something new (UTC).
    #[serde(default)]
    pub last_import: Option<String>,
}

const SIG_KEY: &str = "gadgetbridge.export_sig";
const LAST_KEY: &str = "gadgetbridge.last_import";
const FOLDER_KEY: &str = "gadgetbridge.folder";
/// How often the linked export is checked while the app is open.
const EVERY: std::time::Duration = std::time::Duration::from_secs(55);

/// When `gb_auto` last looked, so the UI can call it freely.
#[derive(Default)]
pub struct GbAutoState(Mutex<Option<std::time::Instant>>);

async fn plugin<T: serde::de::DeserializeOwned + Send + 'static>(
    app: &AppHandle,
    cmd: &'static str,
    args: serde_json::Value,
) -> Result<T, String> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || crate::wren_call::<T>(&app, cmd, args))
        .await
        .map_err(|_| "internal error".to_string())?
}

/// Picks Gadgetbridge's auto-export folder (Android keeps read access).
#[tauri::command(rename_all = "snake_case")]
pub async fn gb_link(app: AppHandle) -> Result<GbLinkStatus, String> {
    let s: GbLinkStatus = plugin(&app, "gbPick", serde_json::json!({})).await?;
    if s.linked {
        // Reaches the hub's device_settings, so Wren knows the watch link is on.
        let db = app.state::<DbState>();
        with(&db, |d| {
            d.set_setting(
                FOLDER_KEY,
                s.folder.as_deref().unwrap_or("linked"),
                Source::Ui,
            )
        })?;
    }
    *app.state::<GbAutoState>()
        .0
        .lock()
        .map_err(|_| "internal error")? = None; // check soon
    Ok(s)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn gb_link_status(app: AppHandle) -> Result<GbLinkStatus, String> {
    let mut s: GbLinkStatus = plugin(&app, "gbStatus", serde_json::json!({}))
        .await
        .unwrap_or_default();
    let db = app.state::<DbState>();
    s.last_import = with(&db, |d| d.setting(LAST_KEY))?;
    Ok(s)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn gb_unlink(app: AppHandle) -> Result<(), String> {
    plugin::<()>(&app, "gbUnlink", serde_json::json!({})).await?;
    let db = app.state::<DbState>();
    with(&db, |d| {
        d.set_setting(SIG_KEY, "", Source::Ui)?;
        d.set_setting(FOLDER_KEY, "", Source::Ui)
    })
}

/// Asks Gadgetbridge to write a fresh export (needs its Intent API on).
#[tauri::command(rename_all = "snake_case")]
pub async fn gb_request_export(app: AppHandle) -> Result<(), String> {
    plugin::<()>(&app, "gbRequestExport", serde_json::json!({})).await
}

#[derive(serde::Deserialize)]
struct Fetched {
    state: String,
}

/// Imports the linked export when it changed. Throttled just below the one-minute poll interval unless `force`. Returns the
/// result when something was read, None when there was nothing to do.
#[tauri::command(rename_all = "snake_case")]
pub async fn gb_auto(
    app: AppHandle,
    utc_offset_s: i32,
    force: bool,
) -> Result<Option<GbResult>, String> {
    if !(-14 * 3600..=14 * 3600).contains(&utc_offset_s) {
        return Err("The device time zone looks wrong.".into());
    }
    {
        let st = app.state::<GbAutoState>();
        let mut last = st.0.lock().map_err(|_| "internal error")?;
        if !force && last.is_some_and(|t| t.elapsed() < EVERY) {
            return Ok(None);
        }
        *last = Some(std::time::Instant::now());
    }
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|_| "No cache folder.")?
        .join("gadgetbridge");
    let dest = dir.join("auto");
    let sig = {
        let db = app.state::<DbState>();
        with(&db, |d| d.setting(SIG_KEY))?
    };
    let f: Fetched = plugin(
        &app,
        "gbFetch",
        serde_json::json!({ "dest": dest.to_string_lossy(), "sig": sig }),
    )
    .await?;
    let Some(new_sig) = f.state.strip_prefix("copied:").map(str::to_string) else {
        return match f.state.as_str() {
            "missing" => Err("No Gadgetbridge export (Gadgetbridge, Gadgetbridge.db or .zip) in the linked folder yet. Turn on database auto-export in Gadgetbridge.".into()),
            "too_big" => Err("The Gadgetbridge export is over 2 GB, so Pulse didn't read it.".into()),
            _ => Ok(None), // unlinked, or unchanged
        };
    };
    let data = tauri::async_runtime::spawn_blocking(move || {
        let db_path = gadgetbridge::prepare(&dest, &dir).map_err(|e| e.to_string());
        let out = db_path.and_then(|p| {
            let r = gadgetbridge::read(&p, utc_offset_s).map_err(|e| e.to_string());
            if p != dest {
                let _ = std::fs::remove_file(&p);
            }
            r
        });
        let _ = std::fs::remove_file(&dest);
        out
    })
    .await
    .map_err(|_| "The import stopped unexpectedly.".to_string())??;
    let db = app.state::<DbState>();
    // shortcut: an undone auto import comes back with the next changed export (gb_commit
    // re-adds deleted rows); give gb_commit a keep-deleted mode like ImportMeta (D45) if
    // people undo auto imports.
    let r = with(&db, |d| {
        d.gb_commit(&data, "Gadgetbridge (auto)", Source::Import)
    })?;
    with(&db, |d| {
        d.set_setting(SIG_KEY, &new_sig, Source::Import)?;
        d.set_setting(
            LAST_KEY,
            &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            Source::Import,
        )
    })?;
    log::info!(
        "gadgetbridge auto: {} activities, {} step days, {} health values",
        r.added,
        r.step_days,
        r.health_days
    );
    Ok(Some(r))
}

// ---- exercise media ----

/// Folder the media pack downloads into (app data, not cache: the user chose to download it).
pub(crate) fn media_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|_| "No data folder.")?
        .join("exercise-media"))
}

/// Downloaded images of an exercise as `data:` URLs (CSP allows only `self` and `data:`).
/// Empty when the media pack isn't downloaded. Paths come from the bundled snapshot and are
/// checked to stay inside the media folder.
#[tauri::command(rename_all = "snake_case")]
pub fn exercise_media(
    app: AppHandle,
    db: State<'_, DbState>,
    id: String,
) -> Result<Vec<String>, String> {
    use base64::Engine;
    let e = with(&db, |d| d.exercise(&id))?;
    let dir = media_dir(&app)?;
    Ok(e.images
        .iter()
        .filter(|p| {
            p.ends_with(".jpg")
                && !p.contains("..")
                && !p.starts_with(['/', '\\'])
                && !p.contains(':')
        })
        .filter_map(|p| std::fs::read(dir.join(p)).ok())
        .filter(|b| b.starts_with(&[0xFF, 0xD8]))
        .map(|b| {
            format!(
                "data:image/jpeg;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(b)
            )
        })
        .collect())
}

// ---- media pack ----

/// Download progress; the download itself runs as a background task.
#[derive(Default)]
pub struct MediaState {
    running: std::sync::atomic::AtomicBool,
    cancel: std::sync::atomic::AtomicBool,
    failed: std::sync::atomic::AtomicUsize,
    error: Mutex<Option<String>>,
}

fn media_counts(app: &AppHandle) -> Result<(Vec<String>, usize), String> {
    let paths = {
        let db = app.state::<DbState>();
        with(&db, |d| d.media_paths())?
    };
    let dir = media_dir(app)?;
    let have = paths.iter().filter(|p| dir.join(p).is_file()).count();
    Ok((paths, have))
}

#[tauri::command(rename_all = "snake_case")]
pub fn media_status(app: AppHandle) -> Result<pulse_types::MediaStatus, String> {
    use std::sync::atomic::Ordering::Relaxed;
    let (paths, have) = media_counts(&app)?;
    let st = app.state::<MediaState>();
    let avg = pulse_core::media::AVG_IMAGE_BYTES;
    Ok(pulse_types::MediaStatus {
        total: paths.len(),
        downloaded: have,
        est_total_bytes: paths.len() as u64 * avg,
        est_remaining_bytes: (paths.len() - have) as u64 * avg,
        running: st.running.load(Relaxed),
        failed: st.failed.load(Relaxed),
        error: st.error.lock().ok().and_then(|e| e.clone()),
    })
}

/// Starts downloading the missing images (explicit user action only). Returns at once.
#[tauri::command(rename_all = "snake_case")]
pub fn media_download(app: AppHandle) -> Result<(), String> {
    use std::sync::atomic::Ordering::Relaxed;
    let st = app.state::<MediaState>();
    if st.running.swap(true, Relaxed) {
        return Ok(());
    }
    st.cancel.store(false, Relaxed);
    st.failed.store(0, Relaxed);
    if let Ok(mut e) = st.error.lock() {
        *e = None;
    }
    let (paths, _) = media_counts(&app).inspect_err(|_| st.running.store(false, Relaxed))?;
    let dir = media_dir(&app).inspect_err(|_| st.running.store(false, Relaxed))?;
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        let st = app2.state::<MediaState>();
        let client = pulse_core::media::MediaClient::new();
        let mut done = 0usize;
        // shortcut: one request at a time (~100 MB takes a few minutes), add a small pool if it's too slow
        if let Ok(client) = client {
            for p in paths.iter().filter(|p| !dir.join(p).is_file()) {
                if st.cancel.load(Relaxed) {
                    break;
                }
                match client.fetch(p, &dir).await {
                    Ok(_) => done += 1,
                    Err(e) => {
                        let n = st.failed.fetch_add(1, Relaxed) + 1;
                        if let Ok(mut g) = st.error.lock() {
                            *g = Some(e.to_string());
                        }
                        // Stop after repeated failures (offline): don't hammer the host.
                        if n >= 5 {
                            break;
                        }
                    }
                }
            }
        }
        log::info!("media pack: {done} images downloaded");
        st.running.store(false, Relaxed);
    });
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub fn media_cancel(st: State<'_, MediaState>) {
    st.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Only a local user gesture may start discovery. Device identifiers never cross IPC.
#[tauri::command(rename_all = "snake_case")]
pub async fn watch_heart(app: AppHandle, action: String) -> Result<serde_json::Value, String> {
    if !matches!(action.as_str(), "status" | "start" | "direct" | "stop") {
        return Err("Unknown watch action".into());
    }
    plugin(&app, "watchHeart", serde_json::json!({"action":action})).await
}

/// Consume complete files only. The Android receiver publishes them by atomic rename.
/// Step totals are cumulative, never deltas. One batch per poll, with the usual undo.
#[tauri::command(rename_all = "snake_case")]
pub async fn watch_sync(app: AppHandle, utc_offset_s: i32) -> Result<Option<GbResult>, String> {
    if !(-50400..=50400).contains(&utc_offset_s) {
        return Err("Invalid time zone.".into());
    }
    let sample = watch_heart(app.clone(), "status".into()).await?;
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|_| "No cache folder.")?
        .join("pulse-watch");
    tauri::async_runtime::spawn_blocking(move || {
        let mut data = GbData {
            devices: 1,
            sample_tables: vec!["Garmin FIT".into()],
            ..Default::default()
        };
        let day = (Utc::now() + chrono::Duration::seconds(utc_offset_s.into())).date_naive();
        if let Some(bpm) = sample["bpm"].as_u64().filter(|n| (1..=300).contains(n)) {
            data.health.push((day, "watch_last_hr".into(), bpm as f64));
        }
        if let Some(steps) = sample["steps"]
            .as_i64()
            .filter(|n| (0..=300000).contains(n))
        {
            data.daily_steps.push((day, steps));
        }
        let mut files = vec![];
        let mut rejected = false;
        if dir.is_dir() {
            for entry in std::fs::read_dir(dir)
                .map_err(|_| "Cannot read the watch cache.")?
                .flatten()
                .take(16)
            {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("fit") {
                    continue;
                }
                let bytes = std::fs::read(&path).map_err(|_| "Cannot read a workout.")?;
                match crate::garmin::decode(&bytes, utc_offset_s) {
                    Ok(d) => {
                        data.activities.extend(d.activities);
                        data.health.extend(d.health);
                    }
                    Err(_) => rejected = true,
                }
                files.push(path);
            }
        }
        if files.is_empty() && data.daily_steps.is_empty() && data.health.is_empty() {
            return Ok(None);
        }
        data.activities.sort_by_key(|a| a.start_ms);
        data.activities.dedup_by_key(|a| a.start_ms);
        let result = with(&app.state::<DbState>(), |db| {
            db.gb_commit(&data, "Garmin direct", Source::Import)
        })?;
        for file in files {
            let _ = std::fs::remove_file(file);
        }
        if rejected {
            return Err(
                "A watch file was incomplete or unsupported. Check workout history.".to_string(),
            );
        }
        Ok(Some(result))
    })
    .await
    .map_err(|_| "Watch import interrupted.".to_string())?
}

#[tauri::command]
pub async fn health_connect(app: AppHandle, action: String) -> Result<serde_json::Value, String> {
    use crate::health_connect::Snapshot;
    if !matches!(
        action.as_str(),
        "status" | "samsung" | "garmin" | "off" | "sync" | "settings" | "auto"
    ) {
        return Err("Unknown health action.".into());
    }
    let snapshot: Snapshot =
        plugin(&app, "healthConnect", serde_json::json!({"action":action})).await?;
    let mut result = serde_json::json!({"source":snapshot.source,"status":snapshot.status,"grants":snapshot.grants,"sessions":snapshot.sessions.len(),"days":snapshot.days.len()});
    if snapshot.status == "ready" && matches!(action.as_str(), "sync" | "auto") {
        let name = match snapshot.source.as_str() {
            "samsung" => "Samsung Health",
            "garmin" => "Garmin Connect",
            _ => return Err("Choose a health source.".into()),
        };
        let data = snapshot.data();
        if !data.activities.is_empty() || !data.daily_steps.is_empty() || !data.health.is_empty() {
            let r = with(&app.state::<DbState>(), |db| {
                db.gb_commit(&data, name, Source::Import)
            })?;
            result["changed"] = serde_json::json!(r.added + r.step_days + r.health_days);
        }
    }
    Ok(result)
}
