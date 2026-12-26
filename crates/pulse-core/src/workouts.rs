//! Workout sessions: start (from a scheduled session, a program day, or empty), log sets, finish
//! with a feel score (1-10, the Health add-on), summaries with volume and PRs, and merging an
//! overlapping imported activity (only when the user asks; D27).

use crate::db::{Op, log_change, new_id, now_utc};
use crate::program_parse::describe;
use crate::{Db, Error, Source};
use chrono::{DateTime, NaiveDate, Utc};
use pulse_types::{
    Feel, HealthDay, MergeOffer, PersonalRecord, ScheduledSession, SessionStatus, SetInput,
    WorkoutDetail, WorkoutExercise, WorkoutSet, WorkoutSummary,
};
use rusqlite::{OptionalExtension, Transaction, params};

/// Estimated one-rep max, Epley: w × (1 + r / 30); a single is the weight itself.
/// Only meaningful for 1-10 reps, so None above that (D27).
pub fn e1rm(weight_kg: f64, reps: u32) -> Option<f64> {
    match reps {
        0 => None,
        1 => Some(weight_kg),
        r if r <= 10 => Some(weight_kg * (1.0 + r as f64 / 30.0)),
        _ => None,
    }
}

/// Seconds two windows share, as a percentage (0-100) of the shorter window. Pure.
pub fn overlap_pct(a: (i64, i64), b: (i64, i64)) -> u8 {
    let shared = (a.1.min(b.1) - a.0.max(b.0)).max(0);
    let shorter = (a.1 - a.0).min(b.1 - b.0);
    if shorter <= 0 {
        return 0;
    }
    ((shared * 100) / shorter).clamp(0, 100) as u8
}

/// Merge is offered at or above this overlap of the shorter window.
pub const MERGE_THRESHOLD_PCT: u8 = 50;

pub fn validate_feel(f: &Feel) -> Result<(), Error> {
    if !(1..=10).contains(&f.score) {
        return Err(Error::Invalid("Rate how it felt from 1 to 10.".into()));
    }
    if f.note.chars().count() > 2000 {
        return Err(Error::Invalid(
            "Keep the note under 2000 characters.".into(),
        ));
    }
    Ok(())
}

pub fn validate_set(s: &SetInput) -> Result<(), Error> {
    if s.weight_kg
        .is_some_and(|w| !w.is_finite() || !(0.0..=1000.0).contains(&w))
    {
        return Err(Error::Invalid("Weight must be 0-1000 kg.".into()));
    }
    if s.reps.is_some_and(|r| r > 1000) || s.duration_s.is_some_and(|d| d > 86_400) {
        return Err(Error::Invalid("That number is too large.".into()));
    }
    if s.rpe.is_some_and(|r| !(1.0..=10.0).contains(&r)) {
        return Err(Error::Invalid("RPE is 1-10.".into()));
    }
    Ok(())
}

fn fmt_kg(w: f64) -> String {
    let s = format!("{w:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s} kg")
}

/// "80 kg × 5", "× 12", "45 s".
fn fmt_set(s: &SetInput) -> String {
    match (s.weight_kg.filter(|w| *w > 0.0), s.reps, s.duration_s) {
        (Some(w), Some(r), _) => format!("{} × {r}", fmt_kg(w)),
        (None, Some(r), _) => format!("× {r}"),
        (Some(w), None, Some(d)) => format!("{} · {d} s", fmt_kg(w)),
        (_, None, Some(d)) => format!("{d} s"),
        (Some(w), None, None) => fmt_kg(w),
        _ => String::new(),
    }
}

fn parse_ts(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp())
}

