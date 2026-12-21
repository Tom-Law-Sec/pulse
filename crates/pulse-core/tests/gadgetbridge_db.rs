//! Gadgetbridge import from the synthetic fixture (fixtures/gadgetbridge/synthetic.sql):
//! introspection, sample maths (seconds vs milliseconds), unknown tables, re-import with no
//! duplicates, undo, and local dates from the UTC offset.

use chrono::NaiveDate;
use pulse_core::gadgetbridge::{self, GbData};
use pulse_core::{Db, Source};
use rusqlite::Connection;
use std::path::PathBuf;

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

/// Builds the fixture database into a fresh temp file.
fn fixture_db(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pulse-gb-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Gadgetbridge");
    let sql = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/gadgetbridge/synthetic.sql"),
    )
    .unwrap();
    Connection::open(&path)
        .unwrap()
        .execute_batch(&sql)
        .unwrap();
    path
}

fn read(tag: &str, offset: i32) -> GbData {
    gadgetbridge::read(&fixture_db(tag), offset).unwrap()
}

#[test]
fn reads_activities_with_sample_maths() {
    let g = read("maths", 0);
    assert_eq!(g.devices, 1);
    assert_eq!(
        g.sample_tables,
        ["GENERIC_HEART_RATE_SAMPLE", "MI_BAND_ACTIVITY_SAMPLE"]
    );
    assert_eq!(
        g.other_tables,
        ["BATTERY_LEVEL", "SOME_FUTURE_TABLE", "USER"],
        "unknown tables are listed, not errors"
    );
    let a: Vec<_> = g
        .activities
        .iter()
        .map(|a| {
            (
                a.kind.as_str(),
                a.local_date,
                a.steps,
                a.avg_hr,
                a.max_hr,
                a.kcal,
            )
        })
        .collect();
    assert_eq!(
        a,
        [
            // 29 × 160 steps (the -1 sample ignored); HR ignores the 255 and 0 readings: 4044 / 28 = 144.4.
            (
                "Run",
                d("2026-12-10"),
                Some(4640),
                Some(144),
                Some(149),
                None
            ),
            // HR only in the millisecond table: wrong units would give None here.
            (
                "Walk",
                d("2026-12-12"),
                Some(4500),
                Some(100),
                Some(110),
                None
            ),
            (
                "Strength training",
                d("2026-12-14"),
                Some(300),
                Some(120),
                Some(120),
                Some(310.0)
            ),
        ]
    );
    assert_eq!(
        g.daily_steps,
        [
            (d("2026-12-10"), 5640),
            (d("2026-12-12"), 4500),
            (d("2026-12-14"), 300)
        ]
    );
    assert!(
        g.activities
            .iter()
            .all(|a| !a.external_key.contains("AA:BB")),
        "the device address is never stored"
    );
}

#[test]
fn local_dates_follow_the_offset() {
    // UTC-8: the 07:00Z run was on the evening of the 9th.
    let g = read("offset", -8 * 3600);
    assert_eq!(g.activities[0].local_date, d("2026-12-09"));
}

#[test]
fn import_is_idempotent_and_undoable() {
    let mut db = Db::open_in_memory().unwrap();
    let g = read("idem", 0);
    let p = db.gb_preview(&g, "Gadgetbridge").unwrap();
    assert_eq!((p.new, p.duplicates, p.step_days), (3, 0, 3));
    let r = db.gb_commit(&g, "Gadgetbridge", Source::Import).unwrap();
    assert_eq!((r.added, r.duplicates, r.step_days), (3, 0, 3));

    let again = db.gb_preview(&g, "Gadgetbridge").unwrap();
    assert_eq!((again.new, again.duplicates), (0, 3));
    let r2 = db.gb_commit(&g, "Gadgetbridge", Source::Import).unwrap();
    assert_eq!(
        (r2.added, r2.duplicates, r2.step_days),
        (0, 3, 0),
        "re-import adds nothing"
    );

    let day = db.health_day(d("2026-12-14")).unwrap();
    assert_eq!(day.steps, Some(300));
    assert_eq!(day.activities.len(), 1);
    assert_eq!(day.activities[0].title, "Strength training");

    assert_eq!(
        db.import_batches("gadgetbridge").unwrap().len(),
        1,
        "a re-read with nothing new adds no batch"
    );
    assert!(r2.batch_id.is_empty());
    assert!(
        db.import_batches("csv").unwrap().is_empty(),
        "finance list stays clean"
    );
    assert_eq!(db.undo_import(&r.batch_id, Source::Ui).unwrap(), 3);
    assert!(
        db.health_day(d("2026-12-14"))
            .unwrap()
            .activities
            .is_empty()
    );
    assert_eq!(db.health_day(d("2026-12-14")).unwrap().steps, None);
    // After undo the same file imports again.
    assert_eq!(
        db.gb_commit(&g, "Gadgetbridge", Source::Import)
            .unwrap()
            .added,
        3
    );
}

