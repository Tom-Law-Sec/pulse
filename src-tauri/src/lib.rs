mod calendar_cmd;
mod chat_cmd;
mod data_cmd;
mod files_cmd;
mod finance_cmd;
mod garmin;
mod habits_cmd;
mod health_connect;
mod hub_cmd;
mod news_cmd;
mod notes_cmd;
mod nutrition_cmd;
mod programme_cmd;
mod voice_cmd;
mod workouts_cmd;
// Called only through JNI on Android.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod wren_bridge;
mod wren_cmd;

use std::sync::Mutex;

use pulse_core::Db;
use pulse_types::Counter;
use tauri::{AppHandle, Manager, State};

pub(crate) type DbState = Mutex<Db>;

#[tauri::command]
fn get_counter(db: State<'_, DbState>) -> Result<Counter, String> {
    db.lock()
        .map_err(|e| e.to_string())?
        .counter()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn bump_counter(db: State<'_, DbState>) -> Result<Counter, String> {
    db.lock()
        .map_err(|e| e.to_string())?
        .bump_counter()
        .map_err(|e| e.to_string())
}

/// M0 spike (e): read a picked file (a `content://` URI on Android) in Rust, copy it to the
/// cache dir, and list its tables read-only.
#[tauri::command]
fn spike_probe_sqlite(app: AppHandle, uri: String) -> Result<Vec<String>, String> {
    use std::io::Read;
    use tauri_plugin_fs::{FsExt, OpenOptions};
    // Only picker results (content:// grants) — never arbitrary paths from the webview.
    if !uri.starts_with("content://") {
        return Err("only files chosen in the system picker can be imported".into());
    }
    // shortcut: buffers up to 256 MiB in memory, stream the copy for real Gadgetbridge DBs (M4)
    const MAX: u64 = 256 * 1024 * 1024;
    let path: tauri_plugin_fs::FilePath = uri.parse().map_err(|e| format!("{e:?}"))?;
    let mut opts = OpenOptions::new();
    opts.read(true);
    let mut bytes = Vec::new();
    app.fs()
        .open(path, opts)
        .map_err(|e| format!("read failed: {e}"))?
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read failed: {e}"))?;
    if bytes.len() as u64 > MAX {
        return Err("file is larger than 256 MiB".into());
    }
    let dir = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let copy = dir.join("probe.sqlite");
    std::fs::write(&copy, &bytes).map_err(|e| e.to_string())?;
    let tables =
        pulse_core::sqlite_tables(&copy).map_err(|e| format!("not a readable SQLite file: {e}"));
    let _ = std::fs::remove_file(&copy);
    log::info!("probe: {} bytes", bytes.len());
    tables
}

/// M0 spike (c): Keystore round-trip without the secret ever reaching the webview.
#[tauri::command]
fn spike_secrets_selftest(app: AppHandle) -> Result<String, String> {
    use tauri_plugin_secrets::SecretsExt;
    let s = app.secrets();
    let value = format!("m0-{}", std::process::id());
    s.set("m0.selftest", &value)?;
    let back = s.get("m0.selftest")?;
    s.delete("m0.selftest")?;
    let gone = s.get("m0.selftest")?;
    match (back.as_deref() == Some(value.as_str()), gone.is_none()) {
        (true, true) => Ok("Keystore round-trip OK (set, get, delete)".into()),
        r => Err(format!("mismatch: read-back ok={}, deleted={}", r.0, r.1)),
    }
}

/// The Kotlin side of Wren's notifications (`WrenPlugin`): starts and stops the foreground
/// service that keeps the message stream open (D42).
fn wren_plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("wren")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            {
                let h = _api.register_android_plugin("dev.pulse.tracker", "WrenPlugin")?;
                _app.manage(WrenPlugin(h));
            }
            Ok(())
        })
        .build()
}

#[cfg(target_os = "android")]
struct WrenPlugin(tauri::plugin::PluginHandle<tauri::Wry>);

/// Starts (after pairing) or stops (unpair, wipe) the service. Not on desktop: there is no service.
pub(crate) fn wren_service(_app: &tauri::AppHandle, _start: bool) {
    #[cfg(target_os = "android")]
    if let Some(p) = _app.try_state::<WrenPlugin>() {
        let cmd = if _start { "start" } else { "stop" };
        if let Err(e) = p.0.run_mobile_plugin::<()>(cmd, ()) {
            log::warn!("wren service {cmd} failed: {e}");
        }
    }
}

/// Calls the app's Kotlin plugin (Gadgetbridge folder link, D48). Android only.
pub(crate) fn wren_call<T: serde::de::DeserializeOwned>(
    _app: &tauri::AppHandle,
    _cmd: &str,
    _args: serde_json::Value,
) -> Result<T, String> {
    #[cfg(target_os = "android")]
    {
        let p = _app
            .try_state::<WrenPlugin>()
            .ok_or("Android glue not loaded.")?;
        p.0.run_mobile_plugin::<T>(_cmd, _args)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "android"))]
    Err("Only on Android.".into())
}

