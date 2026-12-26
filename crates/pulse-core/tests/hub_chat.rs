//! The phone's Wren chat against the real hub router over real TLS on 127.0.0.1, with Hermes
//! mocked. Chat, log, live stream, card answers and the emergency stop all go through pulse-core's
//! pinned client.

use pulse_core::Db;
use pulse_core::hub_client::{ChatStream, HubClient, HubError, fingerprint};
use pulse_hub::hermes::Hermes;
use pulse_hub::{Hub, Paths, Store, chat, load_or_make_cert, router, serve, tls_acceptor};
use pulse_types::{
    ChatEntry, ChatLive, ConversationNew, ConversationPatch, MAIN, RegenerateRequest, SendRequest,
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

const FIXTURE: &str = include_str!("../../pulse-hub/tests/fixtures/hermes_run_events.txt");

struct Env {
    hub: Arc<Hub>,
    client: HubClient,
    _hermes: MockServer,
}

/// A hub with chat wired to a mock Hermes that replays the captured run, execd and the stop flag
/// in a temp folder, served over TLS, and one paired phone.
async fn env() -> Env {
    chat_env(false).await
}

async fn chat_env(files: bool) -> Env {
    let hermes = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/runs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"run_id": "run_1"})))
        .mount(&hermes)
        .await;
    Mock::given(method("GET"))
        .and(path_regex("^/v1/runs/[^/]+/events$"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(FIXTURE),
        )
        .mount(&hermes)
        .await;
    Mock::given(method("POST"))
        .and(path_regex("^/v1/runs/[^/]+/.+$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&hermes)
        .await;

    let dir = std::env::temp_dir().join(format!("pulse-hub-chat-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = Paths { dir: dir.clone() };
    let (cert, key) = load_or_make_cert(&paths).unwrap();
    let fp = fingerprint(&cert);
    let mut hub = Hub::new(
        Db::open_in_memory().unwrap(),
        Store::open(&paths.store()).unwrap(),
    )
    .unwrap()
    .with_ops(dir.join("execd.sock"), dir.join("stop"));
    if files {
        hub = hub.with_files(paths.hub_db(), paths.store());
    }
    let hub = Arc::new(hub);
    let k = dir.join("hermes.key");
    std::fs::write(&k, "test-key\n").unwrap();
    let h = Hermes::new(&hermes.uri(), &k).unwrap();
    assert!(hub.chat.set(chat::spawn(hub.clone(), h)).is_ok());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/", l.local_addr().unwrap());
    tokio::spawn(serve(
        l,
        tls_acceptor(cert, key).unwrap(),
        router(hub.clone()),
    ));
    let code = hub.store.lock().unwrap().new_pair_code().unwrap();
    let reply = HubClient::new(&url, &fp, None)
        .unwrap()
        .pair(&code, "Test phone")
        .await
        .unwrap();
    let client = HubClient::new(&url, &fp, Some(reply.token)).unwrap();
    Env {
        hub,
        client,
        _hermes: hermes,
    }
}

/// Reads the live feed, applying it to `log`, until `f` holds; panics after 30 s.
async fn read_until(
    s: &mut ChatStream,
    log: &mut Vec<ChatEntry>,
    f: impl Fn(&[ChatEntry]) -> bool,
) {
    let end = tokio::time::Instant::now() + Duration::from_secs(30);
    while !f(log) {
        let ev = tokio::time::timeout_at(end, s.next())
            .await
            .unwrap_or_else(|_| panic!("timed out: {log:#?}"))
            .unwrap();
        match ev {
            ChatLive::Entry(e) => match log.iter_mut().find(|x| x.id == e.id) {
                Some(x) => *x = e,
                None => log.push(e),
            },
            ChatLive::Delta { id, text, .. } => log
                .iter_mut()
                .find(|x| x.id == id)
                .unwrap()
                .text
                .push_str(&text),
            _ => {}
        }
    }
}

fn of<'a>(l: &'a [ChatEntry], role: &str) -> Vec<&'a ChatEntry> {
    l.iter().filter(|e| e.role == role).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn hub_chat_round_trip() {
    let e = env().await;
    let c = &e.client;
    let mut s = c.chat_stream(MAIN, 0).await.unwrap();
    let id = c
        .chat_send(&SendRequest::new(MAIN, "is the media server up?"))
        .await
        .unwrap();

    let mut live = Vec::new();
    // The fixture run completes with both prompts unanswered: they expire with it, live.
    read_until(&mut s, &mut live, |l| {
        let c = of(l, "card");
        c.len() == 2
            && c.iter()
                .all(|x| x.card.as_ref().unwrap().state == "expired")
            && of(l, "wren").iter().all(|w| w.done)
    })
    .await;
    assert_eq!(live[0].id, id);
    assert_eq!(live[0].text, "is the media server up?");
    assert_eq!(of(&live, "wren")[0].text, "The media server is down.");
    let card = of(&live, "card")[0].card.clone().unwrap();
    assert_eq!(card.steps, vec!["systemctl restart jellyfin"]);
    // Hermes's own command is free-form whatever its text; the flag crosses the wire.
    assert_eq!(card.shell_steps, vec![true]);
    assert_eq!(card.state, "expired");

    // The log says the same as the live feed.
    let log = c.chat_log(MAIN, 0, None, None).await.unwrap();
    assert_eq!(log, live);
    // After the cursor: only newer entries, plus older ones still open (none: the cards expired).
    let top = log.iter().map(|x| x.id).max().unwrap();
    let open: Vec<i64> = c
        .chat_log(MAIN, top, None, None)
        .await
        .unwrap()
        .iter()
        .map(|x| x.id)
        .collect();
    assert!(open.is_empty(), "{open:?}");

    // Empty text is refused with the hub's own message.
    match c
        .chat_send(&SendRequest::new(MAIN, "   "))
        .await
        .unwrap_err()
    {
        HubError::Said(422, m) => assert!(m.contains("1-8000"), "{m}"),
        other => panic!("{other:?}"),
    }

    // Emergency stop round trip.
    assert!(!c.ops_stop(None).await.unwrap());
    assert!(c.ops_stop(Some(true)).await.unwrap());
    assert!(c.ops_stop(None).await.unwrap());
    assert!(e.hub.stop_flag.exists());
    assert!(!c.ops_stop(Some(false)).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn answer_conflict_returns_current_card() {
    let e = env().await;
    let c = &e.client;
    let plan = |summary: &str, unit: &str| {
        pulse_hub::ops::propose(
            &e.hub,
            &json!({
                "host": "home-server",
                "summary": summary,
                "steps": [{"action": "restart_unit", "unit": unit}],
                "risk": "low",
                "undo": "nothing to undo",
            }),
        )
        .unwrap()["plan_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (a, b) = (
        plan("Restart Jellyfin", "jellyfin"),
        plan("Restart Sonarr", "sonarr"),
    );

    let card = c.answer_approval(&a, "deny", None).await.unwrap();
    assert_eq!(
        (card.id.as_str(), card.state.as_str()),
        (a.as_str(), "denied")
    );
    // The second answer loses and gets the card as it is now.
    match c.answer_approval(&a, "approve", None).await.unwrap_err() {
        HubError::Conflict(now) => {
            assert_eq!(
                (now.id.as_str(), now.state.as_str()),
                (a.as_str(), "denied")
            )
        }
        other => panic!("{other:?}"),
    }
    // The card in the log carries the same state.
    let log = c.chat_log(MAIN, 0, None, None).await.unwrap();
    let logged = log
        .iter()
        .find_map(|x| x.card.as_ref().filter(|k| k.id == a))
        .unwrap();
    assert_eq!(logged.state, "denied");

    // Emergency stop: approving is refused with the hub's message, the card stays pending.
    c.ops_stop(Some(true)).await.unwrap();
    assert_eq!(
        c.answer_approval(&b, "approve", None).await.unwrap_err(),
        HubError::Said(423, "Emergency stop is on".into())
    );
    assert_eq!(
        c.answer_approval("nope", "deny", None).await.unwrap_err(),
        HubError::Said(404, "no such approval".into())
    );
    c.ops_stop(Some(false)).await.unwrap();
    let card = c
        .answer_approval(&b, "detail", Some("use docker instead"))
        .await
        .unwrap();
    assert_eq!(
        (card.state.as_str(), card.answer_text.as_deref()),
        ("detail", Some("use docker instead"))
    );
}

/// Every route has a client method, and what isn't built yet says so in words.
#[tokio::test(flavor = "multi_thread")]
async fn conversations_and_stubs_through_the_client() {
    let e = env().await;
    let c = &e.client;
    let made = c
        .conversation_create(&ConversationNew {
            title: "Job search".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut s = c.chat_stream(&made.id, 0).await.unwrap();
    let p = ConversationPatch {
        pinned: Some(true),
        ..Default::default()
    };
    let pinned = c.conversation_update(&made.id, &p).await.unwrap();
    assert!(pinned.pinned_at.is_some());
    let ev = tokio::time::timeout(Duration::from_secs(10), s.next()).await;
    let want = ChatLive::Conversation {
        conversation: pinned.clone(),
    };
    assert_eq!(ev.unwrap().unwrap(), want);
    let ids: Vec<_> = c.conversations().await.unwrap();
    assert_eq!((ids[0].id.as_str(), ids[1].id.as_str()), (&*made.id, MAIN));
    let hits = c.chat_search("job SEARCH").await.unwrap();
    assert_eq!(
        (hits[0].conversation_id.as_str(), hits.len()),
        (&*made.id, 1)
    );

    let soon = |r: Result<(), HubError>| match r.unwrap_err() {
        HubError::Said(501, m) => assert!(m.contains("isn't available"), "{m}"),
        other => panic!("{other:?}"),
    };
    // Built now: stop is a no-op, models need Hermes, regenerate needs a turn to replace.
    assert!(c.chat_stop(MAIN).await.is_ok());
    let said = |r: Result<(), HubError>, code| {
        assert!(matches!(r, Err(HubError::Said(n, _)) if n == code))
    };
    said(c.chat_models().await.map(|_| ()), 503);
    let again: RegenerateRequest = serde_json::from_value(json!({})).unwrap();
    said(c.chat_regenerate(&again).await.map(|_| ()), 409);
    soon(
        c.file_put("café.txt", "text/plain", b"x".to_vec())
            .await
            .map(|_| ()),
    );
    soon(c.file_get(&made.id).await.map(|_| ()));
    // No voice service on this hub.
    for r in [
        c.voice_stt("audio/wav", vec![0; 10]).await.map(|_| ()),
        c.voice_tts("hi").await.map(|_| ()),
    ] {
        assert!(matches!(r, Err(HubError::Said(503, _))), "{r:?}");
    }

    c.conversation_delete(&made.id).await.unwrap();
    assert_eq!(c.conversations().await.unwrap().len(), 1);
    assert!(matches!(
        c.chat_log(&made.id, 0, None, None).await,
        Err(HubError::Said(404, _))
    ));
}

async fn preview_chat_attachment(data: &str) {
    let e = chat_env(true).await;
    let r = pulse_hub::tools::call(
        &e.hub,
        "chat.send_file",
        &json!({"name":"programme.json", "mime":"application/json","text":data}),
    )
    .unwrap();
    let file_id = r["file_id"].as_str().unwrap();
    let bytes = e.client.programme_attachment(file_id).await.unwrap();
    assert!(bytes == data.as_bytes());
    let phone = Db::open_in_memory().unwrap();
    let date = chrono::NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();
    let preview = phone.preview_program_file(&bytes, date).unwrap();
    assert_eq!(preview.sessions.len(), 80);
    assert_eq!(preview.sessions[0].date, date);
    assert!(phone.programs().unwrap().is_empty());
    assert!(e.client.programme_attachment("../files").await.is_err());
    let big = vec![b'x'; pulse_core::MAX_PROGRAM_FILE_BYTES + 1];
    let oversized = e
        .client
        .file_put("large.json", "text/plain", big)
        .await
        .unwrap();
    assert!(matches!(
        e.client.programme_attachment(&oversized.id).await,
        Err(HubError::Invalid(_))
    ));
}

#[tokio::test]
async fn preview_outgoing_json_via_pinned_file_download() {
    preview_chat_attachment(include_str!("../../../fixtures/workouts/sequence-v1.json")).await;
}

#[tokio::test]
#[ignore = "opt-in private programme over loopback TLS"]
async fn local_fixture_outgoing_chat_programme() {
    let data = std::fs::read_to_string(std::env::var_os("PULSE_TEST_PROGRAMME").unwrap()).unwrap();
    preview_chat_attachment(&data).await;
}
