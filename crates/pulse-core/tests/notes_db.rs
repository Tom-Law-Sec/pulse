//! Notes, search, links and export against a real SQLite database.

use chrono::NaiveDate;
use pulse_core::{Db, Error, Source};
use pulse_types::{EntityKind, HabitInput, HabitKind, NoteFilter, NoteInput, NoteSort, Schedule};
use rusqlite::Connection;
use std::io::Read;
use std::time::Instant;

fn today() -> NaiveDate {
    "2026-12-14".parse().unwrap()
}

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pulse-notes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("pulse.db")
}

fn note(title: &str, body: &str) -> NoteInput {
    NoteInput {
        title: title.into(),
        body_md: body.into(),
        folder: None,
        pinned: false,
        tags: vec![],
    }
}

fn habit(name: &str) -> HabitInput {
    HabitInput {
        name: name.into(),
        kind: HabitKind::Check,
        schedule: Schedule::Daily,
        target: 1.0,
        unit: None,
        colour: "#2ea043".into(),
        icon: "flame".into(),
        steps: vec![],
    }
}

#[test]
fn upgrades_v1_database_with_habits_to_v2() {
    let path = tmp("v1-upgrade");
    let hid = {
        let mut db = Db::open_at_version(&path, 1).unwrap();
        assert_eq!(db.schema_version().unwrap(), 1);
        let h = db.create_habit(&habit("Gym"), today(), Source::Ui).unwrap();
        db.set_log(&h.id, today(), Some(1.0), &[], today(), Source::Ui)
            .unwrap();
        h.id
    };
    let mut db = Db::open(&path).unwrap();
    assert_eq!(
        db.schema_version().unwrap(),
        pulse_core::SCHEMA_VERSION as i64
    );
    assert_eq!(db.habit(&hid).unwrap().name, "Gym");
    let ov = db.overview(today(), 7).unwrap();
    assert!(ov.habits[0].done, "M1 log survived the upgrade");
    let n = db
        .create_note(&note("Plan", "[[habit:Gym]]"), Source::Ui)
        .unwrap();
    assert!(
        db.note_detail(&n.id)
            .unwrap()
            .html
            .contains(&format!("#habit/{hid}"))
    );
}

#[test]
fn upgrades_v0_database_straight_to_v2() {
    let path = tmp("v0-upgrade");
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO settings VALUES ('m0.counter', '7');",
        )
        .unwrap();
    let db = Db::open(&path).unwrap();
    assert_eq!(
        db.schema_version().unwrap(),
        pulse_core::SCHEMA_VERSION as i64
    );
    assert_eq!(db.counter().unwrap().value, 7);
}

