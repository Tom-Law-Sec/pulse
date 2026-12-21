//! Workouts end to end: paste a program → match → save → schedule on weekdays → today's session →
//! log sets → finish with feel 1-10 → summary, PRs, last time → merge an overlapping activity.
//! Plus the v3 → v4 upgrade and the program fixture corpus.

use chrono::{DateTime, NaiveDate, Utc};
use pulse_core::{Db, Source, StartFrom};
use pulse_types::{
    ExerciseFilter, Feel, ProgramInput, ScheduleInput, ScheduleMode, SessionStatus, SetInput,
};
use std::path::PathBuf;

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}
fn t(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/programs")
            .join(name),
    )
    .unwrap()
}

const PROGRAM: &str = "# Test Upper/Lower\n## Day A – Upper\n1. Bench Press 3x5 @ 80kg\n2. Pull-ups 3 x AMRAP\n## Day B – Lower\n- Squat 3x5 @ 100kg rest 3 min\n- Plank 3x45s\n";

fn save(db: &mut Db) -> String {
    let parsed = db.parse_program(PROGRAM).unwrap();
    let input = ProgramInput {
        name: parsed.name.clone().unwrap(),
        raw_text: PROGRAM.into(),
        days: parsed.days,
    };
    db.save_program(&input, Source::Ui).unwrap()
}

