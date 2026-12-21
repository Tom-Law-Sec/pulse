use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use futures_util::StreamExt;
use pulse_hub::hermes::{GONE, Hermes, LOST, RunEvent, SseParser, parse_frames, tidy};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;

fn key_file(key: &str) -> tempfile_path::Guard {
    tempfile_path::Guard::new(key)
}

mod tempfile_path {
    use std::path::PathBuf;
    pub struct Guard(pub PathBuf);
    impl Guard {
        pub fn new(key: &str) -> Self {
            let p = std::env::temp_dir().join(format!("hermes-key-{}", uuid::Uuid::now_v7()));
            std::fs::write(&p, format!("{key}\n")).unwrap();
            Guard(p)
        }
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

async fn record(
    State(seen): State<Seen>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    seen.lock()
        .unwrap()
        .push((uri.path().to_string(), auth, body));
    (
        StatusCode::ACCEPTED,
        Json(json!({"run_id": "run_1", "status": "queued"})),
    )
}

async fn mock() -> (String, Seen) {
    let seen: Seen = Default::default();
    let app = Router::new()
        .route("/v1/runs", post(record))
        .route("/v1/runs/{id}/approval", post(record))
        .route("/v1/runs/{id}/clarify", post(record))
        .with_state(seen.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, seen)
}

#[test]
fn parses_fixture_into_deltas_and_finish() {
    let ev = parse_frames(include_str!("fixtures/hermes_run_events.txt"));
    let text: String = ev
        .iter()
        .filter_map(|e| {
            if let RunEvent::Delta(d) = e {
                Some(d.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(text, "The media server is down.");
    assert_eq!(
        ev.iter()
            .filter(|e| matches!(e, RunEvent::Delta(_)))
            .count(),
        3
    );
    assert!(matches!(
        ev.last(),
        Some(RunEvent::Finished {
            ok: true,
            error: None,
            output: None
        })
    ));
    assert!(ev.iter().any(|e| matches!(e, RunEvent::Other)));
}

#[test]
fn approval_event_maps_fields() {
    let ev = parse_frames(include_str!("fixtures/hermes_run_events.txt"));
    assert!(ev.contains(&RunEvent::Approval {
        request_id: "req_1".into(),
        command: "systemctl restart jellyfin".into(),
        description: "restart jellyfin".into(),
        generation: None,
    }));
    assert!(ev.contains(&RunEvent::Clarify {
        request_id: "pr_9".into(),
        question: "Which disk?".into(),
        generation: 3,
    }));
    // authority shape: prompt_id + generation
    let f = "data: {\"event\":\"approval.request\",\"prompt_id\":\"p1\",\"execution_generation\":7,\"command\":\"c\",\"description\":\"d\"}\n\n";
    let ev = parse_frames(f);
    assert_eq!(
        ev,
        vec![RunEvent::Approval {
            request_id: "p1".into(),
            command: "c".into(),
            description: "d".into(),
            generation: Some(7)
        }]
    );
    let failed = parse_frames("data: {\"event\":\"run.failed\",\"error\":\"boom\"}\n\n");
    assert_eq!(
        failed,
        vec![RunEvent::Finished {
            ok: false,
            error: Some("boom".into()),
            output: None
        }]
    );
}

#[tokio::test]
async fn start_sends_bearer_and_the_turn_as_idempotency_key() {
    type Got = Arc<Mutex<Vec<(String, String, Value)>>>;
    let got: Got = Default::default();
    let g = got.clone();
    let app = Router::new().route(
        "/v1/runs",
        post(move |h: HeaderMap, Json(b): Json<Value>| async move {
            let head = |k: &str| h[k].to_str().unwrap().to_string();
            g.lock()
                .unwrap()
                .push((head("authorization"), head("idempotency-key"), b));
            Json(json!({"run_id": "run_1", "status": "started", "replayed": false}))
        }),
    );
    let base = serve(app).await;
    let k = key_file("sekrit-1");
    let h = Hermes::new(&base, &k.0).unwrap();
    let body = json!({"input": "hello", "session_id": "sess-1"});
    assert_eq!(h.start("turn-1", &body).await.unwrap(), "run_1");
    assert_eq!(
        got.lock().unwrap()[0],
        ("Bearer sekrit-1".into(), "turn-1".into(), body)
    );
}

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

/// Everything a run brings, without the ids.
async fn follow(h: &Hermes, after: Option<u64>, text: &str) -> Vec<RunEvent> {
    let all = h.events("r", after, text).map(|(_, e)| e).collect();
    tokio::time::timeout(std::time::Duration::from_secs(20), all)
        .await
        .expect("stream hung")
}

#[tokio::test]
async fn deny_never_sends_session_or_always() {
    let (base, seen) = mock().await;
    let k = key_file("k");
    let h = Hermes::new(&base, &k.0).unwrap();
    h.approve("run_1", "req_1", 7, false).await.unwrap();
    h.approve("run_1", "req_1", 7, true).await.unwrap();
    h.clarify("run_1", "pr_9", 3, "sda").await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[0].2,
        json!({"choice": "deny", "request_id": "req_1", "execution_generation": 7})
    );
    assert_eq!(
        seen[1].2,
        json!({"choice": "once", "request_id": "req_1", "execution_generation": 7})
    );
    assert_eq!(seen[2].0, "/v1/runs/run_1/clarify");
    assert_eq!(
        seen[2].2,
        json!({"request_id": "pr_9", "execution_generation": 3, "answer": "sda"})
    );
    let all = format!("{:?}", *seen);
    assert!(!all.contains("session\"") && !all.contains("always"));
}

#[tokio::test]
async fn events_stream_ends_on_finish_and_lost_connection_is_reported() {
    let app = Router::new().route(
        "/v1/runs/{id}/events",
        axum::routing::get(|| async {
            (
                [("content-type", "text/event-stream")],
                ": open\n\ndata: {\"event\":\"message.delta\",\"delta\":\"hi\"}\n\n",
            )
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let k = key_file("k");
    let h = Hermes::new(&base, &k.0).unwrap();
    let ev: Vec<_> = follow(&h, None, "").await;
    // body ends without a terminal event: delta, then a clean failure
    assert_eq!(ev[0], RunEvent::Delta("hi".into()));
    assert!(matches!(
        ev.last(),
        Some(RunEvent::Finished { ok: false, .. })
    ));
}

#[tokio::test]
async fn key_never_in_errors() {
    let key = "DISTINCTIVE-KEY-0xBEEF";
    let k = key_file(key);
    // refused connection
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let h = Hermes::new(&dead, &k.0).unwrap();
    let e1 = h.start("t", &json!({})).await.unwrap_err();
    // 401
    let app = Router::new().route("/v1/runs", post(|| async { StatusCode::UNAUTHORIZED }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let h2 = Hermes::new(&base, &k.0).unwrap();
    let e2 = h2.start("t", &json!({})).await.unwrap_err();
    for e in [e1, e2] {
        assert!(!e.contains(key), "{e}");
        assert!(!format!("{e:?}").contains(key));
    }
    assert!(!format!("{h2:?}").contains(key));
    let bad = Hermes::new(&base, std::path::Path::new("/nonexistent/hermes.key")).unwrap_err();
    assert!(!bad.contains(key));
}

#[tokio::test]
async fn stalled_stream_times_out() {
    let app = Router::new().route(
        "/v1/runs/{id}/events",
        axum::routing::get(|| async {
            let s = futures_util::stream::unfold(0, |n| async move {
                if n == 0 {
                    let first = "data: {\"event\":\"message.delta\",\"delta\":\"hi\"}\n\n";
                    Some((Ok::<_, std::io::Error>(first.to_string()), 1))
                } else {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    None
                }
            });
            (
                [("content-type", "text/event-stream")],
                axum::body::Body::from_stream(s),
            )
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let k = key_file("k");
    let h = Hermes::new(&base, &k.0)
        .unwrap()
        .with_idle(std::time::Duration::from_millis(200));
    let ev = follow(&h, None, "").await;
    assert_eq!(ev[0], RunEvent::Delta("hi".into()));
    assert!(matches!(
        ev.last(),
        Some(RunEvent::Finished { ok: false, .. })
    ));
}

#[test]
fn parser_handles_split_chunks() {
    let fx = include_str!("fixtures/hermes_run_events.txt");
    let mut p = SseParser::default();
    let mut got = Vec::new();
    for b in fx.as_bytes() {
        got.extend(p.push(&[*b]).into_iter().map(|(_, e)| e));
    }
    assert_eq!(got, parse_frames(fx));
}

#[test]
fn parser_handles_crlf() {
    let fx = include_str!("fixtures/hermes_run_events.txt").replace("\r\n", "\n");
    let crlf = fx.replace('\n', "\r\n");
    assert!(!parse_frames(&crlf).is_empty());
    assert_eq!(parse_frames(&crlf), parse_frames(&fx));
}

#[test]
fn parser_joins_multiline_data() {
    let f = "data: {\"event\":\"message.delta\",\ndata: \"delta\":\"x\"}\n\n";
    assert_eq!(parse_frames(f), vec![RunEvent::Delta("x".into())]);
}

/// A frame that is not JSON is dropped (and logged by event name only), later frames still parse.
#[test]
fn unparsable_frame_dropped() {
    let got = parse_frames(
        "event: message.delta\ndata: {not json, secret text\n\ndata: {\"event\":\"run.completed\"}\n\n",
    );
    assert_eq!(
        got,
        vec![RunEvent::Finished {
            ok: true,
            error: None,
            output: None
        }]
    );
}

/// The Hermes key file is refused when others can read it (the check `serve` runs first).
#[cfg(unix)]
#[test]
fn readable_key_file_refused() {
    use std::os::unix::fs::PermissionsExt;
    let k = std::env::temp_dir().join(format!("pulse-hermes-key-{}", uuid::Uuid::now_v7()));
    std::fs::write(&k, "k\n").unwrap();
    std::fs::set_permissions(&k, std::fs::Permissions::from_mode(0o640)).unwrap();
    let e = pulse_hub::caldav::private_file(&k).unwrap_err();
    assert!(e.contains("chmod 600"), "{e}");
    std::fs::set_permissions(&k, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(pulse_hub::caldav::private_file(&k).is_ok());
    let _ = std::fs::remove_file(&k);
}

fn tool(
    id: &str,
    name: &str,
    preview: &str,
    state: &'static str,
    result: Option<&str>,
) -> RunEvent {
    RunEvent::Tool {
        call_id: id.into(),
        name: name.into(),
        preview: preview.into(),
        state,
        result: result.map(str::to_string),
    }
}

/// The shapes Hermes 1.0.2 sends, and the ones only known from its docs.
#[test]
fn tool_events_map_and_hide_secrets() {
    let ev = parse_frames(include_str!("fixtures/hermes_live_events.txt"));
    let id = "X1XTt4DZgtMdlCz3GuTg4HZ1zpuhU5WL";
    let shown = "printf \"API_KEY=•••\\nline2\" + 1 command";
    assert_eq!(ev[2], tool(id, "terminal", shown, "running", None));
    assert_eq!(ev[3], tool(id, "terminal", "", "failed", None));

    let one = |v: Value| parse_frames(&format!("data: {v}\n\n")).remove(0);
    assert_eq!(
        one(
            json!({"event": "tool.failed", "tool": "web", "tool_call_id": "a/../b", "error": "no\u{202e} net"})
        ),
        tool("a..b", "web", "", "failed", Some("no\\u{202E} net"))
    );
    assert_eq!(
        one(json!({"event": "subagent.started", "subagent_id": "s1", "goal": "look it up"})),
        tool("s1", "subagent", "look it up", "running", None)
    );
    assert_eq!(
        one(json!({"event": "subagent.completed", "subagent_id": "s1", "status": "failed"})),
        tool("s1", "subagent", "", "failed", None)
    );
    assert_eq!(
        one(json!({"event": "run.queued"})),
        RunEvent::Status("queued")
    );
    // Thoughts are dropped where they come in.
    for e in ["reasoning.available", "subagent.thinking"] {
        let e = one(json!({"event": e, "text": "my plan", "preview": "my plan"}));
        assert!(!format!("{e:?}").contains("plan"), "{e:?}");
    }
    let RunEvent::Tool { preview, .. } =
        one(json!({"event": "tool.started", "tool": "t", "preview": "é".repeat(5000)}))
    else {
        panic!()
    };
    assert_eq!(preview.chars().count(), 201);
}

#[test]
fn tidy_masks_secrets_and_keeps_the_rest() {
    for (raw, want) in [
        (
            "curl -H 'Authorization: Bearer abc.def' x",
            "curl -H 'Authorization: Bearer •••' x",
        ),
        (
            "{\"password\": \"a b\", \"n\": 1}",
            "{\"password\": \"•••\", \"n\": 1}",
        ),
        (
            "login --token abc --user tom",
            "login --token ••• --user tom",
        ),
        (
            "git clone https://tom:pw@host/x.git",
            "git clone https://•••@host/x.git",
        ),
        (
            "https://h/x?token=abc&page=2",
            "https://h/x?token=•••&page=2",
        ),
        ("echo sk-proj-12345678 ghp_abcdefgh1234", "echo ••• •••"),
        ("echo sk-proj\u{200b}-12345678", "echo •••"),
        ("x -----BEGIN KEY----- abc", "x •••"),
        // Not secrets.
        ("ls -la /srv/fast\n  | head", "ls -la /srv/fast | head"),
        ("monkey: banana", "monkey: banana"),
        (
            "restart 0198c5a2-7e1b-7c3d-9f00-1234567890ab",
            "restart 0198c5a2-7e1b-7c3d-9f00-1234567890ab",
        ),
    ] {
        assert_eq!(tidy(raw, 200), want, "{raw}");
    }
}

/// A run that breaks off: which stream requests came (their `Last-Event-ID`), and how often a
/// run was started.
#[derive(Default)]
struct Broken {
    asked: Mutex<Vec<Option<String>>>,
    starts: Mutex<u32>,
}

async fn broken(bodies: &'static [&'static str], status: Value) -> (Hermes, Arc<Broken>) {
    let b = Arc::new(Broken::default());
    let (b1, b2) = (b.clone(), b.clone());
    let base = serve(
        Router::new()
            .route(
                "/v1/runs/{id}/events",
                axum::routing::get(move |h: HeaderMap| async move {
                    let mut asked = b1.asked.lock().unwrap();
                    asked.push(h.get("last-event-id").map(|v| v.to_str().unwrap().into()));
                    let body = bodies.get(asked.len() - 1).unwrap_or(&": open\n\n");
                    ([("content-type", "text/event-stream")], *body)
                }),
            )
            .route(
                "/v1/runs/{id}",
                axum::routing::get(move || async move { Json(status) }),
            )
            .route(
                "/v1/runs",
                post(move || async move { *b2.starts.lock().unwrap() += 1 }),
            ),
    )
    .await;
    let k = key_file("k");
    let h = Hermes::new(&base, &k.0)
        .unwrap()
        .with_idle(std::time::Duration::from_millis(50));
    (h, b)
}

fn text(ev: &[RunEvent]) -> String {
    let d = |e: &RunEvent| match e {
        RunEvent::Delta(d) => Some(d.clone()),
        _ => None,
    };
    ev.iter().filter_map(d).collect()
}

#[tokio::test]
async fn a_dropped_stream_goes_on_after_the_last_event() {
    let (h, b) = broken(
        &[
            "id: 0\ndata: {\"event\":\"message.delta\",\"delta\":\"one \"}\n\n",
            // Sent again although it was asked not to.
            "id: 0\ndata: {\"event\":\"message.delta\",\"delta\":\"one \"}\n\nid: 1\ndata: {\"event\":\"message.delta\",\"delta\":\"two\"}\n\nid: 2\ndata: {\"event\":\"run.completed\",\"output\":\"one two\"}\n\n",
        ],
        json!({"status": "running"}),
    )
    .await;
    let ev = follow(&h, None, "").await;
    assert_eq!(text(&ev), "one two");
    assert!(matches!(
        ev.last(),
        Some(RunEvent::Finished { ok: true, .. })
    ));
    assert_eq!(*b.asked.lock().unwrap(), [None, Some("0".into())]);
    assert_eq!(*b.starts.lock().unwrap(), 0);
}

#[tokio::test]
async fn without_a_stream_the_status_gives_the_rest() {
    let first = "id: 3\ndata: {\"event\":\"message.delta\",\"delta\":\"\\n\\nThe disk is \"}\n\n";
    let (h, _) = broken(
        &[],
        json!({"status": "completed", "output": "The disk is full."}),
    )
    .await;
    assert_eq!(text(&follow(&h, None, "").await), "The disk is full.");
    // A hub that restarted has the first half.
    assert_eq!(text(&follow(&h, Some(3), "The disk is ").await), "full.");
    assert_eq!(text(&follow(&h, Some(9), "The disk is full.").await), "");
    let (h, _) = broken(
        Box::leak(Box::new([first])),
        json!({"status": "completed", "output": "The disk is full."}),
    )
    .await;
    assert_eq!(text(&follow(&h, None, "").await), "\n\nThe disk is full.");

    let end = |ev: Vec<RunEvent>| match ev.last() {
        Some(RunEvent::Finished {
            ok: false, error, ..
        }) => error.clone().unwrap(),
        e => panic!("{e:?}"),
    };
    let (h, _) = broken(
        &[],
        json!({"status": "failed", "output": "Unknown provider"}),
    )
    .await;
    assert_eq!(end(follow(&h, None, "").await), "Unknown provider");
    let (h, _) = broken(&[], json!({"status": "something new"})).await;
    assert_eq!(end(follow(&h, None, "").await), LOST);
    let dead = serve(Router::new()).await;
    let k = key_file("k");
    let h = Hermes::new(&dead, &k.0).unwrap();
    assert_eq!(end(follow(&h, None, "").await), GONE);
}

#[tokio::test]
async fn output_and_interim_text_are_used_only_if_no_delta_had_them() {
    for (body, want) in [
        (
            "id: 0\ndata: {\"event\":\"run.completed\",\"output\":\"42\"}\n\n",
            "42",
        ),
        (
            "id: 0\ndata: {\"event\":\"message.delta\",\"delta\":\"Hi **you**\"}\n\nid: 1\ndata: {\"event\":\"run.completed\",\"output\":\"Hi you\"}\n\n",
            "Hi **you**",
        ),
        (
            "id: 0\ndata: {\"event\":\"message.interim\",\"text\":\"Looking.\"}\n\nid: 1\ndata: {\"event\":\"message.delta\",\"delta\":\" Found.\"}\n\nid: 2\ndata: {\"event\":\"message.interim\",\"text\":\"Found.\"}\n\nid: 3\ndata: {\"event\":\"run.completed\"}\n\n",
            "Looking. Found.",
        ),
    ] {
        let bodies: &'static [&'static str] = Box::leak(Box::new([body]));
        let (h, _) = broken(bodies, json!({"status": "running"})).await;
        assert_eq!(text(&follow(&h, None, "").await), want);
    }
}

#[tokio::test]
async fn models_are_hermes_routes_with_its_default_first() {
    let app = Router::new().route(
        "/v1/models",
        axum::routing::get(|| async {
            Json(json!({"data": [
                {"id": "hermes-agent", "owned_by": "hermes", "root": "hermes-agent", "parent": null},
                {"id": "vela-agent-qwen-27b", "owned_by": "hermes", "root": "qwen-27b", "parent": "hermes-agent"},
            ]}))
        }),
    );
    let k = key_file("k");
    let m = Hermes::new(&serve(app).await, &k.0)
        .unwrap()
        .models()
        .await
        .unwrap();
    assert!(m[0].default && !m[1].default);
    assert_eq!(
        (m[1].id.as_str(), m[1].name.as_str()),
        ("vela-agent-qwen-27b", "qwen-27b")
    );
    assert!(m.iter().all(|m| m.efforts.is_empty()));
}
