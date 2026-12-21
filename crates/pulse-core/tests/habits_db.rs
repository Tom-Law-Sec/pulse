//! Service-API tests against a real SQLite file / in-memory DB.

use chrono::NaiveDate;
use pulse_core::{Db, Error, Source};
use pulse_types::{HabitInput, HabitKind, Schedule, TodoInput};
use rusqlite::Connection;

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn input(name: &str, kind: HabitKind, schedule: Schedule) -> HabitInput {
    HabitInput {
        name: name.into(),
        kind,
        schedule,
        target: 1.0,
        unit: None,
        colour: "#2ea043".into(),
        icon: "flame".into(),
        steps: vec![],
    }
}

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pulse-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("pulse.db")
}

fn change_count(path: &std::path::Path, entity: &str) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM change_log WHERE entity = ?1",
            [entity],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn migrates_from_empty() {
    let db = Db::open_in_memory().unwrap();
    assert_eq!(
        db.schema_version().unwrap(),
        pulse_core::SCHEMA_VERSION as i64
    );
    assert!(db.list_habits(true).unwrap().is_empty());
}

#[test]
fn migrates_m0_database_and_keeps_counter() {
    // The M0 build created only `settings` and left user_version at 0.
    let path = tmp("m0-upgrade");
    {
        let c = Connection::open(&path).unwrap();
        c.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO settings VALUES ('m0.counter', '4');",
        )
        .unwrap();
    }
    let db = Db::open(&path).unwrap();
    assert_eq!(
        db.schema_version().unwrap(),
        pulse_core::SCHEMA_VERSION as i64
    );
    assert_eq!(db.counter().unwrap().value, 4);
    drop(db);
    // Reopening is a no-op.
    assert_eq!(
        Db::open(&path).unwrap().schema_version().unwrap(),
        pulse_core::SCHEMA_VERSION as i64
    );
}

#[test]
fn refuses_newer_database() {
    let path = tmp("too-new");
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    assert!(matches!(Db::open(&path), Err(Error::DbTooNew(99))));
}

#[test]
fn every_write_appends_change_log() {
    let path = tmp("changelog");
    let mut db = Db::open(&path).unwrap();
    let today = d("2026-12-14");
    let h = db
        .create_habit(
            &input("Read", HabitKind::Check, Schedule::Daily),
            today,
            Source::Ui,
        )
        .unwrap();
    db.set_log(&h.id, today, Some(1.0), &[], today, Source::Ui)
        .unwrap();
    db.set_log(&h.id, today, None, &[], today, Source::Ui)
        .unwrap();
    db.set_log(&h.id, today, Some(1.0), &[], today, Source::Wren)
        .unwrap();
    db.set_habit_archived(&h.id, true, Source::Ui).unwrap();
    assert_eq!(change_count(&path, "habits"), 2);
    assert_eq!(change_count(&path, "habit_logs"), 3);
    assert_eq!(change_count(&path, "habit_schedule_history"), 1);
    let wren: i64 = Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM change_log WHERE source = 'wren'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wren, 1);
    // Unchecking is a soft delete: one row, revived on re-check.
    let rows: i64 = Connection::open(&path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM habit_logs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
}