#[test]
fn zip_export_and_bad_files() {
    let path = fixture_db("zip");
    let dir = path.parent().unwrap().to_path_buf();
    let bytes = std::fs::read(&path).unwrap();
    assert!(gadgetbridge::looks_like_sqlite(&bytes));
    assert_eq!(
        gadgetbridge::prepare(&path, &dir).unwrap(),
        path,
        "a database is used as is"
    );

    let zpath = dir.join("export.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&zpath).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("files/other.txt", o).unwrap();
        z.start_file("database/Gadgetbridge", o).unwrap();
        std::io::Write::write_all(&mut z, &bytes).unwrap();
        z.finish().unwrap();
    }
    let out = gadgetbridge::prepare(&zpath, &dir).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), bytes);
    assert_eq!(gadgetbridge::read(&out, 0).unwrap().activities.len(), 3);

    let junk = dir.join("junk");
    std::fs::write(&junk, b"hello").unwrap();
    assert!(gadgetbridge::prepare(&junk, &dir).is_err());
    assert!(gadgetbridge::read(&junk, 0).is_err());
    let badzip = dir.join("bad.zip");
    std::fs::write(&badzip, b"PK\x03\x04 truncated").unwrap();
    assert!(gadgetbridge::prepare(&badzip, &dir).is_err());
}

/// Android keeps Gadgetbridge in WAL mode; a copied file has the WAL flag but no -wal/-shm.
#[test]
fn wal_mode_copy_opens_read_only() {
    let path = fixture_db("wal");
    {
        let c = Connection::open(&path).unwrap();
        let mode: String = c
            .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }
    let header = std::fs::read(&path).unwrap();
    assert_eq!((header[18], header[19]), (2, 2), "file is flagged WAL");
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
    }
    assert_eq!(gadgetbridge::read(&path, 0).unwrap().activities.len(), 3);
}

/// Writes the fixture database to $PULSE_GB_OUT for pushing to the emulator.
/// `PULSE_GB_OUT=... cargo test -p pulse-core --test gadgetbridge_db -- --ignored write_fixture_file`
#[test]
#[ignore]
fn write_fixture_file() {
    let out = std::env::var("PULSE_GB_OUT").expect("set PULSE_GB_OUT");
    std::fs::copy(fixture_db("out"), out).unwrap();
}

