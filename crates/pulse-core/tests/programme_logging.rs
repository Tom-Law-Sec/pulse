//! Multi-week programmes use local-day arithmetic. Exercise names alone are
//! intentionally insufficient to identify actuals within a workout.
use chrono::{DateTime, Duration, NaiveDate, Utc};
use pulse_core::{Db, Source, StartFrom};
use pulse_types::{Feel, ScheduleInput, ScheduleMode, ScheduledSession, SessionStatus, SetInput};
use serde_json::json;

fn saturday() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 21).unwrap()
}

fn at(day: NaiveDate) -> DateTime<Utc> {
    day.and_hms_opt(8, 0, 0).unwrap().and_utc()
}

fn plan(weeks: u32, tail: Option<u32>, weekdays: &[u8]) -> Vec<u8> {
    let weeks: Vec<_> = (1..=weeks)
        .map(|w| {
            let sessions: Vec<_> = weekdays
                .iter()
                .map(|day| {
                    json!({
                        "id":format!("w{w}-d{day}"), "name":format!("Session {w}-{day}"),
                        "items":[
                            {"id":"main","name":"Bench Press","sets":2,"reps":5,"rir":2},
                            {"id":"backoff","name":"Bench Press","sets":1,"reps":8,"rir":3}
                        ]
                    })
                })
                .collect();
            json!({"week":w,"sessions":sessions})
        })
        .collect();
    let mut file = json!({
        "version":1,"id":"repeat-test","name":"Repeat test",
        "weekdays":weekdays, "weeks":weeks
    });
    if let Some(tail) = tail {
        file["repeat_from_week"] = tail.into();
    }
    serde_json::to_vec(&file).unwrap()
}

fn import(db: &mut Db, data: &[u8]) -> String {
    let preview = db.preview_program_file(data, saturday()).unwrap();
    db.confirm_program_file(data, saturday(), &preview.fingerprint, Source::Ui)
        .unwrap()
}

fn on(db: &Db, day: NaiveDate) -> ScheduledSession {
    let mut rows = db.sessions_on(day).unwrap();
    assert_eq!(rows.len(), 1, "{day}");
    rows.pop().unwrap()
}

fn start(db: &mut Db, s: &ScheduledSession) -> String {
    db.start_workout(
        StartFrom::Session(s),
        s.local_date,
        at(s.local_date),
        Source::Ui,
    )
    .unwrap()
}

#[test]
fn eighty_distinct_occurrences_then_only_the_four_week_tail_across_dst() {
    let mut db = Db::open_in_memory().unwrap();
    let data = plan(20, Some(17), &[6, 7, 1, 2]);
    let preview = db.preview_program_file(&data, saturday()).unwrap();
    assert_eq!(preview.sessions.len(), 80);
    let id = import(&mut db, &data);
    let programme = db.program(&id).unwrap();
    assert_eq!(programme.days.len(), 80);
    let mut first_pass = std::collections::HashSet::new();
    assert!(
        db.sessions_on(saturday() - Duration::days(1))
            .unwrap()
            .is_empty()
    );
    // 34 weeks include both UK clock changes, 29 March and 25 October 2026.
    for week in 1u32..=34 {
        let (template, cycle) = match week {
            1..=20 => (week, 1),
            21..=24 => (week - 4, 2),
            25..=28 => (week - 8, 3),
            29..=32 => (week - 12, 4),
            _ => (week - 16, 5),
        };
        let sat = saturday() + Duration::weeks(i64::from(week - 1));
        for (i, weekday) in [6, 7, 1, 2].into_iter().enumerate() {
            let date = sat + Duration::days(i as i64);
            let session = on(&db, date);
            let pos = session.programme.unwrap();
            assert_eq!(
                (pos.week, pos.template_week, pos.cycle, pos.weeks),
                (week, template, cycle, 20)
            );
            let offset = (template as usize - 1) * 4 + i;
            assert_eq!(session.day_id, programme.days[offset].id);
            assert_eq!(session.day_name, format!("Session {template}-{weekday}"));
            assert_eq!(session.original_date, Some(date));
            if week <= 20 {
                assert!(first_pass.insert(session.day_id));
                assert_eq!(preview.sessions[offset].date, date);
            }
        }
        for i in 4..7 {
            assert!(db.sessions_on(sat + Duration::days(i)).unwrap().is_empty());
        }
    }
    assert_eq!(first_pass.len(), 80);
}