/// What to start a session from.
pub enum StartFrom<'a> {
    Session(&'a ScheduledSession),
    Day(&'a str),
    Empty,
}

struct SetRow {
    id: String,
    exercise_id: String,
    name: String,
    order: u32,
    set_index: u32,
    target: String,
    input: SetInput,
    programme: Option<ProgrammeKey>,
    result: Option<String>,
    detail: Option<String>,
}

#[derive(serde::Deserialize)]
struct GuidanceSnapshot {
    work: NamedGuidance,
}
#[derive(serde::Deserialize)]
struct NamedGuidance {
    name: String,
    #[serde(flatten)]
    cue: pulse_types::ProgrammeGuidance,
}

/// A template can recur indefinitely. Its date before any move, together
/// with the instance and source item, identifies this particular effort.
struct ProgrammeKey {
    instance: String,
    occurrence: NaiveDate,
    item: String,
    comparison: String,
}

struct ProgrammeTarget {
    key: ProgrammeKey,
    text: String,
    detail: String,
}

impl ProgrammeTarget {
    fn snapshot(
        &self,
        tx: &Transaction,
        workout: &str,
        order: usize,
        source: Source,
    ) -> Result<(), Error> {
        let id = new_id();
        tx.execute(
            "INSERT INTO programme_actuals
             (id, instance_id, occurrence, item_id, workout_id, exercise_order, comparison, target,
              detail_json, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)",
            params![
                id,
                self.key.instance,
                self.key.occurrence,
                self.key.item,
                workout,
                order as i64,
                self.key.comparison,
                self.text,
                self.detail,
                now_utc()
            ],
        )?;
        log_change(tx, "programme_actuals", &id, Op::Insert, source)
    }
}

impl Db {
    fn programme_target(
        &self,
        instance: &str,
        occurrence: NaiveDate,
        item: &str,
    ) -> Result<ProgrammeTarget, Error> {
        self.conn
            .query_row(
                "SELECT stable_id, comparison, target, detail_json
             FROM programme_items WHERE id = ?1 AND deleted_at IS NULL",
                [item],
                |r| {
                    Ok(ProgrammeTarget {
                        key: ProgrammeKey {
                            instance: instance.into(),
                            occurrence,
                            item: r.get(0)?,
                            comparison: r.get(1)?,
                        },
                        text: r.get(2)?,
                        detail: r.get(3)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound("programme target"))
    }

    /// Do not borrow the heaviest set from an unrelated variant, another
    /// instance, or a later occurrence when reviewing history.
    fn comparable_set(&self, key: &ProgrammeKey) -> Result<Option<SetInput>, Error> {
        Ok(self
            .conn
            .query_row(
                "SELECT s.weight_kg, s.reps, s.duration_s
             FROM programme_actuals a
             JOIN workouts w ON w.id = a.workout_id
             JOIN workout_sets s ON s.workout_id = w.id AND s.exercise_order = a.exercise_order
             WHERE a.instance_id = ?1 AND a.comparison = ?2 AND a.occurrence < ?3
               AND a.deleted_at IS NULL AND s.deleted_at IS NULL AND w.deleted_at IS NULL
               AND w.ended_at IS NOT NULL AND s.done_at IS NOT NULL AND s.is_warmup = 0
             ORDER BY a.occurrence DESC, (a.item_id = ?4) DESC, coalesce(s.weight_kg,0) DESC,
                      coalesce(s.reps,0) DESC, coalesce(s.duration_s,0) DESC LIMIT 1",
                params![key.instance, key.comparison, key.occurrence, key.item],
                |r| {
                    Ok(SetInput {
                        weight_kg: r.get(0)?,
                        reps: r.get(1)?,
                        duration_s: r.get(2)?,
                        ..Default::default()
                    })
                },
            )
            .optional()?)
    }

    /// Starts a workout. From a program day, every item gets its prescribed sets, pre-filled with
    /// the program load or, failing that, last time's top set.
    pub fn start_workout(
        &mut self,
        from: StartFrom,
        local_date: NaiveDate,
        now: DateTime<Utc>,
        source: Source,
    ) -> Result<String, Error> {
        let (day_id, session) = match from {
            StartFrom::Session(s) => {
                let live = self.current_session(s)?;
                if let Some(w) = live.workout_id {
                    return Ok(w);
                }
                if live.status == SessionStatus::Skipped {
                    return Err(Error::Invalid(
                        "Restore this skipped session before starting it.".into(),
                    ));
                }
                (Some(live.day_id.clone()), Some(live))
            }
            StartFrom::Day(d) => (Some(d.to_string()), None),
            StartFrom::Empty => (None, None),
        };
        let instance = day_id
            .as_deref()
            .map(|d| self.imported_instance(d))
            .transpose()?
            .flatten();
        let occurrence = if let Some(instance) = instance {
            let date = session
                .as_ref()
                .filter(|s| s.programme.is_some() && s.schedule_id.is_some())
                .and_then(|s| s.original_date)
                .ok_or_else(|| {
                    Error::Invalid("Start this programme from its scheduled date.".into())
                })?;
            Some((instance, date))
        } else {
            None
        };
        let (title, items) = match &day_id {
            Some(d) => {
                let name: String = self
                    .conn
                    .query_row(
                        "SELECT name FROM program_days WHERE id = ?1 AND deleted_at IS NULL",
                        [d],
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or(Error::NotFound("program day"))?;
                (name, self.program_items(d)?)
            }
            None => ("Workout".to_string(), Vec::new()),
        };
        let mut prefill = Vec::new();
        if occurrence.is_some() && items.is_empty() {
            return Err(Error::NotFound("programme items"));
        }
        for it in &items {
            let Some(ex) = &it.exercise_id else {
                if occurrence.is_some() {
                    return Err(Error::NotFound("programme exercise"));
                }
                continue;
            };
            let programme = occurrence
                .as_ref()
                .map(|(instance, date)| self.programme_target(instance, *date, &it.id))
                .transpose()?;
            let last = match &programme {
                Some(target) => self.comparable_set(&target.key)?,
                None => self.top_set(ex, None)?,
            };
            prefill.push((ex, &it.rx, last, programme));
        }
        let started = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let tx = self.conn.transaction()?;
        let id = new_id();
        let ts = now_utc();
        tx.execute(
            "INSERT INTO workouts (id, local_date, started_at, program_day_id, source, activity_type, note, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'manual', ?5, '', ?6, ?6)",
            params![id, local_date, started, day_id, title, ts],
        )?;
        log_change(&tx, "workouts", &id, Op::Insert, source)?;
        for (order, (ex, rx, last, programme)) in prefill.into_iter().enumerate() {
            let target = if let Some(programme) = programme {
                programme.snapshot(&tx, &id, order, source)?;
                programme.text
            } else {
                describe(rx)
            };
            let n = rx.sets.unwrap_or(1).clamp(1, 50);
            for i in 0..n {
                let input = SetInput {
                    weight_kg: rx.load_kg.or(last.as_ref().and_then(|l| l.weight_kg)),
                    reps: rx.reps_max.or(rx.reps_min),
                    duration_s: rx.duration_s,
                    rpe: None,
                    is_warmup: false,
                    done: false,
                };
                insert_set(&tx, &id, ex, order as u32, i, &target, &input, source)?;
            }
        }
        if let Some(s) = &session {
            Self::upsert_session(
                &tx,
                s,
                s.local_date,
                SessionStatus::InProgress,
                Some(&id),
                source,
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Best non-warm-up set of an exercise in a finished workout other than `except`, most recent
    /// workout first: (heaviest, then most reps). Used for "last time" and pre-fill.
    fn top_set(&self, exercise_id: &str, except: Option<&str>) -> Result<Option<SetInput>, Error> {
        let w: Option<String> = self
            .conn
            .query_row(
                "SELECT w.id FROM workouts w JOIN workout_sets s ON s.workout_id = w.id
                 WHERE s.exercise_id = ?1 AND s.done_at IS NOT NULL AND s.is_warmup = 0 AND s.deleted_at IS NULL
                   AND w.deleted_at IS NULL AND w.ended_at IS NOT NULL AND w.id IS NOT ?2
                 ORDER BY w.started_at DESC LIMIT 1",
                params![exercise_id, except],
                |r| r.get(0),
            )
            .optional()?;
        let Some(w) = w else { return Ok(None) };
        Ok(self
            .conn
            .query_row(
                "SELECT weight_kg, reps, duration_s FROM workout_sets WHERE workout_id = ?1 AND exercise_id = ?2
                 AND done_at IS NOT NULL AND is_warmup = 0 AND deleted_at IS NULL
                 ORDER BY coalesce(weight_kg, 0) DESC, coalesce(reps, 0) DESC, coalesce(duration_s, 0) DESC LIMIT 1",
                params![w, exercise_id],
                |r| Ok(SetInput { weight_kg: r.get(0)?, reps: r.get(1)?, duration_s: r.get(2)?, ..Default::default() }),
            )
            .optional()?)
    }

    fn workout_open(tx: &Transaction, id: &str) -> Result<(), Error> {
        // Legacy plans allow corrections after finishing. A programme log is
        // a frozen result for its occurrence, including any extra sets.
        let frozen: Option<bool> = tx
            .query_row(
                "SELECT w.ended_at IS NOT NULL AND coalesce(d.program_id GLOB 'pg-*', 0)
                 FROM workouts w LEFT JOIN program_days d ON d.id = w.program_day_id
                 WHERE w.id = ?1 AND w.deleted_at IS NULL AND w.source = 'manual'",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        match frozen {
            None => Err(Error::NotFound("workout")),
            Some(true) => Err(Error::Invalid(
                "Finished programme workouts are read-only.".into(),
            )),
            Some(false) => Ok(()),
        }
    }

    fn set_editable(tx: &Transaction, set_id: &str) -> Result<(), Error> {
        let workout: String = tx
            .query_row(
                "SELECT workout_id FROM workout_sets WHERE id = ?1 AND deleted_at IS NULL",
                [set_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound("set"))?;
        Self::workout_open(tx, &workout)
    }

    pub fn add_exercise_to_workout(
        &mut self,
        workout_id: &str,
        exercise_id: &str,
        source: Source,
    ) -> Result<(), Error> {
        self.exercise(exercise_id)?;
        let last = self.top_set(exercise_id, Some(workout_id))?;
        let tx = self.conn.transaction()?;
        Self::workout_open(&tx, workout_id)?;
        let order: u32 = tx.query_row(
            "SELECT coalesce(max(exercise_order) + 1, 0) FROM workout_sets WHERE workout_id = ?1",
            [workout_id],
            |r| r.get(0),
        )?;
        let input = SetInput {
            weight_kg: last.as_ref().and_then(|l| l.weight_kg),
            reps: last.as_ref().and_then(|l| l.reps),
            ..Default::default()
        };
        insert_set(&tx, workout_id, exercise_id, order, 0, "", &input, source)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds a set after the exercise's last one, copying its values ("copy previous set").
    pub fn add_set(
        &mut self,
        workout_id: &str,
        exercise_id: &str,
        warmup: bool,
        source: Source,
    ) -> Result<String, Error> {
        self.add_set_for_item(workout_id, exercise_id, None, warmup, source)
    }

    /// Old clients only provide an exercise id. That is sufficient for a
    /// legacy workout or a single item, never for two distinct targets.
    fn selected_order(
        tx: &Transaction,
        workout: &str,
        exercise: &str,
        item: Option<&str>,
    ) -> Result<Option<u32>, Error> {
        let orders: Vec<(u32, Option<String>)> = tx
            .prepare(
                "SELECT DISTINCT s.exercise_order, a.item_id
             FROM workout_sets s LEFT JOIN programme_actuals a
               ON a.workout_id = s.workout_id AND a.exercise_order = s.exercise_order
                 AND a.deleted_at IS NULL
             WHERE s.workout_id = ?1 AND s.exercise_id = ?2 AND s.deleted_at IS NULL
               AND (?3 IS NULL OR a.item_id = ?3)",
            )?
            .query_map(params![workout, exercise, item], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        if item.is_some() && orders.is_empty() {
            return Err(Error::NotFound("programme item in this workout"));
        }
        if orders.iter().all(|(_, id)| id.is_none()) {
            return Ok(None); // Preserve old duplicate-exercise behaviour.
        }
        match orders.as_slice() {
            [(order, _)] => Ok(Some(*order)),
            _ => Err(Error::Invalid(
                "This exercise appears more than once. Choose a programme item.".into(),
            )),
        }
    }

    pub fn add_set_for_item(
        &mut self,
        workout_id: &str,
        exercise_id: &str,
        item_id: Option<&str>,
        warmup: bool,
        source: Source,
    ) -> Result<String, Error> {
        let tx = self.conn.transaction()?;
        Self::workout_open(&tx, workout_id)?;
        let selected = Self::selected_order(&tx, workout_id, exercise_id, item_id)?;
        #[allow(clippy::type_complexity)]
        let prev: Option<(u32, u32, String, Option<f64>, Option<u32>, Option<u32>)> = tx
            .query_row(
                "SELECT exercise_order, set_index, target_text, weight_kg, reps, duration_s FROM workout_sets
                 WHERE workout_id = ?1 AND exercise_id = ?2 AND deleted_at IS NULL
                   AND (?3 IS NULL OR exercise_order = ?3) ORDER BY set_index DESC LIMIT 1",
                params![workout_id, exercise_id, selected],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;
        let (order, idx, target, w, r, d) =
            prev.ok_or(Error::NotFound("exercise in this workout"))?;
        let input = SetInput {
            weight_kg: w,
            reps: r,
            duration_s: d,
            is_warmup: warmup,
            ..Default::default()
        };
        let id = insert_set(
            &tx,
            workout_id,
            exercise_id,
            order,
            idx + 1,
            &target,
            &input,
            source,
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn update_set(
        &mut self,
        set_id: &str,
        input: &SetInput,
        source: Source,
    ) -> Result<(), Error> {
        validate_set(input)?;
        let now = now_utc();
        let tx = self.conn.transaction()?;
        Self::set_editable(&tx, set_id)?;
        let done_at: Option<String> = if input.done {
            Some(
                tx.query_row(
                    "SELECT coalesce(done_at, ?2) FROM workout_sets WHERE id = ?1",
                    params![set_id, now],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(now.clone()),
            )
        } else {
            None
        };
        let n = tx.execute(
            "UPDATE workout_sets SET weight_kg = ?2, reps = ?3, duration_s = ?4, rpe = ?5, is_warmup = ?6, done_at = ?7, updated_at = ?8
             WHERE id = ?1 AND deleted_at IS NULL",
            params![set_id, input.weight_kg, input.reps, input.duration_s, input.rpe, input.is_warmup, done_at, now],
        )?;
        if n == 0 {
            return Err(Error::NotFound("set"));
        }
        log_change(&tx, "workout_sets", set_id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_set(&mut self, set_id: &str, source: Source) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        Self::set_editable(&tx, set_id)?;
        if tx.execute("UPDATE workout_sets SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL", params![set_id, now])? == 0 {
            return Err(Error::NotFound("set"));
        }
        log_change(&tx, "workout_sets", set_id, Op::Delete, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_exercise_from_workout(
        &mut self,
        workout_id: &str,
        exercise_id: &str,
        source: Source,
    ) -> Result<(), Error> {
        self.remove_workout_item(workout_id, exercise_id, None, source)
    }

    pub fn remove_workout_item(
        &mut self,
        workout_id: &str,
        exercise_id: &str,
        item_id: Option<&str>,
        source: Source,
    ) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        Self::workout_open(&tx, workout_id)?;
        let selected = Self::selected_order(&tx, workout_id, exercise_id, item_id)?;
        let ids: Vec<String> = tx
            .prepare("SELECT id FROM workout_sets WHERE workout_id = ?1 AND exercise_id = ?2 AND deleted_at IS NULL AND (?3 IS NULL OR exercise_order = ?3)")?
            .query_map(params![workout_id, exercise_id, selected], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in &ids {
            tx.execute(
                "UPDATE workout_sets SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
            log_change(&tx, "workout_sets", id, Op::Delete, source)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Ends the session, records how it felt (1-10), and marks its scheduled session Done.
    pub fn finish_workout(
        &mut self,
        id: &str,
        feel: &Feel,
        now: DateTime<Utc>,
        source: Source,
    ) -> Result<WorkoutSummary, Error> {
        validate_feel(feel)?;
        let ts = now_utc();
        let ended = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let tx = self.conn.transaction()?;
        Self::workout_open(&tx, id)?;
        let started: String = tx
            .query_row("SELECT started_at FROM workouts WHERE id = ?1 AND deleted_at IS NULL AND source = 'manual'", [id], |r| r.get(0))
            .optional()?
            .ok_or(Error::NotFound("workout"))?;
        let dur = parse_ts(&ended)
            .zip(parse_ts(&started))
            .map(|(e, s)| (e - s).max(0));
        tx.execute(
            "UPDATE workouts SET ended_at = ?2, duration_s = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, ended, dur, ts],
        )?;
        log_change(&tx, "workouts", id, Op::Update, source)?;
        tx.execute(
            "INSERT INTO workout_feel (workout_id, score, note, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT (workout_id) DO UPDATE SET score = excluded.score, note = excluded.note, updated_at = excluded.updated_at, deleted_at = NULL",
            params![id, feel.score, feel.note.trim(), ts],
        )?;
        log_change(&tx, "workout_feel", id, Op::Insert, source)?;
        let sids: Vec<String> = tx
            .prepare(
                "SELECT id FROM scheduled_sessions WHERE workout_id = ?1 AND deleted_at IS NULL",
            )?
            .query_map([id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for s in sids {
            tx.execute(
                "UPDATE scheduled_sessions SET status = 'done', updated_at = ?2 WHERE id = ?1",
                params![s, ts],
            )?;
            log_change(&tx, "scheduled_sessions", &s, Op::Update, source)?;
        }
        tx.commit()?;
        self.workout_summary(id)
    }

    fn day_is_cardio(&self, day_id: &str) -> Result<bool, Error> {
        Ok(self
            .conn
            .query_row(
                "SELECT kind = 'cardio' FROM program_days WHERE id = ?1",
                [day_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Sets a finished workout's duration by hand (cardio logged after the fact). 1-600 minutes.
    pub fn set_workout_duration(
        &mut self,
        id: &str,
        minutes: u32,
        source: Source,
    ) -> Result<(), Error> {
        if !(1..=600).contains(&minutes) {
            return Err(Error::Invalid("Duration must be 1-600 minutes.".into()));
        }
        let tx = self.conn.transaction()?;
        Self::workout_open(&tx, id)?;
        let n = tx.execute(
            "UPDATE workouts SET duration_s = ?2, updated_at = ?3 WHERE id = ?1 AND deleted_at IS NULL AND source = 'manual' AND ended_at IS NOT NULL",
            params![id, i64::from(minutes) * 60, now_utc()],
        )?;
        if n == 0 {
            return Err(Error::NotFound("finished workout"));
        }
        log_change(&tx, "workouts", id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    /// Soft-deletes a workout. Its scheduled session goes back to Scheduled; merged activities are released.
    pub fn delete_workout(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let ts = now_utc();
        let tx = self.conn.transaction()?;
        if tx.execute("UPDATE workouts SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL", params![id, ts])? == 0 {
            return Err(Error::NotFound("workout"));
        }
        log_change(&tx, "workouts", id, Op::Delete, source)?;
        let actuals: Vec<String> = tx
            .prepare(
                "SELECT id FROM programme_actuals WHERE workout_id = ?1 AND deleted_at IS NULL",
            )?
            .query_map([id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for actual in actuals {
            tx.execute(
                "UPDATE programme_actuals SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![actual, ts],
            )?;
            log_change(&tx, "programme_actuals", &actual, Op::Delete, source)?;
        }
        for (sql, entity) in [
            (
                "SELECT id FROM scheduled_sessions WHERE workout_id = ?1 AND deleted_at IS NULL",
                "scheduled_sessions",
            ),
            (
                "SELECT id FROM workouts WHERE merged_into = ?1 AND deleted_at IS NULL",
                "workouts",
            ),
        ] {
            let ids: Vec<String> = tx
                .prepare(sql)?
                .query_map([id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for x in ids {
                if entity == "scheduled_sessions" {
                    tx.execute("UPDATE scheduled_sessions SET status = 'scheduled', workout_id = NULL, updated_at = ?2 WHERE id = ?1", params![x, ts])?;
                } else {
                    tx.execute(
                        "UPDATE workouts SET merged_into = NULL, updated_at = ?2 WHERE id = ?1",
                        params![x, ts],
                    )?;
                }
                log_change(&tx, entity, &x, Op::Update, source)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn set_rows(&self, workout_id: &str) -> Result<Vec<SetRow>, Error> {
        let mut st = self.conn.prepare(
            "SELECT s.id, s.exercise_id, e.name, s.exercise_order, s.set_index, s.target_text, s.weight_kg, s.reps, s.duration_s, s.rpe,
                    s.is_warmup, s.done_at IS NOT NULL, a.item_id, a.instance_id, a.occurrence, a.comparison, a.result, a.detail_json
             FROM workout_sets s JOIN exercises e ON e.id = s.exercise_id
             LEFT JOIN programme_actuals a ON a.workout_id = s.workout_id
               AND a.exercise_order = s.exercise_order AND a.deleted_at IS NULL
             WHERE s.workout_id = ?1 AND s.deleted_at IS NULL ORDER BY s.exercise_order, s.set_index",
        )?;
        let v = st
            .query_map([workout_id], |r| {
                Ok(SetRow {
                    id: r.get(0)?,
                    exercise_id: r.get(1)?,
                    name: r.get(2)?,
                    order: r.get(3)?,
                    set_index: r.get(4)?,
                    target: r.get(5)?,
                    programme: match r.get::<_, Option<String>>(12)? {
                        Some(item) => Some(ProgrammeKey {
                            item,
                            instance: r.get(13)?,
                            occurrence: r.get(14)?,
                            comparison: r.get(15)?,
                        }),
                        None => None,
                    },
                    result: r.get(16)?,
                    detail: r.get(17)?,
                    input: SetInput {
                        weight_kg: r.get(6)?,
                        reps: r.get(7)?,
                        duration_s: r.get(8)?,
                        rpe: r.get(9)?,
                        is_warmup: r.get(10)?,
                        done: r.get(11)?,
                    },
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// PRs in this workout against every earlier finished workout. A first-ever exercise is not a PR.
    fn prs(
        &self,
        workout_id: &str,
        started_at: &str,
        rows: &[SetRow],
    ) -> Result<Vec<PersonalRecord>, Error> {
        let mut out = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        for r in rows {
            if seen.contains(&r.exercise_id.as_str()) {
                continue;
            }
            seen.push(&r.exercise_id);
            let mine: Vec<&SetInput> = rows
                .iter()
                .filter(|x| x.exercise_id == r.exercise_id && x.input.done && !x.input.is_warmup)
                .map(|x| &x.input)
                .collect();
            if mine.is_empty() {
                continue;
            }
            let hist: Vec<(Option<f64>, Option<u32>)> = self
                .conn
                .prepare(
                    "SELECT s.weight_kg, s.reps FROM workout_sets s JOIN workouts w ON w.id = s.workout_id
                     WHERE s.exercise_id = ?1 AND s.done_at IS NOT NULL AND s.is_warmup = 0 AND s.deleted_at IS NULL
                       AND w.deleted_at IS NULL AND w.ended_at IS NOT NULL AND w.id != ?2 AND w.started_at < ?3",
                )?
                .query_map(params![r.exercise_id, workout_id, started_at], |x| Ok((x.get(0)?, x.get(1)?)))?
                .collect::<Result<_, _>>()?;
            if hist.is_empty() {
                continue;
            }
            let best_w = |v: &mut dyn Iterator<Item = (Option<f64>, Option<u32>)>| {
                v.filter(|(w, r)| w.is_some_and(|w| w > 0.0) && r.is_some_and(|r| r > 0))
                    .filter_map(|(w, _)| w)
                    .fold(None, |a: Option<f64>, w| Some(a.map_or(w, |a| a.max(w))))
            };
            let best_1rm = |v: &mut dyn Iterator<Item = (Option<f64>, Option<u32>)>| {
                v.filter_map(|(w, r)| e1rm(w?, r?))
                    .filter(|x| *x > 0.0)
                    .fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x))))
            };
            let best_bw_reps = |v: &mut dyn Iterator<Item = (Option<f64>, Option<u32>)>| {
                v.filter(|(w, _)| w.is_none_or(|w| w == 0.0))
                    .filter_map(|(_, r)| r)
                    .max()
            };
            let mine_pairs = || mine.iter().map(|s| (s.weight_kg, s.reps));
            if let (Some(m), Some(h)) =
                (best_w(&mut mine_pairs()), best_w(&mut hist.iter().copied()))
                && m > h + 1e-9
            {
                out.push(PersonalRecord {
                    exercise: r.name.clone(),
                    kind: "Heaviest".into(),
                    value: fmt_kg(m),
                });
            }
            if let (Some(m), Some(h)) = (
                best_1rm(&mut mine_pairs()),
                best_1rm(&mut hist.iter().copied()),
            ) && m > h + 0.05
                && !out.iter().any(|p| p.exercise == r.name)
            {
                out.push(PersonalRecord {
                    exercise: r.name.clone(),
                    kind: "Best est. 1RM".into(),
                    value: fmt_kg((m * 10.0).round() / 10.0),
                });
            }
            if let (Some(m), Some(h)) = (
                best_bw_reps(&mut mine_pairs()),
                best_bw_reps(&mut hist.iter().copied()),
            ) && m > h
            {
                out.push(PersonalRecord {
                    exercise: r.name.clone(),
                    kind: "Most reps".into(),
                    value: format!("{m} reps"),
                });
            }
        }
        Ok(out)
    }

    pub fn workout_summary(&self, id: &str) -> Result<WorkoutSummary, Error> {
        type Row = (
            NaiveDate,
            String,
            Option<String>,
            String,
            String,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<f64>,
            Option<String>,
            Option<String>,
        );
        let row: Row = self
            .conn
            .query_row(
                "SELECT w.local_date, w.started_at, w.ended_at, w.source, w.activity_type, w.duration_s, w.avg_hr, w.max_hr, w.steps,
                        w.kcal, w.merged_into,
                        CASE WHEN d.program_id GLOB 'pg-*' THEN w.activity_type ELSE d.name END
                 FROM workouts w LEFT JOIN program_days d ON d.id = w.program_day_id WHERE w.id = ?1 AND w.deleted_at IS NULL",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?)),
            )
            .optional()?
            .ok_or(Error::NotFound("workout"))?;
        let (
            local_date,
            started_at,
            ended_at,
            source,
            activity_type,
            duration_s,
            mut avg_hr,
            mut max_hr,
            mut steps,
            mut kcal,
            merged_into,
            day_name,
        ) = row;
        let rows = self.set_rows(id)?;
        let done: Vec<&SetRow> = rows
            .iter()
            .filter(|r| r.input.done && !r.input.is_warmup)
            .collect();
        let volume_kg = done
            .iter()
            .map(|r| r.input.weight_kg.unwrap_or(0.0) * r.input.reps.unwrap_or(0) as f64)
            .sum::<f64>();
        let prs = if ended_at.is_some() && source == "manual" {
            self.prs(id, &started_at, &rows)?
        } else {
            Vec::new()
        };
        let feel: Option<u8> = self
            .conn
            .query_row(
                "SELECT score FROM workout_feel WHERE workout_id = ?1 AND deleted_at IS NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        // HR / kcal / steps from a merged imported activity, where the session has none.
        if source == "manual" {
            #[allow(clippy::type_complexity)]
            let m: Option<(Option<i64>, Option<i64>, Option<i64>, Option<f64>)> = self
                .conn
                .query_row(
                    "SELECT avg_hr, max_hr, steps, kcal FROM workouts WHERE merged_into = ?1 AND deleted_at IS NULL ORDER BY started_at LIMIT 1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            if let Some((a, mx, st, k)) = m {
                avg_hr = avg_hr.or(a);
                max_hr = max_hr.or(mx);
                steps = steps.or(st);
                kcal = kcal.or(k);
            }
        }
        let title = match (source.as_str(), day_name) {
            ("manual", Some(d)) => d,
            _ => activity_type.clone(),
        };
        Ok(WorkoutSummary {
            id: id.to_string(),
            local_date,
            started_at,
            ended_at,
            title,
            source,
            activity_type,
            duration_s,
            volume_kg: (volume_kg * 10.0).round() / 10.0,
            sets_done: done.len() as u32,
            prs,
            feel,
            avg_hr,
            max_hr,
            steps,
            kcal,
            merged_into,
        })
    }

    pub fn workout_detail(&self, id: &str) -> Result<WorkoutDetail, Error> {
        let summary = self.workout_summary(id)?;
        let rows = self.set_rows(id)?;
        let mut exercises: Vec<WorkoutExercise> = Vec::new();
        for r in rows {
            if exercises
                .last()
                .is_none_or(|e| e.exercise_id != r.exercise_id || e.order != r.order)
            {
                let last_time = match &r.programme {
                    Some(key) => self.comparable_set(key)?,
                    None => self.top_set(&r.exercise_id, Some(id))?,
                }
                .map(|s| format!("last time: {}", fmt_set(&s)))
                .filter(|s| s != "last time: ");
                let (primary, secondary) = match self.exercise(&r.exercise_id) {
                    Ok(e) => (e.primary, e.secondary),
                    Err(Error::NotFound(_)) => Default::default(),
                    Err(e) => return Err(e),
                };
                let work = r
                    .detail
                    .as_deref()
                    .map(|s| {
                        serde_json::from_str::<GuidanceSnapshot>(s)
                            .map(|snapshot| snapshot.work)
                            .map_err(|_| Error::Corrupt("programme guidance".into()))
                    })
                    .transpose()?;
                exercises.push(WorkoutExercise {
                    item_id: r.programme.map(|key| key.item),
                    guidance: work.as_ref().map(|w| w.cue),
                    result: r.result,
                    primary,
                    secondary,
                    exercise_id: r.exercise_id.clone(),
                    name: work.map_or_else(|| r.name.clone(), |w| w.name),
                    order: r.order,
                    target: r.target.clone(),
                    last_time,
                    sets: Vec::new(),
                });
            }
            exercises.last_mut().expect("pushed").sets.push(WorkoutSet {
                id: r.id,
                set_index: r.set_index,
                input: r.input,
            });
        }
        let (program_day_id, note): (Option<String>, String) = self.conn.query_row(
            "SELECT program_day_id, note FROM workouts WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let feel = self
            .conn
            .query_row(
                "SELECT score, note FROM workout_feel WHERE workout_id = ?1 AND deleted_at IS NULL",
                [id],
                |r| {
                    Ok(Feel {
                        score: r.get(0)?,
                        note: r.get(1)?,
                    })
                },
            )
            .optional()?;
        let merged_ids: Vec<String> = self
            .conn
            .prepare("SELECT id FROM workouts WHERE merged_into = ?1 AND deleted_at IS NULL ORDER BY started_at")?
            .query_map([id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let merged = merged_ids
            .iter()
            .map(|m| self.workout_summary(m))
            .collect::<Result<_, _>>()?;
        let cardio_plan = match &program_day_id {
            Some(d) if self.day_is_cardio(d)? => self
                .program_items(d)?
                .into_iter()
                .map(|it| match it.notes.is_empty() {
                    true => it.exercise_name,
                    false => format!("{} · {}", it.exercise_name, it.notes),
                })
                .collect(),
            _ => Vec::new(),
        };
        Ok(WorkoutDetail {
            summary,
            program_day_id,
            exercises,
            feel,
            note,
            merged,
            cardio_plan,
        })
    }

    /// Finished and imported workouts, newest first (imported ones merged into a session are hidden).
    pub fn workout_history(&self, limit: usize) -> Result<Vec<WorkoutSummary>, Error> {
        let ids: Vec<String> = self
            .conn
            .prepare(
                "SELECT id FROM workouts WHERE deleted_at IS NULL AND merged_into IS NULL AND (ended_at IS NOT NULL OR source = 'manual')
                 ORDER BY started_at DESC LIMIT ?1",
            )?
            .query_map([limit as i64], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        ids.iter().map(|i| self.workout_summary(i)).collect()
    }

    fn activities_on(&self, date: NaiveDate) -> Result<Vec<WorkoutSummary>, Error> {
        let ids: Vec<String> = self
            .conn
            .prepare("SELECT id FROM workouts WHERE local_date = ?1 AND deleted_at IS NULL AND merged_into IS NULL ORDER BY started_at")?
            .query_map([date], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        ids.iter().map(|i| self.workout_summary(i)).collect()
    }

    /// Imported activities overlapping a finished session on `date` (≥ MERGE_THRESHOLD_PCT).
    pub fn merge_offers(&self, date: NaiveDate) -> Result<Vec<MergeOffer>, Error> {
        let acts = self.activities_on(date)?;
        let window = |w: &WorkoutSummary| {
            Some((parse_ts(&w.started_at)?, parse_ts(w.ended_at.as_deref()?)?))
        };
        let mut out = Vec::new();
        for gb in acts.iter().filter(|a| a.source == "gadgetbridge") {
            let Some(gw) = window(gb) else { continue };
            let best = acts
                .iter()
                .filter(|a| a.source == "manual")
                .filter_map(|m| Some((m, overlap_pct(gw, window(m)?))))
                .max_by_key(|(_, p)| *p);
            if let Some((m, pct)) = best.filter(|(_, p)| *p >= MERGE_THRESHOLD_PCT) {
                out.push(MergeOffer {
                    activity_id: gb.id.clone(),
                    workout_id: m.id.clone(),
                    activity_title: gb.title.clone(),
                    overlap_pct: pct,
                });
            }
        }
        Ok(out)
    }

    /// Attaches an imported activity to a logged session. Reversible with `unmerge_activity`.
    pub fn merge_activity(
        &mut self,
        activity_id: &str,
        workout_id: &str,
        source: Source,
    ) -> Result<(), Error> {
        let ok: bool = self.conn.query_row(
            "SELECT (SELECT count(*) FROM workouts WHERE id = ?1 AND source = 'gadgetbridge' AND deleted_at IS NULL AND merged_into IS NULL)
                  + (SELECT count(*) FROM workouts WHERE id = ?2 AND source = 'manual' AND deleted_at IS NULL) = 2",
            params![activity_id, workout_id],
            |r| r.get(0),
        )?;
        if !ok {
            return Err(Error::NotFound("activity or workout"));
        }
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE workouts SET merged_into = ?2, updated_at = ?3 WHERE id = ?1",
            params![activity_id, workout_id, now_utc()],
        )?;
        log_change(&tx, "workouts", activity_id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn unmerge_activity(&mut self, activity_id: &str, source: Source) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        if tx.execute(
            "UPDATE workouts SET merged_into = NULL, updated_at = ?2 WHERE id = ?1 AND merged_into IS NOT NULL AND deleted_at IS NULL",
            params![activity_id, now_utc()],
        )? == 0
        {
            return Err(Error::NotFound("merged activity"));
        }
        log_change(&tx, "workouts", activity_id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn health_day(&self, date: NaiveDate) -> Result<HealthDay, Error> {
        let steps: Option<i64> = self.conn.query_row(
            "SELECT max(steps) FROM daily_activity WHERE local_date = ?1 AND deleted_at IS NULL",
            [date],
            |r| r.get(0),
        )?;
        Ok(HealthDay {
            date,
            nutrition: self.nutrition_day(date)?,
            sessions: self.sessions_on(date)?,
            activities: self.activities_on(date)?,
            steps,
            merge_offers: self.merge_offers(date)?,
            metrics: self
                .health_metrics(date, date)?
                .into_iter()
                .map(|(_, m, v)| (m, v))
                .collect(),
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_set(
    tx: &Transaction,
    workout_id: &str,
    exercise_id: &str,
    order: u32,
    index: u32,
    target: &str,
    s: &SetInput,
    source: Source,
) -> Result<String, Error> {
    let id = new_id();
    let now = now_utc();
    tx.execute(
        "INSERT INTO workout_sets (id, workout_id, exercise_id, exercise_order, set_index, target_text, weight_kg, reps, duration_s, rpe,
         is_warmup, done_at, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?13)",
        params![id, workout_id, exercise_id, order, index, target, s.weight_kg, s.reps, s.duration_s, s.rpe, s.is_warmup, s.done.then(|| now.clone()), now],
    )?;
    log_change(tx, "workout_sets", &id, Op::Insert, source)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epley() {
        assert_eq!(e1rm(100.0, 1), Some(100.0));
        assert!((e1rm(100.0, 5).unwrap() - 116.666).abs() < 0.01);
        assert_eq!(e1rm(100.0, 12), None);
        assert_eq!(e1rm(100.0, 0), None);
    }

    #[test]
    fn overlap() {
        assert_eq!(overlap_pct((0, 3600), (0, 3600)), 100);
        assert_eq!(overlap_pct((0, 3600), (1800, 5400)), 50);
        assert_eq!(
            overlap_pct((0, 3600), (3600, 7200)),
            0,
            "touching is not overlapping"
        );
        assert_eq!(
            overlap_pct((0, 600), (0, 3600)),
            100,
            "short walk inside a long session"
        );
        assert_eq!(overlap_pct((0, 0), (0, 3600)), 0);
        assert!(overlap_pct((0, 3600), (2000, 9000)) < MERGE_THRESHOLD_PCT);
    }

    #[test]
    fn feel_is_one_to_ten() {
        for s in [0u8, 11, 255] {
            assert!(
                validate_feel(&Feel {
                    score: s,
                    note: String::new()
                })
                .is_err(),
                "{s}"
            );
        }
        for s in 1..=10u8 {
            assert!(
                validate_feel(&Feel {
                    score: s,
                    note: String::new()
                })
                .is_ok(),
                "{s}"
            );
        }
    }

    #[test]
    fn set_formatting() {
        assert_eq!(
            fmt_set(&SetInput {
                weight_kg: Some(80.0),
                reps: Some(5),
                ..Default::default()
            }),
            "80 kg × 5"
        );
        assert_eq!(
            fmt_set(&SetInput {
                weight_kg: Some(82.5),
                reps: Some(3),
                ..Default::default()
            }),
            "82.5 kg × 3"
        );
        assert_eq!(
            fmt_set(&SetInput {
                reps: Some(12),
                ..Default::default()
            }),
            "× 12"
        );
        assert_eq!(
            fmt_set(&SetInput {
                duration_s: Some(45),
                ..Default::default()
            }),
            "45 s"
        );
    }
}
