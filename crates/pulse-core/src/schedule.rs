//! Workout scheduling (docs/ADDON_HEALTH_TODAY.md §2, D26).
//!
//! Sessions are derived from `workout_schedule` on the fly. A `scheduled_sessions` row exists only
//! once a session is started, moved, skipped, or added as a one-off. Rules:
//! - Weekdays mode: a program day per ISO weekday.
//! - Rotate mode: program days in order, one per training weekday counted from the start date,
//!   wrapping round. Calendar-based, so it needs no stored state; a skipped session does not
//!   shift later ones.
//! - Sequence mode: rotate through all weeks once, then optionally repeat only a suffix.
//!   The original calendar date identifies the occurrence even after a move.
//! - A moved session vanishes from its original date and appears on the new one.
//! - Dates only (`NaiveDate`): DST and time zones can't move a session.

use crate::db::{Op, log_change, new_id, now_utc};
use crate::{Db, Error, Source};
use chrono::{Datelike, NaiveDate};
use pulse_types::{
    ProgrammePosition, ScheduleInput, ScheduleMode, ScheduledSession, SessionStatus,
    WorkoutSchedule,
};
use rusqlite::{OptionalExtension, params};

fn iso_weekday(d: NaiveDate) -> u8 {
    d.weekday().number_from_monday() as u8
}

/// Training days in `[start, date]` for a weekday set (both ends included).
fn training_days_through(weekdays: &[u8], start: NaiveDate, date: NaiveDate) -> i64 {
    if date < start {
        return 0;
    }
    let days = (date - start).num_days() + 1;
    let full_weeks = days / 7;
    let mut n = full_weeks * weekdays.len() as i64;
    // At most six partial-week days. Avoid stepping beyond NaiveDate::MAX.
    for offset in 0..(days % 7) as u8 {
        let day = (iso_weekday(start) - 1 + offset) % 7 + 1;
        if weekdays.contains(&day) {
            n += 1;
        }
    }
    n
}

/// Absolute week and template week are distinct. Cycle 1 includes the first
/// pass over the tail. This also applies on rest days, for the Today view.
pub(crate) fn programme_position(
    s: &WorkoutSchedule,
    date: NaiveDate,
) -> Option<ProgrammePosition> {
    let ScheduleMode::Sequence {
        weekdays,
        order,
        repeat_from_week,
    } = &s.mode
    else {
        return None;
    };
    if date < s.start_date
        || s.end_date.is_some_and(|e| date > e)
        || weekdays.is_empty()
        || order.is_empty()
        || !order.len().is_multiple_of(weekdays.len())
    {
        return None;
    }
    let weeks = u32::try_from(order.len() / weekdays.len()).ok()?;
    let week = ((date - s.start_date).num_days() / 7) as u32 + 1;
    let (template_week, cycle) = if week <= weeks {
        (week, 1)
    } else {
        let start = repeat_from_week.filter(|w| (1..=weeks).contains(w))?;
        let tail = weeks - start + 1;
        (start + (week - start) % tail, 1 + (week - start) / tail)
    };
    Some(ProgrammePosition {
        week,
        template_week,
        cycle,
        weeks,
    })
}

/// The program day planned for `date`, if any. Pure.
pub fn planned_day(s: &WorkoutSchedule, date: NaiveDate) -> Option<String> {
    if date < s.start_date || s.end_date.is_some_and(|e| date > e) {
        return None;
    }
    let wd = iso_weekday(date);
    match &s.mode {
        ScheduleMode::Weekdays { days } => {
            days.iter().find(|(w, _)| *w == wd).map(|(_, d)| d.clone())
        }
        ScheduleMode::Rotate { weekdays, order } => {
            if order.is_empty() || !weekdays.contains(&wd) {
                return None;
            }
            let n = training_days_through(weekdays, s.start_date, date) - 1;
            Some(order[(n as usize) % order.len()].clone())
        }
        ScheduleMode::Sequence {
            weekdays, order, ..
        } => {
            if !weekdays.contains(&wd) {
                return None;
            }
            let pos = programme_position(s, date)?;
            let slot =
                (training_days_through(weekdays, s.start_date, date) - 1) as usize % weekdays.len();
            order
                .get((pos.template_week - 1) as usize * weekdays.len() + slot)
                .cloned()
        }
    }
}