#[test]
fn create_update_tags_folders_and_sorting() {
    let mut db = Db::open_in_memory().unwrap();
    let mut a = note("Alpha", "first");
    a.folder = Some("Work".into());
    a.tags = vec!["#Plan".into(), "gym".into()];
    let a = db.create_note(&a, Source::Ui).unwrap();
    assert_eq!(a.tags, vec!["gym", "plan"]);
    let b = db.create_note(&note("beta", "second"), Source::Ui).unwrap();

    let mut edit = note("Alpha 2", "changed");
    edit.folder = Some("Work".into());
    edit.tags = vec!["plan".into(), "new".into()];
    let a2 = db.update_note(&a.id, &edit, Source::Ui).unwrap();
    assert_eq!(a2.tags, vec!["new", "plan"]);
    assert_eq!(a2.created_at, a.created_at);

    let facets = db.note_facets().unwrap();
    assert_eq!(facets.folders.len(), 1);
    assert_eq!(facets.folders[0].name, "Work");
    let tag_names: Vec<_> = facets.tags.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        tag_names,
        vec!["new", "plan"],
        "gym no longer used by a live note"
    );

    let by_tag = db
        .list_notes(&NoteFilter {
            tag: Some("plan".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_tag.len(), 1);
    let by_folder = db
        .list_notes(&NoteFilter {
            folder: Some("Work".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_folder[0].id, a.id);

    db.set_note_pinned(&b.id, true, Source::Ui).unwrap();
    let titles = db
        .list_notes(&NoteFilter {
            sort: NoteSort::Title,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(titles[0].id, b.id, "pinned first");
    assert_eq!(titles[1].excerpt, "changed");
}

#[test]
fn search_finds_ranks_highlights_and_follows_deletes() {
    let mut db = Db::open_in_memory().unwrap();
    let a = db
        .create_note(
            &note("Gym programme", "Squats on Monday. Café visit after."),
            Source::Ui,
        )
        .unwrap();
    db.create_note(&note("Shopping", "Buy gym socks"), Source::Ui)
        .unwrap();
    db.create_note(&note("Recipes", "Pasta"), Source::Ui)
        .unwrap();

    let hits = db.search_notes("gym", 20).unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].id, a.id, "title match ranks first");
    assert_eq!(hits[0].title, "\u{2}Gym\u{3} programme");
    assert!(hits[1].snippet.contains("\u{2}gym\u{3}"));

    assert_eq!(
        db.search_notes("squ", 20).unwrap().len(),
        1,
        "prefix on the last word"
    );
    assert_eq!(
        db.search_notes("cafe", 20).unwrap().len(),
        1,
        "diacritics folded"
    );
    assert_eq!(
        db.search_notes("monday squats", 20).unwrap().len(),
        1,
        "all words, any order"
    );

    db.delete_note(&a.id, Source::Ui).unwrap();
    assert_eq!(db.search_notes("squats", 20).unwrap().len(), 0);
    db.restore_note(&a.id, Source::Ui).unwrap();
    assert_eq!(db.search_notes("squats", 20).unwrap().len(), 1);

    db.update_note(&a.id, &note("Gym programme", "Deadlifts"), Source::Ui)
        .unwrap();
    assert_eq!(
        db.search_notes("squats", 20).unwrap().len(),
        0,
        "index follows edits"
    );
    assert_eq!(db.search_notes("deadlift", 20).unwrap().len(), 1);
}

#[test]
fn hostile_search_input_never_errors() {
    let mut db = Db::open_in_memory().unwrap();
    db.create_note(&note("Quote \"test\"", "a AND b; c-d NEAR(e)"), Source::Ui)
        .unwrap();
    for q in [
        "\"", "\"\"", "AND(", "-", "*", "a OR", "NOT", "NEAR(", "c-d", "title:x", "^a", "(", ")",
        "'", "\u{0}", "{a b}", "a:", ":", "%", "_", "😀", "a\"b",
    ] {
        db.search_notes(q, 20)
            .unwrap_or_else(|e| panic!("query {q:?} errored: {e}"));
    }
    assert_eq!(db.search_notes("c-d", 20).unwrap().len(), 1);
    assert_eq!(db.search_notes("\"test", 20).unwrap().len(), 1);
}

#[test]
fn links_from_either_side_without_duplicates() {
    let mut db = Db::open_in_memory().unwrap();
    let h = db.create_habit(&habit("Gym"), today(), Source::Ui).unwrap();
    let n = db.create_note(&note("Plan", ""), Source::Ui).unwrap();
    let m = db.create_note(&note("Log", ""), Source::Ui).unwrap();

    db.link_note(&n.id, EntityKind::Habit, &h.id, Source::Ui)
        .unwrap();
    db.link_note(&n.id, EntityKind::Habit, &h.id, Source::Ui)
        .unwrap();
    assert_eq!(
        db.notes_linked_to(EntityKind::Habit, &h.id).unwrap().len(),
        1
    );
    let links = db.links_of_note(&n.id).unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].label.as_deref(), Some("Gym"));

    db.link_note(&n.id, EntityKind::Note, &m.id, Source::Ui)
        .unwrap();
    let back = db.links_of_note(&m.id).unwrap();
    assert_eq!(back.len(), 1, "note↔note link shows on the target too");
    assert_eq!(back[0].id, n.id);

    assert!(matches!(
        db.link_note(&n.id, EntityKind::Note, &n.id, Source::Ui),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        db.link_note(&n.id, EntityKind::Workout, "w1", Source::Ui),
        Err(Error::NotFound("workout"))
    ));
    assert!(matches!(
        db.link_note(&n.id, EntityKind::Habit, "nope", Source::Ui),
        Err(Error::NotFound(_))
    ));

    // A deleted habit keeps the link but shows no label; unlink removes it.
    db.delete_habit(&h.id, Source::Ui).unwrap();
    assert_eq!(
        db.links_of_note(&n.id)
            .unwrap()
            .iter()
            .find(|l| l.kind == EntityKind::Habit)
            .unwrap()
            .label,
        None
    );
    db.unlink_note(&n.id, EntityKind::Habit, &h.id, Source::Ui)
        .unwrap();
    assert!(
        db.notes_linked_to(EntityKind::Habit, &h.id)
            .unwrap()
            .is_empty()
    );
    // Re-linking after an unlink works (partial unique index ignores tombstones).
    db.restore_habit(&h.id, Source::Ui).unwrap();
    db.link_note(&n.id, EntityKind::Habit, &h.id, Source::Ui)
        .unwrap();
    assert_eq!(
        db.notes_linked_to(EntityKind::Habit, &h.id).unwrap().len(),
        1
    );
}

#[test]
fn wiki_links_resolve_against_live_data() {
    let mut db = Db::open_in_memory().unwrap();
    let first = db.create_habit(&habit("Gym"), today(), Source::Ui).unwrap();
    db.create_habit(&habit("gym"), today(), Source::Ui).unwrap();
    let target = db
        .create_note(&note("Shopping list", "x"), Source::Ui)
        .unwrap();
    let n = db
        .create_note(
            &note(
                "Plan",
                "[[habit:GYM]] [[Shopping list]] [[habit:Swim]] [[event:Party]]",
            ),
            Source::Ui,
        )
        .unwrap();
    let html = db.note_detail(&n.id).unwrap().html;
    assert!(
        html.contains(&format!("#habit/{}", first.id)),
        "first in list order wins: {html}"
    );
    assert!(html.contains(&format!("#note/{}", target.id)));
    assert!(html.contains("#broken/habit"));
    assert!(html.contains("#broken/event"));
}

#[test]
fn every_note_write_is_logged() {
    let path = tmp("log");
    let mut db = Db::open(&path).unwrap();
    let h = db.create_habit(&habit("Gym"), today(), Source::Ui).unwrap();
    let mut i = note("A", "b");
    i.tags = vec!["x".into()];
    let n = db.create_note(&i, Source::Wren).unwrap();
    db.update_note(&n.id, &note("A", "c"), Source::Ui).unwrap();
    db.link_note(&n.id, EntityKind::Habit, &h.id, Source::Ui)
        .unwrap();
    db.delete_note(&n.id, Source::Ui).unwrap();
    let c = Connection::open(&path).unwrap();
    let count = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        count("SELECT COUNT(*) FROM change_log WHERE entity = 'notes'"),
        3
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM change_log WHERE entity = 'notes' AND source = 'wren'"),
        1
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM change_log WHERE entity = 'tags'"),
        1
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM change_log WHERE entity = 'note_tags'"),
        2,
        "added, then removed"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM change_log WHERE entity = 'links'"),
        1
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM notes WHERE deleted_at IS NOT NULL"),
        1,
        "soft delete"
    );
}

