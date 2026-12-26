//! The voice routes against a pretend voice service.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use pulse_core::Db;
use pulse_hub::voice::Voice;
use pulse_hub::{Hub, Store, router};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the service got: its key, the content type and the body.
type Got = Arc<Mutex<Vec<(String, String, Vec<u8>)>>>;

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

fn note(got: &Got, h: &HeaderMap, b: &Bytes) {
    let s = |k: &str| h.get(k).map_or("", |v| v.to_str().unwrap()).to_string();
    let call = (s("authorization"), s("content-type"), b.to_vec());
    got.lock().unwrap().push(call);
}

async fn stt(State(got): State<Got>, h: HeaderMap, b: Bytes) -> Json<Value> {
    note(&got, &h, &b);
    Json(json!({ "text": " hello there " }))
}

/// Says `<text>`; "slow" takes ten seconds, "bad" fails with the text in its message.
async fn tts(State(got): State<Got>, h: HeaderMap, b: Bytes) -> Response {
    note(&got, &h, &b);
    let v: Value = serde_json::from_slice(&b).unwrap();
    let text = v["input"].as_str().unwrap();
    if text.starts_with("slow") {
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    if text.starts_with("bad") {
        return (StatusCode::INTERNAL_SERVER_ERROR, format!("oops: {text}")).into_response();
    }
    ([("content-type", "audio/mpeg")], format!("<{text}>")).into_response()
}

struct Env {
    url: String,
    tokens: [String; 2],
    got: Got,
}

impl Env {
    async fn post(&self, who: usize, path: &str, mime: &str, body: Vec<u8>) -> (u16, String) {
        let r = reqwest::Client::new()
            .post(format!("{}{path}", self.url))
            .bearer_auth(&self.tokens[who])
            .header("content-type", mime)
            .body(body)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.text().await.unwrap_or_default())
    }

    async fn say(&self, who: usize, text: &str) -> (u16, String) {
        let body = json!({ "text": text }).to_string();
        self.post(who, "/v1/voice/tts", "application/json", body.into())
            .await
    }
}

async fn env(service: Option<String>) -> Env {
    let got = Got::default();
    let service = match service {
        Some(s) => s,
        None => {
            let app = Router::new()
                .route("/v1/audio/transcriptions", post(stt))
                .route("/v1/audio/speech", post(tts))
                .layer(axum::extract::DefaultBodyLimit::disable())
                .with_state(got.clone());
            serve(app).await
        }
    };
    let key = std::env::temp_dir().join(format!("pulse-voice-{}", uuid::Uuid::now_v7()));
    std::fs::write(&key, "voice-key\n").unwrap();
    let voice = Voice::new(&service, Some(&key)).unwrap();
    std::fs::remove_file(&key).unwrap();
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    let hub = Hub::new(Db::open_in_memory().unwrap(), store).unwrap();
    let hub = Arc::new(hub.with_voice(voice));
    let tokens = ["one", "two"].map(|name| {
        let mut s = hub.store.lock().unwrap();
        let code = s.new_pair_code().unwrap();
        s.redeem(&code, name).unwrap().unwrap().1
    });
    Env {
        url: serve(router(hub)).await,
        tokens,
        got,
    }
}

#[test]
fn the_service_must_be_on_this_machine() {
    assert!(Voice::new("http://192.168.1.5:8796", None).is_err());
    assert!(Voice::new("http://127.0.0.1:8796/", None).is_ok());
}