pub fn validate_schedule(input: &ScheduleInput, day_ids: &[String]) -> Result<(), Error> {
    let bad_wd = |w: &u8| !(1..=7).contains(w);
    match &input.mode {
        ScheduleMode::Weekdays { days } => {
            if days.is_empty() {
                return Err(Error::Invalid("Pick at least one weekday.".into()));
            }
            let mut seen = Vec::new();
            for (w, d) in days {
                if bad_wd(w) || seen.contains(w) {
                    return Err(Error::Invalid(
                        "Each weekday can hold one program day.".into(),
                    ));
                }
                seen.push(*w);
                if !day_ids.contains(d) {
                    return Err(Error::NotFound("program day"));
                }
            }
        }
        ScheduleMode::Rotate { weekdays, order } => {
            if weekdays.is_empty() || weekdays.iter().any(bad_wd) {
                return Err(Error::Invalid("Pick the weekdays you train.".into()));
            }
            if order.is_empty() || order.iter().any(|d| !day_ids.contains(d)) {
                return Err(Error::Invalid("Pick the program days to rotate.".into()));
            }
        }
        ScheduleMode::Sequence {
            weekdays,
            order,
            repeat_from_week,
        } => {
            let available: std::collections::HashSet<_> = day_ids.iter().collect();
            if weekdays.is_empty()
                || weekdays.iter().any(bad_wd)
                || weekdays.first() != Some(&iso_weekday(input.start_date))
                || weekdays
                    .iter()
                    .enumerate()
                    .any(|(i, day)| weekdays[..i].contains(day))
                || order.is_empty()
                || !order.len().is_multiple_of(weekdays.len())
                || order.iter().any(|id| !available.contains(id))
                || repeat_from_week
                    .is_some_and(|w| w == 0 || w as usize > order.len() / weekdays.len())
            {
                return Err(Error::Invalid(
                    "Invalid programme weeks, weekdays or repeating tail.".into(),
                ));
            }
        }
    }
    if input.end_date.is_some_and(|e| e < input.start_date) {
        return Err(Error::Invalid(
            "The end date is before the start date.".into(),
        ));
    }
    Ok(())
}

