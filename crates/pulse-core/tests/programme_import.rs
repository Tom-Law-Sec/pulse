use chrono::{Datelike, Duration, NaiveDate};
use pulse_core::{Db, MAX_PROGRAM_FILE_BYTES, Source, StartFrom};
use pulse_types::{Feel, SessionStatus};
use serde_json::{Value, json};

const SAMPLE: &[u8] = include_bytes!("../../../fixtures/workouts/sequence-v1.json");
fn start() -> NaiveDate {
    NaiveDate::from_ymd_opt(2027, 1, 2).unwrap()
}
fn save(db: &mut Db, data: &[u8]) -> String {
    let p = db.preview_program_file(data, start()).unwrap();
    db.confirm_program_file(data, start(), &p.fingerprint, Source::Ui)
        .unwrap()
}

fn verify_80(db: &Db) {
    let d = start();
    let mut ids = std::collections::HashSet::new();
    for n in 0..140 {
        let date = d + Duration::days(n);
        let ss = db.sessions_on(date).unwrap();
        assert_eq!(ss.len(), usize::from(n % 7 < 4), "{date}");
        if let Some(s) = ss.first() {
            assert!(ids.insert(s.day_id.clone()));
            assert_eq!(s.original_date, Some(date));
            assert_eq!(s.programme.unwrap().template_week, 1 + n as u32 / 7);
            assert_eq!(s.status, SessionStatus::Scheduled);
        }
    }
    assert_eq!(ids.len(), 80);
    for (week, template, cycle) in [
        (16, 16, 1),
        (17, 17, 1),
        (20, 20, 1),
        (21, 17, 2),
        (24, 20, 2),
        (25, 17, 3),
        (10001, 17, 2497),
    ] {
        let day = d + Duration::weeks(week - 1);
        let status = db.programme_status(day).unwrap().remove(0);
        let position = status.position.unwrap();
        assert_eq!(
            (position.week, position.template_week, position.cycle),
            (week as u32, template, cycle)
        );
        let next = status.next.unwrap();
        assert_eq!(next.local_date, day);
        assert_eq!(
            next.day_id,
            db.sessions_on(d + Duration::weeks(template as i64 - 1))
                .unwrap()[0]
                .day_id
        );
        assert!(!status.targets.is_empty());
    }
}

#[test]
#[ignore = "opt-in preview of a local programme on a December Saturday"]
fn local_fixture_december_saturday_preview() {
    let bytes =
        std::fs::read(std::env::var_os("PULSE_TEST_PROGRAMME").expect("local JSON fixture"))
            .unwrap();
    let db = Db::open_in_memory().unwrap();
    let date = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();
    let preview = db.preview_program_file(&bytes, date).unwrap();
    assert_eq!(preview.sessions.len(), 80);
    assert_eq!(preview.sessions[0].date, date);
    assert!(db.programs().unwrap().is_empty());
}

#[test]
fn import_decodes_marked_text_and_binds_confirmation_to_original_bytes() {
    let mut db = Db::open_in_memory().unwrap();
    let plain = db.preview_program_file(SAMPLE, start()).unwrap();
    let text = std::str::from_utf8(SAMPLE).unwrap();
    let mut le = vec![0xff, 0xfe];
    let mut be = vec![0xfe, 0xff];
    for word in text.encode_utf16() {
        le.extend(word.to_le_bytes());
        be.extend(word.to_be_bytes());
    }
    let bom = [b" \n\xef\xbb\xbf \t".as_slice(), SAMPLE, b" \r\n"].concat();
    for input in [&bom, &be, &le] {
        let preview = db.preview_program_file(input, start()).unwrap();
        assert_eq!(plain.sessions, preview.sessions);
        assert_eq!(plain.instance_id, preview.instance_id);
        assert_ne!(plain.fingerprint, preview.fingerprint);
        assert!(
            db.confirm_program_file(input, start(), &plain.fingerprint, Source::Ui)
                .is_err()
        );
    }
    assert!(db.programs().unwrap().is_empty());
    let instance = save(&mut db, &le);
    assert_eq!(instance, save(&mut db, SAMPLE));
    assert_eq!(db.programs().unwrap().len(), 1);
}

