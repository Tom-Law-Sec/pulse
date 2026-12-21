//! Calendar storage: calendars, cached events with an offline queue (`sync_state`), sync runs.
//!
//! The CalDAV object text (`ical_raw`) is the source of truth for an event. Columns next to it
//! (summary, day range) are a cache for listing. `first_day`/`last_day` are UTC dates; queries
//! widen the range by a day and then compute exact local occurrences from `ical_raw`, so a
//! time-zone change never needs a rewrite. Recurring events are read-only in v1 (brief §9.6).

use crate::db::{Op, Source, log_change, new_id, now_utc};
use crate::ical::{self, EventFields, When};
use crate::{Db, Error};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;
use pulse_types::{
    CalendarInfo, EventDetail, EventInput, EventItem, SyncConflict, SyncRun, SyncStatus,
};
use rusqlite::{OptionalExtension, params};

const FAR_FUTURE: &str = "9999-12-31";

/// (calendar id, href, ctag, sync token).
pub type SyncTarget = (String, String, Option<String>, Option<String>);
/// (event id, calendar id, calendar name, colour, ical text, sync state, recurring).
type EventRow = (String, String, String, Option<String>, String, String, bool);

/// The device's IANA zone from the UI; UTC if unknown.
pub fn zone(name: &str) -> Tz {
    name.parse().unwrap_or(chrono_tz::UTC)
}

/// Cache columns derived from an object's text.
pub(crate) struct Derived {
    pub uid: String,
    pub summary: String,
    pub location: String,
    pub all_day: bool,
    pub recurring: bool,
    pub first_day: String,
    pub last_day: String,
    pub last_modified: Option<String>,
}

pub(crate) fn derive(raw: &str) -> Option<Derived> {
    let m = ical::master(raw)?;
    let start = m.start.clone()?;
    let end = m.end_or_default()?;
    let recurring = m.rrule.is_some()
        || ical::parse_events(raw).len() > 1
        || m.ex_rdates.iter().any(|l| l.starts_with("RDATE"));
    let day = |w: &When| match w {
        When::Date(d) => *d,
        w => w.to_utc(chrono_tz::UTC).date_naive(),
    };
    let first = day(&start);
    let last = match &end {
        When::Date(d) => (*d - Duration::days(1)).max(first),
        w => day(w).max(first),
    };
    Some(Derived {
        uid: m.uid.clone(),
        summary: m.summary.clone(),
        location: m.location.clone(),
        all_day: start.is_date(),
        recurring,
        first_day: first.to_string(),
        last_day: if recurring {
            FAR_FUTURE.into()
        } else {
            last.to_string()
        },
        last_modified: m.changed_at().map(|d| d.to_rfc3339()),
    })
}

fn parse_date(s: &str, what: &str) -> Result<NaiveDate, Error> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
        .map_err(|_| Error::Invalid(format!("Pick a {what} date.")))
}

fn parse_time(s: &str, what: &str) -> Result<NaiveTime, Error> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M")
        .map_err(|_| Error::Invalid(format!("Pick a {what} time.")))
}

/// Validates the editor input into iCalendar fields. Timed events use the device zone's TZID.
pub fn fields(input: &EventInput, tz: Tz) -> Result<EventFields, Error> {
    let summary = input.summary.trim();
    if summary.is_empty() {
        return Err(Error::Invalid("Give the event a title.".into()));
    }
    if summary.chars().count() > 500 || input.location.chars().count() > 500 {
        return Err(Error::Invalid(
            "Title and place are limited to 500 characters.".into(),
        ));
    }
    let sd = parse_date(&input.start_date, "start")?;
    let ed = parse_date(&input.end_date, "end")?;
    let (start, end) = if input.all_day {
        if ed < sd {
            return Err(Error::Invalid("The event ends before it starts.".into()));
        }
        (When::Date(sd), When::Date(ed + Duration::days(1)))
    } else {
        let s = sd.and_time(parse_time(&input.start_time, "start")?);
        let e = ed.and_time(parse_time(&input.end_time, "end")?);
        if e < s {
            return Err(Error::Invalid("The event ends before it starts.".into()));
        }
        let tzid = Some(tz.name().to_string());
        (
            When::Local {
                dt: s,
                tzid: tzid.clone(),
            },
            When::Local { dt: e, tzid },
        )
    };
    Ok(EventFields {
        summary: summary.to_string(),
        location: input.location.trim().to_string(),
        start,
        end,
    })
}

