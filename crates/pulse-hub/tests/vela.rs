//! Vela's loopback listener: Open WebUI owner auth in front of the shared chat routes.

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use pulse_core::Db;
use pulse_hub::vela::{VelaAuth, check_auth_url, check_bind, router};
use pulse_hub::{Hub, Store};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const OWNER_TOKEN: &str = "owui-owner-secret-token-abc123";
const OTHER_TOKEN: &str = "owui-other-secret-token-xyz789";

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

/// Mock Open WebUI `/api/v1/auths/`; counts how often it is asked.
async fn owui() -> (String, Arc<AtomicUsize>) {
    let n = Arc::new(AtomicUsize::new(0));
    async fn auths(State(n): State<Arc<AtomicUsize>>, h: HeaderMap) -> axum::response::Response {
        use axum::response::IntoResponse;
        n.fetch_add(1, Ordering::SeqCst);
        match h.get("authorization").and_then(|v| v.to_str().ok()) {
            Some(v) if v == format!("Bearer {OWNER_TOKEN}") => {
                Json(json!({"id": "owner-1", "name": "Owner"})).into_response()
            }
            Some(v) if v == format!("Bearer {OTHER_TOKEN}") => {
                Json(json!({"id": "someone-else"})).into_response()
            }
            _ => axum::http::StatusCode::UNAUTHORIZED.into_response(),
        }
    }
    let app = Router::new()
        .route("/api/v1/auths/", get(auths))
        .with_state(n.clone());
    (format!("{}/api/v1/auths/", serve(app).await), n)
}