#[test]
fn bad_document_type_and_encoding_have_actionable_private_errors() {
    let db = Db::open_in_memory().unwrap();
    for (bytes, hint) in [
        (b" \n%PDF-1.7\n\xffprivate".as_slice(), "Wren"),
        (b"PK\x03\x04\xffprivate", "ZIP"),
        (b"PK\x05\x06private", "ZIP"),
        (b"PK\x07\x08private", "ZIP"),
        (b"\xef\xbb\xbf  <!DOCTYPE html>private", "web page"),
        (b" \n<html>private", "web page"),
        (b" \r\n\xef\xbb\xbf \t", "non-empty"),
        (b"[\"private\"]", "one JSON object"),
        (b"private", "one JSON object"),
        (b"{\"private\":1}", "Check v1"),
        (b"{\"private\":\xff}", "UTF-8"),
        (b"{\x00}", "UTF-8"),
        (b"\xff\xfe{\x00}", "UTF-8"),
        (b"\xfe\xff\x00{\xd8\x00\x00}", "UTF-8"),
    ] {
        let msg = db
            .preview_program_file(bytes, start())
            .unwrap_err()
            .to_string();
        assert!(msg.contains(hint), "expected {hint}");
        assert!(!msg.contains("private"));
    }
    // UTF-16 input can expand to more than two MiB when decoded to UTF-8.
    let mut large = vec![0xff, 0xfe];
    large.extend([0x00, 0x4e].repeat(MAX_PROGRAM_FILE_BYTES / 2 - 1));
    assert!(
        db.preview_program_file(&large, start())
            .unwrap_err()
            .to_string()
            .contains("2 MiB")
    );
    assert!(db.programs().unwrap().is_empty());
}

