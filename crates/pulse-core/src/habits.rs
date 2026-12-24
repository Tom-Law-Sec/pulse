//! Habits service API: create/edit/archive/reorder, logging and backfill, today view,
//! detail with stats and heatmap. All maths lives in `engine`.

use crate::db::{Op, Source, log_change, new_id, now_utc};
use crate::engine::{self, History};
use crate::{Db, Error};
use chrono::NaiveDate;
use pulse_types::{
    Habit, HabitDetail, HabitInput, HabitKind, HabitStats, HabitToday, HeatCell, Overview, Schedule,
};
use rusqlite::{OptionalExtension, Row, params};
use std::collections::BTreeMap;

const MAX_NAME: usize = 80;
const MAX_STEPS: usize = 20;

fn kind_str(k: HabitKind) -> &'static str {
    match k {
        HabitKind::Check => "check",
        HabitKind::Amount => "amount",
        HabitKind::Avoid => "avoid",
    }
}

fn parse_kind(s: &str) -> HabitKind {
    match s {
        "amount" => HabitKind::Amount,
        "avoid" => HabitKind::Avoid,
        _ => HabitKind::Check,
    }
}

fn parse_date(s: &str) -> Result<NaiveDate, Error> {
    s.parse()
        .map_err(|_| Error::Corrupt(format!("bad date {s:?}")))
}

fn json<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, Error> {
    serde_json::from_str(s).map_err(|e| Error::Corrupt(e.to_string()))
}

/// Trust boundary: everything from the UI (or later Wren) passes through here.
pub fn validate(input: &HabitInput) -> Result<HabitInput, Error> {
    let bad = |m: &str| Err(Error::Invalid(m.to_string()));
    let mut h = input.clone();
    h.name = h.name.trim().to_string();
    if h.name.is_empty() {
        return bad("Give the habit a name.");
    }
    if h.name.chars().count() > MAX_NAME {
        return bad("Keep the name under 80 characters.");
    }
    let colour_ok = h.colour.len() == 7
        && h.colour.starts_with('#')
        && h.colour[1..].chars().all(|c| c.is_ascii_hexdigit());
    if !colour_ok {
        return bad("Pick a colour.");
    }
    if h.icon.is_empty()
        || h.icon.len() > 32
        || !h
            .icon
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return bad("Pick an icon.");
    }
    match &mut h.schedule {
        Schedule::Daily => {}
        Schedule::Weekdays { days } => {
            days.sort_unstable();
            days.dedup();
            if days.is_empty() || days.iter().any(|d| *d > 6) {
                return bad("Choose at least one weekday.");
            }
        }
        Schedule::EveryNDays { n } if !(1..=365).contains(n) => {
            return bad("Every N days needs N between 1 and 365.");
        }
        Schedule::PerWeek { n } if !(1..=7).contains(n) => {
            return bad("Times per week must be 1–7.");
        }
        Schedule::PerMonth { n } if !(1..=31).contains(n) => {
            return bad("Times per month must be 1–31.");
        }
        _ => {}
    }
    match h.kind {
        HabitKind::Amount => {
            if !h.target.is_finite() || h.target <= 0.0 || h.target > 1_000_000.0 {
                return bad("Set a daily goal above zero.");
            }
            h.steps.clear();
        }
        HabitKind::Check | HabitKind::Avoid => {
            h.target = 1.0;
            h.unit = None;
        }
    }
    if h.kind == HabitKind::Avoid {
        h.steps.clear();
        h.schedule = Schedule::Daily; // avoid habits are judged every day
    }
    h.steps = h
        .steps
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if h.steps.len() > MAX_STEPS || h.steps.iter().any(|s| s.chars().count() > MAX_NAME) {
        return bad("Use at most 20 short checklist steps.");
    }
    h.unit = h
        .unit
        .map(|u| u.trim().chars().take(16).collect::<String>())
        .filter(|u| !u.is_empty());
    Ok(h)
}

/// Habit plus its JSON/date columns, parsed after the row is read.
struct RawHabit(Habit, String, String, String);