impl Db {
    pub(crate) fn imported_instance(&self, day_id: &str) -> Result<Option<String>, Error> {
        let id: String = self
            .conn
            .query_row(
                "SELECT program_id FROM program_days WHERE id = ?1 AND deleted_at IS NULL",
                [day_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound("program day"))?;
        Ok(id.starts_with("pg-").then_some(id))
    }

    /// Replaces the program's schedule (one live schedule per program). Stored overrides of the
    /// old schedule that were started or done stay, since they point at real workouts.
    pub fn set_schedule(
        &mut self,
        input: &ScheduleInput,
        source: Source,
    ) -> Result<WorkoutSchedule, Error> {
        if input.program_id.starts_with("pg-")
            || matches!(input.mode, ScheduleMode::Sequence { .. })
        {
            return Err(Error::Invalid(
                "Use the programme importer to change this schedule.".into(),
            ));
        }
        let day_ids: Vec<String> = self
            .conn
            .prepare("SELECT id FROM program_days WHERE program_id = ?1 AND deleted_at IS NULL")?
            .query_map([&input.program_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if day_ids.is_empty() {
            return Err(Error::NotFound("program"));
        }
        validate_schedule(input, &day_ids)?;
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let old: Vec<String> = tx
            .prepare(
                "SELECT id FROM workout_schedule WHERE program_id = ?1 AND deleted_at IS NULL",
            )?
            .query_map([&input.program_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for o in old {
            tx.execute(
                "UPDATE workout_schedule SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![o, now],
            )?;
            log_change(&tx, "workout_schedule", &o, Op::Delete, source)?;
        }
        let id = new_id();
        let mode = match input.mode {
            ScheduleMode::Weekdays { .. } => "weekdays",
            ScheduleMode::Rotate { .. } | ScheduleMode::Sequence { .. } => "rotate",
        };
        tx.execute(
            "INSERT INTO workout_schedule (id, program_id, mode, mapping_json, start_date, end_date, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![id, input.program_id, mode, serde_json::to_string(&input.mode).unwrap_or_default(), input.start_date, input.end_date, now],
        )?;
        log_change(&tx, "workout_schedule", &id, Op::Insert, source)?;
        tx.commit()?;
        Ok(WorkoutSchedule {
            id,
            program_id: input.program_id.clone(),
            mode: input.mode.clone(),
            start_date: input.start_date,
            end_date: input.end_date,
        })
    }

    pub(crate) fn schedule_for(&self, program_id: &str) -> Result<Option<WorkoutSchedule>, Error> {
        Ok(self
            .live_schedules()?
            .into_iter()
            .find(|s| s.program_id == program_id))
    }

    pub(crate) fn live_schedules(&self) -> Result<Vec<WorkoutSchedule>, Error> {
        let mut st = self.conn.prepare(
            "SELECT s.id, s.program_id, s.mapping_json, s.start_date, s.end_date FROM workout_schedule s
             JOIN programs p ON p.id = s.program_id AND p.deleted_at IS NULL
             WHERE s.deleted_at IS NULL ORDER BY s.created_at",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, NaiveDate>(3)?,
                r.get::<_, Option<NaiveDate>>(4)?,
            ))
        })?;
        let mut v = Vec::new();
        for row in rows {
            let (id, program_id, json, start_date, end_date) = row?;
            let mode = serde_json::from_str(&json)
                .map_err(|e| Error::Corrupt(format!("schedule {id}: {e}")))?;
            v.push(WorkoutSchedule {
                id,
                program_id,
                mode,
                start_date,
                end_date,
            });
        }
        Ok(v)
    }

    /// (program name, day name, item count, cardio day).
    fn day_info(&self, day_id: &str) -> Result<(String, String, usize, bool), Error> {
        self.conn
            .query_row(
                "SELECT p.name, d.name, (SELECT count(*) FROM program_items i WHERE i.day_id = d.id AND i.deleted_at IS NULL), d.kind = 'cardio'
                 FROM program_days d JOIN programs p ON p.id = d.program_id WHERE d.id = ?1",
                [day_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as usize, r.get(3)?)),
            )
            .optional()?
            .ok_or(Error::NotFound("program day"))
    }

    /// Sessions on `date`: derived ones not overridden, plus stored rows that now sit on `date`.
    pub fn sessions_on(&self, date: NaiveDate) -> Result<Vec<ScheduledSession>, Error> {
        let mut out = Vec::new();
        let schedules = self.live_schedules()?;
        for s in &schedules {
            let Some(day_id) = planned_day(s, date) else {
                continue;
            };
            let overridden: bool = self.conn.query_row(
                "SELECT count(*) > 0 FROM scheduled_sessions WHERE schedule_id = ?1 AND original_date = ?2 AND deleted_at IS NULL",
                params![s.id, date],
                |r| r.get(0),
            )?;
            if overridden {
                continue;
            }
            let (program_name, day_name, exercise_count, cardio) = self.day_info(&day_id)?;
            out.push(ScheduledSession {
                id: None,
                schedule_id: Some(s.id.clone()),
                original_date: Some(date),
                programme: programme_position(s, date),
                local_date: date,
                program_name,
                day_id,
                day_name,
                exercise_count,
                cardio,
                status: SessionStatus::Scheduled,
                workout_id: None,
            });
        }
        #[allow(clippy::type_complexity)]
        let stored: Vec<(String, Option<String>, Option<NaiveDate>, String, String, Option<String>)> = self
            .conn
            .prepare(
                "SELECT ss.id, ss.schedule_id, ss.original_date, ss.program_day_id, ss.status, ss.workout_id FROM scheduled_sessions ss
                 LEFT JOIN workout_schedule ws ON ws.id = ss.schedule_id
                 WHERE ss.local_date = ?1 AND ss.deleted_at IS NULL
                   AND (ss.schedule_id IS NULL OR ws.deleted_at IS NULL OR ss.workout_id IS NOT NULL)
                 ORDER BY ss.created_at",
            )?
            .query_map([date], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<Result<_, _>>()?;
        for (id, schedule_id, original_date, day_id, status, workout_id) in stored {
            let (program_name, mut day_name, mut exercise_count, cardio) =
                self.day_info(&day_id)?;
            // A reimport can revise the template for future occurrences.
            // Already-started sessions retain the original title and targets.
            if let Some(workout) = &workout_id
                && let Some((title, count)) = self
                    .conn
                    .query_row(
                        "SELECT w.activity_type, count(*) FROM workouts w
                     JOIN programme_actuals a ON a.workout_id = w.id AND a.deleted_at IS NULL
                     WHERE w.id = ?1 GROUP BY w.id",
                        [workout],
                        |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize)),
                    )
                    .optional()?
            {
                day_name = title;
                exercise_count = count;
            }
            let programme = schedule_id.as_ref().and_then(|sid| {
                let schedule = schedules.iter().find(|s| &s.id == sid)?;
                programme_position(schedule, original_date?)
            });
            out.push(ScheduledSession {
                programme,
                id: Some(id),
                schedule_id,
                original_date,
                local_date: date,
                program_name,
                day_id,
                day_name,
                exercise_count,
                cardio,
                status: SessionStatus::parse(&status)
                    .ok_or_else(|| Error::Corrupt(format!("session status {status}")))?,
                workout_id,
            });
        }
        Ok(out)
    }