#[test]
#[ignore = "opt-in local check against an owner's programme document"]
fn local_fixture_from_local_file() {
    let bytes =
        std::fs::read(std::env::var_os("PULSE_TEST_PROGRAMME").expect("local JSON fixture"))
            .unwrap();
    let mut db = Db::open_in_memory().unwrap();
    let p = db.preview_program_file(&bytes, start()).unwrap();
    assert_eq!(
        (p.weeks, p.repeat_from_week, p.sessions.len()),
        (20, Some(17), 80)
    );
    if let Some(path) = std::env::var_os("PULSE_TEST_PREVIEW") {
        std::fs::write(path, serde_json::to_vec(&p).unwrap()).unwrap();
    }
    assert!(db.programs().unwrap().is_empty());
    let mut checked = 0;
    for (i, s) in p.sessions.iter().enumerate() {
        let week = i / 4 + 1;
        assert_eq!(s.date, start() + Duration::days((i / 4 * 7 + i % 4) as i64));
        let checks = [1, 8, 16, 20].contains(&week);
        let text = s.targets.join("\n");
        match i % 4 {
            0 => {
                assert!(text.contains("Farmer carry") && text.contains("RIR"));
            }
            1 => {
                assert!(text.contains("per side"));
            }
            2 => {
                assert_eq!(text.contains("Skip round 1"), checks);
            }
            _ => {
                assert!(text.contains("per side"));
                if text.contains("including final") {
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 14);
    let id = db
        .confirm_program_file(&bytes, start(), &p.fingerprint, Source::Wren)
        .unwrap();
    verify_80(&db);
    // Materialise every template once, even optional and check-only items. Compare
    // the logger with the preview, then prove a reimport leaves those snapshots alone.
    let mut snapshots = vec![];
    let (mut exercises, mut sets, mut checks, mut recoveries, mut timed) = (0, 0, 0, 0, 0);
    for day in &p.sessions {
        let date = day.date;
        let ss = db.sessions_on(date).unwrap();
        assert_eq!(ss.len(), 1);
        let at = date.and_hms_opt(8, 0, 0).unwrap().and_utc();
        let w = db
            .start_workout(StartFrom::Session(&ss[0]), date, at, Source::Ui)
            .unwrap();
        let again = db
            .start_workout(StartFrom::Session(&ss[0]), date, at, Source::Ui)
            .unwrap();
        assert_eq!(w, again);
        let detail = db.workout_detail(&w).unwrap();
        assert_eq!(day.targets.len(), detail.exercises.len());
        let mut keys = std::collections::BTreeSet::new();
        for (t, e) in day.targets.iter().zip(&detail.exercises) {
            assert_eq!(t, &format!("{} · {}", e.name, e.target));
            assert!(keys.insert(e.item_id.as_ref().unwrap()));
            assert!(e.sets.iter().all(|s| !s.input.done));
            let g = e.guidance.as_ref().unwrap();
            sets += e.sets.len();
            exercises += 1;
            timed += e
                .sets
                .iter()
                .filter(|s| s.input.duration_s.is_some())
                .count();
            if g.check {
                checks += e.sets.len();
            }
            if g.recovery_s.is_some() {
                assert!(g.include_final_recovery);
                recoveries += e.sets.len();
            }
        }
        snapshots.push((w, detail));
    }
    assert_eq!(
        (snapshots.len(), exercises, sets, timed, checks, recoveries),
        (80, 1084, 1729, 726, 24, 65)
    );

    assert_eq!(save(&mut db, &bytes), id);
    for (workout, before) in snapshots {
        assert_eq!(db.workout_detail(&workout).unwrap(), before);
    }
    assert_eq!(db.program(&id).unwrap().days.len(), 80);
    println!(
        "80 template sessions, 14 interval days, four check weeks, {} distinct exercise names checked",
        p.matches.len()
    );
}

#[test]
fn preview_dates_matches_order_and_exact_reimport() {
    let mut db = Db::open_in_memory().unwrap();
    let preview = db.preview_program_file(SAMPLE, start()).unwrap();
    assert!(!preview.existing);
    assert_eq!(preview.sessions.len(), 80);
    for (i, s) in preview.sessions.iter().enumerate() {
        assert_eq!(s.week, (i / 4 + 1) as u32);
        assert_eq!(s.date.weekday().number_from_monday(), [6, 7, 1, 2][i % 4]);
    }
    let sat = &preview.sessions[0].targets;
    for (line, name) in sat.iter().zip([
        "Warm up walk",
        "Air Squat",
        "Bench Press",
        "Farmer carry",
        "Cool down",
    ]) {
        assert!(line.starts_with(name));
    }
    assert!(sat[2].contains("2 RIR") && sat[3].contains("per side"));
    assert!(preview.sessions[2].targets[1].contains("Skip round 1"));
    assert!(preview.sessions[2].targets[1].contains("Optional"));
    assert!(preview.sessions[3].targets[0].contains("4 × 45s recovery"));
    assert!(preview.matches.iter().any(|m| m.matched.is_some()));
    assert!(db.programs().unwrap().is_empty());
    assert!(
        db.confirm_program_file(SAMPLE, start(), "forged", Source::Ui)
            .is_err()
    );
    let id = db
        .confirm_program_file(SAMPLE, start(), &preview.fingerprint, Source::Ui)
        .unwrap();
    verify_80(&db);
    let cursor = db.sync_changes(0, "test", u32::MAX).unwrap().upto;
    let original = db.program(&id).unwrap();
    assert_eq!(save(&mut db, SAMPLE), id);
    assert_eq!(db.program(&id).unwrap(), original);
    assert_eq!(db.sync_changes(cursor, "test", 100).unwrap().rows.len(), 0);
    assert_eq!(db.programs().unwrap().len(), 1);
}

#[test]
fn invalid_v1_documents_are_rejected_without_writing() {
    let db = Db::open_in_memory().unwrap();
    let file: Value = serde_json::from_slice(SAMPLE).unwrap();
    for (key, value) in [
        ("/version", json!(2)),
        ("/id", json!("../path")),
        ("/name", json!("  ")),
        ("/weekdays", json!([])),
        ("/weekdays", json!([0, 7, 1, 2])),
        ("/weekdays", json!([6, 7, 1, 1])),
        ("/weekdays", json!([6, 1, 7, 2])),
        ("/repeat_from_week", json!(0)),
        ("/repeat_from_week", json!(21)),
        ("/weeks/0/week", json!(3)),
        ("/weeks/1/sessions/0/id", json!("w1-lift")),
        ("/weeks/0/sessions/0/items/1/reps", json!([10, 8])),
        ("/weeks/0/sessions/0/items/1/sets", json!(0)),
        ("/weeks/0/sessions/0/items/1/rir", json!(12)),
        ("/weeks/0/sessions/0/items/1/id", json!("walk")),
        ("/weeks/0/sessions/0/items/0", json!({"routine":"missing"})),
        (
            "/weeks/0/sessions/0/items/0",
            json!({"routine":"warm","sets":10}),
        ),
        (
            "/weeks/0/sessions/2/items/1/items/0/omit_rounds",
            json!([4]),
        ),
        ("/weeks/0/sessions/3/items/0/recovery_s", json!(null)),
        ("/routines/0/items/0", json!({"routine":"warm"})),
        ("/routines/1/id", json!("prepare")),
        ("/weeks/2/sessions", json!([])),
    ] {
        let mut f = file.clone();
        *f.pointer_mut(key).unwrap() = value;
        assert!(
            db.preview_program_file(&serde_json::to_vec(&f).unwrap(), start())
                .is_err(),
            "accepted {key}"
        );
    }
    for bytes in [
        b"{}".as_slice(),
        b"{",
        b"\xff",
        &vec![b' '; MAX_PROGRAM_FILE_BYTES + 1],
    ] {
        assert!(db.preview_program_file(bytes, start()).is_err());
    }
    assert!(
        db.preview_program_file(SAMPLE, start().succ_opt().unwrap())
            .unwrap_err()
            .to_string()
            .contains("Saturday")
    );
    assert!(db.programs().unwrap().is_empty());
}

#[test]
fn sync_round_trip_preserves_item_results_skips_and_revised_targets() {
    let mut phone = Db::open_in_memory().unwrap();
    let mut hub = Db::open_in_memory().unwrap();
    let id = save(&mut phone, SAMPLE);
    let s = phone.sessions_on(start()).unwrap().remove(0);
    let t = start().and_hms_opt(9, 0, 0).unwrap().and_utc();
    let w = phone
        .start_workout(StartFrom::Session(&s), start(), t, Source::Ui)
        .unwrap();
    phone
        .record_programme_result(&w, "main", "2 RIR", Source::Ui)
        .unwrap();
    assert!(
        phone
            .record_programme_result(&w, "missing", "test", Source::Ui)
            .is_err()
    );
    phone
        .finish_workout(
            &w,
            &Feel {
                score: 8,
                note: String::new(),
            },
            t + Duration::minutes(30),
            Source::Ui,
        )
        .unwrap();
    assert!(
        phone
            .record_programme_result(&w, "main", "late", Source::Ui)
            .is_err()
    );
    let before = phone.workout_detail(&w).unwrap();
    assert_eq!(before.exercises[2].result.as_deref(), Some("2 RIR"));
    let sun = start() + Duration::days(1);
    let s = phone.sessions_on(sun).unwrap().remove(0);
    phone.skip_session(&s, Source::Ui).unwrap();
    let mut cursor = 0;
    for revision in [false, true] {
        if revision {
            let mut f: Value = serde_json::from_slice(SAMPLE).unwrap();
            f["weeks"][0]["sessions"][0]["items"][1]["sets"] = json!(5);
            let changed = serde_json::to_vec(&f).unwrap();
            let previous = phone.preview_program_file(SAMPLE, start()).unwrap();
            assert!(
                phone
                    .confirm_program_file(&changed, start(), &previous.fingerprint, Source::Ui)
                    .is_err()
            );
            assert_eq!(save(&mut phone, &changed), id);
            assert!(
                phone
                    .confirm_program_file(SAMPLE, start(), &previous.fingerprint, Source::Ui)
                    .is_err()
            );
        }
        loop {
            let page = phone.sync_changes(cursor, "hub", 43).unwrap();
            hub.sync_apply(&page.rows, "phone", 0).unwrap();
            cursor = page.upto;
            if !page.more {
                break;
            }
        }
        assert_eq!(hub.programs().unwrap().len(), 1);
        assert_eq!(
            hub.program(&id).unwrap().days[0].items[2].rx.sets,
            Some(if revision { 5 } else { 2 })
        );
        assert_eq!(hub.workout_detail(&w).unwrap(), before);
        assert_eq!(hub.sessions_on(start()).unwrap().len(), 1);
        assert_eq!(
            hub.sessions_on(sun).unwrap()[0].status,
            SessionStatus::Skipped
        );
        let rest = hub
            .programme_status(start() + Duration::days(4))
            .unwrap()
            .remove(0);
        assert_eq!(rest.position.unwrap().week, 1);
        assert_eq!(rest.next.unwrap().local_date, start() + Duration::days(7));
    }
}