fn row_to_habit(r: &Row) -> rusqlite::Result<RawHabit> {
    Ok(RawHabit(
        Habit {
            id: r.get("id")?,
            name: r.get("name")?,
            kind: parse_kind(&r.get::<_, String>("kind")?),
            schedule: Schedule::Daily, // filled below from JSON
            target: r.get("target")?,
            unit: r.get("unit")?,
            colour: r.get("colour")?,
            icon: r.get("icon")?,
            steps: Vec::new(),
            start_date: NaiveDate::MIN,
            archived: r.get::<_, Option<String>>("archived_at")?.is_some(),
            sort: r.get("sort")?,
        },
        r.get("schedule_json")?,
        r.get("steps_json")?,
        r.get("start_date")?,
    ))
}

fn finish_habit(RawHabit(mut h, sched, steps, start): RawHabit) -> Result<Habit, Error> {
    h.schedule = json(&sched)?;
    h.steps = json(&steps)?;
    h.start_date = parse_date(&start)?;
    Ok(h)
}

const HABIT_COLS: &str = "id, name, kind, schedule_json, target, unit, colour, icon, steps_json, start_date, archived_at, sort";

impl Db {
    pub fn create_habit(
        &mut self,
        input: &HabitInput,
        today: NaiveDate,
        source: Source,
    ) -> Result<Habit, Error> {
        let h = validate(input)?;
        let (id, now) = (new_id(), now_utc());
        let sched = serde_json::to_string(&h.schedule).expect("schedule serialises");
        let tx = self.conn.transaction()?;
        let sort: i64 = tx.query_row("SELECT COALESCE(MAX(sort), 0) + 1 FROM habits", [], |r| {
            r.get(0)
        })?;
        tx.execute(
            "INSERT INTO habits (id, name, kind, schedule_json, target, unit, colour, icon, steps_json, start_date, sort, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
            params![id, h.name, kind_str(h.kind), sched, h.target, h.unit, h.colour, h.icon,
                serde_json::to_string(&h.steps).expect("steps"), today.to_string(), sort, now],
        )?;
        let hid = new_id();
        tx.execute(
            "INSERT INTO habit_schedule_history (id, habit_id, effective_from, schedule_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![hid, id, today.to_string(), sched, now],
        )?;
        log_change(&tx, "habits", &id, Op::Insert, source)?;
        log_change(&tx, "habit_schedule_history", &hid, Op::Insert, source)?;
        tx.commit()?;
        self.habit(&id)
    }