    /// Resolve from the database, never from a caller's editable status, day
    /// or workout link. A second Start with the same derived occurrence can
    /// resume the first workout even when its caller has not yet refreshed.
    pub(crate) fn current_session(
        &self,
        given: &ScheduledSession,
    ) -> Result<ScheduledSession, Error> {
        self.sessions_on(given.local_date)?
            .into_iter()
            .find(|live| {
                given.day_id == live.day_id
                    && given.schedule_id == live.schedule_id
                    && given.original_date == live.original_date
                    && (given.id == live.id || (given.id.is_none() && given.schedule_id.is_some()))
            })
            .ok_or_else(|| Error::Invalid("This session changed. Refresh the schedule.".into()))
    }

    /// Stores (or updates) the override row for a session. Returns its id.
    pub(crate) fn upsert_session(
        tx: &rusqlite::Transaction,
        s: &ScheduledSession,
        local_date: NaiveDate,
        status: SessionStatus,
        workout_id: Option<&str>,
        source: Source,
    ) -> Result<String, Error> {
        let now = now_utc();
        if let Some(id) = &s.id {
            let n = tx.execute(
                "UPDATE scheduled_sessions SET local_date = ?2, status = ?3, workout_id = ?4, updated_at = ?5 WHERE id = ?1 AND deleted_at IS NULL AND workout_id IS NULL",
                params![id, local_date, status.as_str(), workout_id, now],
            )?;
            if n == 0 {
                return Err(Error::NotFound("session"));
            }
            log_change(tx, "scheduled_sessions", id, Op::Update, source)?;
            return Ok(id.clone());
        }
        let id = new_id();
        tx.execute(
            "INSERT INTO scheduled_sessions (id, schedule_id, original_date, program_day_id, local_date, status, workout_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![id, s.schedule_id, s.original_date, s.day_id, local_date, status.as_str(), workout_id, now],
        )?;
        log_change(tx, "scheduled_sessions", &id, Op::Insert, source)?;
        Ok(id)
    }

    pub fn skip_session(&mut self, s: &ScheduledSession, source: Source) -> Result<(), Error> {
        let s = &self.current_session(s)?;
        if s.workout_id.is_some() {
            return Err(Error::Invalid(
                "This session has a logged workout. Delete the workout first.".into(),
            ));
        }
        let tx = self.conn.transaction()?;
        Self::upsert_session(&tx, s, s.local_date, SessionStatus::Skipped, None, source)?;
        tx.commit()?;
        Ok(())
    }

