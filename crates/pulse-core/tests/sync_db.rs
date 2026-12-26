//! Phone <-> hub sync (W2): both sides edit, deletes, replay, idempotence, natural-key merges.
//! Two in-memory databases stand in for the phone and the hub; `sync` is the client loop.

use chrono::NaiveDate;
use pulse_core::{Db, Source};
use pulse_types::{HabitInput, HabitKind, NoteFilter, NoteInput, Schedule, SyncRow};
use std::collections::BTreeMap;

struct Peer {
    db: Db,
    id: String,
}

fn peer() -> Peer {
    let mut db = Db::open_in_memory().unwrap();
    let id = db.sync_db_id().unwrap();
    Peer { db, id }
}

#[derive(Default)]
struct Cursors {
    pushed: i64,
    pulled: i64,
}

/// Push then pull, the way the phone does it. Small pages, to exercise paging.
fn sync(phone: &mut Peer, hub: &mut Peer, c: &mut Cursors) {
    loop {
        let b = phone.db.sync_changes(c.pushed, &hub.id, 7).unwrap();
        let rep = hub.db.sync_apply(&b.rows, &phone.id, c.pulled).unwrap();
        phone.db.sync_apply(&rep.kept, &hub.id, c.pushed).unwrap();
        c.pushed = b.upto;
        if !b.more {
            break;
        }
    }
    loop {
        let b = hub.db.sync_changes(c.pulled, &phone.id, 7).unwrap();
        phone.db.sync_apply(&b.rows, &hub.id, c.pushed).unwrap();
        c.pulled = b.upto;
        if !b.more {
            break;
        }
    }
}

/// Every live synced row, keyed by (table, id).
fn dump(p: &Peer) -> BTreeMap<(String, String), serde_json::Value> {
    p.db.sync_changes(0, "nobody", u32::MAX)
        .unwrap()
        .rows
        .into_iter()
        .map(|r| ((r.entity, r.id), serde_json::Value::Object(r.row)))
        .collect()
}