    /// Edits keep history: a schedule change takes effect from `today`; earlier days keep
    /// the schedule that was in force then.
    pub fn update_habit(
        &mut self,
        id: &str,
        input: &HabitInput,
        today: NaiveDate,
        source: Source,
    ) -> Result<Habit, Error> {
        let h = validate(input)?;
        let old = self.habit(id)?;
        let sched = serde_json::to_string(&h.schedule).expect("schedule serialises");
        let now = now_utc();
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE habits SET name = ?2, kind = ?3, schedule_json = ?4, target = ?5, unit = ?6, colour = ?7, icon = ?8, steps_json = ?9, updated_at = ?10
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, h.name, kind_str(h.kind), sched, h.target, h.unit, h.colour, h.icon,
                serde_json::to_string(&h.steps).expect("steps"), now],
        )?;
        log_change(&tx, "habits", id, Op::Update, source)?;
        if old.schedule != h.schedule {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT id FROM habit_schedule_history WHERE habit_id = ?1 AND effective_from = ?2",
                    params![id, today.to_string()],
                    |r| r.get(0),
                )
                .optional()?;
            let (hid, op) = match existing {
                Some(hid) => {
                    tx.execute(
                        "UPDATE habit_schedule_history SET schedule_json = ?2, updated_at = ?3, deleted_at = NULL WHERE id = ?1",
                        params![hid, sched, now],
                    )?;
                    (hid, Op::Update)
                }
                None => {
                    let hid = new_id();
                    tx.execute(
                        "INSERT INTO habit_schedule_history (id, habit_id, effective_from, schedule_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                        params![hid, id, today.to_string(), sched, now],
                    )?;
                    (hid, Op::Insert)
                }
            };
            log_change(&tx, "habit_schedule_history", &hid, op, source)?;
        }
        tx.commit()?;
        self.habit(id)
    }

    pub fn set_habit_archived(
        &mut self,
        id: &str,
        archived: bool,
        source: Source,
    ) -> Result<(), Error> {
        self.touch_habit(
            id,
            if archived {
                "archived_at = ?2"
            } else {
                "archived_at = NULL"
            },
            source,
            Op::Update,
        )
    }

    /// Soft delete: the row stays as a tombstone for sync and undo.
    pub fn delete_habit(&mut self, id: &str, source: Source) -> Result<(), Error> {
        self.touch_habit(id, "deleted_at = ?2", source, Op::Delete)
    }

    pub fn restore_habit(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE habits SET deleted_at = NULL, updated_at = ?2 WHERE id = ?1",
            params![id, now_utc()],
        )?;
        if n == 0 {
            return Err(Error::NotFound("habit"));
        }
        log_change(&tx, "habits", id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    fn touch_habit(&mut self, id: &str, set: &str, source: Source, op: Op) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        let sql = format!(
            "UPDATE habits SET {set}, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL"
        );
        let n = tx.execute(&sql, params![id, now_utc()])?;
        if n == 0 {
            return Err(Error::NotFound("habit"));
        }
        log_change(&tx, "habits", id, op, source)?;
        tx.commit()?;
        Ok(())
    }

    /// `ids` in the new display order.
    pub fn reorder_habits(&mut self, ids: &[String], source: Source) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        let now = now_utc();
        for (i, id) in ids.iter().enumerate() {
            if tx.execute(
                "UPDATE habits SET sort = ?2, updated_at = ?3 WHERE id = ?1 AND deleted_at IS NULL",
                params![id, i as i64 + 1, now],
            )? > 0
            {
                log_change(&tx, "habits", id, Op::Update, source)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Set (or clear with `None`) one day's value. Used for check-off and backfill.
    /// Check habits with steps: pass `steps`; the value becomes the number of steps done.
    pub fn set_log(
        &mut self,
        habit_id: &str,
        date: NaiveDate,
        value: Option<f64>,
        steps: &[bool],
        today: NaiveDate,
        source: Source,
    ) -> Result<(), Error> {
        if date > today {
            return Err(Error::Invalid("You can't log a day in the future.".into()));
        }
        let habit = self.habit(habit_id)?;
        let value = match (habit.kind, habit.steps.is_empty(), value) {
            (HabitKind::Check, false, Some(_)) => {
                Some(steps.iter().take(habit.steps.len()).filter(|s| **s).count() as f64)
            }
            (_, _, v) => v,
        };
        if let Some(v) = value
            && (!v.is_finite() || !(0.0..=1_000_000.0).contains(&v))
        {
            return Err(Error::Invalid("Enter a value of zero or more.".into()));
        }
        let steps_json =
            serde_json::to_string(&steps.iter().take(habit.steps.len()).collect::<Vec<_>>())
                .expect("steps");
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let existing: Option<(String, bool)> = tx
            .query_row(
                "SELECT id, deleted_at IS NULL FROM habit_logs WHERE habit_id = ?1 AND local_date = ?2",
                params![habit_id, date.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match (existing, value) {
            (None, None) => {}
            (None, Some(v)) => {
                let id = new_id();
                tx.execute(
                    "INSERT INTO habit_logs (id, habit_id, local_date, value, steps_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                    params![id, habit_id, date.to_string(), v, steps_json, now],
                )?;
                log_change(&tx, "habit_logs", &id, Op::Insert, source)?;
            }
            (Some((id, live)), None) => {
                if live {
                    tx.execute(
                        "UPDATE habit_logs SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                        params![id, now],
                    )?;
                    log_change(&tx, "habit_logs", &id, Op::Delete, source)?;
                }
            }
            (Some((id, _)), Some(v)) => {
                tx.execute(
                    "UPDATE habit_logs SET value = ?2, steps_json = ?3, deleted_at = NULL, updated_at = ?4 WHERE id = ?1",
                    params![id, v, steps_json, now],
                )?;
                log_change(&tx, "habit_logs", &id, Op::Update, source)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn habit(&self, id: &str) -> Result<Habit, Error> {
        let raw = self
            .conn
            .query_row(
                &format!("SELECT {HABIT_COLS} FROM habits WHERE id = ?1 AND deleted_at IS NULL"),
                [id],
                row_to_habit,
            )
            .optional()?
            .ok_or(Error::NotFound("habit"))?;
        finish_habit(raw)
    }

    pub fn list_habits(&self, include_archived: bool) -> Result<Vec<Habit>, Error> {
        let sql = format!(
            "SELECT {HABIT_COLS} FROM habits WHERE deleted_at IS NULL {} ORDER BY sort, created_at",
            if include_archived {
                ""
            } else {
                "AND archived_at IS NULL"
            }
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], row_to_habit)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(finish_habit).collect()
    }

    pub(crate) fn history(
        &self,
        h: &Habit,
    ) -> Result<(History, BTreeMap<NaiveDate, Vec<bool>>), Error> {
        let mut stmt = self.conn.prepare(
            "SELECT effective_from, schedule_json FROM habit_schedule_history WHERE habit_id = ?1 AND deleted_at IS NULL ORDER BY effective_from",
        )?;
        let mut schedules = Vec::new();
        for r in stmt.query_map([&h.id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (d, s) = r?;
            schedules.push((parse_date(&d)?, json::<Schedule>(&s)?));
        }
        if schedules.is_empty() {
            schedules.push((h.start_date, h.schedule.clone()));
        }
        let mut stmt = self.conn.prepare(
            "SELECT local_date, value, steps_json FROM habit_logs WHERE habit_id = ?1 AND deleted_at IS NULL",
        )?;
        let (mut logs, mut steps) = (BTreeMap::new(), BTreeMap::new());
        for r in stmt.query_map([&h.id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, f64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (d, v, s) = r?;
            let d = parse_date(&d)?;
            logs.insert(d, v);
            steps.insert(d, json(&s)?);
        }
        let target = match h.kind {
            HabitKind::Amount => h.target,
            HabitKind::Check => h.steps.len().max(1) as f64,
            HabitKind::Avoid => 1.0,
        };
        Ok((
            History {
                kind: h.kind,
                target,
                start: h.start_date,
                schedules,
                logs,
            },
            steps,
        ))
    }

    fn today_row(
        &self,
        h: Habit,
        hist: &History,
        steps: &BTreeMap<NaiveDate, Vec<bool>>,
        today: NaiveDate,
    ) -> HabitToday {
        let mut steps_done = steps.get(&today).cloned().unwrap_or_default();
        steps_done.resize(h.steps.len(), false);
        HabitToday {
            due: hist.is_due(today),
            value: hist.logs.get(&today).copied().unwrap_or(0.0),
            // A clean avoid day has no log at all, and is done.
            done: (h.kind == HabitKind::Avoid || hist.logs.contains_key(&today))
                && hist.done(today),
            streak: hist.streak(today),
            period: hist.period_progress(today),
            steps_done,
            habit: h,
        }
    }

    pub fn habit_detail(&self, id: &str, today: NaiveDate) -> Result<HabitDetail, Error> {
        let h = self.habit(id)?;
        let (hist, steps) = self.history(&h)?;
        let stats = HabitStats {
            rate_7: hist.rate(today, 7),
            rate_30: hist.rate(today, 30),
            rate_365: hist.rate(today, 365),
            by_weekday: hist.by_weekday(today),
            strength: hist.strength(today),
        };
        let heatmap = engine::days_back(today, 365)
            .map(|d| hist.cell(d))
            .collect();
        Ok(HabitDetail {
            today: self.today_row(h, &hist, &steps, today),
            stats,
            heatmap,
        })
    }

    /// Everything the Habits tab and Today need in one call. `days` = heatmap length.
    pub fn overview(&self, today: NaiveDate, days: u64) -> Result<Overview, Error> {
        let mut habits = Vec::new();
        let mut hists = Vec::new();
        for h in self.list_habits(false)? {
            let (hist, steps) = self.history(&h)?;
            habits.push(self.today_row(h, &hist, &steps, today));
            hists.push(hist);
        }
        let heatmap: Vec<HeatCell> = engine::days_back(today, days)
            .map(|d| engine::overall_cell(&hists, d))
            .collect();
        Ok(Overview {
            today,
            habits,
            todos: self.todos_for(today)?,
            heatmap,
            rate_7: engine::overall_rate(&hists, today, 7),
            rate_30: engine::overall_rate(&hists, today, 30),
            rate_365: engine::overall_rate(&hists, today, 365),
        })
    }
}
