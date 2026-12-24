//! What the Android home screen widgets show and do. Kotlin draws; every figure and every
//! write comes from here, through the same `Db` methods the app uses.

use chrono::{Datelike, Duration, NaiveDate, Utc};
use pulse_types::{HabitKind, HeatCell, Insight, SessionStatus, format_minor};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::{Db, Error, Source, StartFrom, engine};

/// Longest agenda a widget can ask for.
pub const MAX_AGENDA_DAYS: u32 = 14;
/// Weeks of history a heatmap widget can draw.
const HEAT_WEEKS: i64 = 53;

impl Db {
    /// Completed manual workouts and planned (not skipped) sessions in `today`'s week, with
    /// one flag per day (Monday first) saying whether a workout was finished.
    pub fn week_workouts(&self, today: NaiveDate) -> Result<(u32, u32, [bool; 7]), Error> {
        let monday = today - Duration::days(today.weekday().num_days_from_monday() as i64);
        let mut days = [false; 7];
        let mut done = 0;
        for w in self.workout_history(100)? {
            let i = (w.local_date - monday).num_days();
            if w.source == "manual" && w.ended_at.is_some() && (0..7).contains(&i) {
                days[i as usize] = true;
                done += 1;
            }
        }
        let mut planned = 0;
        for i in 0..7 {
            planned += self
                .sessions_on(monday + Duration::days(i))?
                .iter()
                .filter(|s| s.status != SessionStatus::Skipped)
                .count() as u32;
        }
        Ok((done, planned, days))
    }