#[test]
fn check_off_backfill_and_streaks() {
    let mut db = Db::open_in_memory().unwrap();
    let today = d("2026-12-14");
    let h = db
        .create_habit(
            &input("Read", HabitKind::Check, Schedule::Daily),
            d("2026-12-10"),
            Source::Ui,
        )
        .unwrap();
    for day in ["2026-12-10", "2026-12-11", "2026-12-13", "2026-12-14"] {
        db.set_log(&h.id, d(day), Some(1.0), &[], today, Source::Ui)
            .unwrap();
    }
    let t = &db.overview(today, 30).unwrap().habits[0];
    assert!(t.done && t.due);
    assert_eq!((t.streak.current, t.streak.best), (2, 2));
    db.set_log(&h.id, d("2026-12-12"), Some(1.0), &[], today, Source::Ui)
        .unwrap(); // backfill
    let det = db.habit_detail(&h.id, today).unwrap();
    assert_eq!((det.today.streak.current, det.today.streak.best), (5, 5));
    assert_eq!(det.heatmap.len(), 365);
    assert_eq!(det.heatmap.last().unwrap().level, Some(4));
    assert!(matches!(
        db.set_log(&h.id, d("2026-12-15"), Some(1.0), &[], today, Source::Ui),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn checklist_steps_complete_the_day() {
    let mut db = Db::open_in_memory().unwrap();
    let today = d("2026-12-14");
    let mut i = input("Morning", HabitKind::Check, Schedule::Daily);
    i.steps = vec!["Water".into(), "Stretch".into(), " ".into()];
    let h = db.create_habit(&i, today, Source::Ui).unwrap();
    assert_eq!(h.steps, ["Water", "Stretch"]);
    db.set_log(&h.id, today, Some(1.0), &[true, false], today, Source::Ui)
        .unwrap();
    let t = db.overview(today, 1).unwrap().habits.remove(0);
    assert_eq!((t.done, t.steps_done.clone()), (false, vec![true, false]));
    db.set_log(&h.id, today, Some(1.0), &[true, true], today, Source::Ui)
        .unwrap();
    assert!(db.overview(today, 1).unwrap().habits[0].done);
}

#[test]
fn schedule_change_is_recorded_from_today() {
    let path = tmp("schedule");
    let mut db = Db::open(&path).unwrap();
    let h = db
        .create_habit(
            &input("Gym", HabitKind::Check, Schedule::Daily),
            d("2026-12-01"),
            Source::Ui,
        )
        .unwrap();
    let mut i = input(
        "Gym",
        HabitKind::Check,
        Schedule::Weekdays {
            days: vec![4, 0, 2, 2],
        },
    );
    db.update_habit(&h.id, &i, d("2026-12-07"), Source::Ui)
        .unwrap();
    i.name = "Gym!".into(); // same schedule: no new history row
    let h2 = db
        .update_habit(&h.id, &i, d("2026-12-08"), Source::Ui)
        .unwrap();
    assert_eq!(
        h2.schedule,
        Schedule::Weekdays {
            days: vec![0, 2, 4]
        }
    );
    let rows: Vec<String> = {
        let c = Connection::open(&path).unwrap();
        let mut s = c
            .prepare("SELECT effective_from FROM habit_schedule_history ORDER BY effective_from")
            .unwrap();
        s.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert_eq!(rows, ["2026-12-01", "2026-12-07"]);
    // Daily days before 12-07 still count; Tue 12-08 is no longer due.
    for day in ["2026-12-05", "2026-12-06", "2026-12-07", "2026-12-09"] {
        db.set_log(&h.id, d(day), Some(1.0), &[], d("2026-12-09"), Source::Ui)
            .unwrap();
    }
    let t = &db.overview(d("2026-12-09"), 7).unwrap().habits[0];
    assert_eq!(t.streak.current, 4);
}

#[test]
fn archive_delete_restore_and_reorder() {
    let mut db = Db::open_in_memory().unwrap();
    let today = d("2026-12-14");
    let a = db
        .create_habit(
            &input("A", HabitKind::Check, Schedule::Daily),
            today,
            Source::Ui,
        )
        .unwrap();
    let b = db
        .create_habit(
            &input("B", HabitKind::Check, Schedule::Daily),
            today,
            Source::Ui,
        )
        .unwrap();
    db.reorder_habits(&[b.id.clone(), a.id.clone()], Source::Ui)
        .unwrap();
    let names: Vec<_> = db
        .list_habits(false)
        .unwrap()
        .into_iter()
        .map(|h| h.name)
        .collect();
    assert_eq!(names, ["B", "A"]);
    db.set_habit_archived(&a.id, true, Source::Ui).unwrap();
    assert_eq!(db.list_habits(false).unwrap().len(), 1);
    assert_eq!(db.list_habits(true).unwrap().len(), 2);
    db.delete_habit(&b.id, Source::Ui).unwrap();
    assert!(matches!(db.habit(&b.id), Err(Error::NotFound(_))));
    db.restore_habit(&b.id, Source::Ui).unwrap();
    assert_eq!(db.habit(&b.id).unwrap().name, "B");
}

#[test]
fn validation_rejects_bad_input() {
    let mut db = Db::open_in_memory().unwrap();
    let today = d("2026-12-14");
    let mut bad = input("  ", HabitKind::Check, Schedule::Daily);
    assert!(matches!(
        db.create_habit(&bad, today, Source::Ui),
        Err(Error::Invalid(_))
    ));
    bad.name = "x".into();
    bad.colour = "red; background:url(x)".into(); // goes into a CSS variable
    assert!(matches!(
        db.create_habit(&bad, today, Source::Ui),
        Err(Error::Invalid(_))
    ));
    let mut amt = input("Water", HabitKind::Amount, Schedule::PerWeek { n: 9 });
    assert!(db.create_habit(&amt, today, Source::Ui).is_err());
    amt.schedule = Schedule::Daily;
    amt.target = 0.0;
    assert!(db.create_habit(&amt, today, Source::Ui).is_err());
    amt.target = 8.0;
    amt.unit = Some("glasses".into());
    let h = db.create_habit(&amt, today, Source::Ui).unwrap();
    assert_eq!(h.target, 8.0);
    let avoid = input("Smoking", HabitKind::Avoid, Schedule::PerWeek { n: 2 });
    assert_eq!(
        db.create_habit(&avoid, today, Source::Ui).unwrap().schedule,
        Schedule::Daily
    );
}

#[test]
fn overall_heatmap_and_todos() {
    let mut db = Db::open_in_memory().unwrap();
    let today = d("2026-12-14");
    let a = db
        .create_habit(
            &input("A", HabitKind::Check, Schedule::Daily),
            d("2026-12-13"),
            Source::Ui,
        )
        .unwrap();
    db.create_habit(
        &input("B", HabitKind::Check, Schedule::Daily),
        d("2026-12-13"),
        Source::Ui,
    )
    .unwrap();
    db.set_log(&a.id, d("2026-12-13"), Some(1.0), &[], today, Source::Ui)
        .unwrap();
    let o = db.overview(today, 3).unwrap();
    let cells: Vec<_> = o.heatmap.iter().map(|c| (c.level, c.done, c.due)).collect();
    assert_eq!(cells, [(None, 0, 0), (Some(2), 1, 2), (Some(0), 0, 2)]);

    let t1 = db
        .add_todo(
            &TodoInput {
                title: "Buy milk".into(),
                due: None,
                habit_id: None,
            },
            Source::Ui,
        )
        .unwrap();
    let t2 = db
        .add_todo(
            &TodoInput {
                title: "Later".into(),
                due: Some(d("2026-12-20")),
                habit_id: Some(a.id.clone()),
            },
            Source::Ui,
        )
        .unwrap();
    assert!(
        db.add_todo(
            &TodoInput {
                title: " ".into(),
                due: None,
                habit_id: None
            },
            Source::Ui
        )
        .is_err()
    );
    let titles = |db: &Db, day| {
        db.todos_for(d(day))
            .unwrap()
            .into_iter()
            .map(|t| (t.title, t.done))
            .collect::<Vec<_>>()
    };
    assert_eq!(titles(&db, "2026-12-14"), [("Buy milk".to_string(), false)]);
    db.set_todo_done(&t1.id, true, today, Source::Ui).unwrap();
    assert_eq!(titles(&db, "2026-12-14"), [("Buy milk".to_string(), true)]);
    assert!(
        titles(&db, "2026-12-15").is_empty(),
        "done yesterday drops off"
    );
    assert_eq!(titles(&db, "2026-12-20"), [("Later".to_string(), false)]);
    db.delete_todo(&t2.id, Source::Ui).unwrap();
    assert!(titles(&db, "2026-12-20").is_empty());
}