#[test]
fn finite_sparse_weeks_and_single_week_tail() {
    for repeat in [None, Some(3)] {
        let mut db = Db::open_in_memory().unwrap();
        import(&mut db, &plan(3, repeat, &[6, 2, 4]));
        for week in 0..3 {
            for (i, day) in [(0, 6), (3, 2), (5, 4)] {
                let session = on(&db, saturday() + Duration::days(week * 7 + i));
                assert_eq!(session.day_name, format!("Session {}-{day}", week + 1));
            }
        }
        let next = saturday() + Duration::weeks(3);
        if repeat.is_some() {
            let again = on(&db, next);
            assert_eq!(again.day_name, "Session 3-6");
            assert_eq!(again.programme.unwrap().cycle, 2);
        } else {
            assert!(db.sessions_on(next).unwrap().is_empty());
        }
    }
}

#[test]
fn new_instances_and_incomparable_work_do_not_inherit_the_wrong_load() {
    let mut db = Db::open_in_memory().unwrap();
    let mut data: serde_json::Value = serde_json::from_slice(&plan(2, Some(2), &[6])).unwrap();
    data["weeks"][1]["sessions"][0]["items"][0]["per_side"] = json!(true);
    let bytes = serde_json::to_vec(&data).unwrap();
    let instance = import(&mut db, &bytes);
    let first = on(&db, saturday());
    let id = start(&mut db, &first);
    let detail = db.workout_detail(&id).unwrap();
    for ex in detail.exercises {
        db.update_set(
            &ex.sets[0].id,
            &SetInput {
                weight_kg: Some(50.0),
                reps: Some(5),
                done: true,
                ..Default::default()
            },
            Source::Ui,
        )
        .unwrap();
    }
    db.finish_workout(
        &id,
        &Feel {
            score: 8,
            note: String::new(),
        },
        at(saturday()) + Duration::minutes(20),
        Source::Ui,
    )
    .unwrap();
    let next = saturday() + Duration::weeks(1);
    let preview = db.preview_program_file(&bytes, next).unwrap();
    assert_ne!(instance, preview.instance_id);
    db.confirm_program_file(&bytes, next, &preview.fingerprint, Source::Wren)
        .unwrap();
    let pair = db.sessions_on(next).unwrap();
    assert_eq!(pair.len(), 2);
    for session in pair {
        let id = start(&mut db, &session);
        let ex = db.workout_detail(&id).unwrap().exercises;
        // The second week of the first instance changed per-side execution.
        // The first week of the new instance has no recorded loads of its own.
        assert_eq!(ex[0].sets[0].input.weight_kg, None);
        let same_instance = session.schedule_id == first.schedule_id;
        assert_eq!(ex[1].sets[0].input.weight_kg, same_instance.then_some(50.0));
    }
}

#[test]
fn moves_skips_and_stale_clients_cannot_shift_or_duplicate_occurrences() {
    let mut db = Db::open_in_memory().unwrap();
    let data = plan(2, Some(2), &[6, 7, 1, 2]);
    let id = import(&mut db, &data);
    let first = on(&db, saturday());
    assert!(
        db.set_schedule(
            &ScheduleInput {
                program_id: id,
                mode: ScheduleMode::Rotate {
                    weekdays: vec![6],
                    order: vec![first.day_id.clone()]
                },
                start_date: saturday(),
                end_date: None,
            },
            Source::Wren
        )
        .is_err()
    );
    assert!(
        db.add_session(&first.day_id, saturday(), Source::Ui)
            .is_err()
    );
    assert!(
        db.start_workout(
            StartFrom::Day(&first.day_id),
            saturday(),
            at(saturday()),
            Source::Ui
        )
        .is_err()
    );
    db.skip_session(&first, Source::Ui).unwrap();
    let skipped = on(&db, saturday());
    assert_eq!(skipped.status, SessionStatus::Skipped);
    assert!(
        db.start_workout(
            StartFrom::Session(&first),
            saturday(),
            at(saturday()),
            Source::Ui
        )
        .is_err()
    );
    let sun = on(&db, saturday() + Duration::days(1));
    assert_eq!(sun.day_name, "Session 1-7");
    let moved_to = saturday() + Duration::days(11);
    db.move_session(&sun, moved_to, Source::Wren).unwrap();
    assert!(db.sessions_on(sun.local_date).unwrap().is_empty());
    assert!(db.skip_session(&sun, Source::Wren).is_err());
    let moved = on(&db, moved_to);
    assert_eq!(moved.original_date, Some(sun.local_date));
    assert_eq!(moved.programme.unwrap().week, 1);
    let workout = start(&mut db, &moved);
    assert_eq!(start(&mut db, &moved), workout);
    assert!(db.move_session(&moved, saturday(), Source::Ui).is_err());
    assert!(db.unskip_session(&moved, Source::Ui).is_err());
    db.unskip_session(&skipped, Source::Wren).unwrap();
    assert_eq!(on(&db, saturday()).day_id, first.day_id);
    let after = on(&db, saturday() + Duration::days(14));
    assert_eq!(after.day_name, "Session 2-6");
    assert_eq!(after.programme.unwrap().cycle, 2);
    let mut forged = after.clone();
    forged.original_date = Some(moved_to);
    assert!(
        db.start_workout(
            StartFrom::Session(&forged),
            after.local_date,
            at(after.local_date),
            Source::Wren
        )
        .is_err()
    );
    assert_eq!(db.workout_history(20).unwrap().len(), 1);
    // Letting the caller supply a different day ID for a stored date
    // would silently attach the moved workout to a new target.
    let mut renamed: serde_json::Value = serde_json::from_slice(&data).unwrap();
    renamed["weeks"][0]["sessions"][1]["id"] = json!("new-id");
    assert!(
        db.preview_program_file(&serde_json::to_vec(&renamed).unwrap(), saturday())
            .is_err()
    );
    assert_eq!(on(&db, moved_to).workout_id.as_ref(), Some(&workout));
}

