//! Conversations: the devices.db upgrade, the routes on both listeners, and what clients from
//! before conversations (installed APKs, Vela) still get.

use axum::routing::get;
use axum::{Json, Router};
use pulse_core::Db;
use pulse_hub::conversations::LogPage;
use pulse_hub::hermes::Hermes;
use pulse_hub::vela::VelaAuth;
use pulse_hub::{Hub, Store, chat, router, vela};
use pulse_types::{ChatEntry, ChatLive, Conversation, ConversationNew, MAIN, ToolCall};
use reqwest::Method;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The schema before conversations existed, as that hub created it.
const OLD_SCHEMA: &str = include_str!("fixtures/devices_before_conversations.sql");

fn tmp() -> PathBuf {
    let d = std::env::temp_dir().join(format!("pulse-hub-conv-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

fn old_db(path: &Path) {
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch(OLD_SCHEMA).unwrap();
    c.execute_batch(
        "INSERT INTO approvals (id, kind, prompt, state, created_at, updated_at, generation)
             VALUES ('a1', 'hermes_clarify', 'Which disk?', 'pending', '2026-12-18T10:00:00.000Z', '2026-12-18T10:00:00.000Z', 3);
         INSERT INTO chat_log (role, text, approval_id, run_id, done, created_at, updated_at) VALUES
             ('owner', 'hi', NULL, NULL, 1, '2026-12-18T10:00:00.000Z', '2026-12-18T10:00:00.000Z'),
             ('wren', 'hello', NULL, 'r1', 1, '2026-12-18T10:00:01.000Z', '2026-12-18T10:00:01.000Z'),
             ('card', 'Which disk?', 'a1', 'r1', 1, '2026-12-18T10:00:02.000Z', '2026-12-18T10:00:02.000Z');
         INSERT INTO hub_kv VALUES ('wren.session_id', 'sess-1', 't'), ('wren.pending_turns', '1', 't');
         INSERT INTO messages (kind, title, body, created_at, updated_at) VALUES ('checkin', 'Gym?', '', 't', 't');",
    )
    .unwrap();
}

#[test]
fn opens_a_file_from_before_conversations_twice() {
    let path = tmp().join("devices.db");
    old_db(&path);
    for round in 0..2 {
        let s = Store::open(&path).unwrap();
        let log = s.log_after(0, 10).unwrap();
        assert_eq!(
            log.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
            ["hi", "hello", "Which disk?"],
            "round {round}"
        );
        assert!(
            log.iter()
                .all(|e| e.conversation_id == MAIN && e.tools.is_empty() && e.files.is_empty())
        );
        assert_eq!(log[2].card.as_ref().unwrap().state, "pending");
        let a = s.approval("a1").unwrap().unwrap();
        assert_eq!((a.generation, a.conversation_id), (Some(3), None));
        assert_eq!(s.session(MAIN).unwrap().as_deref(), Some("sess-1"));
        let c = s.conversations().unwrap();
        assert_eq!((c.len(), c[0].id.as_str()), (1, MAIN));
        assert_eq!(
            c[0].last_entry_at.as_deref(),
            Some("2026-12-18T10:00:02.000Z")
        );
        assert_eq!(s.message_history(5).unwrap().len(), 1);
    }
    // The old hub's queries still work on the new file, if it ever has to go back.
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute(
        "INSERT INTO chat_log (role, text, approval_id, run_id, done, created_at, updated_at)
         VALUES ('owner', 'from the old hub', NULL, NULL, 1, 't', 't')",
        [],
    )
    .unwrap();
    let s = Store::open(&path).unwrap();
    assert_eq!(s.log_after(3, 10).unwrap()[0].conversation_id, MAIN);
    // A turn the old hub was busy with counts as cut off, once; the session survives the rest.
    assert!(s.interrupt_turns(&[]).unwrap());
    assert!(!s.interrupt_turns(&[]).unwrap());
    s.set_session(MAIN, "sess-2").unwrap();
    drop(s);
    let s = Store::open(&path).unwrap();
    assert_eq!(s.session(MAIN).unwrap().as_deref(), Some("sess-2"));
}

struct Env {
    hub: Arc<Hub>,
    /// (base URL, token) of the phone API and of Vela's listener.
    phone: (String, String),
    vela: (String, String),
}

async fn env() -> Env {
    let dir = tmp();
    let store = Store::open(&dir.join("devices.db")).unwrap();
    let hub = Arc::new(Hub::new(Db::open_in_memory().unwrap(), store).unwrap());
    let key = dir.join("hermes.key");
    std::fs::write(&key, "test-key\n").unwrap();
    // Nothing listens there: these tests run no turns.
    let h = Hermes::new("http://127.0.0.1:9", &key).unwrap();
    assert!(hub.chat.set(chat::spawn(hub.clone(), h)).is_ok());
    let token = {
        let mut s = hub.store.lock().unwrap();
        let code = s.new_pair_code().unwrap();
        s.redeem(&code, "Test phone").unwrap().unwrap().1
    };
    let owui = serve(Router::new().route(
        "/auths",
        get(|h: axum::http::HeaderMap| async move {
            let owner = h.get("authorization").is_some_and(|v| v == "Bearer owner");
            Json(json!({ "id": if owner { "owner-1" } else { "other" } }))
        }),
    ))
    .await;
    let auth = VelaAuth::new(&format!("{owui}/auths"), "owner-1");
    Env {
        phone: (serve(router(hub.clone())).await, token),
        vela: (
            serve(vela::router(hub.clone(), auth)).await,
            "owner".to_string(),
        ),
        hub,
    }
}

async fn call(at: &(String, String), m: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut r = reqwest::Client::new()
        .request(m, format!("{}{path}", at.0))
        .bearer_auth(&at.1);
    if let Some(b) = body {
        r = r.json(&b);
    }
    let r = r.send().await.unwrap();
    let status = r.status().as_u16();
    (status, r.json().await.unwrap_or_default())
}

fn ids(v: &Value) -> Vec<i64> {
    (v.as_array().unwrap().iter())
        .map(|e| e["id"].as_i64().unwrap())
        .collect()
}

/// A card in `conversation`: (approval, entry).
fn card(s: &Store, conversation: &str) -> (String, i64) {
    let a = s
        .add_approval("hermes_approval", None, Some("r"), Some("q"), "ls", None)
        .unwrap();
    let id = s
        .log_add_in(conversation, "card", "list", Some(&a), Some("r"), true)
        .unwrap();
    (a, id)
}

fn thread(s: &Store) -> String {
    s.add_conversation("cron", &ConversationNew::default())
        .unwrap()
}

#[tokio::test]
async fn old_clients_get_main_and_every_pending_card_in_the_old_format() {
    let e = env().await;
    let (other, owner, foreign, pending, answered) = {
        let s = e.hub.store.lock().unwrap();
        let other = thread(&s);
        let owner = s.log_add("owner", "hi", None, None, true).unwrap();
        let foreign = s
            .log_add_in(&other, "wren", "cron says", None, None, true)
            .unwrap();
        let (_, pending) = card(&s, &other);
        let (a, answered) = card(&s, &other);
        s.answer_approval(&a, "deny", None, "phone").unwrap();
        (other, owner, foreign, pending, answered)
    };
    for at in [&e.phone, &e.vela] {
        let (st, v) = call(at, Method::GET, "/v1/chat/log", None).await;
        assert_eq!((st, ids(&v)), (200, vec![owner, pending]));
        for x in v.as_array().unwrap() {
            let mut keys: Vec<_> = x.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            assert_eq!(keys, ["card", "created_at", "done", "id", "role", "text"]);
        }
        // Catching up, a card answered meanwhile comes too, or it would stay open there.
        let path = format!("/v1/chat/log?after={owner}");
        let (_, v) = call(at, Method::GET, &path, None).await;
        assert_eq!(ids(&v), vec![pending, answered]);

        // Asking for a conversation gives exactly that one, in full.
        let path = format!("/v1/chat/log?conversation={other}");
        let (_, v) = call(at, Method::GET, &path, None).await;
        assert_eq!(ids(&v), vec![foreign, pending, answered]);
        assert_eq!(v[0]["conversation_id"], json!(other));
        let (st, _) = call(at, Method::GET, "/v1/chat/log?conversation=nope", None).await;
        assert_eq!(st, 404);
    }
}

/// SSE events (name, data) until `last` shows up in one.
async fn events(
    at: &(String, String),
    query: &str,
    go: impl FnOnce(),
    last: &str,
) -> Vec<(String, Value)> {
    let mut r = reqwest::Client::new()
        .get(format!("{}/v1/chat/stream{query}", at.0))
        .bearer_auth(&at.1)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    go();
    let mut body = String::new();
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    while !(body.contains(last) && body.ends_with("\n\n")) {
        let c = tokio::time::timeout_at(end, r.chunk()).await.unwrap();
        body.push_str(&String::from_utf8_lossy(&c.unwrap().unwrap()));
    }
    let field = |f: &str, k: &str| {
        f.lines()
            .find_map(|l| l.strip_prefix(k))
            .map(|v| v.trim().to_string())
    };
    body.split("\n\n")
        .filter_map(|f| {
            let data = serde_json::from_str(&field(f, "data:")?).unwrap();
            Some((field(f, "event:")?, data))
        })
        .collect()
}

#[tokio::test]
async fn new_events_only_reach_streams_that_ask_for_v2() {
    let e = env().await;
    let (other, pending) = {
        let s = e.hub.store.lock().unwrap();
        s.log_add("owner", "hi", None, None, true).unwrap();
        let other = thread(&s);
        let (a, _) = card(&s, &other);
        (other, a)
    };
    let emit = || {
        let live = &e.hub.chat.get().unwrap().live;
        let s = e.hub.store.lock().unwrap();
        let entry = |id: i64| ChatLive::Entry(s.log_entry(id).unwrap().unwrap());
        let delta = |id, c: &str| ChatLive::Delta {
            id,
            text: "x".into(),
            conversation_id: c.into(),
        };
        let f = s
            .log_add_in(&other, "wren", "elsewhere", None, None, false)
            .unwrap();
        live.send(entry(f)).unwrap();
        live.send(delta(f, &other)).unwrap();
        live.send(ChatLive::Tool {
            conversation_id: MAIN.into(),
            entry_id: 1,
            tool: ToolCall {
                call_id: "t".into(),
                name: "web".into(),
                preview: "".into(),
                state: "running".into(),
                started_at: "t".into(),
                ended_at: None,
                result: None,
            },
        })
        .unwrap();
        live.send(ChatLive::Conversation {
            conversation: s.conversation(&other).unwrap().unwrap(),
        })
        .unwrap();
        live.send(ChatLive::Removed {
            conversation_id: MAIN.into(),
            ids: vec![1],
        })
        .unwrap();
        live.send(delta(1, MAIN)).unwrap();
        // The card answered on another device: its change still reaches old clients.
        s.answer_approval(&pending, "deny", None, "vela").unwrap();
        let c = s.log_card(&pending).unwrap().unwrap();
        live.send(entry(c)).unwrap();
        let last = s.log_add("owner", "the end", None, None, true).unwrap();
        live.send(entry(last)).unwrap();
    };
    // The installed APK's reader: `delta`, or else an entry.
    let old = events(&e.phone, "?after=0", emit, "the end").await;
    let names: Vec<&str> = old.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["entry", "entry", "delta", "entry", "entry"]);
    for (n, d) in &old {
        match n.as_str() {
            "delta" => assert_eq!(*d, json!({ "id": 1, "text": "x" })),
            _ => {
                serde_json::from_value::<ChatEntry>(d.clone()).unwrap();
                assert!(d.get("conversation_id").is_none());
            }
        }
    }
    assert_eq!(old[1].1["card"]["state"], "pending");
    assert_eq!(old[3].1["card"]["state"], "denied");

    // Vela's listener, v2: everything, in order. The replay is main plus pending cards.
    let new = events(&e.vela, "?v=2&after=0", emit, "\"t\"").await;
    let names: Vec<&str> = new.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(&names[..5], ["entry", "entry", "entry", "delta", "tool"]);
    assert_eq!(new[2].1["conversation_id"], json!(other));
    assert_eq!(new[3].1["conversation_id"], json!(other));
}

#[tokio::test]
async fn a_fresh_load_returns_the_newest_entries() {
    let e = env().await;
    let (old_card, n) = {
        let s = e.hub.store.lock().unwrap();
        let (_, c) = card(&s, MAIN);
        for i in 0..600 {
            s.log_add("owner", &format!("m{i}"), None, None, true)
                .unwrap();
        }
        (c, 601)
    };
    for at in [&e.phone, &e.vela] {
        let (_, v) = call(at, Method::GET, "/v1/chat/log?after=0", None).await;
        let got = ids(&v);
        // The newest 500, and before them the card that still waits.
        assert_eq!((got[0], got.len()), (old_card, 501));
        assert_eq!((got[1], got[500]), (n - 499, n));
        // Paging forward still goes in order, so nothing is skipped.
        let (_, v) = call(at, Method::GET, "/v1/chat/log?after=50", None).await;
        assert_eq!((ids(&v)[1], ids(&v)[500]), (51, 550));
    }
    let s = e.hub.store.lock().unwrap();
    let page = |after, before| {
        let p = LogPage {
            conversation: MAIN,
            after,
            before,
            limit: 10,
            cards: false,
        };
        let v = s.log_page(&p).unwrap();
        (v[0].id, v.last().unwrap().id, v.len())
    };
    // A plain page has no gap, so a client can page back from its first id.
    assert_eq!(page(0, None), (n - 9, n, 10));
    assert_eq!(page(0, Some(n - 9)), (n - 19, n - 10, 10));
    assert_eq!(page(0, Some(5)), (1, 4, 4));
}

#[tokio::test]
async fn conversations_are_made_changed_and_deleted_on_both_listeners() {
    let e = env().await;
    for at in [&e.phone, &e.vela] {
        let (st, v) = call(
            at,
            Method::POST,
            "/v1/conversations",
            Some(json!({ "title": "  Jobs ", "model": "claude-opus", "kind": "cron" })),
        )
        .await;
        assert_eq!(st, 201, "{v}");
        let c: Conversation = serde_json::from_value(v).unwrap();
        // Only the hub makes cron threads.
        assert_eq!((c.title.as_str(), c.kind.as_str()), ("Jobs", "chat"));
        let path = format!("/v1/conversations/{}", c.id);
        let patch = |b: Value| call(at, Method::PATCH, &path, Some(b));
        let (_, v) = patch(json!({ "pinned": true, "effort": "high" })).await;
        let p: Conversation = serde_json::from_value(v).unwrap();
        assert!(p.pinned_at.is_some() && p.title == "Jobs");
        assert_eq!(
            (p.model.as_deref(), p.effort.as_deref()),
            (Some("claude-opus"), Some("high"))
        );
        let (_, v) = patch(json!({ "pinned": false, "model": "" })).await;
        assert_eq!((&v["pinned_at"], &v["model"]), (&json!(null), &json!(null)));
        for bad in [
            json!({ "title": "a\nb" }),
            json!({ "title": "x".repeat(201) }),
            json!({ "model": "a b; rm" }),
        ] {
            assert_eq!(patch(bad).await.0, 422);
        }

        // A waiting card keeps its conversation.
        let a = {
            let s = e.hub.store.lock().unwrap();
            card(&s, &c.id).0
        };
        assert_eq!(call(at, Method::DELETE, &path, None).await.0, 409);
        e.hub
            .store
            .lock()
            .unwrap()
            .answer_approval(&a, "deny", None, "phone")
            .unwrap();
        assert_eq!(call(at, Method::DELETE, &path, None).await.0, 200);
        assert_eq!(call(at, Method::DELETE, &path, None).await.0, 404);
        assert_eq!(patch(json!({ "title": "back" })).await.0, 404);
        let main = call(at, Method::DELETE, "/v1/conversations/main", None).await;
        assert_eq!(main.0, 422);
        let (_, v) = call(at, Method::GET, "/v1/conversations", None).await;
        assert_eq!(v.as_array().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn search_takes_the_text_as_typed() {
    let e = env().await;
    {
        let mut s = e.hub.store.lock().unwrap();
        for t in [
            "50% off",
            "500 off",
            "a_b",
            "axb",
            "say \"hi\" OR NEAR(x*)",
            "C:\\tmp",
        ] {
            s.log_add("owner", t, None, None, true).unwrap();
        }
        let gone = thread(&s);
        s.log_add_in(&gone, "owner", "50% gone", None, None, true)
            .unwrap();
        s.delete_conversation(&gone).unwrap();
    }
    for (q, want) in [
        ("50%", "50% off"),
        ("a_b", "a_b"),
        ("\"HI\" or near(x*)", "say \"hi\" OR NEAR(x*)"),
        ("c:\\", "C:\\tmp"),
    ] {
        for at in [&e.phone, &e.vela] {
            let r = reqwest::Client::new()
                .get(format!("{}/v1/chat/search", at.0))
                .query(&[("q", q)])
                .bearer_auth(&at.1)
                .send()
                .await
                .unwrap();
            let v: Value = r.json().await.unwrap();
            assert_eq!(v.as_array().unwrap().len(), 1, "{q}: {v}");
            assert_eq!(v[0]["snippet"], want);
        }
    }
    let (st, _) = call(&e.phone, Method::GET, "/v1/chat/search?q=%20", None).await;
    assert_eq!(st, 422);
}

/// Every shared route on both listeners: 401 without the owner, limits, and 501 in words where
/// the work comes later.
#[tokio::test]
async fn routes_check_auth_and_limits_before_the_stubs() {
    let e = env().await;
    let id = uuid::Uuid::now_v7().to_string();
    let file = format!("/v1/chat/files/{id}");
    let c = reqwest::Client::new();
    for at in [&e.phone, &e.vela] {
        for (m, p) in [
            (Method::GET, "/v1/conversations"),
            (Method::POST, "/v1/conversations"),
            (Method::PATCH, "/v1/conversations/main"),
            (Method::DELETE, "/v1/conversations/main"),
            (Method::GET, "/v1/chat/search?q=x"),
            (Method::GET, "/v1/chat/log"),
            (Method::GET, "/v1/chat/stream"),
            (Method::GET, "/v1/chat/models"),
            (Method::POST, "/v1/chat/stop"),
            (Method::POST, "/v1/chat/regenerate"),
            (Method::POST, "/v1/chat/files"),
            (Method::GET, file.as_str()),
            (Method::POST, "/v1/voice/stt"),
            (Method::POST, "/v1/voice/tts"),
        ] {
            let r = c.request(m.clone(), format!("{}{p}", at.0));
            let r = r.bearer_auth("wrong").send().await.unwrap();
            assert_eq!(r.status(), 401, "{m} {p}");
        }
        for (p, b, want) in [
            (
                "/v1/chat/send",
                json!({ "text": "hi", "conversation_id": "nope" }),
                404,
            ),
            (
                "/v1/chat/send",
                json!({ "text": "", "conversation_id": "main" }),
                422,
            ),
            (
                "/v1/chat/send",
                json!({ "text": "hi", "file_ids": ["../x"] }),
                422,
            ),
            (
                "/v1/chat/send",
                json!({ "text": "hi", "model": "a b" }),
                422,
            ),
            (
                "/v1/chat/send",
                json!({ "text": "hi", "tool_hints": ["a b"] }),
                422,
            ),
            (
                "/v1/chat/send",
                json!({ "text": "", "file_ids": [id] }),
                422, // never uploaded
            ),
            (
                "/v1/chat/send",
                json!({ "text": "hi", "model": "qwen" }),
                503, // only Hermes knows which models there are
            ),
            ("/v1/chat/stop", json!({ "conversation_id": "nope" }), 404),
            ("/v1/chat/stop", json!({ "conversation_id": "main" }), 200),
            ("/v1/chat/regenerate", json!({ "text": " " }), 422),
            ("/v1/chat/regenerate", json!({}), 409),
            ("/v1/voice/tts", json!({ "text": "" }), 422),
            ("/v1/voice/tts", json!({ "text": "hi" }), 503),
        ] {
            let (st, v) = call(at, Method::POST, p, Some(b.clone())).await;
            assert_eq!(st, want, "{p} {b}: {v}");
            match st {
                200 => assert_eq!(v, json!({ "stopped": false })),
                _ => assert!(v["error"].is_string(), "{p} {b}: {v}"),
            }
        }
        assert_eq!(call(at, Method::GET, "/v1/chat/models", None).await.0, 503);
        assert_eq!(call(at, Method::GET, &file, None).await.0, 501);
        assert_eq!(
            call(at, Method::GET, "/v1/chat/files/..%2Fx", None).await.0,
            404
        );

        // Uploads pass Vela's own 1 MB limit, up to the route's.
        let put = |path: &str, mime: &str, size: usize| {
            c.post(format!("{}{path}", at.0))
                .bearer_auth(&at.1)
                .header("x-file-name", "a%20b.pdf")
                .header("content-type", mime.to_string())
                .body(vec![0u8; size])
                .send()
        };
        let f = "/v1/chat/files";
        assert_eq!(
            put(f, "application/pdf", 2 << 20).await.unwrap().status(),
            501
        );
        assert_eq!(put(f, "nonsense", 10).await.unwrap().status(), 422);
        assert_eq!(put(f, "text/plain", 0).await.unwrap().status(), 422);
        let v = "/v1/voice/stt";
        assert_eq!(put(v, "audio/wav", 2 << 20).await.unwrap().status(), 503);
        assert_eq!(put(v, "text/plain", 10).await.unwrap().status(), 415);
        // Over the limit the hub may answer 413 or hang up while the body is still coming.
        for (path, mime, size) in [(f, "text/plain", 26 << 20), (v, "audio/wav", 11 << 20)] {
            if let Ok(r) = put(path, mime, size).await {
                assert_eq!(r.status(), 413, "{path}");
            }
        }
    }
    // The refused sends logged nothing.
    assert!(
        e.hub
            .store
            .lock()
            .unwrap()
            .log_after(0, 10)
            .unwrap()
            .is_empty()
    );
}
