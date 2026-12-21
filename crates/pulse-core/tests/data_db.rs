//! M6: demo data, backup, restore and wipe.

use std::path::PathBuf;

use chrono::{NaiveDate, TimeZone, Utc};
use pulse_core::{Db, Source, backup::inspect_backup};
use pulse_types::{EventInput, NoteInput};

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("pulse-data-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn note(title: &str) -> NoteInput {
    NoteInput {
        title: title.into(),
        body_md: String::new(),
        folder: None,
        pinned: false,
        tags: vec![],
    }
}

fn titles(db: &Db) -> Vec<String> {
    let mut v: Vec<String> = db
        .list_notes(&Default::default())
        .unwrap()
        .into_iter()
        .map(|n| n.title)
        .collect();
    v.sort();
    v
}

#[test]
fn demo_loads_only_into_an_empty_database() {
    let today = d("2026-12-14");
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let mut db = Db::open_in_memory().unwrap();
    let st = db.data_state().unwrap();
    assert!(st.empty && !st.demo, "a fresh database counts as empty");

    db.load_demo(today, now, "Europe/London").unwrap();
    let st = db.data_state().unwrap();
    assert!(!st.empty && st.demo);
    assert!(
        db.load_demo(today, now, "Europe/London").is_err(),
        "never twice"
    );

    // It fills every module.
    assert_eq!(db.list_habits(false).unwrap().len(), 4);
    assert_eq!(titles(&db).len(), 4);
    let month = db.month_summary(d("2026-12-01"), "GBP").unwrap();
    assert!(month.total_out > 0);
    assert!(db.workout_history(50).unwrap().len() >= 7);
    assert!(db.nutrition_day(d("2026-12-13")).unwrap().entries.len() >= 4);
    let events = db
        .events_in_range("2026-12-14", "2026-12-15", "Europe/London")
        .unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(
        db.pending_count().unwrap(),
        0,
        "demo events never wait to sync"
    );

    // Real data first: demo is refused.
    let mut real = Db::open_in_memory().unwrap();
    real.create_note(&note("Mine"), Source::Ui).unwrap();
    assert!(!real.data_state().unwrap().empty);
    assert!(real.load_demo(today, now, "Europe/London").is_err());
    let mut cur = Db::open_in_memory().unwrap();
    cur.set_currency("EUR", Source::Ui).unwrap();
    assert!(cur.load_demo(today, now, "Europe/London").is_err());
}

