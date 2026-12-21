//! The media monitor's listener: token required, an alert becomes a phone message.
use pulse_core::Db;
use pulse_hub::{Hub, Store, events};
use std::sync::Arc;

#[tokio::test]
async fn alert_needs_token_and_becomes_a_message() {
    let dir = std::env::temp_dir().join(format!("pulse-hub-events-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::open(&dir.join("devices.db")).unwrap();
    let hub = Arc::new(Hub::new(Db::open_in_memory().unwrap(), store).unwrap());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let app = events::router(hub, "0123456789abcdef-token\n");
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let post = |token: &str| {
        reqwest::Client::new()
            .post(format!("{url}/internal/v1/events"))
            .bearer_auth(token)
            .json(&serde_json::json!({"title": "Disk\u{202e} full", "message": "90% used"}))
            .send()
    };
    assert_eq!(post("wrong").await.unwrap().status(), 401);
    assert_eq!(post("0123456789abcdef-token").await.unwrap().status(), 200);

    let c = rusqlite::Connection::open(dir.join("devices.db")).unwrap();
    let (n, title): (i64, String) = c
        .query_row("SELECT count(*), max(title) FROM messages", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(title, "Media server: Disk\\u{202E} full");
}
