//! CalDAV sync against the in-memory mock server (`tools/caldav-mock`).

use caldav_mock::{CAL, MockServer};
use pulse_core::Db;
use pulse_core::caldav::{DavClient, DavConfig, DavError};
use pulse_core::caldav_sync::sync;
use pulse_types::EventInput;
use std::sync::Mutex;

const TZ: &str = "Europe/London";

fn client(url: &str, pass: &str) -> DavClient {
    DavClient::new(&DavConfig {
        url: url.into(),
        username: "u".into(),
        password: pass.into(),
        ca_pem: None,
    })
    .unwrap()
}

fn ev(uid: &str, summary: &str, day: u32, modified: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:{modified}\r\nLAST-MODIFIED:{modified}\r\nDTSTART;TZID=Europe/London:202612{day:02}T100000\r\nDTEND;TZID=Europe/London:202612{day:02}T110000\r\nSUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

fn seeded() -> MockServer {
    let m = MockServer::start("127.0.0.1:0", "u", "pw");
    {
        let mut s = m.state.lock().unwrap();
        s.put(
            &format!("{CAL}a.ics"),
            &ev("a", "Alpha", 14, "20261201T000000Z"),
        );
        s.put(
            &format!("{CAL}b.ics"),
            &ev("b", "Beta", 15, "20261201T000000Z"),
        );
        s.put(
            &format!("{CAL}r.ics"),
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:r\r\nDTSTAMP:20261201T000000Z\r\nDTSTART;TZID=Europe/London:20261207T090000\r\nDTEND;TZID=Europe/London:20261207T091500\r\nRRULE:FREQ=WEEKLY;BYDAY=MO\r\nSUMMARY:Standup\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        );
    }
    m
}

fn titles(db: &Mutex<Db>, from: &str, to: &str) -> Vec<String> {
    db.lock()
        .unwrap()
        .events_in_range(from, to, TZ)
        .unwrap()
        .into_iter()
        .map(|e| format!("{} {}", e.first_day, e.summary))
        .collect()
}

fn requests(m: &MockServer) -> Vec<String> {
    std::mem::take(&mut m.state.lock().unwrap().requests)
}

#[tokio::test]
async fn discovery_initial_and_incremental_sync() {
    let m = seeded();
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let c = client(&m.url, "pw");

    // Discovery skips the VTODO-only calendar.
    let cals = c.discover().await.unwrap();
    assert_eq!(cals.len(), 1);
    assert_eq!(cals[0].name, "Personal");
    assert_eq!(cals[0].color.as_deref(), Some("#0082c9"));

    let r = sync(&db, &c).await.unwrap();
    assert_eq!(
        (r.status.as_str(), r.pulled, r.removed),
        ("ok", 3, 0),
        "{r:?}"
    );
    assert_eq!(
        titles(&db, "2026-12-14", "2026-12-15"),
        ["2026-12-14 Standup", "2026-12-14 Alpha", "2026-12-15 Beta"]
    );
    let item = &db
        .lock()
        .unwrap()
        .events_in_range("2026-12-21", "2026-12-21", TZ)
        .unwrap()[0];
    assert!(item.recurring && item.summary == "Standup");

    // Nothing changed: discovery (to see new calendars), one sync-collection REPORT, nothing
    // fetched.
    requests(&m);
    let r = sync(&db, &c).await.unwrap();
    assert_eq!((r.pulled, r.removed), (0, 0));
    assert_eq!(
        requests(&m),
        [
            "PROPFIND /dav/",
            "PROPFIND /dav/principals/u/",
            "PROPFIND /dav/calendars/u/",
            "REPORT /dav/calendars/u/personal/"
        ]
    );

    // Another device adds, edits and deletes.
    {
        let mut s = m.state.lock().unwrap();
        s.put(
            &format!("{CAL}c.ics"),
            &ev("c", "Gamma", 16, "20261202T000000Z"),
        );
        s.put(
            &format!("{CAL}a.ics"),
            &ev("a", "Alpha moved", 17, "20261202T000000Z"),
        );
        s.delete(&format!("{CAL}b.ics"));
    }
    let r = sync(&db, &c).await.unwrap();
    assert_eq!((r.pulled, r.removed), (2, 1), "{r:?}");
    assert_eq!(
        titles(&db, "2026-12-15", "2026-12-17"),
        ["2026-12-16 Gamma", "2026-12-17 Alpha moved"]
    );
}

#[tokio::test]
async fn well_known_fallback_and_expired_token() {
    let m = seeded();
    let root = m.url.trim_end_matches("dav/").to_string(); // http://127.0.0.1:port/
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let c = client(&root, "pw");
    assert_eq!(c.discover().await.unwrap().len(), 1);
    assert_eq!(sync(&db, &c).await.unwrap().pulled, 3);

    // The server forgets old tokens: fall back to comparing ETags, still correct.
    {
        let mut s = m.state.lock().unwrap();
        s.put(
            &format!("{CAL}c.ics"),
            &ev("c", "Gamma", 16, "20261202T000000Z"),
        );
        s.delete(&format!("{CAL}a.ics"));
        s.min_token = s.token + 1;
    }
    let r = sync(&db, &c).await.unwrap();
    assert_eq!(
        (r.status.as_str(), r.pulled, r.removed),
        ("ok", 1, 1),
        "{r:?}"
    );
    assert!(
        requests(&m)
            .iter()
            .filter(|q| q.starts_with("REPORT"))
            .count()
            >= 2
    );
}

#[tokio::test]
async fn create_update_delete_from_the_phone() {
    let m = seeded();
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let c = client(&m.url, "pw");
    sync(&db, &c).await.unwrap();
    let cal = db.lock().unwrap().calendars().unwrap()[0].id.clone();
    let input = EventInput {
        calendar_id: cal,
        summary: "Physio, room 2".into(),
        location: "Clinic".into(),
        all_day: false,
        start_date: "2026-12-18".into(),
        start_time: "08:00".into(),
        end_date: "2026-12-18".into(),
        end_time: "08:45".into(),
    };
    let id = db.lock().unwrap().event_create(&input, TZ).unwrap();
    let r = sync(&db, &c).await.unwrap();
    assert_eq!(
        (r.pushed, r.pulled),
        (1, 0),
        "own change not pulled back: {r:?}"
    );
    let server_copy = {
        let s = m.state.lock().unwrap();
        let (href, (_, data)) = s
            .objects
            .iter()
            .find(|(_, (_, d))| d.contains("Physio"))
            .unwrap();
        assert!(href.starts_with(CAL) && href.ends_with("@pulse.ics"));
        data.clone()
    };
    assert!(server_copy.contains("SUMMARY:Physio\\, room 2"));
    assert!(server_copy.contains("DTSTART;TZID=Europe/London:20261218T080000"));
    assert_eq!(db.lock().unwrap().pending_count().unwrap(), 0);

    // Edit, then delete.
    let mut edited = input.clone();
    edited.start_time = "09:00".into();
    edited.end_time = "09:45".into();
    db.lock().unwrap().event_update(&id, &edited, TZ).unwrap();
    assert_eq!(sync(&db, &c).await.unwrap().pushed, 1);
    assert!(
        m.state
            .lock()
            .unwrap()
            .objects
            .values()
            .any(|(_, d)| d.contains("20261218T090000"))
    );
    db.lock().unwrap().event_delete(&id).unwrap();
    assert!(
        titles(&db, "2026-12-18", "2026-12-18").is_empty(),
        "hidden while queued"
    );
    assert_eq!(sync(&db, &c).await.unwrap().pushed, 1);
    assert!(
        !m.state
            .lock()
            .unwrap()
            .objects
            .values()
            .any(|(_, d)| d.contains("Physio"))
    );

    // Recurring events are read-only.
    let rid = db
        .lock()
        .unwrap()
        .events_in_range("2026-12-14", "2026-12-14", TZ)
        .unwrap()
        .into_iter()
        .find(|e| e.recurring)
        .unwrap()
        .id;
    assert!(db.lock().unwrap().event_delete(&rid).is_err());
}

#[tokio::test]
async fn conflict_412_is_last_write_wins_and_logged() {
    let m = seeded();
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let c = client(&m.url, "pw");
    sync(&db, &c).await.unwrap();
    let find = |name: &str| {
        db.lock()
            .unwrap()
            .events_in_range("2026-12-14", "2026-12-15", TZ)
            .unwrap()
            .into_iter()
            .find(|e| e.summary == name)
            .unwrap()
            .id
    };
    let (a, b) = (find("Alpha"), find("Beta"));
    let edit = |id: &str, title: &str, day: &str| {
        let mut d = db.lock().unwrap().event_detail(id, TZ).unwrap().input;
        d.summary = title.into();
        d.start_date = day.into();
        d.end_date = day.into();
        db.lock().unwrap().event_update(id, &d, TZ).unwrap();
    };
    edit(&a, "Alpha (phone)", "2026-12-14");
    edit(&b, "Beta (phone)", "2026-12-15");
    {
        let mut s = m.state.lock().unwrap();
        // Alpha: changed on the server later than the phone edit (2099) → server wins.
        s.put(
            &format!("{CAL}a.ics"),
            &ev("a", "Alpha (server)", 14, "20991231T000000Z"),
        );
        // Beta: changed on the server earlier than the phone edit → phone wins.
        s.put(
            &format!("{CAL}b.ics"),
            &ev("b", "Beta (server)", 15, "20000101T000000Z"),
        );
    }
    let r = sync(&db, &c).await.unwrap();
    assert_eq!(r.status, "ok", "{r:?}");
    let mut kept: Vec<(String, String)> = r
        .conflicts
        .iter()
        .map(|x| (x.summary.clone(), x.kept.clone()))
        .collect();
    kept.sort();
    assert_eq!(
        kept,
        [
            ("Alpha (phone)".to_string(), "server".to_string()),
            ("Beta (phone)".to_string(), "phone".to_string())
        ]
    );
    assert_eq!(
        titles(&db, "2026-12-14", "2026-12-15"),
        [
            "2026-12-14 Standup",
            "2026-12-14 Alpha (server)",
            "2026-12-15 Beta (phone)"
        ]
    );
    assert!(
        m.state.lock().unwrap().objects[&format!("{CAL}b.ics")]
            .1
            .contains("Beta (phone)")
    );
    let log = db.lock().unwrap().sync_runs(1).unwrap();
    assert_eq!(log[0].conflicts.len(), 2);
    assert_eq!(db.lock().unwrap().pending_count().unwrap(), 0);
    // Stable afterwards.
    let r = sync(&db, &c).await.unwrap();
    assert_eq!((r.pushed, r.pulled, r.conflicts.len()), (0, 0, 0), "{r:?}");
}

#[tokio::test]
async fn auth_failure_and_offline_keep_the_queue() {
    let m = seeded();
    let db = Mutex::new(Db::open_in_memory().unwrap());
    sync(&db, &client(&m.url, "pw")).await.unwrap();
    let cal = db.lock().unwrap().calendars().unwrap()[0].id.clone();
    let input = EventInput {
        calendar_id: cal,
        summary: "Queued".into(),
        location: String::new(),
        all_day: true,
        start_date: "2026-12-20".into(),
        start_time: String::new(),
        end_date: "2026-12-20".into(),
        end_time: String::new(),
    };
    db.lock().unwrap().event_create(&input, TZ).unwrap();

    let bad = client(&m.url, "wrong");
    assert_eq!(bad.discover().await, Err(DavError::Auth));
    let r = sync(&db, &bad).await.unwrap();
    assert_eq!(r.status, "error");
    assert_eq!(
        r.error.as_deref(),
        Some(DavError::Auth.to_string().as_str())
    );
    assert_eq!(db.lock().unwrap().pending_count().unwrap(), 1);

    // Server gone: offline, queue kept, cached data still listed.
    let url = m.url.clone();
    drop(m);
    let r = sync(&db, &client(&url, "pw")).await.unwrap();
    assert_eq!(r.status, "offline", "{r:?}");
    assert_eq!(db.lock().unwrap().pending_count().unwrap(), 1);
    assert_eq!(
        titles(&db, "2026-12-20", "2026-12-20"),
        ["2026-12-20 Queued"]
    );
    let st = db.lock().unwrap().sync_status(true).unwrap();
    assert!(st.last_ok_at.is_some() && st.last.unwrap().status == "offline" && st.pending == 1);

    // Back online (new server on another port; same calendar path): the queue is sent.
    let m2 = MockServer::start("127.0.0.1:0", "u", "pw");
    let r = sync(&db, &client(&m2.url, "pw")).await.unwrap();
    assert_eq!((r.status.as_str(), r.pushed), ("ok", 1), "{r:?}");
    assert!(
        m2.state
            .lock()
            .unwrap()
            .objects
            .values()
            .any(|(_, d)| d.contains("DTSTART;VALUE=DATE:20261220"))
    );
}

#[tokio::test]
async fn put_without_etag_reads_it_back() {
    let m = seeded();
    m.state.lock().unwrap().put_without_etag = true;
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let c = client(&m.url, "pw");
    sync(&db, &c).await.unwrap();
    let cal = db.lock().unwrap().calendars().unwrap()[0].id.clone();
    let input = EventInput {
        calendar_id: cal,
        summary: "No etag".into(),
        location: String::new(),
        all_day: true,
        start_date: "2026-12-21".into(),
        start_time: String::new(),
        end_date: "2026-12-21".into(),
        end_time: String::new(),
    };
    db.lock().unwrap().event_create(&input, TZ).unwrap();
    assert_eq!(sync(&db, &c).await.unwrap().pushed, 1);
    // The ETag was fetched with GET, so the next sync doesn't re-download our own event.
    assert_eq!(sync(&db, &c).await.unwrap().pulled, 0);
}

/// Opt-in live check against a real server. Credentials only from the environment:
/// `PULSE_CALDAV_URL`, `PULSE_CALDAV_USER`, `PULSE_CALDAV_PASS`. Read-only (discovery + pull).
#[tokio::test]
#[ignore]
async fn live_server_read_only() {
    let get = |k: &str| std::env::var(k).unwrap_or_default();
    let c = DavClient::new(&DavConfig {
        url: get("PULSE_CALDAV_URL"),
        username: get("PULSE_CALDAV_USER"),
        password: get("PULSE_CALDAV_PASS"),
        ca_pem: std::env::var("PULSE_CALDAV_CA").ok(),
    })
    .expect("set PULSE_CALDAV_URL/USER/PASS");
    let cals = c.discover().await.unwrap();
    println!("{} calendar(s)", cals.len());
    let db = Mutex::new(Db::open_in_memory().unwrap());
    db.lock().unwrap().calendars_replace(&cals).unwrap();
    // Pull only: nothing is queued, so nothing is written to the server.
    let r = sync(&db, &c).await.unwrap();
    println!("status {} pulled {}", r.status, r.pulled);
    assert_eq!(r.pushed, 0);
}

/// Discovery runs every sync (so calendars made on the server later appear), and keeps the
/// user's on/off choice for calendars it already knows.
#[tokio::test]
async fn rediscovery_keeps_calendar_settings() {
    let m = seeded();
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let c = client(&m.url, "pw");
    sync(&db, &c).await.unwrap();
    let id = db.lock().unwrap().calendars().unwrap()[0].id.clone();
    db.lock().unwrap().calendar_set(&id, false, false).unwrap();
    sync(&db, &c).await.unwrap();
    let cals = db.lock().unwrap().calendars().unwrap();
    assert_eq!(cals.len(), 1);
    assert!(!cals[0].enabled, "a hidden calendar stays hidden");
    assert!(titles(&db, "2026-12-14", "2026-12-15").is_empty());
}