#[test]
fn export_zip_round_trips_with_safe_unique_names() {
    let mut db = Db::open_in_memory().unwrap();
    let mut a = note("../../evil", "# body\n\ntext");
    a.folder = Some("Work".into());
    a.tags = vec!["t1".into()];
    db.create_note(&a, Source::Ui).unwrap();
    db.create_note(&note("Same", "one"), Source::Ui).unwrap();
    db.create_note(&note("same", "two"), Source::Ui).unwrap();
    let gone = db.create_note(&note("Deleted", "x"), Source::Ui).unwrap();
    db.delete_note(&gone.id, Source::Ui).unwrap();

    let (bytes, count) = db.export_notes_zip(None).unwrap();
    assert_eq!(count, 3);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut names: Vec<String> = zip.file_names().map(|n| n.unwrap().to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "Pulse notes/Same.md",
            "Pulse notes/Work/evil.md",
            "Pulse notes/same (2).md"
        ]
    );
    let mut text = String::new();
    zip.by_name("Pulse notes/Work/evil.md")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert!(
        text.starts_with("---\ntitle: \"../../evil\"\ntags: [\"t1\"]\n"),
        "{text}"
    );
    assert!(text.ends_with("# body\n\ntext"));
}

/// Exit check for M2: "search must feel instant". Prints real timings; the bound is loose so
/// a slow CI box doesn't flake, the printed numbers are what the report quotes.
#[test]
fn search_speed_over_5000_notes() {
    let mut db = Db::open_in_memory().unwrap();
    let words = [
        "squat",
        "bench",
        "budget",
        "groceries",
        "pasta",
        "meeting",
        "travel",
        "garden",
        "book",
        "running",
        "invoice",
        "holiday",
        "dentist",
        "recipe",
        "project",
        "paint",
    ];
    let t0 = Instant::now();
    for i in 0..5000usize {
        let w = |k: usize| words[(i * 7 + k * 3) % words.len()];
        let body = format!(
            "# Note {i}\n\n{} {} and {} notes. {} with {} on day {i}. Lorem ipsum dolor sit amet, \
             consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore.",
            w(0),
            w(1),
            w(2),
            w(3),
            w(4)
        );
        db.create_note(&note(&format!("{} {i}", w(5)), &body), Source::Import)
            .unwrap();
    }
    let seed = t0.elapsed();
    let mut worst = 0f64;
    for q in [
        "squat",
        "bud",
        "pasta garden",
        "note 4999",
        "zzz",
        "lorem ipsum",
    ] {
        let t = Instant::now();
        let hits = db.search_notes(q, 50).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        worst = worst.max(ms);
        println!("search {q:?}: {} hits in {ms:.2} ms", hits.len());
    }
    let t = Instant::now();
    let all = db.list_notes(&NoteFilter::default()).unwrap();
    println!(
        "seeded 5000 notes in {:.0} ms; list all ({}) in {:.1} ms; worst search {worst:.2} ms",
        seed.as_secs_f64() * 1000.0,
        all.len(),
        t.elapsed().as_secs_f64() * 1000.0
    );
    assert!(worst < 250.0, "search took {worst} ms");
}

