//! Programme imports always require a paired owner's answer, even with Full access.
//! Never round-trip the attachment through a model, tool arguments or a text preview.

use super::{Hub, db, e, get, opt, quoted, store, write};
use chrono::NaiveDate;
use pulse_core::{Db, MAX_PROGRAM_FILE_BYTES, Source};
use pulse_types::{ProgrammeDayPreview, ProgrammePreview, ScheduledSession};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Read;

pub(super) const IMPORT: &str = "workouts.import_program";
const PREVIEW_LIMIT: usize = 128;
// Model retries can overlap. Serialise just the lookup and posting of a card.
static CARD_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    file_id: String,
    start_date: NaiveDate,
}

fn attachment(hub: &Hub, id: &str) -> Result<Vec<u8>, String> {
    const GONE: &str = "Choose a programme file attached to an owner message in a live chat.";
    if uuid::Uuid::parse_str(id).is_err() || id.len() != 36 {
        return Err(GONE.into());
    }
    let size: i64 = store(hub)?
        .conn
        .query_row(
            "SELECT f.bytes FROM chat_files f
             JOIN chat_log l ON l.id = f.entry_id AND l.conversation_id = f.conversation_id
             JOIN conversations c ON c.id = l.conversation_id
             WHERE f.id = ?1 AND f.direction = 'in' AND l.role = 'owner'
             AND f.deleted_at IS NULL AND l.deleted_at IS NULL AND c.deleted_at IS NULL",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| GONE)?
        .ok_or(GONE)?;
    let size = u64::try_from(size).map_err(|_| GONE)?;
    if size > MAX_PROGRAM_FILE_BYTES as u64 {
        return Err(format!(
            "Programme files can be at most {MAX_PROGRAM_FILE_BYTES} bytes."
        ));
    }
    let path = hub.files_dir().ok_or(GONE)?.join(id);
    if !path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() == size)
    {
        return Err(GONE.into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(size + 1).read_to_end(&mut bytes))
        .map_err(|_| GONE)?;
    if bytes.len() as u64 != size {
        return Err(GONE.into());
    }
    Ok(bytes)
}

// Phone check-ins allow 4000 bytes. Always show the date range, loop boundary
// and match counts. Prioritise entries needing review when a list is long.
fn card(p: &ProgrammePreview, last: &ProgrammeDayPreview) -> String {
    let repeat = p.repeat_from_week.map_or_else(
        || "Ends after the last week.".into(),
        |w| format!("Then repeat weeks {w}–{}.", p.weeks),
    );
    let matched = p.matches.iter().filter(|m| m.matched.is_some()).count();
    let mut body = format!(
        "{}\n{} weeks · {} sessions · {} to {}\n{repeat}\n{matched} matched · {} custom\n\nTap Done to save or Not yet to decline. Expires in 24 hours.\n",
        quoted(&p.name),
        p.weeks,
        p.sessions.len(),
        p.start_date,
        last.date,
        p.matches.len() - matched
    );
    let mut dates = String::from("\n\nTraining dates");
    for week in p.sessions.chunk_by(|a, b| a.week == b.week) {
        let line = format!(
            "\nW{}  {}",
            week[0].week,
            week.iter()
                .map(|s| s.date.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        if dates.len() + line.len() > 1400 {
            dates.push_str("\n… more weeks");
            break;
        }
        dates.push_str(&line);
    }
    body.push_str("\n\nExercise matches");
    let mut matches: Vec<_> = p.matches.iter().collect();
    matches.sort_by(|a, b| {
        let score = |m: &pulse_types::ProgrammeMatch| m.matched.as_ref().map_or(0.0, |v| v.score);
        score(a).total_cmp(&score(b))
    });
    for m in matches {
        let name = quoted(&m.name);
        let line = match &m.matched {
            Some(hit) if hit.name == m.name => format!("\n{name} ✓"),
            Some(hit) => format!(
                "\n{name} → {} ({:.0}%)",
                quoted(&hit.name).trim_start_matches("• "),
                hit.score * 100.0
            ),
            None => format!("\n{name} → custom"),
        };
        if body.len() + dates.len() + line.len() > 3960 {
            body.push_str("\n… more matches");
            break;
        }
        body.push_str(&line);
    }
    body.push_str(&dates);
    body
}

fn ask(hub: &Hub, proposal: &Value, body: &str, existing: bool) -> Result<(String, i64), String> {
    let _gate = CARD_GATE.lock().unwrap_or_else(|p| p.into_inner());
    let since = (chrono::Utc::now() - chrono::Duration::hours(crate::CONFIRM_HOURS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    if let Some(ids) = store(hub)?
        .conn
        .query_row(
            "SELECT c.action_id, c.message_id FROM confirmations c
             JOIN messages m ON m.id=c.message_id
             WHERE c.tool=?1 AND c.args_json=?2 AND c.created_at>?3 AND c.answer IS NULL
             AND c.deleted_at IS NULL AND m.deleted_at IS NULL AND m.answered_at IS NULL",
            rusqlite::params![IMPORT, proposal.to_string(), since],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
    {
        return Ok(ids);
    }
    let summary = if existing {
        "Update workout programme?"
    } else {
        "Import workout programme?"
    };
    let aid = db(hub)?
        .wren_pending(IMPORT, proposal, summary)
        .map_err(e)?;
    let send = || -> Result<i64, String> {
        let s = store(hub)?;
        let tx = s.conn.unchecked_transaction().map_err(|e| e.to_string())?;
        let mid = s.add_message("checkin", summary, body)?;
        s.add_confirmation(mid, &aid, IMPORT, proposal)
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(mid)
    };
    match send() {
        Ok(id) => Ok((aid, id)),
        Err(err) => {
            db(hub)?.wren_settle(&aid, "failed").map_err(e)?;
            Err(err)
        }
    }
}

pub(super) fn preview(hub: &Hub, args: &Value) -> Result<Value, String> {
    let Request {
        file_id,
        start_date,
    } = serde_json::from_value(args.clone())
        .map_err(|_| "Supply only file_id and start_date (local YYYY-MM-DD).")?;
    let bytes = attachment(hub, &file_id)?;
    let p = db(hub)?
        .preview_program_file(&bytes, start_date)
        .map_err(e)?;
    let last = p.sessions.last().ok_or("The programme has no sessions.")?;
    // Send all dates for typical plans but bound context usage for very large
    // imports. The fingerprint and complete plan stay on the hub.
    let sessions: Vec<_> = p
        .sessions
        .iter()
        .take(PREVIEW_LIMIT)
        .map(|s| {
            json!({
                "date":s.date, "week":s.week, "name":s.name,
            })
        })
        .collect();
    let mut reply = json!({
        "status":"preview", "executed":false, "notice":super::DATA_NOTICE,
        "message":"Review mode. Nothing saved.",
        "preview":{
            "instance_id":p.instance_id, "name":p.name, "start_date":p.start_date,
            "weeks":p.weeks, "repeat_from_week":p.repeat_from_week, "existing":p.existing,
            "sessions":sessions, "session_count":p.sessions.len(), "last_date":last.date,
            "matches":&p.matches[..p.matches.len().min(PREVIEW_LIMIT)], "match_count":p.matches.len(),
            "truncated":p.sessions.len()>PREVIEW_LIMIT || p.matches.len()>PREVIEW_LIMIT,
        },
    });
    if hub.access_mode() == crate::access::Mode::Review {
        return Ok(reply);
    }
    let proposal = json!({
        "file_id": file_id, "start_date": start_date, "fingerprint": p.fingerprint,
    });
    let (aid, mid) = ask(hub, &proposal, &card(&p, last), p.existing)?;
    reply["status"] = json!("waiting_for_user");
    reply["message"] = json!(
        "Show the dates and exercise matches. Only the owner can save via the Pulse confirmation. Do not retry."
    );
    reply["action_id"] = json!(aid);
    reply["message_id"] = json!(mid);
    Ok(reply)
}

/// Only reached from a consumed confirmation, never from dispatch.
pub(super) fn confirm(hub: &Hub, args: &Value) -> Result<(), String> {
    let bytes = attachment(hub, &get::<String>(args, "file_id")?)?;
    // Core verifies the hash of the exact bytes plus the revision and matches
    // in the same transaction that writes the programme.
    let start = get(args, "start_date")?;
    let fingerprint: String = get(args, "fingerprint")?;
    write(
        hub,
        IMPORT,
        args,
        format!("Import workout programme from {start}"),
        |d| d.confirm_program_file(&bytes, start, &fingerprint, Source::Wren),
    )?;
    Ok(())
}

/// A move can place two cycles of the same template on one local date. Refuse
/// to guess between them and never substitute an unscheduled workout for one.
pub(super) fn session(
    d: &Db,
    args: &Value,
    day: NaiveDate,
    day_id: &str,
) -> Result<Option<ScheduledSession>, String> {
    let schedule: Option<String> = opt(args, "schedule_id")?;
    let original: Option<NaiveDate> = opt(args, "original_date")?;
    let mut found = d.sessions_on(day).map_err(e)?.into_iter().filter(|s| {
        s.day_id == day_id
            && schedule
                .as_ref()
                .is_none_or(|v| s.schedule_id.as_ref() == Some(v))
            && original.is_none_or(|v| s.original_date == Some(v))
    });
    let first = found.next();
    if found.next().is_some() {
        return Err(
            "Multiple sessions match. Supply schedule_id and original_date from workouts.sessions."
                .into(),
        );
    }
    if first.is_none() && (schedule.is_some() || original.is_some()) {
        return Err("No such scheduled occurrence on that date.".into());
    }
    Ok(first)
}
