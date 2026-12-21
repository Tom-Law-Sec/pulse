//! CalDAV sync engine (D29).
//!
//! 1. Discover calendars (every run: new server-side calendars appear; settings are kept).
//! 2. Push the offline queue: creates (`If-None-Match: *`), updates and deletes (`If-Match`).
//!    A `412 Precondition Failed` is resolved last-write-wins: the server copy's LAST-MODIFIED
//!    (or DTSTAMP) against the time of the local change. The loser is overwritten and the
//!    conflict is logged in `sync_runs`.
//! 3. Pull each enabled calendar: sync-collection with the stored token; otherwise, if the ctag
//!    changed (or there's none), compare every ETag. Changed objects come in multiget batches.
//!
//! The database lock is never held across a network call.

use crate::caldav::{Cond, DavClient, DavError, Delta};
use crate::calendar::PendingEvent;
use crate::{Db, Error, ical};
use pulse_types::SyncConflict;
use std::sync::Mutex;

#[derive(Debug)]
enum E {
    Dav(DavError),
    Db(Error),
}

impl From<DavError> for E {
    fn from(e: DavError) -> Self {
        E::Dav(e)
    }
}

impl From<Error> for E {
    fn from(e: Error) -> Self {
        E::Db(e)
    }
}

fn with<T>(db: &Mutex<Db>, f: impl FnOnce(&mut Db) -> Result<T, Error>) -> Result<T, Error> {
    let mut g = db
        .lock()
        .map_err(|_| Error::Invalid("The database is busy. Try again.".into()))?;
    f(&mut g)
}

/// What one sync did. Also stored in `sync_runs`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SyncReport {
    /// ok | offline | error | partial
    pub status: String,
    pub error: Option<String>,
    pub pushed: u32,
    pub pulled: u32,
    pub removed: u32,
    pub conflicts: Vec<SyncConflict>,
    /// Per-item failures that didn't stop the run.
    pub item_errors: Vec<String>,
}

pub async fn sync(db: &Mutex<Db>, client: &DavClient) -> Result<SyncReport, Error> {
    let run = with(db, |d| d.sync_run_start())?;
    let mut r = SyncReport::default();
    let res = run_all(db, client, &mut r).await;
    match res {
        Ok(()) if r.item_errors.is_empty() => r.status = "ok".into(),
        Ok(()) => {
            r.status = "partial".into();
            r.error = Some(r.item_errors.join("; "));
        }
        Err(E::Dav(e)) if e.is_offline() => {
            r.status = "offline".into();
            r.error = Some(e.to_string());
        }
        Err(E::Dav(e)) => {
            r.status = "error".into();
            r.error = Some(e.to_string());
        }
        Err(E::Db(e)) => {
            r.status = "error".into();
            r.error = Some(e.to_string());
        }
    }
    with(db, |d| {
        d.sync_run_finish(
            &run,
            &r.status,
            r.error.as_deref(),
            r.pushed,
            r.pulled,
            r.removed,
            &r.conflicts,
        )
    })?;
    Ok(r)
}