#[test]
fn notes_link_to_workouts_and_events() {
    let mut db = Db::open_in_memory().unwrap();
    let n = db
        .create_note(
            &NoteInput {
                title: "Knee".into(),
                body_md: String::new(),
                folder: None,
                tags: vec![],
                pinned: false,
            },
            Source::Ui,
        )
        .unwrap();
    let day = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
    let w = db
        .start_workout(
            pulse_core::StartFrom::Empty,
            day,
            chrono::Utc::now(),
            Source::Ui,
        )
        .unwrap();
    db.calendars_replace(&[pulse_core::caldav::RemoteCalendar {
        href: "/c/".into(),
        name: "Personal".into(),
        color: None,
        ctag: None,
        sync_token: None,
    }])
    .unwrap();
    let cal = db.calendars().unwrap()[0].id.clone();
    let ev = db
        .event_create(
            &pulse_types::EventInput {
                calendar_id: cal,
                summary: "Physio_50%".into(),
                location: String::new(),
                all_day: true,
                start_date: "2026-12-15".into(),
                start_time: String::new(),
                end_date: "2026-12-15".into(),
                end_time: String::new(),
            },
            "UTC",
        )
        .unwrap();
    // The picker finds them; LIKE wildcards in the query are literal.
    let c = db.link_candidates(EntityKind::Event, "_50%").unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].label.as_deref(), Some("Physio_50% · 2026-12-15"));
    assert!(
        db.link_candidates(EntityKind::Event, "x%")
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.link_candidates(EntityKind::Workout, "").unwrap()[0]
            .label
            .as_deref(),
        Some("Workout · 2026-12-14")
    );
    db.link_note(&n.id, EntityKind::Workout, &w, Source::Ui)
        .unwrap();
    db.link_note(&n.id, EntityKind::Event, &ev, Source::Ui)
        .unwrap();
    let links = db.links_of_note(&n.id).unwrap();
    assert_eq!(links.len(), 2);
    assert!(links.iter().all(|l| l.label.is_some()));
    assert_eq!(
        db.notes_linked_to(EntityKind::Event, &ev).unwrap()[0].id,
        n.id
    );
}