pub(crate) fn wren_battery(_app: &tauri::AppHandle) {
    #[cfg(target_os = "android")]
    if let Some(p) = _app.try_state::<WrenPlugin>()
        && let Err(e) = p.0.run_mobile_plugin::<()>("battery", ())
    {
        log::warn!("battery prompt failed: {e}");
    }
}

/// The native widget screen (Settings → Widgets).
#[tauri::command]
async fn widgets_open(app: AppHandle) -> Result<(), String> {
    wren_call::<serde_json::Value>(&app, "openWidgets", serde_json::json!({})).map(|_| ())
}

/// Second line of defence behind the UI's link interception: the WebView may only ever show
/// the app itself, never a remote page (all HTTP happens in Rust).
fn nav_guard() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("nav-guard")
        .on_navigation(|_, url| {
            let ok = url.scheme() == "tauri"
                || matches!(url.host_str(), Some("tauri.localhost" | "ipc.localhost"))
                || (cfg!(debug_assertions) && url.host_str() == Some("localhost"));
            if !ok {
                log::warn!("blocked webview navigation (scheme {})", url.scheme());
            }
            ok
        })
        .build()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_secrets::init())
        .plugin(tauri_plugin_scanner::init())
        .plugin(nav_guard())
        .plugin(wren_plugin())
        .plugin(voice_cmd::plugin())
        .setup(|app| {
            if cfg!(debug_assertions) {
                app.handle().plugin(
                    tauri_plugin_log::Builder::default()
                        .level(log::LevelFilter::Info)
                        .build(),
                )?;
            }
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let db = Db::open(&dir.join("pulse.db"))?;
            log::info!(
                "db opened, schema v{}, fts5={}",
                db.schema_version()?,
                db.has_fts5()
            );
            app.manage::<DbState>(Mutex::new(db));
            app.manage(finance_cmd::ImportState::default());
            app.manage(nutrition_cmd::OffState::default());
            app.manage(workouts_cmd::GbState::default());
            app.manage(programme_cmd::ProgrammeFile::default());
            app.manage(workouts_cmd::GbAutoState::default());
            app.manage(workouts_cmd::MediaState::default());
            app.manage(calendar_cmd::SyncState::default());
            app.manage(hub_cmd::HubTick::default());
            app.manage(wren_cmd::WrenFeed::default());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_counter,
            bump_counter,
            spike_probe_sqlite,
            spike_secrets_selftest,
            data_cmd::data_state,
            widgets_open,
            chat_cmd::chat_markdown,
            chat_cmd::chat_link_open,
            wren_cmd::wren_chat,
            wren_cmd::wren_log,
            wren_cmd::wren_send,
            wren_cmd::wren_stream,
            wren_cmd::wren_answer,
            wren_cmd::ops_stop_get,
            wren_cmd::wren_access,
            wren_cmd::ops_stop_set,
            wren_cmd::wren_open_pending,
            wren_cmd::wren_on_screen,
            wren_cmd::wren_stop,
            wren_cmd::wren_regenerate,
            wren_cmd::wren_models,
            wren_cmd::wren_search,
            wren_cmd::wren_conversations,
            wren_cmd::wren_conversation_create,
            wren_cmd::wren_conversation_update,
            wren_cmd::wren_conversation_delete,
            files_cmd::chat_file_upload,
            files_cmd::chat_file_url,
            files_cmd::chat_file_save,
            voice_cmd::voice_listen,
            voice_cmd::voice_finish,
            voice_cmd::voice_cancel,
            voice_cmd::voice_say,
            voice_cmd::voice_hush,
            hub_cmd::hub_status,
            hub_cmd::hub_scan,
            hub_cmd::hub_pair,
            hub_cmd::hub_unpair,
            hub_cmd::hub_battery,
            hub_cmd::hub_providers,
            hub_cmd::hub_provider_set,
            hub_cmd::hub_finance_server,
            hub_cmd::hub_finance_server_set,
            hub_cmd::hub_sync_now,
            hub_cmd::hub_tick,
            hub_cmd::hub_conflicts,
            nutrition_cmd::barcode_scan,
            data_cmd::demo_load,
            news_cmd::news_topics,
            news_cmd::news_set_topics,
            news_cmd::news_feed,
            data_cmd::backup_export,
            data_cmd::backup_pick,
            data_cmd::backup_restore,
            data_cmd::data_wipe,
            calendar_cmd::caldav_settings,
            calendar_cmd::caldav_save,
            calendar_cmd::caldav_forget,
            calendar_cmd::caldav_test,
            calendar_cmd::calendar_sync,
            calendar_cmd::sync_status,
            calendar_cmd::sync_log,
            calendar_cmd::calendars_list,
            calendar_cmd::calendar_set,
            calendar_cmd::calendar_events,
            calendar_cmd::event_get,
            calendar_cmd::event_save,
            calendar_cmd::event_delete,
            calendar_cmd::insights,
            calendar_cmd::link_candidates,
            calendar_cmd::workout_set_duration,
            habits_cmd::habits_overview,
            habits_cmd::habit_detail,
            habits_cmd::list_habits,
            habits_cmd::create_habit,
            habits_cmd::update_habit,
            habits_cmd::archive_habit,
            habits_cmd::delete_habit,
            habits_cmd::restore_habit,
            habits_cmd::reorder_habits,
            habits_cmd::set_habit_log,
            habits_cmd::add_todo,
            habits_cmd::set_todo_done,
            habits_cmd::delete_todo,
            notes_cmd::notes_list,
            notes_cmd::notes_search,
            notes_cmd::notes_facets,
            notes_cmd::note_detail,
            notes_cmd::render_markdown,
            notes_cmd::note_create,
            notes_cmd::note_update,
            notes_cmd::note_set_pinned,
            notes_cmd::note_delete,
            notes_cmd::note_restore,
            notes_cmd::note_link,
            notes_cmd::note_unlink,
            notes_cmd::notes_linked_to,
            notes_cmd::notes_export,
            notes_cmd::dev_off_probe,
            finance_cmd::finance_setup,
            finance_cmd::finance_set_currency,
            finance_cmd::finance_month,
            finance_cmd::finance_dashboard,
            finance_cmd::tx_get,
            finance_cmd::tx_save,
            finance_cmd::tx_delete,
            finance_cmd::tx_restore,
            finance_cmd::rules_list,
            finance_cmd::rule_add,
            finance_cmd::rule_delete,
            finance_cmd::rules_apply,
            finance_cmd::import_batches,
            finance_cmd::import_undo,
            finance_cmd::csv_pick,
            finance_cmd::csv_preview,
            finance_cmd::csv_commit,
            workouts_cmd::exercises_search,
            workouts_cmd::exercise_get,
            workouts_cmd::exercise_create,
            workouts_cmd::program_parse,
            programme_cmd::program_file_pick,
            programme_cmd::program_file_input,
            programme_cmd::program_file_chat,
            programme_cmd::program_file_preview,
            programme_cmd::program_file_confirm,
            programme_cmd::program_file_cancel,
            programme_cmd::programme_status,
            programme_cmd::programme_result,
            workouts_cmd::program_save,
            workouts_cmd::programs_list,
            workouts_cmd::program_get,
            workouts_cmd::program_delete,
            workouts_cmd::schedule_set,
            workouts_cmd::session_skip,
            workouts_cmd::session_unskip,
            workouts_cmd::session_move,
            workouts_cmd::session_add,
            workouts_cmd::workout_start,
            workouts_cmd::workout_detail,
            workouts_cmd::workout_add_exercise,
            workouts_cmd::workout_remove_exercise,
            workouts_cmd::set_add,
            workouts_cmd::set_update,
            workouts_cmd::set_delete,
            workouts_cmd::workout_finish,
            workouts_cmd::workout_delete,
            workouts_cmd::workout_history,
            workouts_cmd::activity_merge,
            workouts_cmd::activity_unmerge,
            workouts_cmd::health_day,
            workouts_cmd::gb_pick,
            workouts_cmd::gb_commit,
            workouts_cmd::gb_cancel,
            workouts_cmd::gb_batches,
            workouts_cmd::watch_heart,
            workouts_cmd::watch_sync,
            workouts_cmd::health_connect,
            workouts_cmd::gb_link,
            workouts_cmd::gb_link_status,
            workouts_cmd::gb_unlink,
            workouts_cmd::gb_request_export,
            workouts_cmd::gb_auto,
            data_cmd::education_get,
            data_cmd::education_set,
            data_cmd::education_open,
            workouts_cmd::exercise_media,
            workouts_cmd::media_status,
            workouts_cmd::media_download,
            workouts_cmd::media_cancel,
            nutrition_cmd::nutrition_day,
            nutrition_cmd::food_lookup,
            nutrition_cmd::food_search_local,
            nutrition_cmd::food_search_uk,
            nutrition_cmd::food_search_online,
            nutrition_cmd::foods_quick,
            nutrition_cmd::food_get,
            nutrition_cmd::food_create_custom,
            nutrition_cmd::meal_add,
            nutrition_cmd::meal_update,
            nutrition_cmd::meal_delete,
            nutrition_cmd::meal_restore,
            nutrition_cmd::meals_copy_day,
            nutrition_cmd::targets_set,
            nutrition_cmd::off_contact,
            nutrition_cmd::off_set_contact
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
