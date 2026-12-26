//! Speech to text and read-aloud, through a voice service on this machine (`--voice`): an
//! OpenAI-style audio API, `voice-service` on home-server.
//!
//! Recordings and spoken text pass through memory only: never on disk, never in the log.

use crate::files::{body, bytes_reply, mime};
use crate::{ApiError, Hub, auth, chat, err};
use axum::body::{Body, Bytes};
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Extension, Json, Router};
use pulse_core::speech::{pieces, spoken};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::OwnedMutexGuard;

/// About five minutes of 16 kHz mono WAV.
pub const MAX_AUDIO: usize = 10 * 1024 * 1024;
/// The service hears no more than this and would drop the rest in silence.
const MAX_SECONDS: u32 = 180;
/// Characters spoken in one go (about 9 s of work); longer text is cut at sentences.
const PIECE: usize = 500;
/// Characters of the first piece of a longer text (about 2 s of work).
const FIRST: usize = 120;
/// 180 s of sound took 25 s on home-server; leaves room for a busy machine.
const TIMEOUT: Duration = Duration::from_secs(120);
/// How long a request waits for the same device's previous one.
const WAIT: Duration = Duration::from_secs(3);

type Turns = Arc<tokio::sync::Mutex<()>>;

/// The voice service's address and key.
pub struct Voice {
    url: String,
    key: Option<String>,
    http: reqwest::Client,
    /// One transcription and one synthesis at a time, by device and route.
    busy: Mutex<HashMap<(String, &'static str), Turns>>,
}

impl Voice {
    /// `url` must be on this machine: it gets the owner's recordings.
    pub fn new(url: &str, key_file: Option<&Path>) -> Result<Self, String> {
        crate::vela::check_auth_url(url).map_err(|_| {
            "--voice requires a loopback HTTP(S) URL without credentials, query or fragment"
                .to_string()
        })?;
        let key = key_file
            .map(|f| {
                std::fs::read_to_string(f)
                    .map(|k| k.trim().to_string())
                    .map_err(|e| format!("cannot read the voice key file: {}", e.kind()))
            })
            .transpose()?;
        // No proxy and no redirect: either could take a recording off this machine.
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(TIMEOUT)
            .build()
            .map_err(|e| format!("voice client: {e}"))?;
        Ok(Self {
            url: url.trim_end_matches('/').to_string(),
            key,
            http,
            busy: Mutex::default(),
        })
    }

    /// Waits a little for this device's previous request. Released when dropped, so also when
    /// the client hangs up.
    async fn turn(
        &self,
        who: String,
        route: &'static str,
    ) -> Result<OwnedMutexGuard<()>, ApiError> {
        let m = {
            let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
            busy.entry((who, route)).or_default().clone()
        };
        tokio::time::timeout(WAIT, m.lock_owned())
            .await
            .map_err(|_| unavailable("Wren's voice is still busy with the last request"))
    }

    async fn ask(
        &self,
        path: &str,
        mime: &str,
        body: Vec<u8>,
        max_reply: usize,
    ) -> Result<(String, Bytes), ApiError> {
        let mut req = self.http.post(format!("{}{path}", self.url));
        if let Some(k) = &self.key {
            req = req.bearer_auth(k);
        }
        let failed = |e: reqwest::Error| {
            eprintln!("pulse-hub: voice service: {}", e.without_url());
            unavailable("Wren's voice service isn't answering")
        };
        let req = req.header("content-type", mime).body(body);
        let res = req.send().await.map_err(failed)?;
        if !res.status().is_success() {
            // Only the status: the service's own message could repeat what was said.
            eprintln!("pulse-hub: voice service answered {}", res.status());
            return Err(unavailable("Wren's voice service refused the request"));
        }
        let h = res.headers().get("content-type");
        let mime = h.and_then(|v| v.to_str().ok()).unwrap_or("audio/mpeg");
        let mime = mime.to_string();
        let data = pulse_core::http_body::read(res, max_reply)
            .await
            .map_err(|e| match e {
                pulse_core::http_body::ReadError::Transport(e) => failed(e),
                pulse_core::http_body::ReadError::TooLarge => {
                    unavailable("Wren's voice service returned too much data")
                }
            })?;
        Ok((mime, data.into()))
    }

    /// The words in a recording; empty if there are none.
    async fn stt(&self, mime: &str, audio: &[u8]) -> Result<String, ApiError> {
        // By hand: reqwest's `multipart` feature would be a new dependency for one part.
        let edge = uuid::Uuid::now_v7().simple().to_string();
        let mut form = format!(
            "--{edge}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio\"\r\n\
             Content-Type: {mime}\r\n\r\n"
        )
        .into_bytes();
        form.extend_from_slice(audio);
        form.extend(format!("\r\n--{edge}--\r\n").bytes());
        let kind = format!("multipart/form-data; boundary={edge}");
        let (_, reply) = self
            .ask("/v1/audio/transcriptions", &kind, form, 256 << 10)
            .await?;
        let reply: Value = serde_json::from_slice(&reply).unwrap_or_default();
        let text = reply["text"].as_str();
        text.map(|t| t.trim().to_string())
            .ok_or_else(|| unavailable("Wren's voice service gave no text"))
    }

