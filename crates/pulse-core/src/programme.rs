//! Byte-for-byte preview and confirmed import shared by the device and Wren.
mod resolve;
mod store;

use crate::{
    Db, Error, Source,
    db::{Op, log_change, now_utc},
    schedule::{planned_day, programme_position},
};
use chrono::{Days, NaiveDate};
use pulse_types::{
    ProgrammeDayPreview, ProgrammeMatch, ProgrammePreview, ProgrammeStatus, ScheduleMode,
    SessionStatus, WorkoutSchedule, programme::ProgrammeFile,
};
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub const MAX_PROGRAM_FILE_BYTES: usize = 2 * 1024 * 1024;

fn bad(msg: &str) -> Error {
    Error::Invalid(msg.to_owned())
}
fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

struct Ready {
    preview: ProgrammePreview,
    days: Vec<resolve::Day>,
    schedule: WorkoutSchedule,
    revision: String,
    unchanged: bool,
}

impl Db {
    fn prepare_file(&self, bytes: &[u8], start: NaiveDate) -> Result<Ready, Error> {
        if bytes.is_empty() || bytes.len() > MAX_PROGRAM_FILE_BYTES {
            return Err(bad("Choose a non-empty JSON programme up to 2 MiB."));
        }
        let file: ProgrammeFile = serde_json::from_slice(
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes),
        )
        .map_err(|e| {
            bad(&format!(
                "Invalid programme JSON at line {}, column {}. Check v1 fields and types.",
                e.line(),
                e.column()
            ))
        })?;
        let instance = format!("pg-{}", hash(&format!("{}/{}", file.id, start)));
        let days = resolve::resolve(&file, start, &instance)?;
        let revision =
            serde_json::json!({"v":1,"id":file.id,"digest":format!("{:x}",Sha256::digest(bytes))})
                .to_string();
        let old: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT parsed_json,deleted_at FROM programs WHERE id=?1",
                [&instance],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let weeks = file.weeks.len() as u32;
        let schedule = WorkoutSchedule {
            id: format!("seq-{instance}"),
            program_id: instance.clone(),
            start_date: start,
            end_date: if file.repeat_from_week.is_none() {
                Some(
                    start
                        .checked_add_days(Days::new(u64::from(weeks) * 7 - 1))
                        .ok_or_else(|| bad("Programme exceeds the calendar."))?,
                )
            } else {
                None
            },
            mode: ScheduleMode::Sequence {
                weekdays: file.weekdays,
                order: days.iter().map(|d| d.id.clone()).collect(),
                repeat_from_week: file.repeat_from_week,
            },
        };
        // Never retarget an override, even if an edited document reorders days.
        let mut overrides=self.conn.prepare("SELECT original_date,program_day_id FROM scheduled_sessions WHERE schedule_id=?1 AND deleted_at IS NULL")?;
        for row in overrides.query_map([&schedule.id], |r| {
            Ok((r.get::<_, NaiveDate>(0)?, r.get::<_, String>(1)?))
        })? {
            let (date, id) = row?;
            if planned_day(&schedule, date).as_ref() != Some(&id) {
                return Err(bad(
                    "This revision changes a moved, skipped or logged session. Keep its original day ID or choose another start date.",
                ));
            }
        }
        let index = self.match_index()?;
        let mut seen = HashSet::new();
        let mut matches = Vec::new();
        for it in days.iter().flat_map(|d| &d.items) {
            if seen.insert(&it.name) {
                if seen.len() > 512 {
                    return Err(bad("Too many distinct exercise names."));
                }
                matches.push(ProgrammeMatch {
                    name: it.name.clone(),
                    matched: index.programme_match(&it.name),
                });
            }
        }
        let existing = matches!(&old, Some((_, None)));
        let unchanged = existing
            && old.as_ref().is_some_and(|(v, _)| v == &revision)
            && self.schedule_for(&instance)?.as_ref() == Some(&schedule);
        let fingerprint = hash(&serde_json::json!([revision, start, old, matches]).to_string());
        let preview = ProgrammePreview {
            name: file.name,
            instance_id: instance,
            start_date: start,
            weeks,
            repeat_from_week: file.repeat_from_week,
            sessions: days
                .iter()
                .map(|d| ProgrammeDayPreview {
                    date: d.date,
                    week: d.week,
                    name: d.name.clone(),
                    targets: d
                        .items
                        .iter()
                        .map(|i| format!("{} · {}", i.name, i.target))
                        .collect(),
                })
                .collect(),
            matches,
            existing,
            fingerprint,
        };
        Ok(Ready {
            preview,
            days,
            schedule,
            revision,
            unchanged,
        })
    }

    pub fn preview_program_file(
        &self,
        bytes: &[u8],
        start_date: NaiveDate,
    ) -> Result<ProgrammePreview, Error> {
        Ok(self.prepare_file(bytes, start_date)?.preview)
    }

    pub fn confirm_program_file(
        &mut self,
        bytes: &[u8],
        start_date: NaiveDate,
        fingerprint: &str,
        source: Source,
    ) -> Result<String, Error> {
        // Keep the second validation and writes on one SQLite snapshot. No caller-supplied
        // parsed exercises or matched database IDs cross this boundary.
        let tx = self.conn.unchecked_transaction()?;
        let ready = self.prepare_file(bytes, start_date)?;
        if ready.preview.fingerprint != fingerprint {
            return Err(bad(
                "The file, matches or plan changed. Preview it again before saving.",
            ));
        }
        if !ready.unchanged {
            store::persist(&tx, &ready, source)?;
        }
        tx.commit()?;
        Ok(ready.preview.instance_id)
    }

    pub fn record_programme_result(
        &mut self,
        workout_id: &str,
        item_id: &str,
        result: &str,
        source: Source,
    ) -> Result<(), Error> {
        let result = result.trim();
        if result.chars().count() > 240 || result.chars().any(char::is_control) {
            return Err(bad("Use one line of up to 240 characters for a result."));
        }
        let tx = self.conn.transaction()?;
        let id: String = tx
            .query_row(
                "UPDATE programme_actuals SET result=NULLIF(?3,''),updated_at=?4
            WHERE workout_id=?1 AND item_id=?2 AND deleted_at IS NULL AND EXISTS
            (SELECT 1 FROM workouts WHERE id=?1 AND ended_at IS NULL AND deleted_at IS NULL)
            RETURNING id",
                params![workout_id, item_id, result, now_utc()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound("open programme item"))?;
        log_change(&tx, "programme_actuals", &id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    /// Show progress on rest days too. Only inspect the next non-overridden slot and
    /// any earlier moved session, never generate a calendar for an infinite tail.
    pub fn programme_status(&self, date: NaiveDate) -> Result<Vec<ProgrammeStatus>, Error> {
        let mut out = Vec::new();
        for s in self.live_schedules()? {
            let ScheduleMode::Sequence {
                repeat_from_week, ..
            } = s.mode
            else {
                continue;
            };
            let mut cursor = date.max(s.start_date);
            let mut stmt=self.conn.prepare("SELECT original_date,local_date,status FROM scheduled_sessions WHERE schedule_id=?1 AND deleted_at IS NULL AND (original_date>=?2 OR local_date>=?2)")?;
            let mut blocked = HashSet::new();
            let mut next_date = None;
            for r in stmt.query_map(params![s.id, date], |r| {
                Ok((
                    r.get::<_, NaiveDate>(0)?,
                    r.get::<_, NaiveDate>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (orig, local, status) = r?;
                blocked.insert(orig);
                if local >= date
                    && matches!(status.as_str(), "scheduled" | "in_progress")
                    && next_date.is_none_or(|d| local < d)
                {
                    next_date = Some(local);
                }
            }
            // One week always contains at least one nominal slot in a valid sequence.
            for _ in 0..=7 * (blocked.len() + 1) {
                if s.end_date.is_some_and(|end| cursor > end)
                    || next_date.is_some_and(|n| cursor >= n)
                {
                    break;
                }
                if !blocked.contains(&cursor) && planned_day(&s, cursor).is_some() {
                    next_date = Some(cursor);
                    break;
                }
                let Some(tomorrow) = cursor.succ_opt() else {
                    break;
                };
                cursor = tomorrow;
            }
            let next = if let Some(d) = next_date {
                self.sessions_on(d)?
                    .into_iter()
                    .filter(|x| {
                        x.schedule_id.as_ref() == Some(&s.id)
                            && matches!(
                                x.status,
                                SessionStatus::Scheduled | SessionStatus::InProgress
                            )
                    })
                    .min_by_key(|x| (x.status != SessionStatus::InProgress, x.original_date))
            } else {
                None
            };
            let targets = match &next {
                Some(x) => {
                    if let Some(workout) = &x.workout_id {
                        self.conn.prepare("SELECT json_extract(a.detail_json,'$.work.name'),a.target FROM programme_actuals a JOIN workout_sets s ON s.workout_id=a.workout_id AND s.exercise_order=a.exercise_order WHERE a.workout_id=?1 AND a.deleted_at IS NULL AND s.deleted_at IS NULL GROUP BY a.id ORDER BY a.exercise_order")?
                        .query_map([workout],|r|Ok(format!("{} · {}",r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<Result<_,_>>()?
                    } else {
                        self.program_items(&x.day_id)?
                            .iter()
                            .map(|i| format!("{} · {}", i.exercise_name, i.notes))
                            .collect()
                    }
                }
                None => vec![],
            };
            out.push(ProgrammeStatus {
                name: self.conn.query_row(
                    "SELECT name FROM programs WHERE id=?1",
                    [&s.program_id],
                    |r| r.get(0),
                )?,
                position: programme_position(&s, date),
                instance_id: s.program_id,
                start_date: s.start_date,
                repeat_from_week,
                next,
                targets,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_keeps_a_legacy_rotation_when_a_sequence_is_imported() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        crate::db::migrate_to(&mut conn, 9).unwrap();
        let mut db = Db { conn };
        let text = "Day A\nBench press 3 x 5";
        let days = db.parse_program(text).unwrap().days;
        let id = db
            .save_program(
                &pulse_types::ProgramInput {
                    name: "Original rotation".into(),
                    raw_text: text.into(),
                    days,
                },
                Source::Ui,
            )
            .unwrap();
        let date = NaiveDate::from_ymd_opt(2027, 1, 2).unwrap();
        let old_day = db.program(&id).unwrap().days[0].id.clone();
        db.set_schedule(
            &pulse_types::ScheduleInput {
                program_id: id.clone(),
                mode: ScheduleMode::Rotate {
                    weekdays: vec![6],
                    order: vec![old_day.clone()],
                },
                start_date: date,
                end_date: None,
            },
            Source::Ui,
        )
        .unwrap();
        let before = db.program(&id).unwrap();
        crate::db::migrate(&mut db.conn).unwrap();
        let doc = include_str!("../../../docs/PROGRAMMES.md");
        let example = doc
            .split("```json")
            .nth(1)
            .unwrap()
            .split("```")
            .next()
            .unwrap();
        let p = db.preview_program_file(example.as_bytes(), date).unwrap();
        db.confirm_program_file(example.as_bytes(), date, &p.fingerprint, Source::Ui)
            .unwrap();
        assert_eq!(db.program(&id).unwrap(), before);
        let sessions = db.sessions_on(date).unwrap();
        assert_eq!(sessions.len(), 2);
        assert!(
            sessions
                .iter()
                .any(|s| s.day_id == old_day && s.programme.is_none())
        );
    }

    #[test]
    fn failing_last_write_rolls_back_templates_custom_exercises_and_change_log() {
        let mut db = Db::open_in_memory().unwrap();
        let data = include_bytes!("../../../fixtures/workouts/sequence-v1.json");
        let start = NaiveDate::from_ymd_opt(2026, 3, 28).unwrap();
        let preview = db.preview_program_file(data, start).unwrap();
        let counts = |db: &Db| -> Vec<i64> {
            [
                "programs",
                "program_days",
                "program_items",
                "programme_items",
                "workout_schedule",
                "exercises",
                "change_log",
            ]
            .iter()
            .map(|t| {
                db.conn
                    .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
                    .unwrap()
            })
            .collect()
        };
        let before = counts(&db);
        db.conn.execute_batch("CREATE TEMP TRIGGER fail_schedule BEFORE INSERT ON workout_schedule BEGIN SELECT RAISE(ABORT, 'fixture rollback'); END;").unwrap();
        assert!(matches!(
            db.confirm_program_file(data, start, &preview.fingerprint, Source::Ui),
            Err(Error::Db(_))
        ));
        assert_eq!(counts(&db), before);
        db.conn.execute_batch("DROP TRIGGER fail_schedule").unwrap();
        db.confirm_program_file(data, start, &preview.fingerprint, Source::Ui)
            .unwrap();
        assert_eq!(db.sessions_on(start).unwrap().len(), 1);
    }
}
