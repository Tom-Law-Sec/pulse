//! Settings → Data: demo data, full backup, restore and "Delete all data" (brief §9.9, D33-D34).

use std::path::PathBuf;

use crate::DbState;
use crate::calendar_cmd::{CA, SECRET, SyncState, URL, USER};
use crate::habits_cmd::with;
use pulse_core::backup::inspect_backup;
use pulse_types::{BackupInfo, DataState};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_secrets::SecretsExt;

/// Pre-restore backups kept in app-private storage (newest first).
const KEEP_BACKUPS: usize = 3;

fn live_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|_| "No data folder.")?
        .join("pulse.db"))
}

fn backups_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|_| "No data folder.")?
        .join("backups"))
}

// ---- Education (Vela Notebook link) ----

const EDU_KEY: &str = "education.vela_url";

/// Checks an address the user typed: HTTPS, a host, no credentials, at most 300 characters.
fn edu_url(s: &str) -> Result<String, String> {
    let s = s.trim();
    let u = tauri::Url::parse(s).map_err(|_| "That isn't a web address.")?;
    if u.scheme() != "https" || u.host_str().is_none() || s.len() > 300 {
        return Err("Use an address starting with https://".into());
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("Leave the login out of the address.".into());
    }
    Ok(u.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn education_get(db: State<'_, DbState>) -> Result<Option<String>, String> {
    Ok(with(&db, |d| d.setting(EDU_KEY))?.filter(|s| !s.is_empty()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn education_set(db: State<'_, DbState>, url: String) -> Result<String, String> {
    let url = if url.trim().is_empty() {
        String::new()
    } else {
        edu_url(&url)?
    };
    with(&db, |d| {
        d.set_setting(EDU_KEY, &url, pulse_core::Source::Ui)
    })?;
    Ok(url)
}

/// Opens the saved address inside Pulse, in its own native WebView screen (D50); Pulse's webview never loads it.
#[tauri::command(rename_all = "snake_case")]
pub async fn education_open(app: AppHandle) -> Result<(), String> {
    let url = {
        let db = app.state::<DbState>();
        with(&db, |d| d.setting(EDU_KEY))?
            .filter(|s| !s.is_empty())
            .ok_or("Add your Vela Notebook address first.")?
    };
    let url = edu_url(&url)?;
    tauri::async_runtime::spawn_blocking(move || {
        crate::wren_call::<()>(&app, "openNotebook", serde_json::json!({ "url": url }))
    })
    .await
    .map_err(|_| "internal error".to_string())?
}

#[cfg(test)]
mod tests {
    #[test]
    fn education_address_is_checked() {
        assert!(super::edu_url("https://vela.home.arpa/notebook/").is_ok());
        assert!(super::edu_url("http://example.org").is_err());
        assert!(super::edu_url("javascript:alert(1)").is_err());
        assert!(super::edu_url("https://me:pw@vela.home.arpa/").is_err());
        assert!(super::edu_url("file:///sdcard/x").is_err());
    }
}

/// The picked backup, copied here before it is checked and restored.
fn staged_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_cache_dir().map_err(|_| "No cache folder.")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't prepare the cache: {e}"))?;
    Ok(dir.join("restore.db"))
}

#[tauri::command(rename_all = "snake_case")]
pub fn data_state(db: State<'_, DbState>) -> Result<DataState, String> {
    with(&db, |d| d.data_state())
}

/// Release builds too: it refuses any database that already holds the user's own data.
#[tauri::command(rename_all = "snake_case")]
pub fn demo_load(db: State<'_, DbState>, tz: String) -> Result<(), String> {
    if tz.is_empty() || tz.len() > 64 {
        return Err("The device time zone looks wrong.".into());
    }
    let now = chrono::Utc::now();
    let today = chrono::Local::now().date_naive();
    with(&db, |d| d.load_demo(today, now, &tz))?;
    log::info!("demo data loaded");
    Ok(())
}

/// Asks where to save, then writes a snapshot of the whole database there.
/// `Ok(None)` = the user cancelled.
#[tauri::command(rename_all = "snake_case")]
pub async fn backup_export(app: AppHandle) -> Result<Option<u64>, String> {
    use std::io::Write;
    use tauri_plugin_dialog::{DialogExt, FilePath};
    use tauri_plugin_fs::{FsExt, OpenOptions};

    let name = format!(
        "pulse-backup-{}.db",
        chrono::Local::now().format("%Y-%m-%d")
    );
    let Some(path) = app
        .dialog()
        .file()
        .set_file_name(&name)
        .add_filter("Pulse backup", &["db"])
        .blocking_save_file()
    else {
        return Ok(None);
    };
    // D13: on Android, write only to a grant the system picker just gave us.
    if cfg!(target_os = "android") && !matches!(&path, FilePath::Url(u) if u.scheme() == "content")
    {
        return Err("Choose a location in the system file picker.".into());
    }
    let snap = staged_path(&app)?.with_file_name("export.db");
    {
        let db = app.state::<DbState>();
        with(&db, |d| d.backup_to(&snap))?;
    }
    let res = (|| {
        let mut src = std::fs::File::open(&snap)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        let mut out = app.fs().open(path, opts)?;
        let n = std::io::copy(&mut src, &mut out)?;
        out.flush()?;
        Ok::<_, std::io::Error>(n)
    })();
    let _ = std::fs::remove_file(&snap);
    let n = res.map_err(|e| format!("Couldn't save the backup: {e}"))?;
    log::info!("backup exported, {n} bytes");
    Ok(Some(n))
}

/// Opens the picker, copies the file to the cache and checks it. Nothing is restored yet.
#[tauri::command(rename_all = "snake_case")]
pub async fn backup_pick(app: AppHandle) -> Result<Option<BackupInfo>, String> {
    use tauri_plugin_dialog::{DialogExt, FilePath};
    use tauri_plugin_fs::{FsExt, OpenOptions};

    let staged = staged_path(&app)?;
    let _ = std::fs::remove_file(&staged);
    let Some(path) = app.dialog().file().blocking_pick_file() else {
        return Ok(None);
    };
    if cfg!(target_os = "android") && !matches!(&path, FilePath::Url(u) if u.scheme() == "content")
    {
        return Err("Choose the file in the system file picker.".into());
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    let mut src = app
        .fs()
        .open(path, opts)
        .map_err(|e| format!("Couldn't open the file: {e}"))?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut out =
            std::fs::File::create(&staged).map_err(|e| format!("Couldn't copy the file: {e}"))?;
        std::io::copy(&mut src, &mut out).map_err(|e| format!("Couldn't read the file: {e}"))?;
        drop(out);
        inspect_backup(&staged).map(Some).map_err(|e| {
            let _ = std::fs::remove_file(&staged);
            e.to_string()
        })
    })
    .await
    .map_err(|_| "The restore stopped unexpectedly.".to_string())?
}

/// Runs `f` with the sync slot held, so no sync writes into a database being swapped.
fn without_sync<T>(app: &AppHandle, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let _slot = crate::hub_cmd::SYNC_SLOT
        .try_lock()
        .map_err(|_| "Sync in progress. Try again shortly.")?;
    let _swap = crate::hub_cmd::DB_SWAP
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let flag = app.state::<SyncState>();
    if !flag.claim() {
        return Err("A calendar sync is running. Try again in a moment.".into());
    }
    let r = f();
    flag.release();
    r
}

/// Restores the file `backup_pick` checked. Makes a pre-restore backup first; if the swap
/// fails, puts that backup back.
#[tauri::command(rename_all = "snake_case")]
pub fn backup_restore(app: AppHandle) -> Result<(), String> {
    let staged = staged_path(&app)?;
    inspect_backup(&staged).map_err(|e| e.to_string())?;
    let live = live_path(&app)?;
    let dir = backups_dir(&app)?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Couldn't prepare the backup folder: {e}"))?;
    let pre = dir.join(format!(
        "pre-restore-{}.db",
        chrono::Utc::now().format("%Y%m%d-%H%M%S")
    ));
    without_sync(&app, || {
        let db = app.state::<DbState>();
        let mut g = db
            .lock()
            .map_err(|_| "The app hit an internal error. Restart it.".to_string())?;
        // URL, username and trusted CA together decide where the password may be sent.
        let account = |d: &pulse_core::Db| -> Result<[Option<String>; 3], String> {
            let get = |k| d.setting(k).map_err(|e| e.to_string());
            Ok([get(URL)?, get(USER)?, get(CA)?])
        };
        let before = account(&g)?;
        // Everything that decides where the hub token goes: address and pinned certificate.
        let hub = |d: &pulse_core::Db| {
            [crate::hub_cmd::URL, crate::hub_cmd::FP].map(|k| d.sync_state(k).ok().flatten())
        };
        let hub_before = hub(&g);
        g.backup_to(&pre).map_err(|e| {
            format!("Couldn't make the safety backup, so nothing was restored. {e}")
        })?;
        if let Err(e) = g.replace_with(&live, Some(&staged)) {
            log::warn!("restore failed, putting the pre-restore backup back");
            g.replace_with(&live, Some(&pre)).map_err(|e2| {
                format!("Restore failed ({e}) and the previous data couldn't be reopened ({e2}). Restart the app.")
            })?;
            return Err(format!("Restore failed; your previous data is back. {e}"));
        }
        // The saved app password belongs to the old account. Never send it to another server.
        if account(&g)? != before {
            let _ = app.secrets().delete(SECRET);
        }
        // Same for the hub token: keep it only if the restored data is paired with the same hub.
        if hub(&g) != hub_before {
            crate::wren_service(&app, false);
            let _ = app.secrets().delete(crate::hub_cmd::TOKEN);
        }
        Ok(())
    })?;
    let _ = std::fs::remove_file(&staged);
    prune_backups(&dir);
    log::info!("backup restored");
    Ok(())
}

fn prune_backups(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "db"))
        .collect();
    files.sort(); // names carry a sortable timestamp
    let excess = files.len().saturating_sub(KEEP_BACKUPS);
    for f in &files[..excess] {
        let _ = std::fs::remove_file(f);
    }
}

/// Deletes everything: the database (a fresh one replaces it), safety backups and the saved
/// calendar password. Nothing is sent to the calendar server. `confirm` must be "DELETE"
/// unless the data is demo data.
#[tauri::command(rename_all = "snake_case")]
pub fn data_wipe(app: AppHandle, confirm: String) -> Result<(), String> {
    let demo = with(&app.state::<DbState>(), |d| d.demo_active())?;
    if !demo && confirm.trim() != "DELETE" {
        return Err("Type DELETE to confirm.".into());
    }
    let live = live_path(&app)?;
    without_sync(&app, || {
        let db = app.state::<DbState>();
        let mut g = db
            .lock()
            .map_err(|_| "The app hit an internal error. Restart it.".to_string())?;
        g.replace_with(&live, None).map_err(|e| e.to_string())
    })?;
    let _ = app.secrets().delete(SECRET);
    // The new database isn't paired; drop the token. The hub keeps its copy until revoked.
    crate::wren_service(&app, false);
    let _ = app.secrets().delete(crate::hub_cmd::TOKEN);
    if let Ok(dir) = backups_dir(&app) {
        let _ = std::fs::remove_dir_all(dir);
    }
    log::info!("all data deleted (demo: {demo})");
    Ok(())
}