    /// Wren's voice saying `text` (already speakable): mime type and audio.
    async fn tts(&self, text: &str) -> Result<(String, Bytes), ApiError> {
        let body = json!({ "input": text, "voice": "default" }).to_string();
        self.ask(
            "/v1/audio/speech",
            "application/json",
            body.into(),
            MAX_AUDIO,
        )
        .await
    }
}

fn unavailable(msg: &str) -> ApiError {
    err(StatusCode::SERVICE_UNAVAILABLE, msg)
}

/// The phone's id, or `vela`. The listener has checked the token already.
fn device(hub: &Hub, who: &str, h: &HeaderMap) -> Result<String, ApiError> {
    match who {
        "phone" => auth(hub, h),
        _ => Ok(who.to_string()),
    }
}

/// Seconds of sound in a WAV file, by its header; None for other formats.
fn wav_seconds(b: &[u8]) -> Option<u32> {
    let rate = u32::from_le_bytes(b.get(28..32)?.try_into().ok()?);
    (b.starts_with(b"RIFF") && rate > 0).then(|| (b.len() - 32) as u32 / rate)
}

fn voice(hub: &Hub) -> Result<&Voice, ApiError> {
    hub.voice.as_ref().ok_or_else(|| {
        err(
            StatusCode::SERVICE_UNAVAILABLE,
            "Wren's voice is not configured",
        )
    })
}

async fn stt_route(
    State(hub): State<Arc<Hub>>,
    Extension(chat::Who(who)): Extension<chat::Who>,
    h: HeaderMap,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let mime = mime(&h)?;
    if !mime.starts_with("audio/") {
        return Err(err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "send a recording (audio/*)",
        ));
    }
    let b = body(b, MAX_AUDIO)?;
    if wav_seconds(&b).is_some_and(|s| s > MAX_SECONDS) {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "that recording is longer than 3 minutes",
        ));
    }
    let voice = voice(&hub)?;
    let _turn = voice.turn(device(&hub, who, &h)?, "stt").await?;
    let text = voice.stt(&mime, &b).await?;
    Ok(Json(json!({ "text": text })))
}

#[derive(serde::Deserialize)]
struct TtsBody {
    text: String,
}

/// Longer text goes out piece by piece, so the first words don't wait for the last.
async fn tts_route(
    State(hub): State<Arc<Hub>>,
    Extension(chat::Who(who)): Extension<chat::Who>,
    h: HeaderMap,
    Json(b): Json<TtsBody>,
) -> Result<Response, ApiError> {
    let nothing = |m: &str| err(StatusCode::UNPROCESSABLE_ENTITY, m);
    chat::check(&b.text).map_err(nothing)?;
    let v = voice(&hub)?;
    let text = spoken(&b.text);
    let first = if text.chars().count() > PIECE {
        FIRST
    } else {
        PIECE
    };
    let mut rest = pieces(&text, first, PIECE).into_iter();
    let first = rest
        .next()
        .ok_or_else(|| nothing("there is nothing to read aloud"))?;
    let turn = v.turn(device(&hub, who, &h)?, "tts").await?;
    let (mime, audio) = v.tts(&first).await?;
    if rest.len() == 0 {
        return Ok(bytes_reply(&mime, audio.into()));
    }
    let hub = hub.clone();
    let more = futures_util::stream::unfold((rest, turn), move |(mut rest, turn)| {
        let hub = hub.clone();
        async move {
            let piece = rest.next()?;
            let audio = match voice(&hub) {
                Ok(v) => v.tts(&piece).await,
                Err(e) => Err(e),
            };
            // An error here cuts the reply off: the client sees a broken body, not a short one.
            let audio = audio.map(|a| a.1).map_err(|_| "the voice broke off");
            Some((audio, (rest, turn)))
        }
    });
    let mut r = bytes_reply(&mime, Vec::new());
    let start = futures_util::stream::iter([Ok(audio)]);
    *r.body_mut() = Body::from_stream(futures_util::StreamExt::chain(start, more));
    Ok(r)
}

pub(crate) fn routes() -> Router<Arc<Hub>> {
    Router::new()
        .route(
            "/v1/voice/stt",
            post(stt_route).layer(DefaultBodyLimit::max(MAX_AUDIO)),
        )
        .route("/v1/voice/tts", post(tts_route))
}