#[test]
fn interval_recovery_check_and_omissions_are_frozen_at_start() {
    let mut db = Db::open_in_memory().unwrap();
    let mut data: serde_json::Value = serde_json::from_slice(&plan(1, Some(1), &[6])).unwrap();
    data["weeks"][0]["sessions"][0]["items"] = json!([
        {"id":"check","name":"Press-up check","check":true,"sets":1,"rir":2,"rest_s":120},
        {"id":"circuit","name":"Circuit","rounds":3,"between_moves_s":15,"items":[
            {"id":"press","name":"Press-ups","omit_rounds":[1],"reps":[8,12]},
            {"id":"carry","name":"Carry","duration_s":35,"per_side":true}
        ]},
        {"id":"run","name":"Intervals","sets":4,"duration_s":240,"effort":7,
            "recovery_s":120,"include_final_recovery":true}
    ]);
    import(&mut db, &serde_json::to_vec(&data).unwrap());
    let s = on(&db, saturday());
    let id = start(&mut db, &s);
    let stored = db.workout_detail(&id).unwrap();
    let ex = &stored.exercises;
    assert_eq!(ex.len(), 4);
    assert!(ex[0].guidance.unwrap().check);
    assert_eq!(ex[0].guidance.unwrap().rest_s, Some(120));
    assert_eq!(ex[1].sets.len(), 2);
    assert_eq!(ex[2].sets.len(), 3);
    assert_eq!(ex[2].sets[0].input.duration_s, Some(35));
    assert!(ex[2].target.contains("per side"));
    let run = ex[3].guidance.unwrap();
    assert_eq!(ex[3].sets.len(), 4);
    assert_eq!(ex[3].sets[0].input.duration_s, Some(240));
    assert_eq!(run.recovery_s, Some(120));
    assert!(run.include_final_recovery);
    // The circuit expands to two logged items but occupies one file step.
    data["weeks"][0]["sessions"][0]["items"][2]["include_final_recovery"] = json!(false);
    import(&mut db, &serde_json::to_vec(&data).unwrap());
    assert_eq!(db.workout_detail(&id).unwrap(), stored);
    let next = on(&db, saturday() + Duration::weeks(1));
    let next_id = start(&mut db, &next);
    assert!(
        !db.workout_detail(&next_id).unwrap().exercises[3]
            .guidance
            .unwrap()
            .include_final_recovery
    );
}

