//! Wren hub (W2): pairing, sync and status. The device token goes hub → here →
//! `tauri-plugin-secrets` and never reaches the webview. Nothing is sent until the phone is
//! paired, and then only to the paired hub (pinned certificate).

use crate::DbState;
use crate::habits_cmd::with;
use pulse_core::hub_client::{
    HubClient, HubError, hub_pending, hub_queued, hub_sync, is_secret_key, parse_pairing,
};
use pulse_types::{CloudProvider, HubStatus, SyncConflictEntry};
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_scanner::{Mode, ScannerExt};
use tauri_plugin_secrets::SecretsExt;

pub(crate) const URL: &str = "hub.url";
pub(crate) const FP: &str = "hub.fp";
const LAST_OK: &str = "hub.last_ok_at";
const LAST_ERR: &str = "hub.last_error";
pub(crate) const TOKEN: &str = "hub.token";

/// One hub sync at a time.
/// Held while a restore swaps the database file, and by widget reads. Unlike `SYNC_SLOT` it is
/// never held across the network, so widgets still draw during a sync.
pub(crate) static DB_SWAP: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) static SYNC_SLOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Rounds that succeeded. A caller that waited for the slot sees whether one did meanwhile.
static SYNCED: AtomicU64 = AtomicU64::new(0);

/// When `hub_tick` last synced, whether that failed, and the settings last sent.
#[derive(Default)]
pub struct HubTick(std::sync::Mutex<TickState>);

#[derive(Default)]
pub struct TickState {
    last: Option<std::time::Instant>,
    failed: bool,
    sent: Vec<(String, String)>,
}

/// Pull Wren's writes this often while the app is open (a pull with nothing new is one small request).
const PULL_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn get(app: &AppHandle, k: &str) -> Result<Option<String>, String> {
    let db = app.state::<DbState>();
    with(&db, |d| d.sync_state(k)).map(|v| v.filter(|s| !s.is_empty()))
}

fn put(app: &AppHandle, k: &str, v: &str) -> Result<(), String> {
    let db = app.state::<DbState>();
    with(&db, |d| d.set_sync_state(k, v))
}

pub(crate) fn client(app: &AppHandle) -> Result<Option<HubClient>, String> {
    let (Some(url), Some(fp)) = (get(app, URL)?, get(app, FP)?) else {
        return Ok(None);
    };
    let Some(token) = app
        .secrets()
        .get(TOKEN)
        .map_err(|_| "Couldn't read the hub token. Pair again in Settings.")?
    else {
        return Ok(None);
    };
    HubClient::new(&url, &fp, Some(token))
        .map(Some)
        .map_err(|e| e.to_string())
}