    /// One JSON document for every widget. `now_hm` ("HH:MM", local) hides events that are
    /// over. Unknown values are `null`, never zero.
    pub fn widget_snapshot(
        &self,
        today: NaiveDate,
        tz: &str,
        now_hm: &str,
        days: u32,
    ) -> Result<Value, Error> {
        let days = days.clamp(1, MAX_AGENDA_DAYS);
        let last = today + Duration::days(i64::from(days) - 1);
        let overview = self.overview(today, 7)?;

        let mut habits = Vec::new();
        for h in &overview.habits {
            let detail = self.habit_detail(&h.habit.id, today)?;
            let week: Vec<i16> = detail.heatmap[detail.heatmap.len().saturating_sub(7)..]
                .iter()
                .map(|c| c.level.map_or(-1, i16::from))
                .collect();
            habits.push(json!({
                "id": h.habit.id,
                "name": h.habit.name,
                "colour": h.habit.colour,
                "avoid": h.habit.kind == HabitKind::Avoid,
                // Only a plain check habit can be completed without opening the app.
                "toggle": h.habit.kind == HabitKind::Check && h.habit.steps.is_empty(),
                "due": h.due,
                "task": h.is_task(),
                "done": h.done,
                "value": h.value,
                "target": match h.habit.kind {
                    HabitKind::Amount => h.habit.target,
                    _ => h.habit.steps.len() as f64,
                },
                "unit": h.habit.unit,
                "streak": h.streak.current,
                "streak_unit": h.streak.unit,
                "week": week,
            }));
        }

        let mut st = self.conn.prepare(
            "SELECT id, title, due_local_date FROM todos
             WHERE deleted_at IS NULL AND done_at IS NULL
               AND due_local_date > ?1 AND due_local_date <= ?2
             ORDER BY due_local_date, sort",
        )?;
        let upcoming: Vec<Value> = st
            .query_map(params![today.to_string(), last.to_string()], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "title": r.get::<_, String>(1)?,
                    "due": r.get::<_, String>(2)?,
                }))
            })?
            .collect::<Result<_, _>>()?;

        let day = today.to_string();
        let events: Vec<Value> = self
            .events_in_range(&day, &last.to_string(), tz)?
            .into_iter()
            .filter(|e| e.all_day || e.last_day > day || e.end_hm.as_str() > now_hm)
            .map(|e| {
                json!({
                    "title": e.summary,
                    "day": if e.first_day < day { day.clone() } else { e.first_day },
                    "start": e.start_hm,
                    "end": e.end_hm,
                    "all_day": e.all_day,
                })
            })
            .collect();

        let sessions: Vec<Value> = self
            .sessions_on(today)?
            .into_iter()
            .filter(|s| s.status != SessionStatus::Skipped)
            .map(|s| {
                json!({
                    "day_id": s.day_id,
                    "name": s.day_name,
                    "program": s.program_name,
                    "exercises": s.exercise_count,
                    "done": s.status == SessionStatus::Done,
                    "workout_id": s.workout_id,
                })
            })
            .collect();
        let history = self.workout_history(20)?;
        let active = history
            .iter()
            .find(|w| w.source == "manual" && w.ended_at.is_none())
            .map(|w| json!({ "id": w.id, "title": w.title }));
        let (done, planned, week_days) = self.week_workouts(today)?;
        let health = self.health_day(today)?;

        let n = &health.nutrition;
        let nutrition = json!({
            "entries": n.entries.len(),
            "kcal": n.totals.kcal,
            "protein": n.totals.protein,
            "carbs": n.totals.carbs,
            "fat": n.totals.fat,
            "kcal_missing": n.totals.kcal_missing,
            "macros_missing": n.totals.macros_missing,
            "target": {
                "kcal": n.targets.kcal,
                "protein": n.targets.protein_g,
                "carbs": n.targets.carbs_g,
                "fat": n.targets.fat_g,
            },
        });

        let insights: Vec<Value> = self
            .insights(today)?
            .iter()
            .map(|i| {
                json!({
                    "text": i.text(),
                    "private": i.private_text(),
                    "money": matches!(i, Insight::Budget { .. }),
                })
            })
            .collect();

        Ok(json!({
            "today": day,
            "habits": habits,
            "week": overview.heatmap.iter().map(|c| c.level.map_or(-1, i16::from)).collect::<Vec<_>>(),
            "todos": overview.todos,
            "upcoming": upcoming,
            "events": events,
            "sessions": sessions,
            "active_workout": active,
            "workouts": { "done": done, "planned": planned, "days": week_days },
            "steps": health.steps,
            "metrics": health.metrics,
            "nutrition": nutrition,
            "finance": self.widget_finance(today)?,
            "insights": insights,
        }))
    }

    /// The heatmap widget: one level per day from a Monday to `today` (-1 = nothing due), and
    /// consistency over the last 7 and 30 days. `ids` picks habits (none, or only deleted
    /// ones, means all). A finished workout counts as one thing done that day, so a day
    /// without one is never held against the streak of green.
    pub fn widget_heat(
        &self,
        today: NaiveDate,
        ids: &[String],
        workouts: bool,
    ) -> Result<Value, Error> {
        let mut all = self.list_habits(false)?;
        if all.iter().any(|h| ids.contains(&h.id)) {
            all.retain(|h| ids.contains(&h.id));
        }
        let hists = all
            .iter()
            .map(|h| self.history(h).map(|(hist, _)| hist))
            .collect::<Result<Vec<_>, _>>()?;
        let monday = today - Duration::days(i64::from(today.weekday().num_days_from_monday()));
        let start = monday - Duration::weeks(HEAT_WEEKS - 1);
        let finished: Vec<NaiveDate> = if workouts {
            self.workout_history(1000)?
                .into_iter()
                .filter(|w| w.source == "manual" && w.ended_at.is_some())
                .map(|w| w.local_date)
                .collect()
        } else {
            Vec::new()
        };
        let cells: Vec<HeatCell> = start
            .iter_days()
            .take_while(|d| *d <= today)
            .map(|d| {
                let mut c = engine::overall_cell(&hists, d);
                let extra = finished.iter().filter(|w| **w == d).count() as u32;
                if extra > 0 {
                    c.due += extra;
                    c.done += extra;
                    c.level = Some(engine::quantise(f64::from(c.done) / f64::from(c.due)));
                }
                c
            })
            .collect();
        let rate = |days: usize| {
            engine::rate_of(cells.iter().rev().take(days).cloned(), today)
                .map(|r| (r * 100.0).round() as u32)
        };
        Ok(json!({
            "habits": hists.len(),
            "levels": cells.iter().map(|c| c.level.map_or(-1, i16::from)).collect::<Vec<_>>(),
            "week": rate(7),
            "month": rate(30),
        }))
    }

    /// `None` until a currency is chosen. Amounts arrive formatted.
    fn widget_finance(&self, today: NaiveDate) -> Result<Value, Error> {
        let Some(cur) = self.currency()?.filter(|c| !c.is_empty()) else {
            return Ok(Value::Null);
        };
        let first = today.with_day(1).expect("day 1");
        let month = self.month_summary(first, &cur)?;
        let budgeted: Vec<(i64, i64)> = month
            .by_category
            .iter()
            .filter_map(|c| c.budget_minor.map(|b| (c.total_minor, b)))
            .collect();
        let (spent, budget) = budgeted.iter().fold((0, 0), |a, c| (a.0 + c.0, a.1 + c.1));
        // Daily spending for the last 14 days, which may start last month.
        let previous = self.month_summary(first - Duration::days(1), &cur)?;
        let trend: Vec<i64> = (0..14)
            .rev()
            .map(|back| today - Duration::days(back))
            .map(|d| {
                let m = if d < first { &previous } else { &month };
                m.daily_out[d.day0() as usize]
            })
            .collect();
        let snapshots = self.finance_snapshots()?;
        let worth = snapshots.iter().find(|s| s.0 == "net_worth");
        let figure = |key: &str| {
            worth
                .and_then(|(_, d, _)| d["net_worth"][key].as_i64())
                // The finance app reports in pounds (D47).
                .map(|v| format_minor(v, "GBP"))
        };
        Ok(json!({
            "spent": format_minor(month.total_out, &cur),
            "income": format_minor(month.total_in, &cur),
            "budget_left": (budget > 0).then(|| format_minor(budget - spent, &cur)),
            "budget_used": (budget > 0).then(|| spent as f64 / budget as f64),
            "trend": trend,
            "net_worth": figure("net"),
            "invested": figure("investments"),
            "as_of": worth.map(|s| s.2.get(..10).unwrap_or_default().to_string()),
        }))
    }

    /// One tap on a widget. It names the wanted state and the day the widget showed, so a
    /// repeated or stale tap changes nothing. Returns the workout id for `workout`.
    pub fn widget_action(&mut self, a: &Value, today: NaiveDate) -> Result<Option<String>, Error> {
        let text = |k: &str| {
            a[k].as_str()
                .ok_or_else(|| Error::Invalid(format!("widget action without {k}")))
        };
        if text("date")? != today.to_string() {
            return Ok(None); // the widget showed another day: redraw, write nothing
        }
        let done = a["done"].as_bool().unwrap_or(true);
        match text("op")? {
            "habit" => {
                let id = text("id")?;
                let habit = self.habit(id)?;
                if habit.kind != HabitKind::Check || !habit.steps.is_empty() {
                    return Err(Error::Invalid("Open Pulse to log this habit.".into()));
                }
                if self.habit_detail(id, today)?.today.done != done {
                    self.set_log(id, today, done.then_some(1.0), &[], today, Source::Ui)?;
                }
                Ok(None)
            }
            "todo" => {
                let id = text("id")?;
                let was: Option<bool> = self
                    .conn
                    .query_row(
                        "SELECT done_at IS NOT NULL FROM todos WHERE id = ?1 AND deleted_at IS NULL",
                        [id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if was.ok_or(Error::NotFound("to-do"))? != done {
                    self.set_todo_done(id, done, today, Source::Ui)?;
                }
                Ok(None)
            }
            "workout" => {
                let day = text("id")?;
                let session = self
                    .sessions_on(today)?
                    .into_iter()
                    .find(|s| s.day_id == day && s.status != SessionStatus::Skipped)
                    .ok_or(Error::NotFound("planned session"))?;
                self.start_workout(StartFrom::Session(&session), today, Utc::now(), Source::Ui)
                    .map(Some)
            }
            _ => Err(Error::Invalid("unknown widget action".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulse_types::{HabitInput, Schedule, TodoInput};

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 23).unwrap()
    }

    fn habit(db: &mut Db, name: &str, kind: HabitKind) -> String {
        let input = HabitInput {
            name: name.into(),
            kind,
            schedule: Schedule::Daily,
            target: if kind == HabitKind::Amount { 8.0 } else { 1.0 },
            unit: None,
            colour: "#e8954a".into(),
            icon: "book".into(),
            steps: Vec::new(),
        };
        db.create_habit(&input, today(), Source::Ui).unwrap().id
    }

    fn snap(db: &Db) -> Value {
        db.widget_snapshot(today(), "Europe/London", "12:00", 7)
            .unwrap()
    }

    #[test]
    fn empty_database_has_nothing_to_show() {
        let v = snap(&Db::open_in_memory().unwrap());
        assert_eq!(v["habits"], json!([]));
        assert_eq!(v["finance"], Value::Null);
        assert_eq!(v["steps"], Value::Null);
        assert_eq!(v["active_workout"], Value::Null);
        assert_eq!(v["nutrition"]["target"]["kcal"], Value::Null);
    }

    #[test]
    fn demo_data_fills_every_part() {
        let mut db = Db::open_in_memory().unwrap();
        db.load_demo(today(), Utc::now(), "Europe/London").unwrap();
        let v = snap(&db);
        assert!(!v["habits"].as_array().unwrap().is_empty());
        assert_eq!(v["habits"][0]["week"].as_array().unwrap().len(), 7);
        assert_eq!(v["finance"]["trend"].as_array().unwrap().len(), 14);
        assert!(v["finance"]["net_worth"].as_str().unwrap().ends_with("GBP"));
    }

    #[test]
    fn heatmap_follows_the_chosen_habits_and_workouts() {
        let mut db = Db::open_in_memory().unwrap();
        let none = db.widget_heat(today(), &[], true).unwrap();
        assert_eq!(none["habits"], 0);
        assert_eq!(none["week"], Value::Null);
        let read = habit(&mut db, "Read", HabitKind::Check);
        habit(&mut db, "Stretch", HabitKind::Check);
        db.set_log(&read, today(), Some(1.0), &[], today(), Source::Ui)
            .unwrap();
        let both = db.widget_heat(today(), &[], false).unwrap();
        let levels = both["levels"].as_array().unwrap();
        // 52 whole weeks and Monday to Wednesday of this one.
        assert_eq!(levels.len(), 52 * 7 + 3);
        assert_eq!(levels.last().unwrap(), &json!(engine::quantise(0.5)));
        let one = db.widget_heat(today(), &[read], false).unwrap();
        assert_eq!(one["levels"].as_array().unwrap().last().unwrap(), 4);
        assert_eq!(one["week"], 100);
        // A deleted choice falls back to all habits.
        let gone = db.widget_heat(today(), &["gone".into()], false).unwrap();
        assert_eq!(gone["habits"], 2);
    }

    #[test]
    fn taps_are_idempotent_and_stale_days_write_nothing() {
        let mut db = Db::open_in_memory().unwrap();
        let id = habit(&mut db, "Read", HabitKind::Check);
        let tap = |date: NaiveDate, done: bool| json!({"op":"habit","id":id,"date":date.to_string(),"done":done});
        let head = db.sync_head().unwrap();
        db.widget_action(&tap(today() - Duration::days(1), true), today())
            .unwrap();
        assert_eq!(db.sync_head().unwrap(), head);
        db.widget_action(&tap(today(), true), today()).unwrap();
        let after = db.sync_head().unwrap();
        db.widget_action(&tap(today(), true), today()).unwrap();
        assert_eq!(db.sync_head().unwrap(), after);
        assert_eq!(snap(&db)["habits"][0]["done"], true);
        db.widget_action(&tap(today(), false), today()).unwrap();
        assert_eq!(snap(&db)["habits"][0]["done"], false);
    }

    #[test]
    fn amount_habits_are_not_completed_from_a_widget() {
        let mut db = Db::open_in_memory().unwrap();
        let id = habit(&mut db, "Water", HabitKind::Amount);
        let tap = json!({"op":"habit","id":id,"date":today().to_string()});
        assert!(db.widget_action(&tap, today()).is_err());
        assert_eq!(snap(&db)["habits"][0]["toggle"], false);
    }

    #[test]
    fn upcoming_todos_tick_from_the_widget() {
        let mut db = Db::open_in_memory().unwrap();
        let t = db
            .add_todo(
                &TodoInput {
                    title: "Pay rent".into(),
                    due: Some(today() + Duration::days(3)),
                    habit_id: None,
                },
                Source::Ui,
            )
            .unwrap();
        assert_eq!(snap(&db)["upcoming"][0]["title"], "Pay rent");
        db.widget_action(
            &json!({"op":"todo","id":t.id,"date":today().to_string()}),
            today(),
        )
        .unwrap();
        assert_eq!(snap(&db)["upcoming"], json!([]));
        assert_eq!(snap(&db)["todos"][0]["done"], true);
    }
}
