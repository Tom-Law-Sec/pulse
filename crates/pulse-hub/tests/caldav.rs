//! The hub's own CalDAV sync: Wren reads Nextcloud events and its event writes reach Nextcloud.

use caldav_mock::{CAL, MockServer};
use pulse_core::Db;
use pulse_hub::caldav::{read_config, sync_once};
use pulse_hub::tools::call;
use pulse_hub::{Hub, Store};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn hub_reads_and_writes_nextcloud_events() {
    let m = MockServer::start("127.0.0.1:0", "u", "pw");
    m.state.lock().unwrap().put(
        &format!("{CAL}a.ics"),
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTAMP:20261201T000000Z\r\nDTSTART;TZID=Europe/London:20261214T100000\r\nDTEND;TZID=Europe/London:20261214T110000\r\nSUMMARY:Dentist\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let d = std::env::temp_dir().join(format!("pulse-hub-caldav-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("caldav.conf");
    std::fs::write(
        &f,
        format!("# test\nurl={}\nusername=u\npassword=pw\n", m.url),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_config(&f).unwrap_err().contains("chmod 600"));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let cfg = read_config(&f).unwrap();
    assert!(
        !format!("{cfg:?}").contains("pw\""),
        "Debug must not show the password"
    );

    let (db, store) = (d.join("hub.db"), d.join("devices.db"));
    let hub = Hub::new(Db::open(&db).unwrap(), Store::open(&store).unwrap())
        .unwrap()
        .with_files(db, store);
    assert!(sync_once(&hub, &cfg).await.starts_with("ok"));

    let r = call(
        &hub,
        "calendar.range",
        &json!({ "from": "2026-12-14", "to": "2026-12-14" }),
    )
    .unwrap();
    assert!(r["data"].to_string().contains("Dentist"), "{r}");

    let cal = call(
        &hub,
        "pulse.query",
        &json!({ "sql": "SELECT id FROM wren_calendars" }),
    )
    .unwrap();
    let cal = cal["data"]["rows"][0]["id"].as_str().unwrap().to_string();
    let w = call(
        &hub,
        "calendar.create",
        &json!({ "calendar_id": cal, "summary": "Physio", "start_date": "2026-12-16", "start_time": "09:00", "end_date": "2026-12-16", "end_time": "10:00" }),
    )
    .unwrap();
    assert_eq!(w["status"], "done", "{w}");
    assert!(sync_once(&hub, &cfg).await.starts_with("ok"));
    let on_server = m
        .state
        .lock()
        .unwrap()
        .objects
        .values()
        .any(|(_, ics)| ics.contains("SUMMARY:Physio"));
    assert!(on_server, "Wren's event didn't reach Nextcloud");

    let bad = d.join("bad.conf");
    std::fs::write(&bad, "url=x\nfoo=bar\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&bad, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    assert!(read_config(&bad).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn ics_import_is_create_only_and_rerunnable() {
    use pulse_hub::caldav::import_ics;
    let m = MockServer::start("127.0.0.1:0", "u", "pw");
    let cfg = pulse_core::caldav::DavConfig {
        url: m.url.clone(),
        username: "u".into(),
        password: "pw".into(),
        ca_pem: None,
    };
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:g1@google.com\r\nDTSTART:20261216T090000Z\r\nDTEND:20261216T100000Z\r\nSUMMARY:One\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:weird uid/with slash\r\nDTSTART:20261217T090000Z\r\nDTEND:20261217T100000Z\r\nSUMMARY:Two\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let r = import_ics(&cfg, ics, "Personal").await.unwrap();
    assert_eq!(
        (r.created_calendar, r.created, r.existing, r.failed.len()),
        (false, 2, 0, 0)
    );
    assert!(
        m.state
            .lock()
            .unwrap()
            .objects
            .keys()
            .any(|k| k.ends_with("g1@google.com.ics"))
    );
    assert!(
        !m.state
            .lock()
            .unwrap()
            .objects
            .keys()
            .any(|k| k.contains(' ')),
        "unsafe UIDs are hashed"
    );
    let again = import_ics(&cfg, ics, "Personal").await.unwrap();
    assert_eq!((again.created, again.existing), (0, 2));
    assert!(import_ics(&cfg, ics, "../etc").await.is_err());
}