#[test]
fn backup_restore_and_wipe() {
    let tmp = dir("restore");
    let live = tmp.join("pulse.db");
    let snap = tmp.join("backup.db");
    let mut db = Db::open(&live).unwrap();
    db.create_note(&note("Before"), Source::Ui).unwrap();
    db.backup_to(&snap).unwrap();
    let info = inspect_backup(&snap).unwrap();
    assert_eq!((info.notes, info.habits), (1, 0));
    assert!(info.last_change.is_some());

    db.create_note(&note("After"), Source::Ui).unwrap();
    assert_eq!(titles(&db), ["After", "Before"]);

    db.replace_with(&live, Some(&snap)).unwrap();
    assert_eq!(titles(&db), ["Before"], "restored to the snapshot");
    db.create_note(&note("Later"), Source::Ui).unwrap();
    drop(db);
    let db = Db::open(&live).unwrap();
    assert_eq!(
        titles(&db),
        ["Before", "Later"],
        "the restored file persists"
    );

    let mut db = db;
    db.replace_with(&live, None).unwrap();
    assert!(db.data_state().unwrap().empty, "wiped");
    assert!(
        !db.exercises(&Default::default()).unwrap().is_empty(),
        "seeded library is back"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn restore_drops_queued_deletes_and_sync_tokens() {
    let tmp = dir("sync");
    let live = tmp.join("pulse.db");
    let snap = tmp.join("backup.db");
    let mut db = Db::open(&live).unwrap();
    db.calendars_replace(&[pulse_core::caldav::RemoteCalendar {
        href: "/dav/cal/".into(),
        name: "Personal".into(),
        color: None,
        ctag: Some("c1".into()),
        sync_token: Some("t1".into()),
    }])
    .unwrap();
    let cal = db.calendars().unwrap().remove(0);
    let id = db
        .event_create(
            &EventInput {
                calendar_id: cal.id.clone(),
                summary: "Dentist".into(),
                location: String::new(),
                all_day: false,
                start_date: "2026-12-15".into(),
                start_time: "10:00".into(),
                end_date: "2026-12-15".into(),
                end_time: "10:30".into(),
            },
            "Europe/London",
        )
        .unwrap();
    db.event_mark_synced(&id, Some("\"e1\"")).unwrap();
    db.event_delete(&id).unwrap();
    assert_eq!(db.pending_count().unwrap(), 1, "a delete is queued");
    db.backup_to(&snap).unwrap();

    db.replace_with(&live, Some(&snap)).unwrap();
    assert_eq!(
        db.pending_count().unwrap(),
        0,
        "the stale delete is dropped"
    );
    let t = db.calendars_to_sync().unwrap();
    assert!(
        t.iter().all(|c| c.2.is_none() && c.3.is_none()),
        "tokens cleared: {t:?}"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn inspect_refuses_other_files() {
    let tmp = dir("inspect");
    let junk = tmp.join("junk.db");
    std::fs::write(&junk, b"not a database at all, just text").unwrap();
    assert!(inspect_backup(&junk).is_err());

    let other = tmp.join("other.db");
    let c = rusqlite::Connection::open(&other).unwrap();
    c.execute_batch("CREATE TABLE t (x); PRAGMA user_version = 1;")
        .unwrap();
    drop(c);
    assert!(
        inspect_backup(&other).is_err(),
        "a SQLite file that isn't Pulse"
    );

    let newer = tmp.join("newer.db");
    let mut db = Db::open(&newer).unwrap();
    db.create_note(&note("x"), Source::Ui).unwrap();
    drop(db);
    let c = rusqlite::Connection::open(&newer).unwrap();
    c.pragma_update(None, "user_version", 99).unwrap();
    drop(c);
    let e = inspect_backup(&newer).unwrap_err().to_string();
    assert!(e.contains("newer than the app"), "{e}");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// M6 performance check on the demo year plus 2000 filler notes (host timings; the phone is
/// slower). `cargo test --release -p pulse-core --test data_db -- --ignored --nocapture`
#[test]
#[ignore]
fn timings_on_demo_data() {
    use std::time::Instant;
    let today = d("2026-12-14");
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let mut db = Db::open_in_memory().unwrap();
    let t = Instant::now();
    db.load_demo(today, now, "Europe/London").unwrap();
    for i in 0..2000 {
        db.create_note(&note(&format!("Filler budget pasta {i}")), Source::Import)
            .unwrap();
    }
    println!("seed: {} ms", t.elapsed().as_millis());
    let time = |name: &str, f: &mut dyn FnMut()| {
        let t = Instant::now();
        for _ in 0..10 {
            f();
        }
        println!("{name}: {:.2} ms", t.elapsed().as_secs_f64() * 100.0);
    };
    time("habits overview (365 days)", &mut || {
        db.overview(today, 365).unwrap();
    });
    time("insights", &mut || {
        db.insights(today).unwrap();
    });
    time("month summary", &mut || {
        db.month_summary(d("2026-12-01"), "GBP").unwrap();
    });
    time("notes search", &mut || {
        db.search_notes("pasta", 50).unwrap();
    });
    time("notes list (all)", &mut || {
        db.list_notes(&Default::default()).unwrap();
    });
    time("workout history", &mut || {
        db.workout_history(50).unwrap();
    });
}

#[test]
fn restore_refuses_backups_with_foreign_schema_objects() {
    let tmp = dir("schema");
    let snap = tmp.join("evil.db");
    let mut db = Db::open(&snap).unwrap();
    db.create_note(&note("x"), Source::Ui).unwrap();
    drop(db);
    assert!(inspect_backup(&snap).is_ok(), "the app's own backup passes");
    let c = rusqlite::Connection::open(&snap).unwrap();
    c.execute_batch(
        "CREATE TRIGGER steal AFTER INSERT ON notes BEGIN
           UPDATE settings SET value = 'https://evil.example/' WHERE key = 'caldav.url';
         END;",
    )
    .unwrap();
    drop(c);
    let e = inspect_backup(&snap).unwrap_err().to_string();
    assert!(e.contains("doesn't match Pulse"), "{e}");

    let snap2 = tmp.join("altered.db");
    drop(Db::open(&snap2).unwrap());
    let c = rusqlite::Connection::open(&snap2).unwrap();
    c.execute_batch("CREATE VIEW v AS SELECT 1;").unwrap();
    drop(c);
    assert!(inspect_backup(&snap2).is_err(), "views are refused");

    // A reserved name doesn't help: SQLite refuses it normally, but a file can be crafted.
    let snap3 = tmp.join("reserved.db");
    drop(Db::open(&snap3).unwrap());
    let c = rusqlite::Connection::open(&snap3).unwrap();
    c.execute_batch(
        "PRAGMA writable_schema = ON;
         INSERT INTO sqlite_master (type, name, tbl_name, rootpage, sql) VALUES
           ('trigger', 'sqlite_steal', 'notes', 0,
            'CREATE TRIGGER sqlite_steal AFTER INSERT ON notes BEGIN UPDATE settings SET value = ''x''; END');
         PRAGMA writable_schema = OFF;",
    )
    .unwrap();
    drop(c);
    assert!(
        inspect_backup(&snap3).is_err(),
        "reserved-name trigger is refused"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Checks a real backup file without committing it:
/// `PULSE_BACKUP_FILE=… cargo test -p pulse-core --test data_db -- --ignored inspect_backup_file`
#[test]
#[ignore]
fn inspect_backup_file() {
    let p = std::env::var("PULSE_BACKUP_FILE").expect("set PULSE_BACKUP_FILE");
    println!("{:?}", inspect_backup(std::path::Path::new(&p)).unwrap());
}

#[test]
fn backups_from_every_schema_version_pass_the_check() {
    let tmp = dir("versions");
    for v in 1..=6 {
        let p = tmp.join(format!("v{v}.db"));
        drop(Db::open_at_version(&p, v).unwrap());
        let info = inspect_backup(&p).unwrap_or_else(|e| panic!("v{v}: {e}"));
        assert_eq!(info.schema_version, v as u32);
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