    /// Puts a skipped session back to Scheduled.
    pub fn unskip_session(&mut self, s: &ScheduledSession, source: Source) -> Result<(), Error> {
        let s = &self.current_session(s)?;
        if s.status != SessionStatus::Skipped {
            return Err(Error::Invalid(
                "Only skipped sessions can be restored.".into(),
            ));
        }
        let tx = self.conn.transaction()?;
        Self::upsert_session(&tx, s, s.local_date, SessionStatus::Scheduled, None, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn move_session(
        &mut self,
        s: &ScheduledSession,
        to: NaiveDate,
        source: Source,
    ) -> Result<(), Error> {
        let s = &self.current_session(s)?;
        if s.workout_id.is_some() {
            return Err(Error::Invalid("A started session can't be moved.".into()));
        }
        let tx = self.conn.transaction()?;
        Self::upsert_session(&tx, s, to, SessionStatus::Scheduled, None, source)?;
        tx.commit()?;
        Ok(())
    }

    /// A one-off session of a program day on any date.
    pub fn add_session(
        &mut self,
        day_id: &str,
        date: NaiveDate,
        source: Source,
    ) -> Result<(), Error> {
        if self.imported_instance(day_id)?.is_some() {
            return Err(Error::Invalid(
                "Move an existing programme occurrence instead.".into(),
            ));
        }
        let (program_name, day_name, exercise_count, cardio) = self.day_info(day_id)?;
        let s = ScheduledSession {
            id: None,
            schedule_id: None,
            original_date: None,
            programme: None,
            local_date: date,
            program_name,
            day_id: day_id.to_string(),
            day_name,
            exercise_count,
            cardio,
            status: SessionStatus::Scheduled,
            workout_id: None,
        };
        let tx = self.conn.transaction()?;
        Self::upsert_session(&tx, &s, date, SessionStatus::Scheduled, None, source)?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn sched(mode: ScheduleMode, start: &str, end: Option<&str>) -> WorkoutSchedule {
        WorkoutSchedule {
            id: "s".into(),
            program_id: "p".into(),
            mode,
            start_date: d(start),
            end_date: end.map(d),
        }
    }

    #[test]
    fn weekday_mapping() {
        // Day A Monday, Day B Wednesday. 2026-12-14 is a Monday.
        let s = sched(
            ScheduleMode::Weekdays {
                days: vec![(1, "A".into()), (3, "B".into())],
            },
            "2026-12-14",
            None,
        );
        assert_eq!(planned_day(&s, d("2026-12-14")).as_deref(), Some("A"));
        assert_eq!(planned_day(&s, d("2026-12-15")), None);
        assert_eq!(planned_day(&s, d("2026-12-16")).as_deref(), Some("B"));
        assert_eq!(planned_day(&s, d("2026-12-21")).as_deref(), Some("A"));
        assert_eq!(planned_day(&s, d("2026-12-07")), None, "before start");
    }

    #[test]
    fn end_date_is_inclusive() {
        let s = sched(
            ScheduleMode::Weekdays {
                days: vec![(1, "A".into())],
            },
            "2026-12-14",
            Some("2026-12-21"),
        );
        assert_eq!(planned_day(&s, d("2026-12-21")).as_deref(), Some("A"));
        assert_eq!(planned_day(&s, d("2026-12-28")), None);
    }

    #[test]
    fn rotation_over_week_and_year_boundaries() {
        // A, B, C on Mon/Wed/Fri, starting Wed 2026-12-16: Wed A, Fri B, Mon C, Wed A, ...
        let s = sched(
            ScheduleMode::Rotate {
                weekdays: vec![1, 3, 5],
                order: vec!["A".into(), "B".into(), "C".into()],
            },
            "2026-12-16",
            None,
        );
        let seq: Vec<_> = [
            "2026-12-16",
            "2026-12-18",
            "2026-12-21",
            "2026-12-23",
            "2026-12-25",
            "2026-12-28",
            "2026-12-30",
            "2027-01-01",
            "2027-01-04",
        ]
        .iter()
        .map(|x| planned_day(&s, d(x)).unwrap())
        .collect();
        assert_eq!(seq, ["A", "B", "C", "A", "B", "C", "A", "B", "C"]);
        assert_eq!(
            planned_day(&s, d("2026-12-17")),
            None,
            "Thursday is a rest day"
        );
        // 52 weeks later the rotation is still consistent: 3 days a week × 52 = 156 ≡ 0 (mod 3).
        assert_eq!(planned_day(&s, d("2027-12-15")).as_deref(), Some("A"));
    }

    #[test]
    fn dst_changes_do_not_move_sessions() {
        // EU DST starts 2027-03-28 and ends 2027-10-31 (both Sundays); US 2027-03-14.
        let s = sched(
            ScheduleMode::Rotate {
                weekdays: vec![7, 1],
                order: vec!["A".into(), "B".into()],
            },
            "2027-03-07",
            None,
        );
        // Sun A, Mon B, Sun A, Mon B, ... across both changes.
        for (date, want) in [
            ("2027-03-14", "A"),
            ("2027-03-15", "B"),
            ("2027-03-28", "A"),
            ("2027-03-29", "B"),
            ("2027-10-31", "A"),
            ("2027-11-01", "B"),
        ] {
            assert_eq!(planned_day(&s, d(date)).as_deref(), Some(want), "{date}");
        }
    }

    #[test]
    fn schedule_validation() {
        let ids = vec!["A".to_string(), "B".to_string()];
        let mk = |mode| ScheduleInput {
            program_id: "p".into(),
            mode,
            start_date: d("2026-12-14"),
            end_date: None,
        };
        assert!(
            validate_schedule(
                &mk(ScheduleMode::Weekdays {
                    days: vec![(1, "A".into()), (1, "B".into())]
                }),
                &ids
            )
            .is_err()
        );
        assert!(
            validate_schedule(
                &mk(ScheduleMode::Weekdays {
                    days: vec![(8, "A".into())]
                }),
                &ids
            )
            .is_err()
        );
        assert!(
            validate_schedule(
                &mk(ScheduleMode::Weekdays {
                    days: vec![(2, "Z".into())]
                }),
                &ids
            )
            .is_err()
        );
        assert!(
            validate_schedule(
                &mk(ScheduleMode::Rotate {
                    weekdays: vec![],
                    order: ids.clone()
                }),
                &ids
            )
            .is_err()
        );
        assert!(
            validate_schedule(
                &mk(ScheduleMode::Rotate {
                    weekdays: vec![1, 4],
                    order: ids.clone()
                }),
                &ids
            )
            .is_ok()
        );
    }
}