#[tokio::test]
async fn a_recording_reaches_the_service_unchanged() {
    let e = env(None).await;
    let audio: Vec<u8> = (0..70_000u32).map(|i| (i * 7) as u8).collect();
    let r = e
        .post(0, "/v1/voice/stt", "audio/webm", audio.clone())
        .await;
    assert_eq!(r, (200, r#"{"text":"hello there"}"#.to_string()));
    let got = e.got.lock().unwrap();
    let (key, kind, form) = &got[0];
    assert_eq!(key, "Bearer voice-key");
    let edge = kind.strip_prefix("multipart/form-data; boundary=").unwrap();
    let head = format!(
        "--{edge}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio\"\r\n\
         Content-Type: audio/webm\r\n\r\n"
    );
    let body = form.strip_prefix(head.as_bytes()).unwrap();
    let tail = format!("\r\n--{edge}--\r\n");
    assert!(body.strip_suffix(tail.as_bytes()).unwrap() == audio);
}

#[tokio::test]
async fn a_recording_the_service_would_cut_is_refused() {
    let e = env(None).await;
    let minutes = |m: usize| pulse_core::speech::wav(&vec![0; m * 60 * 16_000]);
    assert_eq!(
        e.post(0, "/v1/voice/stt", "audio/wav", minutes(4)).await.0,
        413
    );
    assert_eq!(
        e.post(0, "/v1/voice/stt", "audio/wav", minutes(2)).await.0,
        200
    );
}

#[tokio::test]
async fn speech_is_plain_and_long_text_goes_out_in_pieces() {
    let e = env(None).await;
    let (st, said) = e
        .say(0, "**Hi**, see https://x.org/a_b\n```\nrm\n```")
        .await;
    assert_eq!(
        (st, said.as_str()),
        (
            200,
            "<Hi, see the link in the chat. The code is in the chat.>"
        )
    );
    assert_eq!(e.say(0, "![only](a.png)").await.0, 422);

    let long = "This is one sentence of the answer. ".repeat(150);
    let (st, said) = e.say(0, &long).await;
    assert_eq!(st, 200);
    let heard: Vec<&str> = said.trim_matches(['<', '>']).split("><").collect();
    assert!(heard[0].len() <= 120, "the first piece is short");
    assert!(heard.len() > 5 && heard.iter().all(|p| p.len() <= 500 && p.ends_with('.')));
    assert_eq!(heard.join(" "), long.trim());
    // A piece that fails later must not look like a complete answer.
    let broken = format!("{}bad {}", "Fine so far. ".repeat(8), "x ".repeat(400));
    let r = reqwest::Client::new()
        .post(format!("{}/v1/voice/tts", e.url))
        .bearer_auth(&e.tokens[0])
        .json(&json!({ "text": broken }));
    let r = r.send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.bytes().await.is_err());
}

#[tokio::test]
async fn one_at_a_time_per_device() {
    let e = env(None).await;
    let slow = tokio::spawn({
        let body = json!({ "text": "slow" });
        let r = reqwest::Client::new().post(format!("{}/v1/voice/tts", e.url));
        r.bearer_auth(&e.tokens[0]).json(&body).send()
    });
    while e.got.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The same phone waits, then hears that it is busy; another phone and dictation go through.
    let (same, other, dictation) = tokio::join!(
        e.say(0, "hi"),
        e.say(1, "hi"),
        e.post(0, "/v1/voice/stt", "audio/wav", vec![1; 100])
    );
    assert_eq!((same.0, other.0, dictation.0), (503, 200, 200));
    assert!(same.1.contains("busy"), "{}", same.1);
    // Hanging up frees the place at once.
    slow.abort();
    let t = Instant::now();
    assert_eq!(e.say(0, "hi").await.0, 200);
    assert!(t.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn a_broken_service_says_so_without_repeating_the_words() {
    let e = env(None).await;
    let (st, said) = e.say(0, "bad secret words").await;
    assert_eq!(st, 503);
    assert!(!said.contains("secret"), "{said}");
    let gone = env(Some("http://127.0.0.1:9".into())).await;
    let (st, said) = gone.say(0, "hi").await;
    assert_eq!(st, 503);
    assert!(said.contains("isn't answering"), "{said}");
}

#[tokio::test]
async fn oversized_transcription_is_rejected_without_echoing_content() {
    let service = serve(Router::new().route(
        "/v1/audio/transcriptions",
        post(|| async { Json(json!({"text":"test-fragment".repeat(22000)})) }),
    ))
    .await;
    let e = env(Some(service)).await;
    let (status, msg) = e.post(0, "/v1/voice/stt", "audio/wav", vec![1; 100]).await;
    assert_eq!(status, 503);
    assert!(!msg.contains("test-fragment"));
}