#[test]
fn repeated_items_keep_separate_loads_and_snapshots_across_cycles_and_reimport() {
    let mut db = Db::open_in_memory().unwrap();
    let data = plan(1, Some(1), &[6]);
    import(&mut db, &data);
    let first = on(&db, saturday());
    let first_id = start(&mut db, &first);
    assert_eq!(start(&mut db, &first), first_id);
    let detail = db.workout_detail(&first_id).unwrap();
    let a = &detail.exercises[0];
    let b = &detail.exercises[1];
    assert_eq!(a.exercise_id, b.exercise_id);
    assert_ne!(a.item_id, b.item_id);
    assert_eq!((a.sets.len(), b.sets.len()), (2, 1));
    assert!(
        db.add_set(&first_id, &a.exercise_id, false, Source::Ui)
            .is_err()
    );
    assert!(
        db.remove_exercise_from_workout(&first_id, &a.exercise_id, Source::Ui)
            .is_err()
    );
    assert!(
        db.add_set_for_item(
            &first_id,
            &a.exercise_id,
            Some("absent"),
            false,
            Source::Wren
        )
        .is_err()
    );
    let warmup = db
        .add_set_for_item(
            &first_id,
            &b.exercise_id,
            b.item_id.as_deref(),
            true,
            Source::Wren,
        )
        .unwrap();
    let added = db.workout_detail(&first_id).unwrap();
    assert_eq!(added.exercises[1].sets[1].id, warmup);
    for (set, kg, warm) in [
        (&a.sets[0].id, 90.0, false),
        (&b.sets[0].id, 65.0, false),
        (&warmup, 125.0, true),
    ] {
        db.update_set(
            set,
            &SetInput {
                weight_kg: Some(kg),
                reps: Some(5),
                done: true,
                is_warmup: warm,
                ..Default::default()
            },
            Source::Ui,
        )
        .unwrap();
    }
    db.finish_workout(
        &first_id,
        &Feel {
            score: 7,
            note: String::new(),
        },
        at(saturday()) + Duration::minutes(30),
        Source::Ui,
    )
    .unwrap();
    let before = db.workout_detail(&first_id).unwrap();
    assert_eq!(before.summary.sets_done, 2);
    assert!(
        db.update_set(&a.sets[0].id, &SetInput::default(), Source::Wren)
            .is_err()
    );
    assert!(db.delete_set(&a.sets[0].id, Source::Ui).is_err());
    assert!(
        db.add_set_for_item(
            &first_id,
            &a.exercise_id,
            a.item_id.as_deref(),
            false,
            Source::Wren
        )
        .is_err()
    );
    assert!(db.set_workout_duration(&first_id, 12, Source::Ui).is_err());
    let day = saturday() + Duration::weeks(1);
    let second = on(&db, day);
    let second_id = start(&mut db, &second);
    let next = db.workout_detail(&second_id).unwrap();
    assert_ne!(first_id, second_id);
    for (ex, kg) in next.exercises.iter().zip([90.0, 65.0]) {
        assert_eq!(ex.sets[0].input.weight_kg, Some(kg));
        assert!(ex.last_time.as_ref().unwrap().contains(&format!("{kg} kg")));
    }
    let ex = &next.exercises[1];
    db.remove_workout_item(
        &second_id,
        &ex.exercise_id,
        ex.item_id.as_deref(),
        Source::Ui,
    )
    .unwrap();
    let remaining = db.workout_detail(&second_id).unwrap();
    assert_eq!(remaining.exercises.len(), 1);
    assert_eq!(remaining.exercises[0].item_id, a.item_id);
    db.add_exercise_to_workout(&second_id, &a.exercise_id, Source::Ui)
        .unwrap();
    assert!(
        db.workout_detail(&second_id).unwrap().exercises[1]
            .item_id
            .is_none()
    );
    db.delete_workout(&second_id, Source::Ui).unwrap();
    let replay = on(&db, day);
    assert_eq!(replay.status, SessionStatus::Scheduled);
    let replacement = start(&mut db, &replay);
    assert_ne!(replacement, second_id);
    let mut changed: serde_json::Value = serde_json::from_slice(&data).unwrap();
    changed["weeks"][0]["sessions"][0]["items"][0]["sets"] = json!(4);
    changed["weeks"][0]["sessions"][0]["name"] = json!("Revised");
    import(&mut db, &serde_json::to_vec(&changed).unwrap());
    assert_eq!(db.workout_detail(&first_id).unwrap(), before);
    assert_eq!(
        db.workout_detail(&replacement).unwrap().exercises[0]
            .sets
            .len(),
        2
    );
    let third = on(&db, day + Duration::weeks(1));
    let third_id = start(&mut db, &third);
    assert_eq!(
        db.workout_detail(&third_id).unwrap().exercises[0]
            .sets
            .len(),
        4
    );
}
