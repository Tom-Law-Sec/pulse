//! Approve / Deny / Reply from a phone notification: the digest check, the "too long" verdict,
//! and the answer rules shared with the app (expiry, emergency stop, first answer wins).

use pulse_core::Db;
use pulse_hub::{Hub, Store, ops, router, tools};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

struct Env {
    url: String,
    token: String,
    hub: Arc<Hub>,
    dir: PathBuf,
}

async fn env() -> Env {
    let dir = std::env::temp_dir().join(format!("pulse-hub-card-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let hub = Arc::new(
        Hub::new(
            Db::open_in_memory().unwrap(),
            Store::open(&dir.join("devices.db")).unwrap(),
        )
        .unwrap()
        .with_ops(dir.join("execd.sock"), dir.join("stop")),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let app = router(hub.clone());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let token = {
        let mut s = hub.store.lock().unwrap();
        let code = s.new_pair_code().unwrap();
        s.redeem(&code, "Test phone").unwrap().unwrap().1
    };
    Env {
        url,
        token,
        hub,
        dir,
    }
}

fn plan(step: &str) -> Value {
    json!({
        "host": "home-server",
        "summary": "Jellyfin is down; restart it",
        "steps": [{"action": "shell", "command": step}],
        "risk": "high",
        "undo": "nothing to undo",
    })
}

/// Files a plan and returns its id and the phone's notification for it.
async fn filed(e: &Env, step: &str) -> (String, Value) {
    let v = tools::call(&e.hub, "ops.propose", &plan(step)).unwrap();
    let id = v["plan_id"].as_str().unwrap().to_string();
    let msgs: Value = reqwest::Client::new()
        .get(format!("{}/v1/messages?after=0", e.url))
        .bearer_auth(&e.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let m = msgs
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["approval_id"] == id.as_str())
        .unwrap()
        .clone();
    (id, m)
}

async fn answer(e: &Env, id: &str, body: Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{}/v1/approvals/{id}/answer", e.url))
        .bearer_auth(&e.token)
        .json(&body)
        .send()
        .await
        .unwrap()
}

fn state(e: &Env, id: &str) -> String {
    e.hub
        .store
        .lock()
        .unwrap()
        .approval(id)
        .unwrap()
        .unwrap()
        .state
}

#[tokio::test]
async fn short_card_is_whole_in_the_message_and_approvable() {
    let e = env().await;
    let (id, m) = filed(&e, "systemctl restart jellyfin").await;
    assert_eq!(
        (m["approvable"].clone(), m["approval_kind"].as_str()),
        (json!(true), Some("plan"))
    );
    let text = m["card_text"].as_str().unwrap();
    assert!(
        text.contains("high risk")
            && text.contains("home-server")
            && text.contains("systemctl restart jellyfin")
    );
    assert_eq!(m["digest"], ops::digest_hex(text));
    assert_eq!(m["conversation_id"], "main");
    // Right digest: taken (the executor is absent, so the run fails later; the answer is what counts).
    let r = answer(&e, &id, json!({"choice": "deny", "digest": m["digest"]})).await;
    assert_eq!(r.status(), 200);
    assert_eq!(state(&e, &id), "denied");
}

#[tokio::test]
async fn wrong_digest_is_refused_and_takes_nothing() {
    let e = env().await;
    let (id, _) = filed(&e, "systemctl restart jellyfin").await;
    for choice in ["approve", "deny"] {
        let r = answer(
            &e,
            &id,
            json!({"choice": choice, "digest": ops::digest_hex("other text")}),
        )
        .await;
        assert_eq!(r.status(), 412);
    }
    assert_eq!(state(&e, &id), "pending"); // the check ran before the compare-and-set
}

#[tokio::test]
async fn long_card_is_not_approvable_but_can_be_denied() {
    let e = env().await;
    let (id, m) = filed(&e, &format!("echo {}", "x".repeat(500))).await;
    assert_ne!(m["approvable"], json!(true));
    assert!(m["card_text"].as_str().unwrap().chars().count() <= 400);
    let r = answer(&e, &id, json!({"choice": "approve", "digest": m["digest"]})).await;
    assert_eq!(r.status(), 422);
    assert_eq!(state(&e, &id), "pending");
    let r = answer(&e, &id, json!({"choice": "deny", "digest": m["digest"]})).await;
    assert_eq!(r.status(), 200);
}

#[tokio::test]
async fn many_wrapped_lines_are_not_approvable() {
    let e = env().await;
    // 8 steps of 45 characters each wrap to 16 lines.
    let steps: Vec<Value> = (0..8)
        .map(|i| json!({"action": "shell", "command": format!("echo {i} {}", "y".repeat(40))}))
        .collect();
    let mut p = plan("x");
    p["steps"] = json!(steps);
    let v = tools::call(&e.hub, "ops.propose", &p).unwrap();
    let id = v["plan_id"].as_str().unwrap();
    let row = e.hub.store.lock().unwrap().approval(id).unwrap().unwrap();
    assert!(!ops::shown(&row).1);
}

#[tokio::test]
async fn emergency_stop_refuses_approve_but_not_deny() {
    let e = env().await;
    let (id, m) = filed(&e, "systemctl restart jellyfin").await;
    std::fs::write(e.dir.join("stop"), "stopped\n").unwrap();
    let r = answer(&e, &id, json!({"choice": "approve", "digest": m["digest"]})).await;
    assert_eq!(r.status(), 423);
    assert_eq!(state(&e, &id), "pending");
    assert_eq!(
        answer(&e, &id, json!({"choice": "deny", "digest": m["digest"]}))
            .await
            .status(),
        200
    );
}

#[tokio::test]
async fn expired_card_answers_409_and_reads_expired() {
    let e = env().await;
    let (id, m) = filed(&e, "systemctl restart jellyfin").await;
    let later = chrono::Utc::now() + chrono::Duration::hours(25);
    e.hub.store.lock().unwrap().expire_approvals(later).unwrap();
    let r = answer(&e, &id, json!({"choice": "approve", "digest": m["digest"]})).await;
    assert_eq!(r.status(), 409);
    assert_eq!(r.json::<Value>().await.unwrap()["state"], "expired");
    let card: Value = reqwest::Client::new()
        .get(format!("{}/v1/approvals/{id}", e.url))
        .bearer_auth(&e.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(card["state"], "expired");
}

#[tokio::test]
async fn second_answer_conflicts() {
    let e = env().await;
    let (id, m) = filed(&e, "systemctl restart jellyfin").await;
    assert_eq!(
        answer(&e, &id, json!({"choice": "deny", "digest": m["digest"]}))
            .await
            .status(),
        200
    );
    let r = answer(&e, &id, json!({"choice": "deny", "digest": m["digest"]})).await;
    assert_eq!(r.status(), 409);
    assert_eq!(r.json::<Value>().await.unwrap()["state"], "denied");
}

#[tokio::test]
async fn card_route_needs_the_phone_token() {
    let e = env().await;
    let (id, _) = filed(&e, "x").await;
    let r = reqwest::get(format!("{}/v1/approvals/{id}", e.url))
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

/// A tool call held by the permission plugin runs where the tool lives, with its arguments only in
/// the chat: it says so, and it has to be opened.
#[tokio::test]
async fn a_plugin_card_is_not_called_sandboxed_or_approvable() {
    let e = env().await;
    let file = |prompt: &str| {
        let s = e.hub.store.lock().unwrap();
        let id = s
            .add_approval(
                "hermes_approval",
                None,
                Some("r"),
                Some(prompt),
                prompt,
                None,
            )
            .unwrap();
        s.approval(&id).unwrap().unwrap()
    };
    let row = file("media_delete (plugin approval rule)");
    let (text, approvable) = ops::shown(&row);
    assert!(!approvable);
    assert!(
        text.contains("tool request") && text.contains("media_delete"),
        "{text}"
    );
    assert!(!text.contains("sandbox"), "{text}");
    let body = json!({"choice": "approve", "digest": ops::digest_hex(&text)});
    let r = answer(&e, &row.id, body).await;
    assert_eq!(r.status(), 422);
    let why = r.text().await.unwrap();
    assert!(why.contains("Open"), "{why}");
    assert_eq!(state(&e, &row.id), "pending");
    let (text, approvable) = ops::shown(&file("ls -la"));
    assert!(
        approvable && text.contains("runs in Wren's sandbox"),
        "{text}"
    );
    // Ends like a tool request, but no tool is called that: no claim, and it has to be opened.
    for odd in [
        "rm -rf x (plugin approval rule)",
        "my tool! (plugin approval rule)",
    ] {
        let (text, approvable) = ops::shown(&file(odd));
        assert!(
            !approvable && !text.contains("sandbox") && text.contains(odd),
            "{text}"
        );
    }
}
