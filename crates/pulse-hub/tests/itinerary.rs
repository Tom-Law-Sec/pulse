//! The morning itinerary (D49): sent once per day inside the window, never twice, never empty.

use chrono::{DateTime, NaiveTime, Utc};
use pulse_core::Db;
use pulse_hub::{Hub, Store, itinerary};

fn hub(tag: &str, demo: bool) -> Hub {
    let dir = std::env::temp_dir().join(format!("pulse-itin-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut db = Db::open_in_memory().unwrap();
    if demo {
        let now = "2026-12-16T06:00:00Z".parse().unwrap();
        db.load_demo("2026-12-16".parse().unwrap(), now, "UTC")
            .unwrap();
    }
    Hub::new(db, Store::open(&dir.join("devices.db")).unwrap()).unwrap()
}

fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn has_events(h: &Hub, day: &str) -> bool {
    let db = h.db.lock().unwrap();
    !db.events_in_range(day, day, "UTC").unwrap().is_empty()
}

#[test]
fn sends_once_a_day_and_not_when_empty() {
    let at7 = NaiveTime::from_hms_opt(7, 0, 0).unwrap();
    let empty = hub("empty", false);
    let sent = itinerary::tick(&empty, at7, utc("2026-12-16T07:30:00Z")).unwrap();
    assert!(!sent, "nothing booked, nothing sent");

    let h = hub("demo", true);
    assert!(has_events(&h, "2026-12-16"), "demo data has events today");
    assert!(
        !itinerary::tick(&h, at7, utc("2026-12-16T06:59:00Z")).unwrap(),
        "too early"
    );
    assert!(itinerary::tick(&h, at7, utc("2026-12-16T07:00:00Z")).unwrap());
    assert!(
        !itinerary::tick(&h, at7, utc("2026-12-16T07:01:00Z")).unwrap(),
        "never twice"
    );
    let since = utc("2026-12-14T00:00:00Z");
    let s = h.store.lock().unwrap();
    assert!(s.sent_since("Today, Wed 16 Dec:", &since).unwrap());
    drop(s);
    // The next day gets its own itinerary.
    let tomorrow = has_events(&h, "2026-12-17");
    assert_eq!(
        itinerary::tick(&h, at7, utc("2026-12-17T07:00:00Z")).unwrap(),
        tomorrow
    );
}