async fn vela(auth_url: &str) -> (String, Arc<Hub>) {
    let dir = std::env::temp_dir().join(format!("pulse-hub-vela-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let hub = Arc::new(
        Hub::new(
            Db::open_in_memory().unwrap(),
            Store::open(&dir.join("devices.db")).unwrap(),
        )
        .unwrap()
        .with_ops("/nonexistent".into(), dir.join("stop")),
    );
    let auth = VelaAuth::new(auth_url, "owner-1");
    (serve(router(hub.clone(), auth)).await, hub)
}

async fn get_stop(url: &str, token: Option<&str>) -> reqwest::Response {
    let mut r = reqwest::Client::new().get(format!("{url}/v1/ops/stop"));
    if let Some(t) = token {
        r = r.header("authorization", format!("Bearer {t}"));
    }
    r.send().await.unwrap()
}

#[tokio::test]
async fn owner_token_allowed() {
    let (auth, hits) = owui().await;
    let (url, hub) = vela(&auth).await;
    let r = get_stop(&url, Some(OWNER_TOKEN)).await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.json::<Value>().await.unwrap(),
        json!({
            "on": false,
            "access": hub.access_status(),
            "commands": ["access", "stop", "emergency-stop"]
        })
    );
    // Second call is served from the cache.
    assert_eq!(get_stop(&url, Some(OWNER_TOKEN)).await.status(), 200);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    // Writes are attributed to vela.
    let r = reqwest::Client::new()
        .post(format!("{url}/v1/ops/stop"))
        .header("authorization", format!("Bearer {OWNER_TOKEN}"))
        .json(&json!({"on": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(
        std::fs::read_to_string(&hub.stop_flag)
            .unwrap()
            .contains("stopped by vela")
    );
}

#[tokio::test]
async fn other_user_refused() {
    let (auth, _) = owui().await;
    let (url, _) = vela(&auth).await;
    assert_eq!(get_stop(&url, Some(OTHER_TOKEN)).await.status(), 401);
    assert_eq!(get_stop(&url, Some("garbage")).await.status(), 401);
    assert_eq!(get_stop(&url, None).await.status(), 401);
}

#[tokio::test]
async fn auth_server_down_refuses() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = format!("http://{}/api/v1/auths/", l.local_addr().unwrap());
    drop(l); // nothing listens: connection refused
    let (url, _) = vela(&dead).await;
    assert_eq!(get_stop(&url, Some(OWNER_TOKEN)).await.status(), 401);
}

#[tokio::test]
async fn token_not_logged() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = format!("http://{}/api/v1/auths/", l.local_addr().unwrap());
    drop(l);
    let (url, _) = vela(&dead).await;
    let r = get_stop(&url, Some(OWNER_TOKEN)).await;
    assert_eq!(r.status(), 401);
    let body = r.text().await.unwrap();
    assert!(!body.contains(OWNER_TOKEN) && !body.contains("secret-token"));
    // The auth type's Debug output must not carry tokens either (cache holds hashes only).
    let (auth, _) = owui().await;
    let a = VelaAuth::new(&auth, "owner-1");
    assert!(a.check(OWNER_TOKEN).await);
    assert!(!format!("{a:?}").contains("secret-token"));
}

#[tokio::test]
async fn only_chat_routes_exposed() {
    let (auth, _) = owui().await;
    let (url, _) = vela(&auth).await;
    for p in ["/v1/sync/pull", "/v1/pair", "/v1/messages", "/v1/settings"] {
        let r = reqwest::Client::new()
            .get(format!("{url}{p}"))
            .header("authorization", format!("Bearer {OWNER_TOKEN}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404, "{p}");
    }
}

#[test]
fn non_loopback_bind_refused() {
    assert!(check_bind("127.0.0.1:8871").is_ok());
    assert!(check_bind("[::1]:8871").is_ok());
    assert!(check_bind("0.0.0.0:8871").is_err());
    assert!(check_bind("100.64.0.10:8871").is_err());
    assert!(check_bind("localhost:8871").is_err());
}

/// Open WebUI API keys never act for the owner, and are refused before Open WebUI is asked.
#[tokio::test]
async fn api_keys_refused_unasked() {
    let (auth, hits) = owui().await;
    let (url, _) = vela(&auth).await;
    assert_eq!(
        get_stop(&url, Some("sk-0123456789abcdef")).await.status(),
        401
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[test]
fn auth_url_must_be_loopback_http() {
    for ok in [
        "http://127.0.0.1:3080/api/v1/auths/",
        "https://localhost:3080/api/v1/auths/",
        "http://[::1]:3080/api/v1/auths/",
    ] {
        assert!(check_auth_url(ok).is_ok(), "{ok}");
    }
    for bad in [
        "http://100.64.0.10:3080/api/v1/auths/",
        "https://vela.example.com/api/v1/auths/",
        "http://localhost@evil.example/api/v1/auths/",
        "http://127.0.0.1.evil.example/",
        "ftp://127.0.0.1/",
        "file:///etc/passwd",
        "127.0.0.1:3080",
        "",
    ] {
        assert!(check_auth_url(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn access_vela_owner_only_and_shared_with_pulse() {
    let (auth, _) = owui().await;
    let (url, hub) = vela(&auth).await;
    let client = reqwest::Client::new();
    let send = |token: &str| {
        client
            .post(format!("{url}/v1/chat/send"))
            .bearer_auth(token)
            .header("sec-fetch-site", "same-origin")
            .header("x-vela-wren", "1")
            .json(&json!({"text":"/access review"}))
            .send()
    };
    let status = |token: &str| {
        client
            .get(format!("{url}/v1/ops/stop"))
            .bearer_auth(token)
            .header("sec-fetch-site", "same-origin")
            .header("x-vela-wren", "1")
            .send()
    };
    assert_eq!(status(OTHER_TOKEN).await.unwrap().status(), 401);
    assert_eq!(
        status(OWNER_TOKEN)
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap()["access"]["mode"],
        "ask"
    );
    assert_eq!(send(OTHER_TOKEN).await.unwrap().status(), 401);
    assert_eq!(send(OWNER_TOKEN).await.unwrap().status(), 202);
    assert_eq!(
        status(OWNER_TOKEN)
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap()["access"]["mode"],
        "review"
    );
    assert_eq!(
        pulse_hub::tools::call(&hub, "access.status", &json!({})).unwrap()["mode"],
        "review"
    );
}

#[tokio::test]
async fn bodies_are_not_read_before_the_session() {
    let (auth, _) = owui().await;
    let (url, _hub) = vela(&auth).await;
    for path in ["/v1/chat/send", "/v1/approvals/x/answer", "/v1/ops/stop"] {
        let r = reqwest::Client::new()
            .post(format!("{url}{path}"))
            .header("content-type", "application/json")
            .body("{not json")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "{path}");
    }
}

#[test]
fn reject_sensitive_local_urls_without_echoing_them() {
    for raw in [
        "http://user:private-marker@localhost:3000/api",
        "http://localhost/api?key=private-marker",
        "https://[::1]/#private-marker",
        "http://localhost:0/private-marker",
    ] {
        let msg = check_auth_url(raw).unwrap_err();
        assert!(!msg.contains("private-marker"));
        assert!(!format!("{:?}", VelaAuth::new(raw, "owner")).contains("private-marker"));
        let err = pulse_hub::voice::Voice::new(raw, None).err().unwrap();
        assert!(!err.contains("private-marker"));
    }
}
