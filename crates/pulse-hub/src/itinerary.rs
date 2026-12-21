//! The morning itinerary (D49): once a day, at a set time on the phone's clock, today's calendar
//! goes to the phone as one notification. Built from the synced calendar, no model involved.

use crate::Hub;
use chrono::{DateTime, NaiveTime, TimeZone, Utc};
use pulse_types::EventItem;
use std::sync::Arc;
use std::time::Duration;

/// Titles start with this, so the hub can tell whether today's itinerary already went out.
pub const TITLE: &str = "Today";
/// Past this local time a missed itinerary (hub down all morning) is no longer worth sending.
const LATEST: (u32, u32) = (12, 0);

/// "Today, Wed 16 Dec": the title prefix that marks one day's itinerary.
pub fn prefix(day: &str) -> String {
    match day.parse::<chrono::NaiveDate>() {
        Ok(d) => format!("{TITLE}, {}", d.format("%a %-d %b")),
        Err(_) => TITLE.to_string(),
    }
}

/// The notification for a day's events, or None when nothing is booked (no empty notification).
pub fn compose(events: &[EventItem], day: &str) -> Option<(String, String)> {
    let mut v: Vec<&EventItem> = events
        .iter()
        .filter(|e| e.first_day.as_str() <= day && e.last_day.as_str() >= day)
        .collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| (!a.all_day, &a.start_utc).cmp(&(!b.all_day, &b.start_utc)));
    let lines: Vec<String> = v
        .iter()
        .map(|e| {
            let when = if e.all_day {
                "All day".to_string()
            } else if e.first_day.as_str() < day {
                format!("until {}", e.end_hm)
            } else {
                e.start_hm.clone()
            };
            let name = if e.summary.trim().is_empty() {
                "(No title)"
            } else {
                e.summary.trim()
            };
            let place = if e.location.trim().is_empty() {
                String::new()
            } else {
                format!(" · {}", e.location.trim())
            };
            format!("{when}  {name}{place}")
        })
        .collect();
    let n = v.len();
    let title = format!(
        "{}: {n} event{}",
        prefix(day),
        if n == 1 { "" } else { "s" }
    );
    let mut body = lines.join("\n");
    body.truncate(3900);
    Some((title, body))
}

/// The local day's start (UTC) and date string, and whether `at` falls in the sending window.
fn window(
    tz: chrono_tz::Tz,
    send_at: NaiveTime,
    at: DateTime<Utc>,
) -> Option<(DateTime<Utc>, String)> {
    let local = at.with_timezone(&tz);
    let latest = NaiveTime::from_hms_opt(LATEST.0, LATEST.1, 0)?;
    if local.time() < send_at || local.time() >= latest.max(send_at) {
        return None;
    }
    let date = local.date_naive();
    let midnight = tz
        .from_local_datetime(&date.and_hms_opt(0, 0, 0)?)
        .earliest()?;
    Some((midnight.with_timezone(&Utc), date.to_string()))
}

/// Sends today's itinerary if it's time and it hasn't gone out today. Returns whether it sent.
pub fn tick(hub: &Hub, send_at: NaiveTime, at: DateTime<Utc>) -> Result<bool, String> {
    let tz: chrono_tz::Tz = {
        let s = hub.store.lock().map_err(|_| "store lock")?;
        s.device_setting("tz")
            .map_err(|e| e.to_string())?
            .and_then(|t| t.parse().ok())
            .unwrap_or(chrono_tz::UTC)
    };
    let Some((_, day)) = window(tz, send_at, at) else {
        return Ok(false);
    };
    {
        let s = hub.store.lock().map_err(|_| "store lock")?;
        if s.sent_since(&prefix(&day), &(at - chrono::Duration::hours(36)))
            .map_err(|e| e.to_string())?
        {
            return Ok(false);
        }
    }
    let events = {
        let db = hub.db.lock().map_err(|_| "db lock")?;
        db.events_in_range(&day, &day, tz.name())
            .map_err(|e| e.to_string())?
    };
    let Some((title, body)) = compose(&events, &day) else {
        return Ok(false);
    };
    let s = hub.store.lock().map_err(|_| "store lock")?;
    s.add_message("reminder", &title, &body)?;
    Ok(true)
}

/// Checks once a minute.
pub async fn run(hub: Arc<Hub>, send_at: NaiveTime) {
    loop {
        match tick(&hub, send_at, Utc::now()) {
            Ok(true) => eprintln!("pulse-hub: sent today's itinerary"),
            Ok(false) => {}
            Err(e) => eprintln!("pulse-hub: itinerary error: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(summary: &str, first: &str, last: &str, start: &str, all_day: bool) -> EventItem {
        EventItem {
            summary: summary.into(),
            first_day: first.into(),
            last_day: last.into(),
            start_hm: start.into(),
            end_hm: "23:00".into(),
            start_utc: format!("{first}T{start}:00Z"),
            all_day,
            ..Default::default()
        }
    }

    #[test]
    fn compose_orders_and_skips_empty_days() {
        let d = "2026-12-16";
        assert!(compose(&[], d).is_none());
        let mut lecture = ev("Lecture", d, d, "09:00", false);
        lecture.location = "Room 4".into();
        let v = vec![
            ev("Gym", d, d, "18:00", false),
            lecture,
            ev("Holiday", d, d, "", true),
            ev("Trip", "2026-12-15", d, "20:00", false),
            ev("Tomorrow", "2026-12-17", "2026-12-17", "10:00", false),
        ];
        let (t, b) = compose(&v, d).unwrap();
        assert_eq!(t, "Today, Wed 16 Dec: 4 events");
        assert_eq!(
            b,
            "All day  Holiday\nuntil 23:00  Trip\n09:00  Lecture · Room 4\n18:00  Gym"
        );
    }

    #[test]
    fn window_follows_the_phone_clock() {
        let tz: chrono_tz::Tz = "Europe/London".parse().unwrap();
        let at7 = NaiveTime::from_hms_opt(7, 0, 0).unwrap();
        let utc = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        assert!(window(tz, at7, utc("2026-12-16T06:59:00Z")).is_none());
        let (since, day) = window(tz, at7, utc("2026-12-16T07:00:00Z")).unwrap();
        assert_eq!(
            (since, day.as_str()),
            (utc("2026-12-16T00:00:00Z"), "2026-12-16")
        );
        assert!(
            window(tz, at7, utc("2026-12-16T12:00:00Z")).is_none(),
            "too late to bother"
        );
        // Summer time: 07:00 local is 06:00 UTC.
        assert!(window(tz, at7, utc("2026-07-01T06:00:00Z")).is_some());
    }
}