fn note(title: &str, tags: &[&str]) -> NoteInput {
    NoteInput {
        title: title.into(),
        body_md: format!("{title} body"),
        folder: None,
        pinned: false,
        tags: tags.iter().map(|t| t.to_string()).collect(),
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

fn day() -> NaiveDate {
    "2026-12-14".parse().unwrap()
}

fn titles(p: &Peer) -> Vec<String> {
    let mut t: Vec<String> =
        p.db.list_notes(&NoteFilter::default())
            .unwrap()
            .into_iter()
            .map(|n| n.title)
            .collect();
    t.sort();
    t
}

#[test]
fn first_sync_converges_including_seeded_rows() {
    let (mut phone, mut hub, mut c) = (peer(), peer(), Cursors::default());
    let h = phone
        .db
        .create_habit(&habit("Read"), day(), Source::Ui)
        .unwrap();
    phone
        .db
        .set_log(&h.id, day(), Some(1.0), &[], day(), Source::Ui)
        .unwrap();
    phone
        .db
        .create_note(&note("Gym plan", &["gym"]), Source::Ui)
        .unwrap();
    hub.db
        .create_note(&note("From Wren", &[]), Source::Wren)
        .unwrap();

    sync(&mut phone, &mut hub, &mut c);

    assert_eq!(dump(&phone), dump(&hub));
    assert_eq!(titles(&phone), ["From Wren", "Gym plan"]);
    // Both seeded the exercise library and default categories with their own ids: merged, and
    // identical seed rows are not reported as conflicts.
    assert!(hub.db.sync_conflicts(10).unwrap().is_empty());
    // Pulled notes are searchable.
    assert_eq!(phone.db.search_notes("wren", 5).unwrap().len(), 1);
}

#[test]
fn second_sync_moves_nothing() {
    let (mut phone, mut hub, mut c) = (peer(), peer(), Cursors::default());
    phone.db.create_note(&note("A", &[]), Source::Ui).unwrap();
    sync(&mut phone, &mut hub, &mut c);
    let (ph, hh) = (phone.db.sync_head().unwrap(), hub.db.sync_head().unwrap());
    sync(&mut phone, &mut hub, &mut c);
    sync(&mut phone, &mut hub, &mut c);
    assert_eq!(
        phone.db.sync_head().unwrap(),
        ph,
        "phone logged new changes"
    );
    assert_eq!(hub.db.sync_head().unwrap(), hh, "hub logged new changes");
}

#[test]
fn replaying_a_batch_is_a_no_op() {
    let (mut phone, mut hub) = (peer(), peer());
    phone
        .db
        .create_note(&note("A", &["x"]), Source::Ui)
        .unwrap();
    let b = phone.db.sync_changes(0, &hub.id, u32::MAX).unwrap();
    let first = hub.db.sync_apply(&b.rows, &phone.id, 0).unwrap();
    assert!(first.applied > 0);
    let head = hub.db.sync_head().unwrap();
    let again = hub.db.sync_apply(&b.rows, &phone.id, 0).unwrap();
    assert_eq!((again.applied, again.merged, again.conflicts), (0, 0, 0));
    assert_eq!(hub.db.sync_head().unwrap(), head);
}

#[test]
fn both_sides_edit_newest_wins_and_is_logged() {
    let (mut phone, mut hub, mut c) = (peer(), peer(), Cursors::default());
    let n = phone
        .db
        .create_note(&note("Plan", &[]), Source::Ui)
        .unwrap();
    sync(&mut phone, &mut hub, &mut c);

    hub.db
        .update_note(&n.id, &note("Plan (hub)", &[]), Source::Wren)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    phone
        .db
        .update_note(&n.id, &note("Plan (phone, later)", &[]), Source::Ui)
        .unwrap();
    sync(&mut phone, &mut hub, &mut c);

    assert_eq!(phone.db.note(&n.id).unwrap().title, "Plan (phone, later)");
    assert_eq!(hub.db.note(&n.id).unwrap().title, "Plan (phone, later)");
    let log = hub.db.sync_conflicts(10).unwrap();
    assert!(
        log.iter()
            .any(|e| e.entity == "notes" && e.reason == "both_changed"),
        "{log:?}"
    );

    // The other way round: the hub's edit is newer, so the phone's push loses and the phone
    // takes the hub's row from the push reply.
    phone
        .db
        .update_note(&n.id, &note("Older phone edit", &[]), Source::Ui)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    hub.db
        .update_note(&n.id, &note("Newer hub edit", &[]), Source::Wren)
        .unwrap();
    sync(&mut phone, &mut hub, &mut c);
    assert_eq!(phone.db.note(&n.id).unwrap().title, "Newer hub edit");
    assert_eq!(hub.db.note(&n.id).unwrap().title, "Newer hub edit");
    assert_eq!(dump(&phone), dump(&hub));
}

#[test]
fn deletes_travel_both_ways() {
    let (mut phone, mut hub, mut c) = (peer(), peer(), Cursors::default());
    let a = phone.db.create_note(&note("A", &[]), Source::Ui).unwrap();
    let b = hub.db.create_note(&note("B", &[]), Source::Wren).unwrap();
    sync(&mut phone, &mut hub, &mut c);
    hub.db.delete_note(&a.id, Source::Wren).unwrap();
    phone.db.delete_note(&b.id, Source::Ui).unwrap();
    sync(&mut phone, &mut hub, &mut c);
    assert!(titles(&phone).is_empty());
    assert!(titles(&hub).is_empty());
    assert!(phone.db.search_notes("A", 5).unwrap().is_empty());
    assert_eq!(dump(&phone), dump(&hub));
}

#[test]
fn same_tag_made_on_both_sides_is_merged() {
    let (mut phone, mut hub, mut c) = (peer(), peer(), Cursors::default());
    phone
        .db
        .create_note(&note("Squats", &["gym"]), Source::Ui)
        .unwrap();
    hub.db
        .create_note(&note("Bench", &["gym"]), Source::Wren)
        .unwrap();
    sync(&mut phone, &mut hub, &mut c);
    sync(&mut phone, &mut hub, &mut c);

    assert_eq!(dump(&phone), dump(&hub));
    let tagged = |p: &Peer| {
        let mut t: Vec<String> =
            p.db.list_notes(&NoteFilter {
                tag: Some("gym".into()),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .map(|n| n.title)
            .collect();
        t.sort();
        t
    };
    assert_eq!(tagged(&phone), ["Bench", "Squats"]);
    assert_eq!(tagged(&hub), ["Bench", "Squats"]);
    let tags = dump(&hub).keys().filter(|(t, _)| t == "tags").count();
    assert_eq!(tags, 1);
}

#[test]
fn an_offline_note_follows_multiple_tag_merges() {
    let (mut phone, mut hub) = (peer(), peer());
    let since = phone.db.sync_head().unwrap();
    phone
        .db
        .create_note(&note("Offline", &["gym"]), Source::Ui)
        .unwrap();
    let mut delayed = phone.db.sync_changes(since, &hub.id, 100).unwrap().rows;
    let mut tag = delayed.iter().find(|r| r.entity == "tags").unwrap().clone();
    delayed.retain(|r| r.entity != "tags");
    // Two older copies arrive after the newest tag, while its note is still queued.
    // The hub now has two successive aliases for the original id.
    for id in ["tag-c", "tag-b", "tag-a"] {
        tag.id = id.into();
        tag.row.insert("id".into(), id.into());
        hub.db
            .sync_apply(std::slice::from_ref(&tag), "peer", 0)
            .unwrap();
    }
    let link = delayed
        .iter_mut()
        .find(|r| r.entity == "note_tags")
        .unwrap();
    link.row.insert("tag_id".into(), "tag-c".into());
    hub.db.sync_apply(&delayed, &phone.id, 0).unwrap();
    let before = hub.db.sync_head().unwrap();
    hub.db.sync_apply(&delayed, &phone.id, 0).unwrap();
    assert_eq!(hub.db.sync_head().unwrap(), before);
    let state = dump(&hub);
    let link = state
        .iter()
        .find(|((table, _), _)| table == "note_tags")
        .unwrap()
        .1;
    assert_eq!(link["tag_id"], "tag-a");
}

#[test]
fn same_habit_day_logged_on_both_sides_is_merged() {
    let (mut phone, mut hub, mut c) = (peer(), peer(), Cursors::default());
    let h = phone
        .db
        .create_habit(&habit("Water"), day(), Source::Ui)
        .unwrap();
    sync(&mut phone, &mut hub, &mut c);
    phone
        .db
        .set_log(&h.id, day(), Some(1.0), &[], day(), Source::Ui)
        .unwrap();
    hub.db
        .set_log(&h.id, day(), Some(1.0), &[], day(), Source::Wren)
        .unwrap();
    sync(&mut phone, &mut hub, &mut c);
    sync(&mut phone, &mut hub, &mut c);
    let logs = |p: &Peer| {
        dump(p)
            .iter()
            .filter(|((t, _), r)| t == "habit_logs" && r["deleted_at"].is_null())
            .count()
    };
    assert_eq!(logs(&phone), 1);
    assert_eq!(dump(&phone), dump(&hub));
}

#[test]
fn bad_rows_are_refused_whole() {
    let (mut phone, mut hub) = (peer(), peer());
    let n = phone.db.create_note(&note("A", &[]), Source::Ui).unwrap();
    let good = phone.db.sync_changes(0, &hub.id, u32::MAX).unwrap().rows;
    let head = hub.db.sync_head().unwrap();

    let mut cases: Vec<SyncRow> = Vec::new();
    let mut r = good.iter().find(|r| r.id == n.id).unwrap().clone();
    r.entity = "settings".into();
    cases.push(r);
    let mut r = good.iter().find(|r| r.id == n.id).unwrap().clone();
    r.row.insert("evil; DROP TABLE notes".into(), "x".into());
    cases.push(r);
    let mut r = good.iter().find(|r| r.id == n.id).unwrap().clone();
    r.source = "root".into();
    cases.push(r);
    let mut r = good.iter().find(|r| r.id == n.id).unwrap().clone();
    r.id = "other".into();
    cases.push(r);

    for bad in cases {
        let mut batch = good.clone();
        batch.push(bad.clone());
        assert!(
            hub.db.sync_apply(&batch, &phone.id, 0).is_err(),
            "accepted {bad:?}"
        );
        assert_eq!(hub.db.sync_head().unwrap(), head, "partial apply");
    }
}

#[test]
fn migrates_from_v5() {
    let p = std::env::temp_dir().join(format!("pulse-sync-v5-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&p);
    drop(Db::open_at_version(&p, 5).unwrap());
    let mut db = Db::open(&p).unwrap();
    db.create_note(&note("After upgrade", &[]), Source::Ui)
        .unwrap();
    assert!(!db.sync_changes(0, "hub", 100).unwrap().rows.is_empty());
    drop(db);
    let _ = std::fs::remove_file(&p);
}