#[test]
fn library_is_seeded_once_and_searchable() {
    let db = Db::open_in_memory().unwrap();
    let all = db
        .exercises(&ExerciseFilter {
            q: "bench press".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(!all.is_empty());
    assert!(
        all[0].name.to_lowercase().starts_with("bench press"),
        "{:?}",
        all[0].name
    );
    let chest_db = db
        .exercises(&ExerciseFilter {
            q: String::new(),
            muscle: Some("chest".into()),
            equipment: Some("dumbbell".into()),
        })
        .unwrap();
    assert!(
        chest_db
            .iter()
            .all(|e| e.primary.contains(&"chest".to_string())
                && e.equipment.as_deref() == Some("dumbbell"))
    );
    let e = db.exercise(&all[0].id).unwrap();
    assert!(!e.license.is_empty() && !e.attribution.is_empty());
    // A hostile query can't break the LIKE.
    assert!(
        db.exercises(&ExerciseFilter {
            q: "%_\\'\"".into(),
            ..Default::default()
        })
        .unwrap()
        .is_empty()
    );
}

#[test]
fn upgrade_from_v3_keeps_data_and_seeds_library() {
    let dir = std::env::temp_dir().join(format!("pulse-w-up-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pulse.db");
    {
        let mut db = Db::open_at_version(&path, 3).unwrap();
        db.set_currency("EUR", Source::Ui).unwrap();
    }
    let db = Db::open(&path).unwrap();
    assert_eq!(
        db.schema_version().unwrap(),
        pulse_core::SCHEMA_VERSION as i64
    );
    assert_eq!(db.currency().unwrap().as_deref(), Some("EUR"));
    assert!(
        db.exercises(&ExerciseFilter::default()).unwrap().len() == 100,
        "list is capped at 100"
    );
    drop(db);
    // Re-opening doesn't seed twice.
    let db = Db::open(&path).unwrap();
    let n: i64 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT count(*) FROM exercises", [], |r| r.get(0))
        .unwrap();
    assert!(n > 1500, "{n}");
    drop(db);
    let n2: i64 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT count(*) FROM exercises", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, n2);
}

#[test]
fn paste_schedule_log_finish() {
    let mut db = Db::open_in_memory().unwrap();
    let parsed = db.parse_program(PROGRAM).unwrap();
    assert_eq!(parsed.days.len(), 2);
    for it in parsed.days.iter().flat_map(|d| &d.items) {
        let m = it
            .matched
            .as_ref()
            .unwrap_or_else(|| panic!("{} unmatched", it.name));
        assert!(m.score >= 0.75, "{} → {} ({})", it.name, m.name, m.score);
    }
    let pid = save(&mut db);
    let prog = db.program(&pid).unwrap();
    let (a, b) = (prog.days[0].id.clone(), prog.days[1].id.clone());
    assert_eq!(prog.days[0].name, "Day A – Upper");

    // Day A on Monday, Day B on Thursday, from Monday 2026-12-14.
    db.set_schedule(
        &ScheduleInput {
            program_id: pid.clone(),
            mode: ScheduleMode::Weekdays {
                days: vec![(1, a.clone()), (4, b.clone())],
            },
            start_date: d("2026-12-14"),
            end_date: None,
        },
        Source::Ui,
    )
    .unwrap();
    let today = db.sessions_on(d("2026-12-14")).unwrap();
    assert_eq!(today.len(), 1);
    assert_eq!(
        (
            today[0].day_name.as_str(),
            today[0].status,
            today[0].exercise_count
        ),
        ("Day A – Upper", SessionStatus::Scheduled, 2)
    );
    assert!(db.sessions_on(d("2026-12-15")).unwrap().is_empty());

    // Start it: prescribed sets are pre-filled from the program.
    let w = db
        .start_workout(
            StartFrom::Session(&today[0]),
            d("2026-12-14"),
            t("2026-12-14T17:30:00Z"),
            Source::Ui,
        )
        .unwrap();
    let s = db.sessions_on(d("2026-12-14")).unwrap();
    assert_eq!(
        (s.len(), s[0].status, s[0].workout_id.as_deref()),
        (1, SessionStatus::InProgress, Some(w.as_str()))
    );
    // Starting again resumes the same workout.
    assert_eq!(
        db.start_workout(
            StartFrom::Session(&s[0]),
            d("2026-12-14"),
            t("2026-12-14T17:31:00Z"),
            Source::Ui
        )
        .unwrap(),
        w
    );

    let det = db.workout_detail(&w).unwrap();
    assert_eq!(det.exercises.len(), 2);
    let bench = &det.exercises[0];
    let exercise = db.exercise(&bench.exercise_id).unwrap();
    assert_eq!(bench.primary, exercise.primary);
    assert_eq!(bench.secondary, exercise.secondary);
    assert_eq!(bench.sets.len(), 3);
    assert_eq!(
        (bench.sets[0].input.weight_kg, bench.sets[0].input.reps),
        (Some(80.0), Some(5))
    );
    assert_eq!(bench.target, "3 × 5 @ 80kg");
    assert_eq!(bench.last_time, None);

    // Log: a warm-up, the three work sets done, an extra set copied from the last one.
    let warm = db
        .add_set(&w, &bench.exercise_id, true, Source::Ui)
        .unwrap();
    db.update_set(
        &warm,
        &SetInput {
            weight_kg: Some(40.0),
            reps: Some(8),
            is_warmup: true,
            done: true,
            ..Default::default()
        },
        Source::Ui,
    )
    .unwrap();
    for st in &bench.sets {
        db.update_set(
            &st.id,
            &SetInput {
                done: true,
                ..st.input.clone()
            },
            Source::Ui,
        )
        .unwrap();
    }
    let extra = db
        .add_set(&w, &bench.exercise_id, false, Source::Ui)
        .unwrap();
    let det = db.workout_detail(&w).unwrap();
    let copied = det.exercises[0]
        .sets
        .iter()
        .find(|s| s.id == extra)
        .unwrap();
    assert_eq!(
        (copied.input.weight_kg, copied.input.reps, copied.input.done),
        (Some(40.0), Some(8), false),
        "copies the previous set"
    );
    db.delete_set(&extra, Source::Ui).unwrap();
    assert!(
        db.update_set(
            &warm,
            &SetInput {
                rpe: Some(11.0),
                ..Default::default()
            },
            Source::Ui
        )
        .is_err()
    );

    // Feel must be 1-10.
    assert!(
        db.finish_workout(
            &w,
            &Feel {
                score: 0,
                note: String::new()
            },
            t("2026-12-14T18:25:00Z"),
            Source::Ui
        )
        .is_err()
    );
    assert!(
        db.finish_workout(
            &w,
            &Feel {
                score: 11,
                note: String::new()
            },
            t("2026-12-14T18:25:00Z"),
            Source::Ui
        )
        .is_err()
    );
    let sum = db
        .finish_workout(
            &w,
            &Feel {
                score: 8,
                note: "Strong".into(),
            },
            t("2026-12-14T18:25:00Z"),
            Source::Ui,
        )
        .unwrap();
    assert_eq!(sum.duration_s, Some(55 * 60));
    assert_eq!(
        sum.volume_kg, 1200.0,
        "3 × 80 × 5; the warm-up doesn't count"
    );
    assert_eq!(sum.feel, Some(8));
    assert!(sum.prs.is_empty(), "first time isn't a PR");
    assert_eq!(
        db.sessions_on(d("2026-12-14")).unwrap()[0].status,
        SessionStatus::Done
    );

    // Next Monday: last time shows, and a heavier set is a PR.
    let next = db.sessions_on(d("2026-12-21")).unwrap();
    let w2 = db
        .start_workout(
            StartFrom::Session(&next[0]),
            d("2026-12-21"),
            t("2026-12-21T17:00:00Z"),
            Source::Ui,
        )
        .unwrap();
    let det2 = db.workout_detail(&w2).unwrap();
    assert_eq!(
        det2.exercises[0].last_time.as_deref(),
        Some("last time: 80 kg × 5")
    );
    let s0 = &det2.exercises[0].sets[0];
    db.update_set(
        &s0.id,
        &SetInput {
            weight_kg: Some(85.0),
            reps: Some(5),
            done: true,
            ..Default::default()
        },
        Source::Ui,
    )
    .unwrap();
    let sum2 = db
        .finish_workout(
            &w2,
            &Feel {
                score: 6,
                note: String::new(),
            },
            t("2026-12-21T17:40:00Z"),
            Source::Ui,
        )
        .unwrap();
    assert_eq!(sum2.prs.len(), 1);
    assert_eq!(
        (sum2.prs[0].kind.as_str(), sum2.prs[0].value.as_str()),
        ("Heaviest", "85 kg")
    );

    // Skip Thursday, move the next Monday to Tuesday.
    let thu = db.sessions_on(d("2026-12-17")).unwrap();
    db.skip_session(&thu[0], Source::Ui).unwrap();
    assert_eq!(
        db.sessions_on(d("2026-12-17")).unwrap()[0].status,
        SessionStatus::Skipped
    );
    let mon = db.sessions_on(d("2026-12-28")).unwrap();
    db.move_session(&mon[0], d("2026-12-29"), Source::Ui)
        .unwrap();
    assert!(
        db.sessions_on(d("2026-12-28")).unwrap().is_empty(),
        "moved away"
    );
    let tue = db.sessions_on(d("2026-12-29")).unwrap();
    assert_eq!(
        (tue.len(), tue[0].day_name.as_str(), tue[0].original_date),
        (1, "Day A – Upper", Some(d("2026-12-28")))
    );
    // One-off on a rest day.
    db.add_session(&b, d("2026-12-30"), Source::Ui).unwrap();
    assert_eq!(
        db.sessions_on(d("2026-12-30")).unwrap()[0].day_name,
        "Day B – Lower"
    );

    // Deleting a workout puts its session back to Scheduled.
    db.delete_workout(&w2, Source::Ui).unwrap();
    assert_eq!(
        db.sessions_on(d("2026-12-21")).unwrap()[0].status,
        SessionStatus::Scheduled
    );
    assert_eq!(db.workout_history(10).unwrap().len(), 1);
}

#[test]
fn overlapping_activity_is_offered_then_merged_on_request() {
    let mut db = Db::open_in_memory().unwrap();
    save(&mut db);
    let pid = db.programs().unwrap()[0].id.clone();
    let day = db.program(&pid).unwrap().days[0].id.clone();
    let w = db
        .start_workout(
            StartFrom::Day(&day),
            d("2026-12-14"),
            t("2026-12-14T17:30:00Z"),
            Source::Ui,
        )
        .unwrap();
    db.finish_workout(
        &w,
        &Feel {
            score: 7,
            note: String::new(),
        },
        t("2026-12-14T18:25:00Z"),
        Source::Ui,
    )
    .unwrap();

    // Import the fixture: it holds a strength activity 17:30-18:30Z on the 14th.
    let dir = std::env::temp_dir().join(format!("pulse-w-merge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Gadgetbridge");
    let sql = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/gadgetbridge/synthetic.sql"),
    )
    .unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(&sql)
        .unwrap();
    let g = pulse_core::gadgetbridge::read(&path, 0).unwrap();
    db.gb_commit(&g, "Gadgetbridge", Source::Import).unwrap();

    let day = db.health_day(d("2026-12-14")).unwrap();
    assert_eq!(day.activities.len(), 2, "never merged silently");
    assert_eq!(day.merge_offers.len(), 1);
    let offer = &day.merge_offers[0];
    assert_eq!(
        (offer.workout_id.as_str(), offer.overlap_pct),
        (w.as_str(), 100)
    );

    db.merge_activity(&offer.activity_id, &w, Source::Ui)
        .unwrap();
    let day = db.health_day(d("2026-12-14")).unwrap();
    assert_eq!(day.activities.len(), 1);
    assert!(day.merge_offers.is_empty());
    let s = &day.activities[0];
    assert_eq!(
        (s.avg_hr, s.kcal),
        (Some(120), Some(310.0)),
        "HR and kcal come from the merged activity"
    );
    assert_eq!(db.workout_detail(&w).unwrap().merged.len(), 1);

    db.unmerge_activity(&offer.activity_id, Source::Ui).unwrap();
    assert_eq!(db.health_day(d("2026-12-14")).unwrap().activities.len(), 2);
}

#[test]
fn fixture_corpus_parses_without_losing_lines() {
    let db = Db::open_in_memory().unwrap();
    for (file, days, items, unparsed) in [
        ("ai_style_ppl.md", 3, 17, 1),
        ("table_upper_lower.md", 2, 9, 0),
        ("messy_notes.txt", 3, 11, 2),
    ] {
        let text = fixture(file);
        let p = db.parse_program(&text).unwrap();
        let n_items: usize = p.days.iter().map(|d| d.items.len()).sum();
        let un: Vec<_> = p
            .days
            .iter()
            .flat_map(|d| d.unparsed.iter().map(|u| u.text.clone()))
            .collect();
        assert_eq!(
            (p.days.len(), n_items, un.len()),
            (days, items, unparsed),
            "{file}: days {:?}, unparsed {un:?}",
            p.days.iter().map(|d| &d.name).collect::<Vec<_>>()
        );
        let weak: Vec<_> = p
            .days
            .iter()
            .flat_map(|d| &d.items)
            .filter(|i| i.matched.as_ref().is_none_or(|m| m.score < 0.75))
            .map(|i| &i.name)
            .collect();
        assert!(weak.len() <= 2, "{file}: weak matches {weak:?}");
    }
}

/// The shape of a real coach's plan: ALL-CAPS sections around weekday days. Only the days become
/// days; nutrition, split, progression and cardio lines stay visible as unparsed lines.
#[test]
fn sectioned_plan_keeps_notes_out_of_exercises() {
    let db = Db::open_in_memory().unwrap();
    let p = db.parse_program(&fixture("sectioned_plan.txt")).unwrap();
    let days: Vec<(&str, usize)> = p
        .days
        .iter()
        .map(|d| (d.name.as_str(), d.items.len()))
        .collect();
    assert_eq!(
        days,
        [
            ("TUESDAY — PUSH", 5),
            ("THURSDAY - PULL", 5),
            ("SATURDAY — LEGS", 6),
            ("CARDIO (Mon/Wed, with mobility)", 2)
        ]
    );
    let unparsed: usize = p.days.iter().map(|d| d.unparsed.len()).sum();
    // 2 intro + NUTRITION and 3 bullets + TRAINING SPLIT + PROGRESSION and 2.
    assert_eq!(unparsed, 10);
    // The cardio section is a cardio day: text plans, never library matches.
    let cardio = &p.days[3];
    assert!(cardio.cardio && !p.days[0].cardio);
    let plans: Vec<(&str, &str)> = cardio
        .items
        .iter()
        .map(|i| (i.name.as_str(), i.notes.as_str()))
        .collect();
    assert_eq!(
        plans,
        [
            ("25-35 min easy bike", "2x/week"),
            ("Mobility 10-15 min: hips, upper back", "")
        ]
    );
    assert!(cardio.items.iter().all(|i| i.matched.is_none()));
    let lines = fixture("sectioned_plan.txt")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    let items: usize = p.days.iter().map(|d| d.items.len()).sum();
    assert_eq!(
        items + unparsed + 4,
        lines,
        "every line is an item, a header or unparsed"
    );
    let m = |day: usize, i: usize| {
        let it = &p.days[day].items[i];
        (
            it.name.as_str(),
            it.matched.as_ref().map(|m| m.name.as_str()),
            it.notes.as_str(),
        )
    };
    assert_eq!(m(1, 1), ("Pull-ups or lat pulldown", Some("Pullups"), ""));
    assert_eq!(m(1, 2).1, Some("One-Arm Dumbbell Row"));
    assert_eq!(m(1, 3).1, Some("Cable Rear Delt Fly"));
    assert_eq!(m(1, 4).1, Some("Dumbbell Bicep Curl"));
    assert_eq!(m(2, 0).1, Some("Barbell Squat"));
    assert_eq!(m(2, 1).2, "per leg");
    assert_eq!(m(2, 2).1, Some("Goblet Squat"));
    assert_eq!(m(2, 3).1, Some("Standing Calf Raises"));
    assert_eq!(m(2, 5).2, "or lying");
    let weak: Vec<_> = p
        .days
        .iter()
        .filter(|d| !d.cardio)
        .flat_map(|d| &d.items)
        .filter(|i| i.matched.as_ref().is_none_or(|m| m.score < 0.75))
        .map(|i| (&i.name, i.matched.as_ref().map(|m| m.name.clone())))
        .collect();
    assert!(weak.len() <= 1, "weak matches {weak:?}");
}

/// `cargo test -p pulse-core --test workouts_db -- --ignored dump_corpus --nocapture`
#[test]
#[ignore]
fn dump_corpus() {
    let db = Db::open_in_memory().unwrap();
    for file in [
        "ai_style_ppl.md",
        "table_upper_lower.md",
        "messy_notes.txt",
        "sectioned_plan.txt",
    ] {
        let p = db.parse_program(&fixture(file)).unwrap();
        println!("== {file} name={:?}", p.name);
        for d in &p.days {
            println!("  [{}]", d.name);
            for i in &d.items {
                let m = i
                    .matched
                    .as_ref()
                    .map(|m| format!("{} {:.2}", m.name, m.score))
                    .unwrap_or_default();
                println!(
                    "    L{} {:<26} | {:<34} | g={:?} n={:?} -> {m}",
                    i.line,
                    i.name,
                    pulse_core::program_parse::describe(&i.rx),
                    i.superset_group,
                    i.notes
                );
            }
            for u in &d.unparsed {
                println!("    ?? L{} {}", u.line, u.text);
            }
        }
    }
}

#[test]
fn cardio_day_saves_without_exercises_and_logs_by_duration() {
    let mut db = Db::open_in_memory().unwrap();
    let text = fixture("sectioned_plan.txt");
    let parsed = db.parse_program(&text).unwrap();
    let pid = db
        .save_program(
            &ProgramInput {
                name: "Plan".into(),
                raw_text: text,
                days: parsed.days,
            },
            Source::Ui,
        )
        .unwrap();
    let prog = db.program(&pid).unwrap();
    let day = prog.days.iter().find(|d| d.cardio).unwrap();
    assert!(day.items.iter().all(|i| i.exercise_id.is_none()));
    let now = DateTime::parse_from_rfc3339("2026-12-14T18:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let d = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
    let w = db
        .start_workout(StartFrom::Day(&day.id), d, now, Source::Ui)
        .unwrap();
    let detail = db.workout_detail(&w).unwrap();
    assert!(detail.exercises.is_empty());
    assert_eq!(detail.cardio_plan[0], "25-35 min easy bike · 2x/week");
    db.finish_workout(
        &w,
        &Feel {
            score: 6,
            note: String::new(),
        },
        now,
        Source::Ui,
    )
    .unwrap();
    assert!(db.set_workout_duration(&w, 0, Source::Ui).is_err());
    db.set_workout_duration(&w, 30, Source::Ui).unwrap();
    let s = db.workout_summary(&w).unwrap();
    assert_eq!((s.duration_s, s.feel), (Some(1800), Some(6)));
}