async fn run_all(db: &Mutex<Db>, client: &DavClient, r: &mut SyncReport) -> Result<(), E> {
    // Every run, so calendars made on the server later (a web import, a new list) show up.
    // An empty answer is never trusted: it would remove every calendar and its events.
    let cals = client.discover().await?;
    if !cals.is_empty() {
        with(db, |d| d.calendars_replace(&cals))?;
    }
    for ev in with(db, |d| d.pending_events())? {
        match push_one(db, client, &ev, r).await {
            Ok(()) => {}
            Err(E::Dav(e)) if e.is_offline() || e == DavError::Auth => return Err(E::Dav(e)),
            Err(E::Dav(e)) => r.item_errors.push(format!("\"{}\": {e}", ev.summary)),
            Err(e) => return Err(e),
        }
    }
    let mut rediscovered = false;
    for (id, href, ctag, token) in with(db, |d| d.calendars_to_sync())? {
        match pull_one(db, client, &id, &href, ctag, token, r).await {
            Ok(()) => {}
            Err(E::Dav(DavError::NotFound)) if !rediscovered => {
                // The calendar was removed or renamed on the server: refresh the list once.
                rediscovered = true;
                let cals = client.discover().await?;
                with(db, |d| d.calendars_replace(&cals))?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

async fn etag_after_put(
    client: &DavClient,
    href: &str,
    etag: Option<String>,
) -> Result<Option<String>, E> {
    match etag {
        Some(e) => Ok(Some(e)),
        // Some servers send no ETag on PUT (they changed the text): read it back.
        None => Ok(client.get(href).await?.and_then(|(e, _)| e)),
    }
}

async fn push_one(
    db: &Mutex<Db>,
    client: &DavClient,
    ev: &PendingEvent,
    r: &mut SyncReport,
) -> Result<(), E> {
    let res = match ev.state.as_str() {
        "pending_create" => client
            .put(&ev.href, &ev.ical_raw, Cond::Create)
            .await
            .map(Some),
        "pending_update" | "conflict" => match &ev.etag {
            Some(tag) => client
                .put(&ev.href, &ev.ical_raw, Cond::Match(tag))
                .await
                .map(Some),
            None => Err(DavError::Conflict),
        },
        "pending_delete" => client
            .delete(&ev.href, ev.etag.as_deref().unwrap_or("*"))
            .await
            .map(|()| None),
        _ => return Ok(()),
    };
    match res {
        Ok(Some(etag)) => {
            let etag = etag_after_put(client, &ev.href, etag).await?;
            with(db, |d| d.event_mark_synced(&ev.id, etag.as_deref()))?;
            r.pushed += 1;
        }
        Ok(None) => {
            with(db, |d| d.event_purge(&ev.id))?;
            r.pushed += 1;
        }
        Err(DavError::NotFound) if ev.state == "pending_update" => {
            // Deleted on the server while we edited: our edit is newer, so send it as new.
            let etag = client.put(&ev.href, &ev.ical_raw, Cond::Create).await?;
            let etag = etag_after_put(client, &ev.href, etag).await?;
            with(db, |d| d.event_mark_synced(&ev.id, etag.as_deref()))?;
            r.pushed += 1;
        }
        Err(DavError::Conflict) => resolve(db, client, ev, r).await?,
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// Last-write-wins after a 412.
async fn resolve(
    db: &Mutex<Db>,
    client: &DavClient,
    ev: &PendingEvent,
    r: &mut SyncReport,
) -> Result<(), E> {
    let deleting = ev.state == "pending_delete";
    let Some((server_etag, server_text)) = client.get(&ev.href).await? else {
        // Gone on the server: a delete is done; an edit or create is sent fresh.
        if deleting {
            with(db, |d| d.event_purge(&ev.id))?;
        } else {
            let etag = client.put(&ev.href, &ev.ical_raw, Cond::Create).await?;
            let etag = etag_after_put(client, &ev.href, etag).await?;
            with(db, |d| d.event_mark_synced(&ev.id, etag.as_deref()))?;
        }
        r.pushed += 1;
        return Ok(());
    };
    let server_at = ical::master(&server_text).and_then(|m| m.changed_at());
    // No timestamp on the server copy: ours is the only dated change, so it wins.
    let phone_wins = match (ev.changed_at, server_at) {
        (Some(local), Some(server)) => local > server,
        (_, None) => true,
        (None, Some(_)) => false,
    };
    let what = if deleting {
        "deleted on this phone"
    } else {
        "edited on this phone"
    };
    if phone_wins {
        let tag = server_etag.clone().unwrap_or_else(|| "*".into());
        if deleting {
            client.delete(&ev.href, &tag).await?;
            with(db, |d| d.event_purge(&ev.id))?;
        } else {
            let etag = client
                .put(&ev.href, &ev.ical_raw, Cond::Match(&tag))
                .await?;
            let etag = etag_after_put(client, &ev.href, etag).await?;
            with(db, |d| d.event_mark_synced(&ev.id, etag.as_deref()))?;
        }
        r.pushed += 1;
    } else {
        with(db, |d| {
            d.event_take_server(&ev.id, server_etag.as_deref(), &server_text)
        })?;
        r.pulled += 1;
    }
    r.conflicts.push(SyncConflict {
        summary: ev.summary.clone(),
        kept: if phone_wins { "phone" } else { "server" }.into(),
        detail: format!(
            "Changed on the server and {what}. Kept the newer {} version.",
            if phone_wins { "phone" } else { "server" }
        ),
    });
    Ok(())
}

async fn pull_one(
    db: &Mutex<Db>,
    client: &DavClient,
    cal_id: &str,
    href: &str,
    old_ctag: Option<String>,
    token: Option<String>,
    r: &mut SyncReport,
) -> Result<(), E> {
    if let Some(t) = token.as_deref() {
        match client.sync_collection(href, Some(t)).await {
            Ok(delta) => {
                apply(db, client, cal_id, href, &delta, r).await?;
                with(db, |d| {
                    d.calendar_tokens_set(cal_id, old_ctag.as_deref(), delta.token.as_deref())
                })?;
                return Ok(());
            }
            Err(DavError::TokenInvalid) => {} // fall back to a full comparison
            Err(e) => return Err(e.into()),
        }
    }
    let (ctag, new_token) = client.ctag(href).await?;
    if token.is_none() && ctag.is_some() && ctag == old_ctag {
        return Ok(());
    }
    let remote = client.list_etags(href).await?;
    let local = with(db, |d| d.event_etags(cal_id))?;
    let mut delta = Delta {
        token: new_token,
        ..Delta::default()
    };
    for (h, e) in &remote {
        let same = local
            .iter()
            .any(|(lh, le, _)| lh == h && le.as_deref() == Some(e.as_str()));
        if !same {
            delta.changed.push((h.clone(), e.clone()));
        }
    }
    let own = client.url(href)?;
    for (lh, le, _) in &local {
        let on_server = remote.iter().any(|(h, _)| {
            h == lh
                || client.url(h).ok().map(|u| u.path().to_string())
                    == client.url(lh).ok().map(|u| u.path().to_string())
        });
        // Never-sent events have no ETag: they aren't missing from the server, just new.
        if le.is_some()
            && !on_server
            && client
                .url(lh)
                .is_ok_and(|u| u.path().starts_with(own.path()))
        {
            delta.removed.push(lh.clone());
        }
    }
    apply(db, client, cal_id, href, &delta, r).await?;
    with(db, |d| {
        d.calendar_tokens_set(cal_id, ctag.as_deref(), delta.token.as_deref())
    })?;
    Ok(())
}

async fn apply(
    db: &Mutex<Db>,
    client: &DavClient,
    cal_id: &str,
    cal_href: &str,
    delta: &Delta,
    r: &mut SyncReport,
) -> Result<(), E> {
    let local = with(db, |d| d.event_etags(cal_id))?;
    let wanted: Vec<String> = delta
        .changed
        .iter()
        .filter(|(h, e)| {
            !local
                .iter()
                .any(|(lh, le, _)| lh == h && le.as_deref() == Some(e.as_str()))
        })
        .map(|(h, _)| h.clone())
        .collect();
    if !wanted.is_empty() {
        for (h, e, text) in client.multiget(cal_href, &wanted).await? {
            if with(db, |d| d.event_apply_remote(cal_id, &h, &e, &text))? {
                r.pulled += 1;
            }
        }
    }
    for h in &delta.removed {
        if with(db, |d| d.event_remove_remote(h))? {
            r.removed += 1;
        }
    }
    Ok(())
}
