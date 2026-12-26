//! Vela's listener: the chat and approval routes on loopback, plain HTTP, behind Caddy.
//!
//! Auth is the owner's Open WebUI session: the hub replays the `Authorization: Bearer` header to
//! Open WebUI's `/api/v1/auths/` and requires the answer's `id` to be the owner. Header only, no
//! cookie, so a page that merely shares the origin cannot act for the owner.

use crate::conversations::{LogQuery, log_inner};
use crate::ops::{self, AnswerBody, StopBody};
use crate::{ApiError, Hub, chat, chat_routes, err};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WHO: &str = "vela";
const ASK_TIMEOUT: Duration = Duration::from_secs(5);
const CACHE_TTL: Duration = Duration::from_secs(60);
/// How often an open stream asks again whether its session is still the owner's.
const RECHECK: Duration = Duration::from_secs(60);

/// Only loopback: the routes have no TLS and trust Caddy to have filtered who gets here.
pub fn check_bind(addr: &str) -> Result<SocketAddr, String> {
    let a: SocketAddr = addr
        .parse()
        .map_err(|_| format!("--vela-bind takes IP:PORT, got {addr}"))?;
    match a.ip().is_loopback() {
        true => Ok(a),
        false => Err(format!(
            "--vela-bind must be a loopback address, got {addr}"
        )),
    }
}

/// Open WebUI's auth endpoint must be on this machine: the owner's token is replayed to it.
pub fn check_auth_url(url: &str) -> Result<(), String> {
    let bad = || {
        "--vela-auth requires a loopback HTTP(S) URL without credentials, query or fragment"
            .to_string()
    };
    let u = reqwest::Url::parse(url).map_err(|_| bad())?;
    let h = u.host_str().unwrap_or("");
    let local = h.eq_ignore_ascii_case("localhost")
        || h.trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|a| a.is_loopback());
    match matches!(u.scheme(), "http" | "https")
        && local
        && u.username().is_empty()
        && u.password().is_none()
        && u.query().is_none()
        && u.fragment().is_none()
        && u.port() != Some(0)
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        true => Ok(()),
        false => Err(bad()),
    }
}

pub struct VelaAuth {
    url: String,
    owner: String,
    http: reqwest::Client,
    /// SHA-256 of an accepted token -> when it was accepted. Never the token. Misses are not cached.
    ok: Mutex<HashMap<[u8; 32], Instant>>,
}

impl std::fmt::Debug for VelaAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VelaAuth").finish_non_exhaustive()
    }
}

impl VelaAuth {
    pub fn new(url: &str, owner: &str) -> Arc<Self> {
        Arc::new(Self {
            url: url.to_string(),
            owner: owner.to_string(),
            http: reqwest::Client::builder()
                .timeout(ASK_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .expect("reqwest client"),
            ok: Mutex::new(HashMap::new()),
        })
    }

    /// True when Open WebUI says this token belongs to the owner. Any failure is false.
    pub async fn check(&self, token: &str) -> bool {
        if token.is_empty() || self.owner.is_empty() || check_auth_url(&self.url).is_err() {
            return false;
        }
        let key: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        {
            let mut c = self.ok.lock().unwrap_or_else(|e| e.into_inner());
            c.retain(|_, t| t.elapsed() < CACHE_TTL);
            if c.contains_key(&key) {
                return true;
            }
        }
        // Error values are dropped unread: reqwest errors can quote the request.
        let Ok(r) = self.http.get(&self.url).bearer_auth(token).send().await else {
            return false;
        };
        if r.status() != reqwest::StatusCode::OK {
            return false;
        }
        let Ok(body) = pulse_core::http_body::read(r, 1 << 20).await else {
            return false;
        };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return false;
        };
        let ok = v.get("id").and_then(|i| i.as_str()) == Some(self.owner.as_str());
        if ok {
            self.ok
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, Instant::now());
        }
        ok
    }
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// Open WebUI API keys (`sk-`) are refused unasked: only a browser session token may act.
async fn authed(a: &VelaAuth, h: &HeaderMap) -> Result<String, ApiError> {
    match bearer(h) {
        Some(t) if !t.starts_with("sk-") && a.check(t).await => Ok(t.to_string()),
        _ => Err(err(StatusCode::UNAUTHORIZED, "unauthorized")),
    }
}

type S = (Arc<Hub>, Arc<VelaAuth>);

/// The same check for the shared chat routes, before their bodies are read.
async fn shared_auth(
    State(a): State<Arc<VelaAuth>>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    match authed(&a, req.headers()).await {
        Ok(_) => {
            req.extensions_mut().insert(chat::Who(WHO));
            next.run(req).await
        }
        Err(e) => e.into_response(),
    }
}

pub fn router(hub: Arc<Hub>, auth: Arc<VelaAuth>) -> Router {
    // Routes with a body sit behind the layer, so nothing is read before the session is checked.
    let shared = chat_routes()
        .route("/v1/chat/send", post(send))
        .route("/v1/approvals/{id}/answer", post(answer))
        .route("/v1/ops/stop", post(stop))
        .route_layer(axum::middleware::from_fn_with_state(
            auth.clone(),
            shared_auth,
        ))
        .with_state(hub.clone());
    Router::new()
        .route("/v1/chat/log", get(log))
        .route("/v1/chat/stream", get(stream))
        .route("/v1/ops/stop", get(stop_get))
        .with_state((hub, auth))
        .merge(shared)
        .layer(DefaultBodyLimit::max(1 << 20))
}

async fn send(
    State(hub): State<Arc<Hub>>,
    Json(b): Json<pulse_types::SendRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    chat::send_inner(&hub, WHO, &b).await
}

async fn log(
    State((hub, a)): State<S>,
    h: HeaderMap,
    Query(q): Query<LogQuery>,
) -> Result<Response, ApiError> {
    authed(&a, &h).await?;
    log_inner(hub, q).await
}

/// Re-asks (through the cache) at most once a minute, not per item; a failed ask ends the stream.
async fn stream(
    State((hub, a)): State<S>,
    h: HeaderMap,
    Query(q): Query<chat::StreamQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let token = authed(&a, &h).await?;
    let mut last = Instant::now();
    let s = chat::stream_inner(&hub, &q)?.take_while(move |_| {
        let due = last.elapsed() >= RECHECK;
        if due {
            last = Instant::now();
        }
        let (a, token) = (a.clone(), token.clone());
        async move { !due || a.check(&token).await }
    });
    Ok(Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))))
}

async fn answer(
    State(hub): State<Arc<Hub>>,
    Path(id): Path<String>,
    Json(b): Json<AnswerBody>,
) -> Result<Json<pulse_types::ApprovalCard>, ApiError> {
    ops::answer_inner(&hub, WHO, &id, b).await
}

async fn stop(
    State(hub): State<Arc<Hub>>,
    Json(b): Json<StopBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ops::stop_inner(&hub, WHO, b.on)
}

async fn stop_get(
    State((hub, a)): State<S>,
    h: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    authed(&a, &h).await?;
    Ok(Json(serde_json::json!({
        "on": hub.stop_flag.exists(),
        "access": hub.access_status(),
        "commands": chat::COMMANDS,
    })))
}