fn status(app: &AppHandle) -> Result<HubStatus, String> {
    let paired = get(app, URL)?.is_some() && app.secrets().get(TOKEN).ok().flatten().is_some();
    let last_error = get(app, LAST_ERR)?;
    let db = app.state::<DbState>();
    let conflicts = with(&db, |d| d.sync_conflicts(1000))?.len() as u32;
    let queued = match paired {
        true => hub_queued(&db).map_err(|e| e.to_string())?,
        false => 0,
    };
    let needs_pairing = [HubError::Auth, HubError::Pin]
        .iter()
        .any(|e| last_error.as_ref() == Some(&e.to_string()));
    Ok(HubStatus {
        paired,
        online: paired && last_error.is_none() && get(app, LAST_OK)?.is_some(),
        last_ok_at: get(app, LAST_OK)?,
        last_error,
        conflicts,
        queued,
        needs_pairing,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn hub_status(app: AppHandle) -> Result<HubStatus, String> {
    status(&app)
}

/// Opens the camera for the pairing QR. `None` if the user closed it.
#[tauri::command(rename_all = "snake_case")]
pub async fn hub_scan(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || app.scanner().scan(Mode::Qr))
        .await
        .map_err(|e| e.to_string())?
}

/// Pairs with the hub from a scanned or pasted pairing code, then syncs once.
#[tauri::command(rename_all = "snake_case")]
pub async fn hub_pair(
    app: AppHandle,
    code: String,
    device_name: String,
) -> Result<HubStatus, String> {
    let p = parse_pairing(&code).map_err(|e| e.to_string())?;
    let name = if device_name.trim().is_empty() {
        "Pulse phone".into()
    } else {
        device_name
    };
    let reply = HubClient::new(&p.url, &p.fingerprint, None)
        .map_err(|e| e.to_string())?
        .pair(&p.code, &name)
        .await
        .map_err(|e| match e {
            HubError::Auth => {
                "The hub didn't accept that code. It may have expired: run `pulse-hub pair` again."
                    .to_string()
            }
            e => e.to_string(),
        })?;
    app.secrets()
        .set(TOKEN, &reply.token)
        .map_err(|_| "Couldn't save the hub token in the Android Keystore.")?;
    put(&app, URL, &p.url)?;
    put(&app, FP, &p.fingerprint)?;
    put(&app, LAST_ERR, "")?;
    log::info!("hub: paired");
    crate::wren_service(&app, true);
    hub_sync_now(app).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn hub_providers(app: AppHandle) -> Result<Vec<CloudProvider>, String> {
    let hub = client(&app)?.ok_or("Pair with your hub first.")?;
    hub.providers().await.map_err(|e| e.to_string())
}

/// The key passes through to the paired hub (pinned certificate) and is not kept on the phone.
#[tauri::command(rename_all = "snake_case")]
pub async fn hub_provider_set(
    app: AppHandle,
    provider: CloudProvider,
) -> Result<Vec<CloudProvider>, String> {
    let hub = client(&app)?.ok_or("Pair with your hub first.")?;
    hub.provider_set(&provider).await.map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn hub_finance_server(app: AppHandle) -> Result<pulse_types::FinanceServer, String> {
    let hub = client(&app)?.ok_or("Pair with your hub first.")?;
    hub.finance_server().await.map_err(|e| e.to_string())
}

/// The token passes through to the paired hub and is not kept on the phone.
#[tauri::command(rename_all = "snake_case")]
pub async fn hub_finance_server_set(
    app: AppHandle,
    server: pulse_types::FinanceServer,
) -> Result<pulse_types::FinanceServer, String> {
    let hub = client(&app)?.ok_or("Pair with your hub first.")?;
    hub.finance_server_set(&server)
        .await
        .map_err(|e| e.to_string())
}

/// Opens Android's "ignore battery optimisation" prompt, so the Wren service isn't paused.
#[tauri::command(rename_all = "snake_case")]
pub fn hub_battery(app: AppHandle) {
    crate::wren_battery(&app);
}

/// Forgets the hub on this phone. Local data stays; revoke the device on the hub too.
#[tauri::command(rename_all = "snake_case")]
pub fn hub_unpair(app: AppHandle) -> Result<HubStatus, String> {
    crate::wren_service(&app, false);
    crate::wren_cmd::end_feed(&app);
    let _ = app.secrets().delete(TOKEN);
    for k in [URL, FP, LAST_OK, LAST_ERR] {
        put(&app, k, "")?;
    }
    status(&app)
}

/// Syncs if paired. Returns the status either way: an offline hub is a status, not an error.
/// Always stands for a real attempt: joins a round that is running, and starts its own if that
/// one fails (it may have begun before the network came back).
#[tauri::command(rename_all = "snake_case")]
pub async fn hub_sync_now(app: AppHandle) -> Result<HubStatus, String> {
    let before = SYNCED.load(Ordering::Acquire);
    let slot = SYNC_SLOT.lock().await;
    if SYNCED.load(Ordering::Acquire) != before {
        return status(&app);
    }
    Ok(sync_once(&app, slot).await?.0)
}

/// Called by the UI every few seconds. Syncs right after a local change (offline changes go
/// out on reconnect), and every 10 s to pull Wren's writes; after a failure it waits 10 s.
/// Returns the status and how many rows came in, or None when nothing ran.
#[tauri::command(rename_all = "snake_case")]
pub async fn hub_tick(
    app: AppHandle,
    tz: String,
    prefs: Vec<(String, String)>,
) -> Result<Option<(HubStatus, u32)>, String> {
    if get(&app, URL)?.is_none() {
        return Ok(None);
    }
    let pending = {
        let db = app.state::<DbState>();
        hub_pending(&db).map_err(|e| e.to_string())?
    };
    let due = {
        let t = app.state::<HubTick>();
        let t = t.0.lock().map_err(|_| "tick lock")?;
        match t.last {
            None => true,
            Some(at) if t.failed || !pending => at.elapsed() >= PULL_EVERY,
            Some(_) => true,
        }
    };
    if !due {
        return Ok(None);
    }
    let Ok(slot) = SYNC_SLOT.try_lock() else {
        return Ok(None); // a round is running; its caller reports it
    };
    let (status, pulled) = sync_once(&app, slot).await?;
    let ok = status.last_error.is_none();
    {
        let t = app.state::<HubTick>();
        let mut t = t.0.lock().map_err(|_| "tick lock")?;
        t.last = Some(std::time::Instant::now());
        t.failed = !ok;
    }
    if ok {
        push_settings(&app, tz, prefs).await;
    }
    Ok(Some((status, pulled)))
}

/// Sends the phone's non-secret settings when they changed since the last send.
async fn push_settings(app: &AppHandle, tz: String, prefs: Vec<(String, String)>) {
    let Ok(mut v) = ({
        let db = app.state::<DbState>();
        with(&db, |d| d.settings_all())
    }) else {
        return;
    };
    v.push(("tz".into(), tz));
    #[cfg(target_os = "android")]
    if let Ok(sample) = crate::workouts_cmd::watch_heart(app.clone(), "status".into()).await {
        if let Some(state) = sample["state"].as_str() {
            v.push(("watch.state".into(), state.to_string()));
        }
        if let Some(steps) = sample["steps"].as_u64().filter(|v| *v <= 300_000) {
            v.push(("watch.steps".into(), steps.to_string()));
        }
        if let Some(sync) = sample["transfer"].as_str() {
            v.push(("watch.transfer".into(), sync.to_string()));
        }
        if let Some(bpm) = sample["bpm"].as_u64().filter(|v| (1..=300).contains(v)) {
            v.push(("watch.bpm".into(), bpm.to_string()));
            v.push(("watch.observed_at".into(), chrono::Utc::now().to_rfc3339()));
        }
    }
    v.extend(
        prefs
            .into_iter()
            .filter(|(k, x)| k.starts_with("ui.") && x.len() <= 100),
    );
    v.retain(|(k, _)| !is_secret_key(k));
    let fresh = {
        let t = app.state::<HubTick>();
        let Ok(t) = t.0.lock() else { return };
        t.sent != v
    };
    let Ok(Some(c)) = client(app) else { return };
    if fresh && c.push_settings(&v).await.is_ok() {
        let t = app.state::<HubTick>();
        if let Ok(mut t) = t.0.lock() {
            t.sent = v;
        }
    }
}

/// One round, by whoever holds the slot.
async fn sync_once(
    app: &AppHandle,
    _slot: tokio::sync::MutexGuard<'_, ()>,
) -> Result<(HubStatus, u32), String> {
    let Some(c) = client(app)? else {
        return Ok((status(app)?, 0));
    };
    let res = {
        let db = app.state::<DbState>();
        hub_sync(&db, &c).await
    };
    let mut pulled = 0;
    match res {
        Ok(r) => {
            log::info!(
                "hub sync: pushed {} pulled {} conflicts {}",
                r.pushed,
                r.pulled,
                r.conflicts
            );
            pulled = r.pulled;
            if get(app, LAST_ERR)?.is_some() {
                let _ = crate::wren_call::<()>(app, "wake", serde_json::json!({}));
            }
            put(app, LAST_OK, &now())?;
            put(app, LAST_ERR, "")?;
            SYNCED.fetch_add(1, Ordering::Release);
        }
        Err(e) => {
            log::info!("hub sync failed: {e}");
            put(app, LAST_ERR, &e.to_string())?;
        }
    }
    Ok((status(app)?, pulled))
}

#[tauri::command(rename_all = "snake_case")]
pub fn hub_conflicts(db: State<'_, DbState>) -> Result<Vec<SyncConflictEntry>, String> {
    with(&db, |d| d.sync_conflicts(200))
}