/// A row as the sync engine needs it.
#[derive(Debug, Clone)]
pub struct PendingEvent {
    pub id: String,
    pub calendar_id: String,
    pub href: String,
    pub etag: Option<String>,
    pub ical_raw: String,
    pub summary: String,
    pub state: String,
    pub changed_at: Option<DateTime<Utc>>,
}

impl Db {
    // ------------------------------------------------------------ calendars

    /// Replaces the calendar list after discovery. New calendars start enabled; one becomes the
    /// default if none is. Calendars gone from the server are removed with their events.
    pub fn calendars_replace(
        &mut self,
        remote: &[crate::caldav::RemoteCalendar],
    ) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let existing: Vec<(String, String)> = {
            let mut st = tx.prepare("SELECT id, href FROM calendars WHERE deleted_at IS NULL")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?
        };
        for c in remote {
            match existing.iter().find(|(_, h)| *h == c.href) {
                Some((id, _)) => {
                    tx.execute(
                        "UPDATE calendars SET name = ?2, color = ?3, updated_at = ?4 WHERE id = ?1 AND (name IS NOT ?2 OR color IS NOT ?3)",
                        params![id, c.name, c.color, now],
                    )?;
                }
                None => {
                    let id = new_id();
                    tx.execute(
                        "INSERT INTO calendars (id, href, name, color, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                        params![id, c.href, c.name, c.color, now],
                    )?;
                    log_change(&tx, "calendars", &id, Op::Insert, Source::Caldav)?;
                }
            }
        }
        for (id, href) in &existing {
            if !remote.iter().any(|c| &c.href == href) {
                tx.execute(
                    "UPDATE calendars SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                    params![id, now],
                )?;
                tx.execute(
                    "UPDATE events SET deleted_at = ?2, updated_at = ?2 WHERE calendar_id = ?1 AND deleted_at IS NULL",
                    params![id, now],
                )?;
                log_change(&tx, "calendars", id, Op::Delete, Source::Caldav)?;
            }
        }
        let has_default: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM calendars WHERE deleted_at IS NULL AND is_default = 1)",
            [],
            |r| r.get(0),
        )?;
        if !has_default {
            tx.execute(
                "UPDATE calendars SET is_default = 1 WHERE id = (SELECT id FROM calendars WHERE deleted_at IS NULL ORDER BY created_at, name LIMIT 1)",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn calendars(&self) -> Result<Vec<CalendarInfo>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, name, color, enabled, is_default FROM calendars WHERE deleted_at IS NULL ORDER BY name",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok(CalendarInfo {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    color: r.get(2)?,
                    enabled: r.get(3)?,
                    is_default: r.get(4)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// Show/hide a calendar, or make it the default for new events (which also shows it).
    pub fn calendar_set(&mut self, id: &str, enabled: bool, default: bool) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        if default {
            tx.execute(
                "UPDATE calendars SET is_default = 0 WHERE is_default = 1",
                [],
            )?;
        }
        let n = tx.execute(
            "UPDATE calendars SET enabled = ?2, is_default = CASE WHEN ?3 THEN 1 ELSE is_default END, updated_at = ?4 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, enabled || default, default, now],
        )?;
        if n == 0 {
            return Err(Error::NotFound("calendar"));
        }
        log_change(&tx, "calendars", id, Op::Update, Source::Ui)?;
        tx.commit()?;
        Ok(())
    }

    /// (href, ctag, sync_token) of enabled calendars, for the sync engine.
    pub fn calendars_to_sync(&self) -> Result<Vec<SyncTarget>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, href, ctag, sync_token FROM calendars WHERE deleted_at IS NULL AND enabled = 1",
        )?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn calendar_tokens_set(
        &mut self,
        id: &str,
        ctag: Option<&str>,
        token: Option<&str>,
    ) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE calendars SET ctag = ?2, sync_token = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, ctag, token, now_utc()],
        )?;
        log_change(&tx, "calendars", id, Op::Update, Source::Caldav)?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------------ events: reads

    /// Occurrences overlapping local dates `from..=to`, in `tz`, from enabled calendars.
    pub fn events_in_range(&self, from: &str, to: &str, tz: &str) -> Result<Vec<EventItem>, Error> {
        let (from, to, tz) = (parse_date(from, "start")?, parse_date(to, "end")?, zone(tz));
        let mut st = self.conn.prepare(
            "SELECT e.id, e.calendar_id, c.name, c.color, e.ical_raw, e.sync_state, e.recurring
             FROM events e JOIN calendars c ON c.id = e.calendar_id
             WHERE e.deleted_at IS NULL AND c.deleted_at IS NULL AND c.enabled = 1
               AND e.sync_state != 'pending_delete'
               AND e.first_day <= ?2 AND e.last_day >= ?1",
        )?;
        let rows: Vec<EventRow> = st
            .query_map(
                params![
                    (from - Duration::days(1)).to_string(),
                    (to + Duration::days(1)).to_string()
                ],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for (id, cal, cal_name, color, raw, state, recurring) in rows {
            for o in ical::occurrences(&raw, from, to, tz) {
                let hm = |d: DateTime<Utc>| d.with_timezone(&tz).format("%H:%M").to_string();
                out.push(EventItem {
                    id: id.clone(),
                    calendar_id: cal.clone(),
                    calendar_name: cal_name.clone(),
                    color: color.clone(),
                    summary: if o.summary.is_empty() {
                        "(No title)".into()
                    } else {
                        o.summary
                    },
                    location: o.location,
                    all_day: o.all_day,
                    first_day: o.first_day.to_string(),
                    last_day: o.last_day.to_string(),
                    start_hm: if o.all_day {
                        String::new()
                    } else {
                        hm(o.start_utc)
                    },
                    end_hm: if o.all_day {
                        String::new()
                    } else {
                        hm(o.end_utc)
                    },
                    start_utc: o.start_utc.to_rfc3339(),
                    recurring: recurring || o.recurring,
                    pending: state != "synced",
                });
            }
        }
        out.sort_by(|a, b| {
            (&a.first_day, !a.all_day, &a.start_utc, &a.summary).cmp(&(
                &b.first_day,
                !b.all_day,
                &b.start_utc,
                &b.summary,
            ))
        });
        Ok(out)
    }

    pub fn event_detail(&self, id: &str, tz: &str) -> Result<EventDetail, Error> {
        let tz = zone(tz);
        let (cal, cal_name, raw, state, recurring): (String, String, String, String, bool) = self
            .conn
            .query_row(
                "SELECT e.calendar_id, c.name, e.ical_raw, e.sync_state, e.recurring FROM events e JOIN calendars c ON c.id = e.calendar_id
                 WHERE e.id = ?1 AND e.deleted_at IS NULL AND e.sync_state != 'pending_delete'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?
            .ok_or(Error::NotFound("event"))?;
        let m = ical::master(&raw).ok_or_else(|| Error::Corrupt("event text".into()))?;
        let start = m
            .start
            .clone()
            .ok_or_else(|| Error::Corrupt("event start".into()))?;
        let end = m.end_or_default().unwrap_or(start.clone());
        let local = |w: &When| w.to_utc(tz).with_timezone(&tz).naive_local();
        let input = match (&start, &end) {
            (When::Date(s), When::Date(e)) => EventInput {
                calendar_id: cal,
                summary: m.summary.clone(),
                location: m.location.clone(),
                all_day: true,
                start_date: s.to_string(),
                start_time: String::new(),
                end_date: (*e - Duration::days(1)).max(*s).to_string(),
                end_time: String::new(),
            },
            _ => {
                let (s, e) = (local(&start), local(&end));
                EventInput {
                    calendar_id: cal,
                    summary: m.summary.clone(),
                    location: m.location.clone(),
                    all_day: false,
                    start_date: s.date().to_string(),
                    start_time: s.format("%H:%M").to_string(),
                    end_date: e.date().to_string(),
                    end_time: e.format("%H:%M").to_string(),
                }
            }
        };
        Ok(EventDetail {
            id: id.to_string(),
            input,
            recurring,
            pending: state != "synced",
            calendar_name: cal_name,
        })
    }

    // ------------------------------------------------------------ events: local edits (queued)

    fn calendar_href(&self, id: &str) -> Result<String, Error> {
        self.conn
            .query_row(
                "SELECT href FROM calendars WHERE id = ?1 AND deleted_at IS NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound("calendar"))
    }

    fn write_event(
        tx: &rusqlite::Transaction,
        id: &str,
        raw: &str,
        state: &str,
        now: &str,
    ) -> Result<(), Error> {
        let d = derive(raw).ok_or_else(|| Error::Invalid("That event can't be read.".into()))?;
        tx.execute(
            "UPDATE events SET ical_raw = ?2, summary = ?3, location = ?4, all_day = ?5, recurring = ?6,
             first_day = ?7, last_day = ?8, last_modified = ?9, sync_state = ?10, updated_at = ?11 WHERE id = ?1",
            params![
                id,
                raw,
                d.summary,
                d.location,
                d.all_day,
                d.recurring,
                d.first_day,
                d.last_day,
                d.last_modified,
                state,
                now
            ],
        )?;
        Ok(())
    }

    /// Creates an event locally (queued as `pending_create`). Returns its id.
    pub fn event_create(&mut self, input: &EventInput, tz: &str) -> Result<String, Error> {
        self.event_create_as(input, tz, Source::Ui)
    }

    pub fn event_create_as(
        &mut self,
        input: &EventInput,
        tz: &str,
        source: Source,
    ) -> Result<String, Error> {
        let f = fields(input, zone(tz))?;
        let cal_href = self.calendar_href(&input.calendar_id)?;
        let (id, uid, now) = (new_id(), format!("{}@pulse", new_id()), now_utc());
        let raw = ical::new_event(&uid, &f, Utc::now());
        let href = format!("{}/{uid}.ics", cal_href.trim_end_matches('/'));
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO events (id, calendar_id, uid, href, ical_raw, first_day, last_day, sync_state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, '', '', 'pending_create', ?6, ?6)",
            params![id, input.calendar_id, uid, href, raw, now],
        )?;
        Self::write_event(&tx, &id, &raw, "pending_create", &now)?;
        log_change(&tx, "events", &id, Op::Insert, source)?;
        tx.commit()?;
        Ok(id)
    }

    fn event_row(&self, id: &str) -> Result<(String, String, bool), Error> {
        self.conn
            .query_row(
                "SELECT ical_raw, sync_state, recurring FROM events WHERE id = ?1 AND deleted_at IS NULL AND sync_state != 'pending_delete'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound("event"))
    }

    /// Edits a single (non-recurring) event; queued as `pending_update` unless never sent.
    /// Moving it to another calendar isn't supported in v1.
    pub fn event_update(&mut self, id: &str, input: &EventInput, tz: &str) -> Result<(), Error> {
        self.event_update_as(id, input, tz, Source::Ui)
    }

    pub fn event_update_as(
        &mut self,
        id: &str,
        input: &EventInput,
        tz: &str,
        source: Source,
    ) -> Result<(), Error> {
        let (raw, state, recurring) = self.event_row(id)?;
        if recurring {
            return Err(Error::Invalid(
                "Repeating events are read-only in Pulse. Edit them in Nextcloud.".into(),
            ));
        }
        let f = fields(input, zone(tz))?;
        let raw = ical::edit_event(&raw, &f, Utc::now());
        let state = if state == "pending_create" {
            "pending_create"
        } else {
            "pending_update"
        };
        let now = now_utc();
        let tx = self.conn.transaction()?;
        Self::write_event(&tx, id, &raw, state, &now)?;
        log_change(&tx, "events", id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes locally; queued as `pending_delete` unless it was never sent.
    pub fn event_delete(&mut self, id: &str) -> Result<(), Error> {
        self.event_delete_as(id, Source::Ui)
    }

    pub fn event_delete_as(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let (_, state, recurring) = self.event_row(id)?;
        if recurring {
            return Err(Error::Invalid(
                "Repeating events are read-only in Pulse. Delete them in Nextcloud.".into(),
            ));
        }
        let now = now_utc();
        let tx = self.conn.transaction()?;
        if state == "pending_create" {
            tx.execute(
                "UPDATE events SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
        } else {
            tx.execute(
                "UPDATE events SET sync_state = 'pending_delete', last_modified = ?2, updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
        }
        log_change(&tx, "events", id, Op::Delete, source)?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------------ sync engine support

    pub fn pending_events(&self) -> Result<Vec<PendingEvent>, Error> {
        let mut st = self.conn.prepare(
            "SELECT e.id, e.calendar_id, e.href, e.etag, e.ical_raw, e.summary, e.sync_state, e.last_modified
             FROM events e JOIN calendars c ON c.id = e.calendar_id
             WHERE e.deleted_at IS NULL AND c.deleted_at IS NULL AND e.sync_state != 'synced'
             ORDER BY e.updated_at",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok(PendingEvent {
                    id: r.get(0)?,
                    calendar_id: r.get(1)?,
                    href: r.get(2)?,
                    etag: r.get(3)?,
                    ical_raw: r.get(4)?,
                    summary: r.get(5)?,
                    state: r.get(6)?,
                    changed_at: r
                        .get::<_, Option<String>>(7)?
                        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                        .map(|d| d.with_timezone(&Utc)),
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn pending_count(&self) -> Result<u32, Error> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM events e JOIN calendars c ON c.id = e.calendar_id
             WHERE e.deleted_at IS NULL AND c.deleted_at IS NULL AND e.sync_state != 'synced'",
            [],
            |r| r.get(0),
        )?)
    }

    /// (href → etag) of synced events in a calendar, for ETag comparison.
    pub fn event_etags(
        &self,
        calendar_id: &str,
    ) -> Result<Vec<(String, Option<String>, String)>, Error> {
        let mut st = self.conn.prepare(
            "SELECT href, etag, sync_state FROM events WHERE calendar_id = ?1 AND deleted_at IS NULL",
        )?;
        let rows = st
            .query_map([calendar_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// Stores the server's copy. Rows with local changes still queued are left alone (the push
    /// step resolves them). Returns false when skipped or unreadable.
    pub fn event_apply_remote(
        &mut self,
        calendar_id: &str,
        href: &str,
        etag: &str,
        raw: &str,
    ) -> Result<bool, Error> {
        let Some(d) = derive(raw) else {
            return Ok(false);
        };
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT id, sync_state FROM events WHERE href = ?1 AND deleted_at IS NULL",
                [href],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let id = match row {
            Some((_, state)) if state != "synced" => return Ok(false),
            Some((id, _)) => id,
            None => {
                let id = new_id();
                tx.execute(
                    "INSERT INTO events (id, calendar_id, uid, href, ical_raw, first_day, last_day, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, '', '', ?6, ?6)",
                    params![id, calendar_id, d.uid, href, raw, now],
                )?;
                log_change(&tx, "events", &id, Op::Insert, Source::Caldav)?;
                id
            }
        };
        Self::write_event(&tx, &id, raw, "synced", &now)?;
        tx.execute(
            "UPDATE events SET etag = ?2 WHERE id = ?1",
            params![id, etag],
        )?;
        log_change(&tx, "events", &id, Op::Update, Source::Caldav)?;
        tx.commit()?;
        Ok(true)
    }

    /// The server deleted it. Rows with local edits queued stay (they'll be re-created).
    pub fn event_remove_remote(&mut self, href: &str) -> Result<bool, Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let id: Option<String> = tx
            .query_row(
                "SELECT id FROM events WHERE href = ?1 AND deleted_at IS NULL AND sync_state IN ('synced', 'pending_delete')",
                [href],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(false);
        };
        tx.execute(
            "UPDATE events SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        log_change(&tx, "events", &id, Op::Delete, Source::Caldav)?;
        tx.commit()?;
        Ok(true)
    }

    /// After a successful push: record the server ETag (and its copy when it sent one back).
    pub fn event_mark_synced(&mut self, id: &str, etag: Option<&str>) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE events SET sync_state = 'synced', etag = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, etag, now],
        )?;
        log_change(&tx, "events", id, Op::Update, Source::Caldav)?;
        tx.commit()?;
        Ok(())
    }

    /// After a pushed delete.
    pub fn event_purge(&mut self, id: &str) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE events SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        log_change(&tx, "events", id, Op::Delete, Source::Caldav)?;
        tx.commit()?;
        Ok(())
    }

    /// Replaces a queued row with the server's version (the server won a conflict).
    pub fn event_take_server(
        &mut self,
        id: &str,
        etag: Option<&str>,
        raw: &str,
    ) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        Self::write_event(&tx, id, raw, "synced", &now)?;
        tx.execute(
            "UPDATE events SET etag = ?2 WHERE id = ?1",
            params![id, etag],
        )?;
        log_change(&tx, "events", id, Op::Update, Source::Caldav)?;
        tx.commit()?;
        Ok(())
    }

    /// The server lost the object we meant to update: send ours as a new one.
    pub fn event_requeue_create(&mut self, id: &str) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE events SET sync_state = 'pending_create', etag = NULL, updated_at = ?2 WHERE id = ?1",
            params![id, now_utc()],
        )?;
        log_change(&tx, "events", id, Op::Update, Source::Caldav)?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------------ sync runs

    pub fn sync_run_start(&mut self) -> Result<String, Error> {
        let (id, now) = (new_id(), now_utc());
        self.conn.execute(
            "INSERT INTO sync_runs (id, started_at, status, created_at, updated_at) VALUES (?1, ?2, 'running', ?2, ?2)",
            params![id, now],
        )?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync_run_finish(
        &mut self,
        id: &str,
        status: &str,
        error: Option<&str>,
        pushed: u32,
        pulled: u32,
        removed: u32,
        conflicts: &[SyncConflict],
    ) -> Result<(), Error> {
        let now = now_utc();
        self.conn.execute(
            "UPDATE sync_runs SET finished_at = ?2, status = ?3, error = ?4, pushed = ?5, pulled = ?6, removed = ?7,
             conflicts_json = ?8, updated_at = ?2 WHERE id = ?1",
            params![
                id,
                now,
                status,
                error,
                pushed,
                pulled,
                removed,
                serde_json::to_string(conflicts).unwrap_or_else(|_| "[]".into())
            ],
        )?;
        // Keep the log small: the last 200 runs.
        self.conn.execute(
            "DELETE FROM sync_runs WHERE id NOT IN (SELECT id FROM sync_runs ORDER BY started_at DESC LIMIT 200)",
            [],
        )?;
        Ok(())
    }

    pub fn sync_runs(&self, limit: u32) -> Result<Vec<SyncRun>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, started_at, finished_at, status, error, pushed, pulled, removed, conflicts_json
             FROM sync_runs ORDER BY started_at DESC, rowid DESC LIMIT ?1",
        )?;
        let rows = st
            .query_map([limit], |r| {
                Ok(SyncRun {
                    id: r.get(0)?,
                    started_at: r.get(1)?,
                    finished_at: r.get(2)?,
                    status: r.get(3)?,
                    error: r.get(4)?,
                    pushed: r.get(5)?,
                    pulled: r.get(6)?,
                    removed: r.get(7)?,
                    conflicts: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn sync_status(&self, configured: bool) -> Result<SyncStatus, Error> {
        let last_ok_at: Option<String> = self
            .conn
            .query_row(
                "SELECT finished_at FROM sync_runs WHERE status IN ('ok', 'partial') ORDER BY started_at DESC, rowid DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(SyncStatus {
            configured,
            needs_password: false,
            last_ok_at,
            last: self.sync_runs(1)?.into_iter().next(),
            pending: self.pending_count()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cal(db: &mut Db) -> String {
        db.calendars_replace(&[crate::caldav::RemoteCalendar {
            href: "/dav/calendars/u/personal/".into(),
            name: "Personal".into(),
            color: Some("#0082c9".into()),
            ctag: None,
            sync_token: None,
        }])
        .unwrap();
        db.calendars().unwrap()[0].id.clone()
    }

    fn input(cal: &str, title: &str) -> EventInput {
        EventInput {
            calendar_id: cal.into(),
            summary: title.into(),
            location: String::new(),
            all_day: false,
            start_date: "2026-12-14".into(),
            start_time: "23:30".into(),
            end_date: "2026-12-15".into(),
            end_time: "00:30".into(),
        }
    }

    #[test]
    fn local_edits_queue_and_show_in_local_days() {
        let mut db = Db::open_in_memory().unwrap();
        let c = cal(&mut db);
        assert!(db.calendars().unwrap()[0].is_default);
        let id = db
            .event_create(&input(&c, "Late call"), "Europe/London")
            .unwrap();
        let ev = db
            .events_in_range("2026-12-14", "2026-12-14", "Europe/London")
            .unwrap();
        assert_eq!(ev.len(), 1);
        assert_eq!(
            (ev[0].start_hm.as_str(), ev[0].last_day.as_str()),
            ("23:30", "2026-12-15")
        );
        assert!(ev[0].pending);
        // Seen from Tokyo it's on the 15th only.
        assert!(
            db.events_in_range("2026-12-14", "2026-12-14", "Asia/Tokyo")
                .unwrap()
                .is_empty()
        );
        assert_eq!(db.pending_events().unwrap()[0].state, "pending_create");
        // Editing before it's sent keeps it a create; deleting it then drops it outright.
        db.event_update(&id, &input(&c, "Later call"), "Europe/London")
            .unwrap();
        assert_eq!(db.pending_events().unwrap()[0].state, "pending_create");
        assert_eq!(
            db.event_detail(&id, "Europe/London").unwrap().input.summary,
            "Later call"
        );
        db.event_delete(&id).unwrap();
        assert_eq!(db.pending_count().unwrap(), 0);
    }

    #[test]
    fn validation() {
        let mut db = Db::open_in_memory().unwrap();
        let c = cal(&mut db);
        let mut i = input(&c, " ");
        assert!(db.event_create(&i, "UTC").is_err());
        i.summary = "x".into();
        i.end_date = "2026-12-13".into();
        assert!(db.event_create(&i, "UTC").is_err());
        i.end_date = "2026-12-15".into();
        i.start_time = "25:00".into();
        assert!(db.event_create(&i, "UTC").is_err());
    }

    #[test]
    fn latest_sync_run_wins_a_timestamp_tie() {
        let mut db = Db::open_in_memory().unwrap();
        let a = db.sync_run_start().unwrap();
        db.sync_run_finish(&a, "error", Some("auth"), 0, 0, 0, &[])
            .unwrap();
        let b = db.sync_run_start().unwrap();
        db.sync_run_finish(&b, "offline", None, 0, 0, 0, &[])
            .unwrap();
        // Two runs in the same millisecond (seen on a loaded host).
        db.conn
            .execute(
                "UPDATE sync_runs SET started_at = '2026-12-14T10:00:00.000Z'",
                [],
            )
            .unwrap();
        assert_eq!(
            db.sync_status(true).unwrap().last.unwrap().status,
            "offline"
        );
    }
}
