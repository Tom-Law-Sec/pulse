//! Calendar (CalDAV), insights and cross-links. The Nextcloud app password goes UI → here →
//! `tauri-plugin-secrets` and never comes back: the UI only learns `has_password`.

use crate::DbState;
use crate::habits_cmd::with;
use chrono::NaiveDate;
use pulse_core::Source;
use pulse_core::caldav::{DavClient, DavConfig, DavError, check_url};
use pulse_core::caldav_sync;
use pulse_types::{
    CaldavInput, CaldavSettings, CalendarInfo, EntityKind, EventDetail, EventInput, EventItem,
    Insight, LinkedEntity, SyncRun, SyncStatus,
};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager, Runtime, State};
use tauri_plugin_secrets::SecretsExt;

pub(crate) const URL: &str = "caldav.url";
pub(crate) const USER: &str = "caldav.username";
pub(crate) const CA: &str = "caldav.ca_pem";
pub(crate) const SECRET: &str = "caldav.password";

/// One sync at a time.
#[derive(Default)]
pub struct SyncState(AtomicBool);

impl SyncState {
    /// Claims the sync slot; `false` if a sync is running. Release with `release`.
    pub(crate) fn claim(&self) -> bool {
        !self.0.swap(true, Ordering::SeqCst)
    }
    pub(crate) fn release(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn settings<R: Runtime>(app: &AppHandle<R>) -> Result<CaldavSettings, String> {
    let db = app.state::<DbState>();
    let get = |k| with(&db, |d| d.setting(k)).map(Option::unwrap_or_default);
    Ok(CaldavSettings {
        url: get(URL)?,
        username: get(USER)?,
        has_password: app.secrets().get(SECRET).ok().flatten().is_some(),
        has_ca: !get(CA)?.trim().is_empty(),
    })
}

/// The full config, password included. Stays in Rust.
fn config<R: Runtime>(app: &AppHandle<R>) -> Result<Option<DavConfig>, String> {
    let s = settings(app)?;
    if s.url.is_empty() || s.username.is_empty() {
        return Ok(None);
    }
    let Some(password) = app
        .secrets()
        .get(SECRET)
        .map_err(|_| "Couldn't read the saved app password. Enter it again in Settings.")?
    else {
        return Ok(None);
    };
    let db = app.state::<DbState>();
    let ca = with(&db, |d| d.setting(CA))?.filter(|c| !c.trim().is_empty());
    Ok(Some(DavConfig {
        url: s.url,
        username: s.username,
        password,
        ca_pem: ca,
    }))
}

#[tauri::command(rename_all = "snake_case")]
pub fn caldav_settings(app: AppHandle) -> Result<CaldavSettings, String> {
    settings(&app)
}

/// Saves the account. A different server or user clears the cached calendars (they belong to
/// the old account); queued edits for them are dropped with them.
#[tauri::command(rename_all = "snake_case")]
pub fn caldav_save(app: AppHandle, input: CaldavInput) -> Result<CaldavSettings, String> {
    // D33: demo events must never reach a real calendar.
    if with(&app.state::<DbState>(), |d| d.demo_active())? {
        return Err(
            "Remove the demo data first (Settings → Data), then connect your calendar.".into(),
        );
    }
    let url = check_url(&input.url)
        .map_err(|e| e.to_string())?
        .to_string();
    let user = input.username.trim();
    if user.is_empty() || user.chars().count() > 200 {
        return Err("Enter the username.".into());
    }
    if let Some(pem) = input.ca_pem.as_deref().filter(|p| !p.trim().is_empty()) {
        if pem.len() > 64 * 1024 {
            return Err("The CA certificate is too large.".into());
        }
        // Validate by building a client with it (dummy credentials; nothing is sent).
        DavClient::new(&DavConfig {
            url: url.clone(),
            username: "x".into(),
            password: "x".into(),
            ca_pem: Some(pem.to_string()),
        })
        .map_err(|e| e.to_string())?;
    }
    let before = settings(&app)?;
    let new_password = input.password.as_deref().filter(|p| !p.is_empty());
    // Never send the saved password to a different server or account.
    let moved = before.url != url || before.username != user;
    if moved && new_password.is_none() && before.has_password {
        return Err(
            "The server or username changed. Enter the app password for the new account.".into(),
        );
    }
    if let Some(p) = new_password {
        if p.len() > 1024 {
            return Err("That password is too long.".into());
        }
        app.secrets()
            .set(SECRET, p)
            .map_err(|_| "Couldn't save the app password securely.")?;
    }
    let db = app.state::<DbState>();
    with(&db, |d| {
        if before.url != url || before.username != user {
            d.calendars_replace(&[])?;
        }
        d.set_setting(URL, &url, Source::Ui)?;
        d.set_setting(USER, user, Source::Ui)?;
        if let Some(pem) = &input.ca_pem {
            d.set_setting(CA, pem.trim(), Source::Ui)?;
        }
        Ok(())
    })?;
    settings(&app)
}

/// Removes the account: password, settings and cached calendars.
#[tauri::command(rename_all = "snake_case")]
pub fn caldav_forget(app: AppHandle) -> Result<CaldavSettings, String> {
    let _ = app.secrets().delete(SECRET);
    let db = app.state::<DbState>();
    with(&db, |d| {
        d.calendars_replace(&[])?;
        for k in [URL, USER, CA] {
            d.set_setting(k, "", Source::Ui)?;
        }
        Ok(())
    })?;
    settings(&app)
}

/// "Test connection": discovery, with a precise message for each failure.
#[tauri::command(rename_all = "snake_case")]
pub async fn caldav_test(app: AppHandle) -> Result<String, String> {
    let cfg = config(&app)?.ok_or("Enter the server URL, username and app password first.")?;
    let client = DavClient::new(&cfg).map_err(|e| e.to_string())?;
    match client.discover().await {
        Ok(cals) if cals.is_empty() => Err(DavError::NotCaldav.to_string()),
        Ok(cals) => {
            let names: Vec<String> = cals.iter().map(|c| c.name.clone()).collect();
            let db = app.state::<DbState>();
            with(&db, |d| d.calendars_replace(&cals))?;
            Ok(format!(
                "Connected. Found {} calendar{}: {}.",
                cals.len(),
                if cals.len() == 1 { "" } else { "s" },
                names.join(", ")
            ))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Runs a sync if an account is set up. Returns the status either way (never an error wall).
#[tauri::command(rename_all = "snake_case")]
pub async fn calendar_sync(app: AppHandle) -> Result<SyncStatus, String> {
    let Some(cfg) = config(&app)? else {
        return status(&app, false);
    };
    let flag = app.state::<SyncState>();
    if flag.0.swap(true, Ordering::SeqCst) {
        return status(&app, true); // already running
    }
    let res = async {
        let client = DavClient::new(&cfg).map_err(|e| e.to_string())?;
        let db = app.state::<DbState>();
        caldav_sync::sync(&db, &client)
            .await
            .map_err(|e| e.to_string())
    }
    .await;
    flag.0.store(false, Ordering::SeqCst);
    if let Ok(r) = &res {
        log::info!(
            "caldav sync: {} pushed {} pulled {} removed {} conflicts {}",
            r.status,
            r.pushed,
            r.pulled,
            r.removed,
            r.conflicts.len()
        );
    }
    res?;
    status(&app, true)
}

fn status(app: &AppHandle, configured: bool) -> Result<SyncStatus, String> {
    let s = settings(app)?;
    let db = app.state::<DbState>();
    let mut st = with(&db, |d| d.sync_status(configured))?;
    st.needs_password = !s.url.is_empty() && !s.username.is_empty() && !s.has_password;
    Ok(st)
}

#[tauri::command(rename_all = "snake_case")]
pub fn sync_status(app: AppHandle) -> Result<SyncStatus, String> {
    let s = settings(&app)?;
    status(&app, !s.url.is_empty() && s.has_password)
}

#[tauri::command(rename_all = "snake_case")]
pub fn sync_log(db: State<'_, DbState>) -> Result<Vec<SyncRun>, String> {
    with(&db, |d| d.sync_runs(100))
}

#[tauri::command(rename_all = "snake_case")]
pub fn calendars_list(db: State<'_, DbState>) -> Result<Vec<CalendarInfo>, String> {
    with(&db, |d| d.calendars())
}

#[tauri::command(rename_all = "snake_case")]
pub fn calendar_set(
    db: State<'_, DbState>,
    id: String,
    enabled: bool,
    default: bool,
) -> Result<Vec<CalendarInfo>, String> {
    with(&db, |d| {
        d.calendar_set(&id, enabled, default)?;
        d.calendars()
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn calendar_events(
    db: State<'_, DbState>,
    from: String,
    to: String,
    tz: String,
) -> Result<Vec<EventItem>, String> {
    with(&db, |d| d.events_in_range(&from, &to, &tz))
}

#[tauri::command(rename_all = "snake_case")]
pub fn event_get(db: State<'_, DbState>, id: String, tz: String) -> Result<EventDetail, String> {
    with(&db, |d| d.event_detail(&id, &tz))
}

/// Saves locally (queued); the UI then calls `calendar_sync`.
#[tauri::command(rename_all = "snake_case")]
pub fn event_save(
    db: State<'_, DbState>,
    id: Option<String>,
    input: EventInput,
    tz: String,
) -> Result<String, String> {
    with(&db, |d| match id {
        Some(id) => d.event_update(&id, &input, &tz).map(|()| id),
        None => d.event_create(&input, &tz),
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn event_delete(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.event_delete(&id))
}

#[tauri::command(rename_all = "snake_case")]
pub fn insights(db: State<'_, DbState>, today: NaiveDate) -> Result<Vec<Insight>, String> {
    with(&db, |d| d.insights(today))
}

#[tauri::command(rename_all = "snake_case")]
pub fn link_candidates(
    db: State<'_, DbState>,
    kind: EntityKind,
    query: String,
) -> Result<Vec<LinkedEntity>, String> {
    with(&db, |d| d.link_candidates(kind, &query))
}

#[tauri::command(rename_all = "snake_case")]
pub fn workout_set_duration(
    db: State<'_, DbState>,
    id: String,
    minutes: u32,
) -> Result<pulse_types::WorkoutSummary, String> {
    with(&db, |d| {
        d.set_workout_duration(&id, minutes, Source::Ui)?;
        d.workout_summary(&id)
    })
}