/// Garmin tables (Gadgetbridge schema, synthetic values): daily health figures, sleep stage
/// stretches on the wake-up day, resting HR kept out of workout averages, millisecond stamps.
#[test]
fn garmin_daily_health() {
    let path = fixture_db("garmin");
    let c = Connection::open(&path).unwrap();
    // 2026-12-14 12:00 UTC in seconds, and the same instant in milliseconds.
    let noon: i64 = 1_797_249_600;
    c.execute_batch(&format!("
        CREATE TABLE GARMIN_HEART_RATE_RESTING_SAMPLE (TIMESTAMP INTEGER, DEVICE_ID INTEGER, USER_ID INTEGER, HEART_RATE INTEGER);
        INSERT INTO GARMIN_HEART_RATE_RESTING_SAMPLE VALUES ({noon}, 1, 1, 52), ({noon} + 60, 1, 1, 54), ({noon} + 120, 1, 1, 255);
        CREATE TABLE GARMIN_STRESS_SAMPLE (TIMESTAMP INTEGER, DEVICE_ID INTEGER, USER_ID INTEGER, STRESS INTEGER);
        INSERT INTO GARMIN_STRESS_SAMPLE VALUES ({noon}000, 1, 1, 20), ({noon}000 + 180000, 1, 1, 40), ({noon}000 + 360000, 1, 1, -1);
        CREATE TABLE GARMIN_BODY_ENERGY_SAMPLE (TIMESTAMP INTEGER, DEVICE_ID INTEGER, USER_ID INTEGER, ENERGY INTEGER);
        INSERT INTO GARMIN_BODY_ENERGY_SAMPLE VALUES ({noon}, 1, 1, 80), ({noon} + 3600, 1, 1, 35);
        CREATE TABLE GARMIN_SLEEP_STATS_SAMPLE (TIMESTAMP INTEGER, DEVICE_ID INTEGER, USER_ID INTEGER, SLEEP_SCORE INTEGER);
        INSERT INTO GARMIN_SLEEP_STATS_SAMPLE VALUES ({noon}, 1, 1, 81);
        CREATE TABLE GARMIN_SLEEP_STAGE_SAMPLE (TIMESTAMP INTEGER, DEVICE_ID INTEGER, USER_ID INTEGER, STAGE INTEGER);
        -- 23:00 on the 14th: 60 min code 1, 30 min code 2, then a 5 h gap (not counted), then 20 min code 1 ending 06:00 on the 15th.
        INSERT INTO GARMIN_SLEEP_STAGE_SAMPLE VALUES ({noon} + 39600, 1, 1, 1), ({noon} + 43200, 1, 1, 2), ({noon} + 45000, 1, 1, 3),
            ({noon} + 63000, 1, 1, 1), ({noon} + 64200, 1, 1, 3);
    ")).unwrap();
    drop(c);
    let g = gadgetbridge::read(&path, 0).unwrap();
    let get = |date: &str, m: &str| {
        g.health
            .iter()
            .find(|h| h.0 == d(date) && h.1 == m)
            .map(|h| h.2)
    };
    assert_eq!(
        get("2026-12-14", "resting_hr"),
        Some(53.0),
        "255 is a no-reading marker"
    );
    assert_eq!(
        get("2026-12-14", "stress_avg"),
        Some(30.0),
        "milliseconds detected, -1 skipped"
    );
    assert_eq!(
        (
            get("2026-12-14", "body_battery_high"),
            get("2026-12-14", "body_battery_low")
        ),
        (Some(80.0), Some(35.0))
    );
    assert_eq!(get("2026-12-14", "sleep_score"), Some(81.0));
    // Stretches count on the day they end: 23:00-00:00 and 00:00-00:30 both end on the 15th.
    assert_eq!(get("2026-12-15", "sleep_stage_1_min"), Some(80.0));
    assert_eq!(get("2026-12-15", "sleep_stage_2_min"), Some(30.0));
    assert!(
        get("2026-12-15", "sleep_stage_3_min").is_none(),
        "a 5 h gap isn't sleep"
    );
    assert!(
        !g.other_tables.iter().any(|t| t.starts_with("GARMIN_")),
        "Garmin tables are read, not listed as unknown"
    );
    assert!(
        !g.sample_tables
            .contains(&"GARMIN_HEART_RATE_RESTING_SAMPLE".to_string()),
        "resting HR stays out of workouts"
    );

    let mut db = Db::open_in_memory().unwrap();
    let r = db.gb_commit(&g, "Gadgetbridge", Source::Import).unwrap();
    assert_eq!(r.health_days, g.health.len());
    let m = db.health_metrics(d("2026-12-14"), d("2026-12-15")).unwrap();
    assert!(m.contains(&(d("2026-12-14"), "resting_hr".to_string(), 53.0)));
    assert_eq!(
        db.gb_commit(&g, "Gadgetbridge", Source::Import)
            .unwrap()
            .health_days,
        0
    );
    db.undo_import(&r.batch_id, Source::Ui).unwrap();
    assert!(
        db.health_metrics(d("2026-12-14"), d("2026-12-15"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn garmin_strength_columns_import_once_and_ignore_unknown_names() {
    let path = fixture_db("sets");
    let table = serde_json::json!({
        "sets_header":{"columns":[{"value":"set"},{"value":"activity_type_exercise"},{"value":"workout_set_reps"},{"value":"menuitem_weight"}]},
        "set_1":{"columns":[{"value":1},{"value":"Barbell Squat"},{"value":"8"},{"unit":"unit_kg","value":70}]},
        "set_2":{"columns":[{"value":2},{"value":"Unknown lift"},{"value":"12"},{"unit":"unit_kg","value":200}]},
        "set_3":{"columns":[{"value":3},{"value":"Barbell Squat"},{"value":"6"},{"unit":"unit_lb","value":140}]},
        "set_4":{"columns":[{"value":4}]}
    });
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE BASE_ACTIVITY_SUMMARY SET SUMMARY_DATA=?1 WHERE ACTIVITY_KIND=2097152",
            [table.to_string()],
        )
        .unwrap();
    let g = gadgetbridge::read(&path, 0).unwrap();
    let mut db = Db::open_in_memory().unwrap();
    assert_eq!(g.activities.iter().map(|a| a.sets.len()).sum::<usize>(), 3);
    let batch = db.gb_commit(&g, "demo", Source::Import).unwrap();
    assert_eq!(db.gb_commit(&g, "demo", Source::Import).unwrap().added, 0);
    let w = db
        .workout_history(10)
        .unwrap()
        .into_iter()
        .find(|w| w.activity_type.contains("Strength"))
        .unwrap();
    assert_eq!((w.sets_done, w.volume_kg), (2, 560.));
    let detail = db.workout_detail(&w.id).unwrap();
    assert_eq!(detail.exercises.len(), 1);
    assert!(!detail.exercises[0].primary.is_empty());
    assert_eq!(detail.exercises[0].sets[1].input.weight_kg, None);
    db.undo_import(&batch.batch_id, Source::Ui).unwrap();
    assert!(db.workout_history(10).unwrap().is_empty());
}

#[test]
fn direct_watch_totals_and_cross_source_dedupe() {
    let mut db = Db::open_in_memory().unwrap();
    let mut data = read("direct", 0);
    data.activities.truncate(1);
    let date = data.activities[0].local_date;
    data.daily_steps = vec![(date, 4500)];
    data.health = vec![(date, "watch_last_hr".into(), 87.)];
    db.gb_commit(&data, "bridge", Source::Import).unwrap();
    data.activities[0].external_key = format!("fit:{}", data.activities[0].start_ms);
    data.daily_steps = vec![(date, 4701)];
    let result = db.gb_commit(&data, "direct", Source::Import).unwrap();
    assert_eq!(
        (result.added, result.duplicates, result.step_days),
        (0, 1, 1)
    );
    let day = db.health_day(date).unwrap();
    assert_eq!(day.steps, Some(4701));
    assert!(day.metrics.contains(&("watch_last_hr".into(), 87.)));
}
