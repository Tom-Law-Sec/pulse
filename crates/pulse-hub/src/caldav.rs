//! The hub's own CalDAV sync (Part A, D-P5), so Wren reads and edits the same calendars as the
//! phone. The account comes only from a file on the server that the user creates (mode 0600):
//! never from the phone, so a phone can't point the hub's password at another server.
//!
//! ```text
//! url=https://cloud.example.org/remote.php/dav/
//! username=me
//! password=<Nextcloud app password>
//! ca_pem_file=/path/to/ca.pem   # optional, for a private CA
//! ```

use crate::Hub;
use pulse_core::caldav::{Cond, DavClient, DavConfig, DavError};
use pulse_core::caldav_sync;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Pull changes made elsewhere this often; Wren's own calendar writes sync at once.
pub const EVERY: Duration = Duration::from_secs(300);

/// Reads the account file. Errors never include the password.
pub fn read_config(path: &Path) -> Result<DavConfig, String> {
    private_file(path)?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_config(path, &text)
}

/// Refuses a secrets file that others can read (unix only).
#[cfg_attr(not(unix), allow(unused_variables))]
pub fn private_file(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(format!(
                "{} is readable by others (mode {:o}). Run: chmod 600 {}",
                path.display(),
                mode & 0o777,
                path.display()
            ));
        }
    }
    Ok(())
}

fn parse_config(path: &Path, text: &str) -> Result<DavConfig, String> {
    let (mut url, mut username, mut password, mut ca) = (None, None, None, None);
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("{}: lines must be key=value", path.display()));
        };
        let v = v.trim().to_string();
        match k.trim() {
            "url" => url = Some(v),
            "username" => username = Some(v),
            "password" => password = Some(v),
            "ca_pem_file" => {
                ca = Some(std::fs::read_to_string(&v).map_err(|e| format!("ca_pem_file {v}: {e}"))?)
            }
            other => return Err(format!("{}: unknown key {other}", path.display())),
        }
    }
    let cfg = DavConfig {
        url: url.ok_or("url= is missing")?,
        username: username.ok_or("username= is missing")?,
        password: password.ok_or("password= is missing")?,
        ca_pem: ca,
    };
    DavClient::new(&cfg).map_err(|e| e.to_string())?; // validates the URL and CA now
    Ok(cfg)
}

/// One sync of hub.db with Nextcloud. Returns a one-line status for the log.
pub async fn sync_once(hub: &Hub, cfg: &DavConfig) -> String {
    let client = match DavClient::new(cfg) {
        Ok(c) => c,
        Err(e) => return format!("error: {e}"),
    };
    match caldav_sync::sync(&hub.db, &client).await {
        Ok(r) => format!(
            "{} pushed {} pulled {} removed {} conflicts {}",
            r.status,
            r.pushed,
            r.pulled,
            r.removed,
            r.conflicts.len()
        ),
        Err(e) => format!("error: {e}"),
    }
}

/// Syncs now, every `EVERY`, and whenever Wren changes an event.
pub async fn run(hub: Arc<Hub>, cfg: DavConfig) {
    loop {
        let s = sync_once(&hub, &cfg).await;
        eprintln!("pulse-hub: caldav {s}");
        tokio::select! {
            _ = tokio::time::sleep(EVERY) => {}
            _ = hub.caldav_kick.notified() => {}
        }
    }
}

/// What an `.ics` import did. Never holds event contents.
#[derive(Debug, Default)]
pub struct IcsReport {
    pub calendar_href: String,
    pub created_calendar: bool,
    pub created: usize,
    pub existing: usize,
    pub no_uid: usize,
    pub failed: Vec<String>,
}

/// Imports a calendar export into the Nextcloud calendar called `name`, creating it if needed
/// (a separate calendar, so the whole import can be removed in one go). Create-only: events
/// already there are left alone, so a re-run adds only what's missing.
pub async fn import_ics(cfg: &DavConfig, text: &str, name: &str) -> Result<IcsReport, String> {
    if name.is_empty()
        || name.len() > 60
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || " -_".contains(c))
    {
        return Err("The calendar name may use letters, digits, spaces, - and _ only.".into());
    }
    let c = DavClient::new(cfg).map_err(|e| e.to_string())?;
    let cals = c.discover().await.map_err(|e| e.to_string())?;
    let mut r = IcsReport::default();
    r.calendar_href = match cals.iter().find(|k| k.name == name) {
        Some(k) => k.href.clone(),
        None => {
            let first = cals
                .first()
                .ok_or("The account has no calendars to sit beside.")?;
            let home = first
                .href
                .trim_end_matches('/')
                .rsplit_once('/')
                .map(|(h, _)| h)
                .ok_or("Unexpected calendar address.")?;
            let slug: String = name
                .to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            let href = format!("{home}/{slug}/");
            c.mkcalendar(&href, name).await.map_err(|e| e.to_string())?;
            r.created_calendar = true;
            href
        }
    };
    let (objects, no_uid) = pulse_core::ical::split_objects(text);
    r.no_uid = no_uid;
    for (n, (uid, ics)) in objects.iter().enumerate() {
        let safe = uid.len() <= 200
            && uid
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "@._-".contains(c));
        let file = if safe {
            uid.clone()
        } else {
            crate::sha256_hex(uid)
        };
        match c
            .put(&format!("{}{file}.ics", r.calendar_href), ics, Cond::Create)
            .await
        {
            Ok(_) => r.created += 1,
            Err(DavError::Conflict) => r.existing += 1,
            Err(e) => r.failed.push(format!("event {}: {e}", n + 1)),
        }
    }
    Ok(r)
}
