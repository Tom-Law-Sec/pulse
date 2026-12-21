//! End to end over real TLS on 127.0.0.1: pairing, token auth, pinning, sync both ways, revoke,
//! and a hub reset. The phone side is pulse-core's real client.

use pulse_core::hub_client::{HubClient, HubError, fingerprint, hub_sync};
use pulse_core::{Db, Source};
use pulse_hub::{Hub, Paths, Store, load_or_make_cert, router, serve, tls_acceptor};
use pulse_types::{NoteFilter, NoteInput};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct Running {
    url: String,
    fp: String,
    hub: Arc<Hub>,
    paths: Paths,
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pulse-hub-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn start(paths: Paths) -> Running {
    start_with(paths, |h| h).await
}

async fn start_with(paths: Paths, f: impl FnOnce(Hub) -> Hub) -> Running {
    let (cert, key) = load_or_make_cert(&paths).unwrap();
    let fp = fingerprint(&cert);
    let hub = Arc::new(f(Hub::new(
        Db::open_in_memory().unwrap(),
        Store::open(&paths.store()).unwrap(),
    )
    .unwrap()));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/", l.local_addr().unwrap());
    tokio::spawn(serve(
        l,
        tls_acceptor(cert, key).unwrap(),
        router(hub.clone()),
    ));
    Running {
        url,
        fp,
        hub,
        paths,
    }
}

fn code(r: &Running) -> String {
    r.hub.store.lock().unwrap().new_pair_code().unwrap()
}

async fn paired(r: &Running) -> (String, HubClient) {
    let reply = HubClient::new(&r.url, &r.fp, None)
        .unwrap()
        .pair(&code(r), "Test phone")
        .await
        .unwrap();
    let c = HubClient::new(&r.url, &r.fp, Some(reply.token)).unwrap();
    (reply.device_id, c)
}

fn note(t: &str) -> NoteInput {
    NoteInput {
        title: t.into(),
        body_md: String::new(),
        folder: None,
        pinned: false,
        tags: vec![],
    }
}

fn titles(db: &Db) -> Vec<String> {
    let mut t: Vec<String> = db
        .list_notes(&NoteFilter::default())
        .unwrap()
        .into_iter()
        .map(|n| n.title)
        .collect();
    t.sort();
    t
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_then_sync_both_ways() {
    let r = start(Paths { dir: tmp("sync") }).await;
    let (_, c) = paired(&r).await;
    let phone = Mutex::new(Db::open_in_memory().unwrap());
    phone
        .lock()
        .unwrap()
        .create_note(&note("From phone"), Source::Ui)
        .unwrap();
    r.hub
        .db
        .lock()
        .unwrap()
        .create_note(&note("From Wren"), Source::Wren)
        .unwrap();

    let rep = hub_sync(&phone, &c).await.unwrap();
    assert!(rep.pushed > 0 && rep.pulled > 0, "{rep:?}");
    assert_eq!(titles(&phone.lock().unwrap()), ["From Wren", "From phone"]);
    assert_eq!(
        titles(&r.hub.db.lock().unwrap()),
        ["From Wren", "From phone"]
    );

    // Nothing new: a second round moves nothing.
    let rep = hub_sync(&phone, &c).await.unwrap();
    assert_eq!((rep.pushed, rep.pulled), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_pin_sends_nothing() {
    let r = start(Paths { dir: tmp("pin") }).await;
    let c = HubClient::new(&r.url, &"00".repeat(32), None).unwrap();
    assert_eq!(c.pair(&code(&r), "x").await.unwrap_err(), HubError::Pin);
    // The code was never received, so it still works with the right pin.
    let ok = HubClient::new(&r.url, &r.fp, None).unwrap();
    assert!(ok.pair(&code(&r), "x").await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_codes_and_revoke() {
    let r = start(Paths { dir: tmp("auth") }).await;
    let anon = HubClient::new(&r.url, &r.fp, None).unwrap();
    assert_eq!(anon.health().await.unwrap_err(), HubError::Auth);
    let forged = HubClient::new(&r.url, &r.fp, Some("x".repeat(43))).unwrap();
    assert_eq!(forged.health().await.unwrap_err(), HubError::Auth);

    // Rotating the QR invalidates an unused predecessor.
    let old = code(&r);
    let k = code(&r);
    assert!(anon.pair(&old, "old").await.is_err());
    let response = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap()
        .post(format!("{}v1/pair", r.url))
        .json(&serde_json::json!({"code":k,"device_name":"x".repeat(3000)}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 413);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(anon.pair(&k, "a").await.is_ok());
    assert!(anon.pair(&k, "b").await.is_err());

    // Too many wrong codes cancel the open ones.
    let open = code(&r);
    for _ in 0..10 {
        assert!(anon.pair("WRONGWRONG", "x").await.is_err());
    }
    assert!(anon.pair(&open, "x").await.is_err());

    let (id, c) = paired(&r).await;
    assert_eq!(c.health().await.unwrap().schema, pulse_core::SCHEMA_VERSION);
    assert!(r.hub.store.lock().unwrap().revoke(&id).unwrap());
    assert_eq!(c.health().await.unwrap_err(), HubError::Auth);
}

#[tokio::test(flavor = "multi_thread")]
async fn hub_reset_resends_everything() {
    let dir = tmp("reset");
    let r = start(Paths { dir: dir.clone() }).await;
    let (_, c) = paired(&r).await;
    let phone = Mutex::new(Db::open_in_memory().unwrap());
    phone
        .lock()
        .unwrap()
        .create_note(&note("Keep"), Source::Ui)
        .unwrap();
    hub_sync(&phone, &c).await.unwrap();

    // Same certificate and devices, new (empty) hub.db: the phone notices and pushes again.
    let r2 = start(Paths { dir }).await;
    assert_eq!(r2.fp, r.fp);
    let c2 = {
        let tok = r2.paths.store();
        assert!(tok.exists());
        let (_, c2) = paired(&r2).await;
        c2
    };
    hub_sync(&phone, &c2).await.unwrap();
    assert_eq!(titles(&r2.hub.db.lock().unwrap()), ["Keep"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn wren_messages_stream_fetch_and_answer() {
    use pulse_types::WrenAnswer;
    let r = start(Paths { dir: tmp("msgs") }).await;
    let old = r
        .hub
        .store
        .lock()
        .unwrap()
        .add_message("checkin", "Before pairing", "")
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5)); // timestamps are millisecond-resolution
    let (id, c) = paired(&r).await;
    let add = |k: &str, t: &str| {
        r.hub
            .store
            .lock()
            .unwrap()
            .add_message(k, t, "body")
            .unwrap()
    };
    assert!(
        r.hub
            .store
            .lock()
            .unwrap()
            .add_message("spam", "x", "y")
            .is_err()
    );
    let first = add("checkin", "Did you stretch?");

    // A new phone doesn't get messages from before it paired.
    assert!(c.messages(0).await.unwrap().iter().all(|m| m.id != old));
    // The stream sends the backlog, then messages queued while it is open.
    let mut s = c.stream(0).await.unwrap();
    assert_eq!(s.next().await.unwrap().title, "Did you stretch?");
    let second = add("reminder", "Dentist at 15:30");
    let m = tokio::time::timeout(std::time::Duration::from_secs(10), s.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((m.id, m.kind.as_str()), (second, "reminder"));

    // Catch-up fetch resumes after a cursor.
    let after: Vec<i64> = c
        .messages(first)
        .await
        .unwrap()
        .iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(after, vec![second]);

    let a = |action: &str, text: Option<&str>| WrenAnswer {
        action: action.into(),
        text: text.map(Into::into),
    };
    assert!(c.answer(first, &a("done", None)).await.is_ok());
    assert!(
        c.answer(first, &a("reply", Some("Yes, 10 min")))
            .await
            .is_ok()
    );
    assert_eq!(
        c.answer(first, &a("reply", Some(" "))).await,
        Err(HubError::Http(422))
    );
    assert_eq!(
        c.answer(first, &a("delete", None)).await,
        Err(HubError::Http(422))
    );
    assert_eq!(
        c.answer(9999, &a("done", None)).await,
        Err(HubError::Http(404))
    );

    // Revoking ends access to all three.
    let anon = HubClient::new(&r.url, &r.fp, None).unwrap();
    assert_eq!(anon.messages(0).await.unwrap_err(), HubError::Auth);
    assert!(r.hub.store.lock().unwrap().revoke(&id).unwrap());
    assert_eq!(c.messages(0).await.unwrap_err(), HubError::Auth);
    assert_eq!(c.stream(0).await.err(), Some(HubError::Auth));
    // An open stream ends within one poll of the revoke.
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), s.next()).await;
    assert!(matches!(ended, Ok(Err(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn phone_settings_reach_the_hub_without_secrets() {
    let r = start(Paths {
        dir: tmp("settings"),
    })
    .await;
    let anon = HubClient::new(&r.url, &r.fp, None).unwrap();
    assert!(anon.push_settings(&[]).await.is_err(), "needs a token");
    let (_, c) = paired(&r).await;
    let s = |k: &str, v: &str| (k.to_string(), v.to_string());
    c.push_settings(&[
        s("tz", "Europe/London"),
        s("finance.currency", "GBP"),
        s("caldav.password", "nope"),
        s("hub.token", "nope"),
    ])
    .await
    .unwrap();
    let st = r.hub.store.lock().unwrap();
    assert_eq!(
        st.device_setting("tz").unwrap().as_deref(),
        Some("Europe/London")
    );
    assert_eq!(
        st.device_setting("finance.currency").unwrap().as_deref(),
        Some("GBP")
    );
    assert_eq!(st.device_setting("caldav.password").unwrap(), None);
    assert_eq!(st.device_setting("hub.token").unwrap(), None);
}

/// as_of is the last push, not the last request: the message stream polls every few seconds.
#[tokio::test(flavor = "multi_thread")]
async fn as_of_moves_on_push_not_on_messages() {
    let r = start(Paths { dir: tmp("asof") }).await;
    let (_, c) = paired(&r).await;
    assert_eq!(r.hub.store.lock().unwrap().last_sync().unwrap(), None);
    let phone = std::sync::Mutex::new(Db::open_in_memory().unwrap());
    pulse_core::hub_client::hub_sync(&phone, &c).await.unwrap();
    let after_sync = r.hub.store.lock().unwrap().last_sync().unwrap().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    c.messages(0).await.unwrap();
    assert_eq!(
        r.hub.store.lock().unwrap().last_sync().unwrap().unwrap(),
        after_sync
    );
}

/// Quiet hours (D46): the window is on the phone's clock, crosses DST safely, and ends where
/// the held messages are delivered.
#[test]
fn quiet_hours_window_on_the_phone_clock() {
    use chrono::{NaiveTime, TimeZone, Utc};
    use pulse_hub::quiet_end;
    let (from, to) = (
        NaiveTime::from_hms_opt(3, 0, 0).unwrap(),
        NaiveTime::from_hms_opt(7, 0, 0).unwrap(),
    );
    let at = |y, m, d, h, min| Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap();
    let london = Some("Europe/London");
    // Winter: London = UTC.
    assert_eq!(quiet_end(from, to, london, at(2026, 12, 16, 2, 59)), None);
    assert_eq!(
        quiet_end(from, to, london, at(2026, 12, 16, 3, 0)).as_deref(),
        Some("2026-12-16T07:00:00Z")
    );
    assert_eq!(quiet_end(from, to, london, at(2026, 12, 16, 7, 0)), None);
    // Summer: 03:00 BST is 02:00 UTC.
    assert_eq!(
        quiet_end(from, to, london, at(2026, 7, 1, 2, 30)).as_deref(),
        Some("2026-07-01T06:00:00Z")
    );
    // The night the clocks go forward (29 Mar 2026, 01:00 UTC): 05:30 UTC is 06:30 BST.
    assert_eq!(
        quiet_end(from, to, london, at(2026, 3, 29, 5, 30)).as_deref(),
        Some("2026-03-29T06:00:00Z")
    );
    // Another zone; a window over midnight; no zone reported falls back to UTC.
    assert_eq!(
        quiet_end(from, to, Some("Asia/Tokyo"), at(2026, 12, 16, 19, 0)).as_deref(),
        Some("2026-12-16T22:00:00Z")
    );
    let (n22, n6) = (
        NaiveTime::from_hms_opt(22, 0, 0).unwrap(),
        NaiveTime::from_hms_opt(6, 0, 0).unwrap(),
    );
    assert_eq!(
        quiet_end(n22, n6, None, at(2026, 12, 16, 23, 0)).as_deref(),
        Some("2026-12-17T06:00:00Z")
    );
    assert_eq!(
        quiet_end(n22, n6, Some("bogus/zone"), at(2026, 12, 16, 12, 0)),
        None
    );
}

/// During quiet hours the phone is sent nothing; the messages wait (same ids) and Wren is told.
#[tokio::test]
async fn quiet_hours_hold_messages() {
    let now = chrono::Utc::now().time();
    let (from, to) = (
        now - chrono::Duration::hours(1),
        now + chrono::Duration::hours(1),
    );
    let r = start_with(Paths { dir: tmp("quiet") }, |h| h.with_quiet(from, to)).await;
    let (dev, c) = paired(&r).await;
    let res = pulse_hub::tools::call(
        &r.hub,
        "reminders.create",
        &serde_json::json!({"title": "Stretch", "body": ""}),
    )
    .unwrap();
    assert_eq!(res["status"], "held_for_quiet_hours");
    assert!(res["delivered_at"].is_string());
    assert!(c.messages(0).await.unwrap().is_empty(), "held while quiet");
    let id = res["message_id"].as_i64().unwrap();
    let after = r
        .hub
        .store
        .lock()
        .unwrap()
        .messages_after(&dev, 0, 50)
        .unwrap();
    assert!(
        after.iter().any(|m| m.id == id),
        "kept for after the window"
    );
}
