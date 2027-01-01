//! Phone side of hub sync (W2, D-P1). HTTPS to the paired hub only, with its self-signed
//! certificate pinned by SHA-256 (from the pairing QR). No other host, no redirects.

use crate::{Db, Error};
use pulse_types::{
    ApprovalCard, ChatEntry, ChatFile, ChatHit, ChatLive, ChatModel, CloudProvider, Conversation,
    ConversationNew, ConversationPatch, FinanceServer, FoodData, HubHealth, PairReply, PairRequest,
    PullReply, PushReply, PushRequest, RegenerateRequest, SendRequest, SyncBatch, WrenAnswer,
    WrenMessage,
};
use rustls::DigitallySignedStruct;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PAGE: u32 = 500;
// Allow large paged sync and chat replies. Short errors and individual files
// have tighter limits; a 409 can carry an entire completed approval card.
const PAGE_BYTES: usize = 64 << 20;
const ERROR_BYTES: usize = 64 << 10;
const FILE_BYTES: usize = 25 << 20;

async fn limited(res: reqwest::Response, max: usize) -> Result<Vec<u8>, HubError> {
    crate::http_body::read(res, max).await.map_err(|e| match e {
        crate::http_body::ReadError::Transport(e) => classify(e),
        crate::http_body::ReadError::TooLarge => HubError::Invalid(
            "The hub's reply was too large. Check the result before retrying.".into(),
        ),
    })
}

async fn error_json(res: reqwest::Response, limit: usize) -> Option<serde_json::Value> {
    serde_json::from_slice(&limited(res, limit).await.ok()?).ok()
}

const HUB_DB: &str = "sync.hub_db_id";
const PUSHED: &str = "sync.pushed";
const PULLED: &str = "sync.pulled";

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum HubError {
    /// No connection: nothing was sent.
    #[error("No answer from your server. Check that NetBird is connected on this phone.")]
    Offline,
    /// The server answered that nothing listens on the hub's port.
    #[error("Your server is up, but Wren's hub isn't running on it.")]
    Down,
    /// Connected, but no complete answer came. What was asked may have been done.
    #[error("Your server didn't finish its answer. Pulse will try again.")]
    Slow,
    #[error("This phone is no longer paired with the hub. Pair it again.")]
    Auth,
    #[error("The hub's certificate doesn't match the one from pairing. Nothing was sent.")]
    Pin,
    #[error("The hub refused the request ({0}).")]
    Http(u16),
    #[error("{0}")]
    Invalid(String),
    /// The hub refused with its own message (busy, emergency stop, bad input), shown as is.
    #[error("{1}")]
    Said(u16, String),
    /// Someone answered this card first; this is the card as it is now.
    #[error("That was already answered.")]
    Conflict(Box<ApprovalCard>),
}

impl HubError {
    /// The hub wasn't reached, so trying again later can help.
    pub fn unreachable(&self) -> bool {
        matches!(self, HubError::Offline | HubError::Down | HubError::Slow)
    }

    /// Only pairing again helps.
    pub fn needs_pairing(&self) -> bool {
        matches!(self, HubError::Auth | HubError::Pin)
    }
}

impl From<Error> for HubError {
    fn from(e: Error) -> Self {
        HubError::Invalid(e.to_string())
    }
}

/// What the pairing QR holds: `pulse-hub:1?u=<https url>&f=<sha256 hex>&c=<code>`.
#[derive(Clone, PartialEq)]
pub struct Pairing {
    pub url: String,
    pub fingerprint: String,
    pub code: String,
}

impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing").finish_non_exhaustive()
    }
}

pub fn pairing_uri(url: &str, fingerprint: &str, code: &str) -> String {
    format!("pulse-hub:1?u={url}&f={fingerprint}&c={code}")
}

fn checked_endpoint(url: &str, fingerprint: &str) -> Result<reqwest::Url, HubError> {
    let bad = || HubError::Invalid("Invalid hub address or certificate fingerprint.".into());
    let u = reqwest::Url::parse(url).map_err(|_| bad())?;
    if u.scheme() != "https"
        || u.path() != "/"
        || u.query().is_some()
        || u.fragment().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port() == Some(0)
        || url.trim_end_matches('/') != u.as_str().trim_end_matches('/')
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(bad());
    }
    let ok_host = u
        .host_str()
        .and_then(|h| h.parse::<std::net::Ipv4Addr>().ok())
        .is_some_and(|ip| netbird(ip) || (cfg!(debug_assertions) && dev_host(ip)));
    if !ok_host {
        return Err(HubError::Invalid(
            "The hub must be on your private VPN (a 100.64.x.x–100.127.x.x address).".into(),
        ));
    }
    if fingerprint.len() != 64 || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    Ok(u)
}

pub fn parse_pairing(s: &str) -> Result<Pairing, HubError> {
    let bad = || HubError::Invalid("That isn't a Pulse hub pairing code.".into());
    let q = s.trim().strip_prefix("pulse-hub:1?").ok_or_else(bad)?;
    let (mut url, mut fp, mut code) = (None, None, None);
    for part in q.split('&') {
        match part.split_once('=') {
            Some(("u", v)) if url.is_none() => url = Some(v.to_string()),
            Some(("f", v)) if fp.is_none() => fp = Some(v.to_ascii_lowercase()),
            Some(("c", v)) if code.is_none() => code = Some(v.to_ascii_uppercase()),
            _ => return Err(bad()),
        }
    }
    let (url, fingerprint, code) = (
        url.ok_or_else(bad)?,
        fp.ok_or_else(bad)?,
        code.ok_or_else(bad)?,
    );
    checked_endpoint(&url, &fingerprint)?;
    if code.is_empty() || code.len() > 32 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(bad());
    }
    Ok(Pairing {
        url,
        fingerprint,
        code,
    })
}

/// NetBird (CGNAT) range 100.64.0.0/10: the only place a hub may live.
fn netbird(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// Debug builds only: a hub on this computer, or on the emulator's host (10.0.2.2).
fn dev_host(ip: std::net::Ipv4Addr) -> bool {
    ip.is_loopback() || ip == std::net::Ipv4Addr::new(10, 0, 2, 2)
}

pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug)]
struct Pinned {
    fp: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if fingerprint(end_entity) == self.fp {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub struct HubClient {
    http: reqwest::Client,
    base: reqwest::Url,
    token: Option<String>,
}

/// Reads one setting read-only, without migrating or touching the app's own connection. For the
/// Android service, which can run while the app's UI and database handle are not.
pub fn peek_setting(db: &std::path::Path, key: &str) -> Option<String> {
    let c = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .ok()?;
    c.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
        r.get::<_, String>(0)
    })
    .ok()
    .filter(|v| !v.is_empty())
}

/// An open SSE stream from `/v1/messages/stream`.
pub struct MessageStream {
    res: reqwest::Response,
    buf: Vec<u8>,
    /// Largest event accepted.
    cap: usize,
}

/// An open SSE stream from `/v1/chat/stream?v=2` (docs/CHAT_API.md).
pub struct ChatStream(MessageStream);

/// A finished plan card carries every step's output (20 × 16 KiB, JSON-escaped).
const CHAT_EVENT_CAP: usize = 8 << 20;

/// The hub sends a keep-alive every 20 s; silence for longer than this means the link is dead.
const STREAM_IDLE: Duration = Duration::from_secs(30);
/// How long a stream may take to start. Without it a hub that restarts between the connection
/// and its answer would leave the feed waiting for the stream's whole time limit.
const STREAM_START: Duration = Duration::from_secs(20);

async fn within<T>(limit: Duration, f: impl Future<Output = T>) -> Result<T, HubError> {
    tokio::time::timeout(limit, f)
        .await
        .map_err(|_| HubError::Offline)
}

/// Files and recordings over a slow mobile link.
const TRANSFER: Duration = Duration::from_secs(300);

#[derive(Deserialize)]
struct EntryId {
    id: i64,
}

// Check the first frame, even when its terminator arrived in the same chunk.
// A chunk can also contain several individually valid events.
fn event_end(buf: &[u8], scanned: usize, cap: usize) -> Result<Option<usize>, HubError> {
    let start = scanned.saturating_sub(3);
    for (i, &byte) in buf[start..].iter().enumerate() {
        let i = i + start;
        if byte != b'\n' {
            continue;
        }
        let rest = &buf[i + 1..];
        let end = if rest.starts_with(b"\n") {
            i + 2
        } else if rest.starts_with(b"\r\n") {
            i + 3
        } else {
            continue;
        };
        let size = i - usize::from(i > 0 && buf[i - 1] == b'\r');
        if size <= cap {
            return Ok(Some(end));
        }
        return Err(HubError::Invalid("Message from the hub too large.".into()));
    }
    // A CRLF delimiter can straddle two chunks.
    if buf.len() > cap.saturating_add(3) {
        return Err(HubError::Invalid("Message from the hub too large.".into()));
    }
    Ok(None)
}

impl MessageStream {
    /// The next message. An error means the stream is over: reconnect with backoff.
    pub async fn next(&mut self) -> Result<WrenMessage, HubError> {
        let (_, data) = self.event().await?;
        serde_json::from_str(&data)
            .map_err(|_| HubError::Invalid("Bad message from the hub.".into()))
    }

    /// The next event's name and data, skipping keep-alives.
    async fn event(&mut self) -> Result<(String, String), HubError> {
        let mut scanned = 0;
        loop {
            if let Some(end) = event_end(&self.buf, scanned, self.cap)? {
                let ev: Vec<u8> = self.buf.drain(..end).collect();
                scanned = 0;
                let ev = String::from_utf8_lossy(&ev);
                let data = sse_data(&ev);
                if data.is_empty() {
                    continue; // keep-alive comment
                }
                let name = ev
                    .lines()
                    .find_map(|l| l.strip_prefix("event:"))
                    .map(|n| n.trim().to_string())
                    .unwrap_or_default();
                return Ok((name, data));
            }
            scanned = self.buf.len();
            match tokio::time::timeout(STREAM_IDLE, self.res.chunk()).await {
                Ok(Ok(Some(c))) => self.buf.extend_from_slice(&c),
                Ok(Ok(None)) | Err(_) => return Err(HubError::Offline),
                Ok(Err(e)) => return Err(classify(e)),
            }
        }
    }
}

impl ChatStream {
    /// The next change. An error means the stream is over: fetch the log after the cursor, then
    /// reconnect. Events this version doesn't know are skipped, so a newer hub can add some.
    pub async fn next(&mut self) -> Result<ChatLive, HubError> {
        loop {
            let (name, data) = self.0.event().await?;
            if let Some(ev) = chat_event(&name, &data) {
                return ev.map_err(|_| HubError::Invalid("Bad chat event from the hub.".into()));
            }
        }
    }
}

/// None for an event this version doesn't know.
fn chat_event(name: &str, data: &str) -> Option<serde_json::Result<ChatLive>> {
    Some(match name {
        "entry" => serde_json::from_str(data).map(ChatLive::Entry),
        "conversation" => {
            serde_json::from_str(data).map(|conversation| ChatLive::Conversation { conversation })
        }
        "delta" | "tool" | "removed" => serde_json::from_str::<serde_json::Map<_, _>>(data)
            .and_then(|mut m| {
                m.insert("kind".into(), name.into());
                serde_json::from_value(m.into())
            }),
        _ => return None,
    })
}

/// The `data:` lines of one SSE event, joined.
fn sse_data(ev: &str) -> String {
    ev.lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(|d| d.strip_prefix(' ').unwrap_or(d))
        .collect::<Vec<_>>()
        .join("\n")
}

/// True if a pinning failure is anywhere in the chain. `io::Error` hides what it wraps from
/// `source()`, so look inside it too.
fn is_pin(e: &(dyn std::error::Error + 'static)) -> bool {
    if let Some(rustls::Error::InvalidCertificate(_)) = e.downcast_ref::<rustls::Error>() {
        return true;
    }
    if let Some(inner) = e
        .downcast_ref::<std::io::Error>()
        .and_then(|io| io.get_ref())
        && is_pin(inner)
    {
        return true;
    }
    e.source().is_some_and(is_pin)
}

/// A refused request: 401/403 mean unpaired; otherwise the hub's `{"error": …}` text if any.
async fn refused(status: u16, res: reqwest::Response) -> HubError {
    if matches!(status, 401 | 403) {
        return HubError::Auth;
    }
    match error_json(res, ERROR_BYTES).await {
        Some(v) => match v["error"].as_str() {
            Some(m) => HubError::Said(status, m.chars().take(300).collect()),
            None => HubError::Http(status),
        },
        None => HubError::Http(status),
    }
}

fn is_refused(e: &(dyn std::error::Error + 'static)) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::ConnectionRefused)
        || e.source().is_some_and(is_refused)
}

fn classify(e: reqwest::Error) -> HubError {
    if is_pin(&e) {
        return HubError::Pin;
    }
    if is_refused(&e) {
        return HubError::Down;
    }
    if let Some(s) = e.status() {
        return HubError::Http(s.as_u16());
    }
    match e.is_connect() {
        true => HubError::Offline,
        false => HubError::Slow,
    }
}

/// Even the paired hub has to supply a real GTIN and valid per-100 g data.
/// Only equivalent zero padding is allowed when answering a scan.
fn checked_product(item: &FoodData, scan: Option<&str>) -> Result<FoodData, HubError> {
    let mut food = crate::validate_food(item)?;
    let invalid = || HubError::Invalid("Unexpected product barcode from the hub.".into());
    let code = crate::off::normalise_barcode(food.barcode.as_deref().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    if scan.is_some_and(|s| !crate::off::barcode_variants(s).contains(&code)) {
        return Err(invalid());
    }
    food.barcode = Some(code);
    Ok(food)
}

impl HubClient {
    pub fn new(url: &str, fp: &str, token: Option<String>) -> Result<Self, HubError> {
        let base = checked_endpoint(url, fp)?;
        // ring, as reqwest already uses it here. It lacks post-quantum key exchange, which
        // rustls flags as deprecated; the link is pinned and NetBird-only.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| HubError::Invalid(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned {
                fp: fp.to_ascii_lowercase(),
                provider,
            }))
            .with_no_client_auth();
        let http = reqwest::Client::builder()
            .no_proxy()
            .https_only(true)
            .use_preconfigured_tls(tls)
            .user_agent(format!(
                "Pulse/{} (personal use)",
                env!("CARGO_PKG_VERSION")
            ))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| HubError::Invalid(e.to_string()))?;
        Ok(Self { http, base, token })
    }

    fn url(&self, path: &str) -> reqwest::Url {
        let mut u = self.base.clone();
        u.set_path(path);
        u
    }

    async fn send<T: serde::de::DeserializeOwned>(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<T, HubError> {
        self.send_limited(req, PAGE_BYTES).await
    }

    async fn send_limited<T: serde::de::DeserializeOwned>(
        &self,
        req: reqwest::RequestBuilder,
        max_bytes: usize,
    ) -> Result<T, HubError> {
        let req = match &self.token {
            Some(t) => req.bearer_auth(t),
            None => req,
        };
        let res = req.send().await.map_err(classify)?;
        match res.status().as_u16() {
            200 => {
                let body = limited(res, max_bytes).await?;
                serde_json::from_slice(&body).map_err(|_| {
                    HubError::Invalid(
                        "The hub's answer couldn't be read. Update Pulse or the hub.".into(),
                    )
                })
            }
            401 | 403 => Err(HubError::Auth),
            s => Err(HubError::Http(s)),
        }
    }

    /// Optional catalogue on the paired hub. Keep queries out of URLs and
    /// leave time for direct Open Food Facts fallback if the hub is offline.
    pub async fn food_lookup(&self, barcode: &str) -> Result<Option<FoodData>, HubError> {
        let code =
            crate::off::normalise_barcode(barcode).map_err(|e| HubError::Invalid(e.to_string()))?;
        let req = self
            .http
            .post(self.url("/v1/foods/lookup"))
            .timeout(Duration::from_secs(2))
            .json(&serde_json::json!({ "barcode": code }));
        let item: Option<FoodData> = self.send_limited(req, 8 << 10).await?;
        item.map(|food| checked_product(&food, Some(&code)))
            .transpose()
    }

    pub async fn food_search(&self, q: &str) -> Result<Vec<FoodData>, HubError> {
        let q = q.trim();
        if q.chars().count() < 2 || q.len() > 512 {
            return Ok(Vec::new());
        }
        let req = self
            .http
            .post(self.url("/v1/foods/search"))
            .timeout(Duration::from_secs(2))
            .json(&serde_json::json!({ "q": q }));
        let page: Vec<FoodData> = self.send_limited(req, 128 << 10).await?;
        Ok(page
            .iter()
            .take(20)
            .filter_map(|f| checked_product(f, None).ok())
            .collect())
    }

    pub async fn pair(&self, code: &str, device_name: &str) -> Result<PairReply, HubError> {
        let body = PairRequest {
            code: code.into(),
            device_name: device_name.into(),
        };
        self.send(self.http.post(self.url("/v1/pair")).json(&body))
            .await
    }

    /// Reports this phone's non-secret settings (time zone, currency, ...) so Wren can read them.
    pub async fn push_settings(&self, settings: &[(String, String)]) -> Result<(), HubError> {
        let req = self.http.post(self.url("/v1/settings")).json(settings);
        let req = match &self.token {
            Some(t) => req.bearer_auth(t),
            None => req,
        };
        match req.send().await.map_err(classify)?.status().as_u16() {
            200 | 204 => Ok(()),
            401 | 403 => Err(HubError::Auth),
            s => Err(HubError::Http(s)),
        }
    }

    /// Wren's messages newer than `after` (the WorkManager catch-up path).
    pub async fn messages(&self, after: i64) -> Result<Vec<WrenMessage>, HubError> {
        let mut u = self.url("/v1/messages");
        u.query_pairs_mut().append_pair("after", &after.to_string());
        self.send(self.http.get(u)).await
    }

    pub async fn answer(&self, id: i64, a: &WrenAnswer) -> Result<(), HubError> {
        let req = self
            .http
            .post(self.url(&format!("/v1/messages/{id}/answer")))
            .json(a);
        let req = match &self.token {
            Some(t) => req.bearer_auth(t),
            None => req,
        };
        match req.send().await.map_err(classify)?.status().as_u16() {
            200 | 204 => Ok(()),
            401 | 403 => Err(HubError::Auth),
            s => Err(HubError::Http(s)),
        }
    }

    /// Opens the SSE stream of Wren's messages after `after` (the foreground service's path).
    pub async fn stream(&self, after: i64) -> Result<MessageStream, HubError> {
        let mut u = self.url("/v1/messages/stream");
        u.query_pairs_mut().append_pair("after", &after.to_string());
        self.sse(u, 64 * 1024).await
    }

    async fn sse(&self, u: reqwest::Url, cap: usize) -> Result<MessageStream, HubError> {
        // The client's 60 s total timeout would cut the stream; idle is caught in `next` instead.
        let mut req = self.http.get(u).timeout(Duration::from_secs(6 * 3600));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let res = within(STREAM_START, req.send()).await?.map_err(classify)?;
        match res.status().as_u16() {
            200 => Ok(MessageStream {
                res,
                buf: Vec::new(),
                cap,
            }),
            s => Err(refused(s, res).await),
        }
    }

    /// Sends with the token and reads a JSON reply.
    async fn ask<T: serde::de::DeserializeOwned>(
        &self,
        req: reqwest::RequestBuilder,
    ) -> Result<T, HubError> {
        let body = limited(self.answered(req).await?, PAGE_BYTES).await?;
        serde_json::from_slice(&body)
            .map_err(|_| HubError::Invalid("Bad reply from the hub.".into()))
    }

    /// Sends with the token. A 2xx is the reply; otherwise the hub's own message where it gave
    /// one, and an answered card's 409 carries the card as it is now.
    async fn answered(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response, HubError> {
        let req = match &self.token {
            Some(t) => req.bearer_auth(t),
            None => req,
        };
        let res = req.send().await.map_err(classify)?;
        match res.status().as_u16() {
            200..=299 => Ok(res),
            409 => {
                let v = error_json(res, CHAT_EVENT_CAP).await.unwrap_or_default();
                Err(match (v["error"].as_str(), ApprovalCard::deserialize(&v)) {
                    (_, Ok(c)) => HubError::Conflict(Box::new(c)),
                    (Some(m), _) => HubError::Said(409, m.chars().take(300).collect()),
                    _ => HubError::Http(409),
                })
            }
            s => Err(refused(s, res).await),
        }
    }

    /// A hub URL ending in an id, which is encoded.
    fn url_id(&self, path: &str, id: &str) -> Result<reqwest::Url, HubError> {
        let mut u = self.url(path);
        u.path_segments_mut()
            .map_err(|_| HubError::Invalid("Bad hub address.".into()))?
            .push(id);
        Ok(u)
    }

    /// Sends the owner's message to Wren. Returns its entry id; a full queue is `Said(503, …)`.
    pub async fn chat_send(&self, r: &SendRequest) -> Result<i64, HubError> {
        let req = self.http.post(self.url("/v1/chat/send")).json(r);
        Ok(self.ask::<EntryId>(req).await?.id)
    }

    /// One page of a conversation, oldest first: after `after` (preceded by older entries that
    /// can still change), or with `after` 0 the newest, or the newest before `before`.
    pub async fn chat_log(
        &self,
        conversation: &str,
        after: i64,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Result<Vec<ChatEntry>, HubError> {
        let mut u = self.url("/v1/chat/log");
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("conversation", conversation)
                .append_pair("after", &after.to_string());
            if let Some(b) = before {
                q.append_pair("before", &b.to_string());
            }
            if let Some(l) = limit {
                q.append_pair("limit", &l.to_string());
            }
        }
        self.ask(self.http.get(u)).await
    }

    /// Opens the live chat: a replay of `conversation` after `after` (open older entries and
    /// every pending card included), then live changes in every conversation.
    pub async fn chat_stream(
        &self,
        conversation: &str,
        after: i64,
    ) -> Result<ChatStream, HubError> {
        let mut u = self.url("/v1/chat/stream");
        u.query_pairs_mut()
            .append_pair("v", "2")
            .append_pair("conversation", conversation)
            .append_pair("after", &after.to_string());
        Ok(ChatStream(self.sse(u, CHAT_EVENT_CAP).await?))
    }

    pub async fn conversations(&self) -> Result<Vec<Conversation>, HubError> {
        self.ask(self.http.get(self.url("/v1/conversations"))).await
    }

    pub async fn conversation_create(&self, c: &ConversationNew) -> Result<Conversation, HubError> {
        self.ask(self.http.post(self.url("/v1/conversations")).json(c))
            .await
    }

    pub async fn conversation_update(
        &self,
        id: &str,
        p: &ConversationPatch,
    ) -> Result<Conversation, HubError> {
        let u = self.url_id("/v1/conversations", id)?;
        self.ask(self.http.patch(u).json(p)).await
    }

    /// `Said(409, …)` while Wren works in it or a card in it is open.
    pub async fn conversation_delete(&self, id: &str) -> Result<(), HubError> {
        let u = self.url_id("/v1/conversations", id)?;
        self.answered(self.http.delete(u)).await.map(|_| ())
    }

    pub async fn chat_search(&self, text: &str) -> Result<Vec<ChatHit>, HubError> {
        let mut u = self.url("/v1/chat/search");
        u.query_pairs_mut().append_pair("q", text);
        self.ask(self.http.get(u)).await
    }

    /// AI providers connected to the hub (cloud mode). Keys are never returned.
    pub async fn providers(&self) -> Result<Vec<CloudProvider>, HubError> {
        self.ask(self.http.get(self.url("/v1/providers"))).await
    }

    /// Connects, replaces or (with no model) removes a provider.
    pub async fn provider_set(&self, p: &CloudProvider) -> Result<Vec<CloudProvider>, HubError> {
        self.ask(self.http.post(self.url("/v1/providers")).json(p))
            .await
    }

    pub async fn finance_server(&self) -> Result<FinanceServer, HubError> {
        self.ask(self.http.get(self.url("/v1/finance-server")))
            .await
    }

    /// The hub imports from it before saving, so this can take a while.
    pub async fn finance_server_set(&self, s: &FinanceServer) -> Result<FinanceServer, HubError> {
        self.ask(
            self.http
                .post(self.url("/v1/finance-server"))
                .timeout(Duration::from_secs(120))
                .json(s),
        )
        .await
    }

    pub async fn chat_models(&self) -> Result<Vec<ChatModel>, HubError> {
        self.ask(self.http.get(self.url("/v1/chat/models"))).await
    }

    /// Stops the reply being written. False if there was none.
    pub async fn chat_stop(&self, conversation: &str) -> Result<bool, HubError> {
        #[derive(Deserialize)]
        struct Reply {
            stopped: bool,
        }
        let body = serde_json::json!({ "conversation_id": conversation });
        let req = self.http.post(self.url("/v1/chat/stop")).json(&body);
        Ok(self.ask::<Reply>(req).await?.stopped)
    }

    /// Answers the last message again, edited if `r.text` is set. Returns that message's id.
    pub async fn chat_regenerate(&self, r: &RegenerateRequest) -> Result<i64, HubError> {
        let req = self.http.post(self.url("/v1/chat/regenerate")).json(r);
        Ok(self.ask::<EntryId>(req).await?.id)
    }

    /// Uploads a file (25 MB at most) for a later [`Self::chat_send`].
    pub async fn file_put(
        &self,
        name: &str,
        mime: &str,
        bytes: Vec<u8>,
    ) -> Result<ChatFile, HubError> {
        let name: String = name.bytes().map(|b| format!("%{b:02X}")).collect();
        let req = self
            .http
            .post(self.url("/v1/chat/files"))
            .timeout(TRANSFER)
            .header("x-file-name", name)
            .header("content-type", mime)
            .body(bytes);
        self.ask(req).await
    }

    /// Only a paired hub file id may reach the programme preview. Limit the
    /// response as it arrives, even if an attachment reported a smaller size.
    pub async fn programme_attachment(&self, id: &str) -> Result<Vec<u8>, HubError> {
        if id.len() != 36 || uuid::Uuid::parse_str(id).is_err() {
            return Err(HubError::Invalid(
                "Choose a programme attachment from chat.".into(),
            ));
        }
        let url = self.url_id("/v1/chat/files", id)?;
        let (_, data) = self
            .bytes(
                self.http.get(url).timeout(TRANSFER),
                crate::MAX_PROGRAM_FILE_BYTES,
            )
            .await?;
        Ok(data)
    }

    /// A chat file's type and bytes.
    pub async fn file_get(&self, id: &str) -> Result<(String, Vec<u8>), HubError> {
        let u = self.url_id("/v1/chat/files", id)?;
        self.bytes(self.http.get(u).timeout(TRANSFER), FILE_BYTES)
            .await
    }

    /// The words in a recording (`audio/*`, 10 MB at most).
    pub async fn voice_stt(&self, mime: &str, audio: Vec<u8>) -> Result<String, HubError> {
        #[derive(Deserialize)]
        struct Reply {
            text: String,
        }
        let req = self
            .http
            .post(self.url("/v1/voice/stt"))
            .timeout(TRANSFER)
            .header("content-type", mime)
            .body(audio);
        Ok(self.ask::<Reply>(req).await?.text)
    }

    /// Wren's voice saying `text`: the audio's type and bytes.
    pub async fn voice_tts(&self, text: &str) -> Result<(String, Vec<u8>), HubError> {
        let body = serde_json::json!({ "text": text });
        let req = self.http.post(self.url("/v1/voice/tts")).json(&body);
        self.bytes(req.timeout(TRANSFER), PAGE_BYTES).await
    }

    async fn bytes(
        &self,
        req: reqwest::RequestBuilder,
        limit: usize,
    ) -> Result<(String, Vec<u8>), HubError> {
        let res = self.answered(req).await?;
        let mime = res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();
        Ok((mime, limited(res, limit).await?))
    }

    /// Answers a card: `approve`, `deny` or `detail` (with `text`). A card answered first
    /// elsewhere comes back as [`HubError::Conflict`].
    pub async fn answer_approval(
        &self,
        id: &str,
        choice: &str,
        text: Option<&str>,
    ) -> Result<ApprovalCard, HubError> {
        self.answer_card(id, choice, text, None).await
    }

    /// The same answer from a notification, with the digest of the text it showed: the hub
    /// refuses (412) when the card is not that text.
    pub async fn answer_card(
        &self,
        id: &str,
        choice: &str,
        text: Option<&str>,
        digest: Option<&str>,
    ) -> Result<ApprovalCard, HubError> {
        let mut u = self.url_id("/v1/approvals", id)?;
        u.path_segments_mut()
            .map_err(|_| HubError::Invalid("Bad hub address.".into()))?
            .push("answer");
        let mut body = serde_json::json!({ "choice": choice, "text": text });
        if let Some(d) = digest {
            body["digest"] = d.into();
        }
        self.ask(self.http.post(u).json(&body)).await
    }

    /// One card as it is now (a notification checks that it is still open).
    pub async fn approval_card(&self, id: &str) -> Result<ApprovalCard, HubError> {
        let u = self.url_id("/v1/approvals", id)?;
        self.ask(self.http.get(u)).await
    }

    pub async fn wren_access(&self) -> Result<serde_json::Value, HubError> {
        self.ask(self.http.get(self.url("/v1/ops/access"))).await
    }

    /// Reads the emergency stop (`None`) or turns it on or off. Returns whether it is on.
    pub async fn ops_stop(&self, on: Option<bool>) -> Result<bool, HubError> {
        #[derive(serde::Deserialize)]
        struct Stop {
            on: bool,
        }
        let u = self.url("/v1/ops/stop");
        let req = match on {
            None => self.http.get(u),
            Some(on) => self.http.post(u).json(&serde_json::json!({ "on": on })),
        };
        Ok(self.ask::<Stop>(req).await?.on)
    }

    pub async fn health(&self) -> Result<HubHealth, HubError> {
        self.send(self.http.get(self.url("/v1/health"))).await
    }

    pub async fn push(&self, req: &PushRequest) -> Result<PushReply, HubError> {
        self.send(self.http.post(self.url("/v1/sync/push")).json(req))
            .await
    }

    pub async fn pull(&self, since: i64, limit: u32) -> Result<PullReply, HubError> {
        let mut u = self.url("/v1/sync/pull");
        u.query_pairs_mut()
            .append_pair("since", &since.to_string())
            .append_pair("limit", &limit.to_string());
        self.send(self.http.get(u)).await
    }
}

fn with<T>(db: &Mutex<Db>, f: impl FnOnce(&mut Db) -> Result<T, Error>) -> Result<T, HubError> {
    let mut g = db
        .lock()
        .map_err(|_| HubError::Invalid("The database is busy. Try again.".into()))?;
    Ok(f(&mut g)?)
}

fn cursor(db: &mut Db, key: &str) -> Result<i64, Error> {
    Ok(db
        .sync_state(key)?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0))
}

fn select_sync_hub(db: &mut Db, hub: &str) -> Result<(), Error> {
    if hub.is_empty() {
        return Err(Error::Invalid(
            "The hub did not identify its database.".into(),
        ));
    }
    let valid_cursor = |key| -> Result<bool, Error> {
        Ok(db
            .sync_state(key)?
            .is_some_and(|s| s.parse::<i64>().is_ok_and(|v| v >= 0 && s == v.to_string())))
    };
    if db.sync_state(HUB_DB)?.as_deref() != Some(hub)
        || !valid_cursor(PUSHED)?
        || !valid_cursor(PULLED)?
    {
        // A crash between separate writes could leave the new identity with
        // an old cursor, permanently skipping local changes or remote rows.
        db.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2), (?3, '0'), (?4, '0')
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            rusqlite::params![HUB_DB, hub, PUSHED, PULLED],
        )?;
    }
    Ok(())
}

fn commit_sync_page(
    db: &mut Db,
    hub: &str,
    reply_hub: &str,
    rows: &[pulse_types::SyncRow],
    since: i64,
    (key, previous, next): (&str, i64, i64),
) -> Result<pulse_types::ApplyReport, Error> {
    let changed = || Error::Invalid("Sync changed while waiting for the hub. Retry sync.".into());
    if hub != reply_hub
        || next < previous
        || (key == PULLED && next == previous && !rows.is_empty())
    {
        return Err(changed());
    }
    db.sync_apply_with_checkpoint(rows, hub, since, |tx| {
        // A background worker may have synced or switched hubs in the meantime.
        let updated = tx.execute(
            "UPDATE settings SET value = ?1 WHERE key = ?2 AND value = ?3
             AND (SELECT value FROM settings WHERE key = ?4) = ?5",
            rusqlite::params![next.to_string(), key, previous.to_string(), HUB_DB, hub],
        )?;
        if updated != 1 {
            return Err(changed());
        }
        Ok(())
    })
}

/// A settings key that might hold a secret. Such keys never leave the phone, and the hub
/// refuses them too. Secrets live in Keystore, so this is a second line of defence.
pub fn is_secret_key(k: &str) -> bool {
    // Dotted, hyphenated and snake_case settings must follow the same rule.
    let k: String = k
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    [
        "password",
        "passphrase",
        "secret",
        "token",
        "apikey",
        "private",
        "authorization",
        "cookie",
        "credential",
    ]
    .iter()
    .any(|w| k.contains(w))
}

/// Local changes the hub hasn't had yet.
pub fn hub_pending(db: &Mutex<Db>) -> Result<bool, HubError> {
    with(db, |d| Ok(d.sync_head()? > cursor(d, PUSHED)?))
}

/// How many items wait to be sent to the hub.
pub fn hub_queued(db: &Mutex<Db>) -> Result<u32, HubError> {
    with(db, |d| {
        let hub = d.sync_state(HUB_DB)?.unwrap_or_default();
        let (mut since, mut n) = (cursor(d, PUSHED)?, 0);
        loop {
            let b = d.sync_changes(since, &hub, PAGE)?;
            n += b.rows.len() as u32;
            since = b.upto;
            if !b.more {
                return Ok(n);
            }
        }
    })
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct HubSyncReport {
    pub pushed: u32,
    pub pulled: u32,
    pub conflicts: u32,
}

/// One full round: push local changes, then pull the hub's. Cursors are saved after every
/// page, so an interrupted sync resumes where it stopped.
pub async fn hub_sync(db: &Mutex<Db>, c: &HubClient) -> Result<HubSyncReport, HubError> {
    let mut r = HubSyncReport::default();
    let h = c.health().await?;
    if h.schema != crate::SCHEMA_VERSION {
        return Err(HubError::Invalid(if h.schema < crate::SCHEMA_VERSION {
            "Wren's hub is older than this app. Update pulse-hub on the server.".into()
        } else {
            "Wren's hub is newer than this app. Update Pulse.".into()
        }));
    }
    let hub = h.hub_db_id;
    with(db, |d| select_sync_hub(d, &hub))?;
    loop {
        let (pushed, pulled, b): (i64, i64, SyncBatch) = with(db, |d| {
            let (p, q) = (cursor(d, PUSHED)?, cursor(d, PULLED)?);
            Ok((p, q, d.sync_changes(p, &hub, PAGE)?))
        })?;
        let reply = c
            .push(&PushRequest {
                rows: b.rows.clone(),
                since: pulled,
            })
            .await?;
        with(db, |d| {
            commit_sync_page(
                d,
                &hub,
                &reply.hub_db_id,
                &reply.kept,
                pushed,
                (PUSHED, pushed, b.upto),
            )
        })?;
        r.pushed += b.rows.len() as u32;
        r.conflicts += reply.conflicts;
        if !b.more {
            break;
        }
    }
    loop {
        let pulled = with(db, |d| cursor(d, PULLED))?;
        let reply = c.pull(pulled, PAGE).await?;
        if reply.batch.more && reply.batch.upto <= pulled {
            return Err(HubError::Invalid(
                "The hub returned a stalled sync page.".into(),
            ));
        }
        let rep = with(db, |d| {
            let pushed = cursor(d, PUSHED)?;
            commit_sync_page(
                d,
                &hub,
                &reply.hub_db_id,
                &reply.batch.rows,
                pushed,
                (PULLED, pulled, reply.batch.upto),
            )
        })?;
        r.pulled += rep.applied + rep.merged;
        r.conflicts += rep.conflicts;
        if !reply.batch.more {
            break;
        }
    }
    Ok(r)
}

#[cfg(test)]
mod sync_page_tests {
    use super::*;

    #[test]
    fn a_hub_switch_resets_both_cursors_or_neither() {
        let mut d = Db::open_in_memory().unwrap();
        select_sync_hub(&mut d, "first").unwrap();
        d.set_sync_state(PUSHED, "10").unwrap();
        d.set_sync_state(PULLED, "20").unwrap();
        d.conn
            .execute_batch(
                "CREATE TEMP TRIGGER fail_reset BEFORE UPDATE OF value ON settings
             WHEN NEW.key = 'sync.pulled' BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
            )
            .unwrap();
        assert!(select_sync_hub(&mut d, "second").is_err());
        assert_eq!(d.sync_state(HUB_DB).unwrap().as_deref(), Some("first"));
        assert_eq!(cursor(&mut d, PUSHED).unwrap(), 10);
        assert_eq!(cursor(&mut d, PULLED).unwrap(), 20);
        d.conn.execute_batch("DROP TRIGGER fail_reset").unwrap();
        select_sync_hub(&mut d, "second").unwrap();
        assert_eq!(cursor(&mut d, PUSHED).unwrap(), 0);
        assert_eq!(cursor(&mut d, PULLED).unwrap(), 0);
    }

    #[test]
    fn rejected_or_stale_pages_do_not_advance_the_cursor() {
        let mut d = Db::open_in_memory().unwrap();
        select_sync_hub(&mut d, "hub").unwrap();
        let bad = pulse_types::SyncRow {
            entity: "settings".into(),
            id: "ignored".into(),
            source: "ui".into(),
            row: Default::default(),
        };
        assert!(commit_sync_page(&mut d, "hub", "hub", &[bad], 0, (PULLED, 0, 5)).is_err());
        assert_eq!(cursor(&mut d, PULLED).unwrap(), 0);
        assert!(commit_sync_page(&mut d, "hub", "other", &[], 0, (PUSHED, 0, 5)).is_err());
        assert_eq!(cursor(&mut d, PUSHED).unwrap(), 0);
        commit_sync_page(&mut d, "hub", "hub", &[], 0, (PULLED, 0, 5)).unwrap();
        assert!(commit_sync_page(&mut d, "hub", "hub", &[], 0, (PULLED, 0, 2)).is_err());
        assert!(commit_sync_page(&mut d, "hub", "hub", &[], 0, (PULLED, 5, 4)).is_err());
        assert_eq!(cursor(&mut d, PULLED).unwrap(), 5);
        select_sync_hub(&mut d, "other").unwrap();
        assert!(commit_sync_page(&mut d, "hub", "hub", &[], 0, (PULLED, 0, 2)).is_err());
        assert_eq!(cursor(&mut d, PULLED).unwrap(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_checks_the_exact_pack_and_nutrients() {
        let pouch = "5025840005294";
        let mut food = FoodData {
            barcode: Some(pouch.into()),
            name: "Strawberry protein pouch".into(),
            brand: None,
            serving_g: Some(200.0),
            per_100g: Default::default(),
        };
        food.per_100g.protein = Some(12.4);
        assert_eq!(
            checked_product(&food, Some("05025840005294")).unwrap(),
            food
        );
        assert!(checked_product(&food, Some("5025840005256")).is_err());
        food.per_100g.protein = Some(124.0);
        assert!(checked_product(&food, Some(pouch)).is_err());
        food.per_100g.protein = None;
        food.barcode = Some("5025840005295".into());
        assert!(checked_product(&food, None).is_err());
        food.barcode = None;
        assert!(checked_product(&food, None).is_err());
    }

    #[test]
    fn event_limit_is_per_frame_and_independent_of_chunk_boundaries() {
        for sep in ["\n\n", "\r\n\r\n"] {
            let frame = format!("data: a{sep}");
            let two = frame.repeat(2);
            for split in 0..frame.len() {
                assert_eq!(event_end(&two.as_bytes()[..split], 0, 7).unwrap(), None);
                assert_eq!(
                    event_end(two.as_bytes(), split, 7).unwrap(),
                    Some(frame.len())
                );
                assert!(event_end(two.as_bytes(), split, 6).is_err());
            }
        }
        assert!(event_end(b"12345678901", 0, 7).is_err());
    }

    #[test]
    fn credential_settings_are_local_regardless_of_separators() {
        for name in [
            "API-Key",
            "api_key",
            "provider.api.key",
            "accessTOKEN",
            "db.pass_phrase",
            "session.cookie",
            "authorization",
            "PRIVATE_KEY",
        ] {
            assert!(is_secret_key(name), "{name}");
        }
        for name in ["theme", "calendar.id", "news.topics"] {
            assert!(!is_secret_key(name), "{name}");
        }
    }

    #[test]
    fn pairing_debug_does_not_repeat_the_qr() {
        let p = Pairing {
            url: "private-url".into(),
            code: "private-code".into(),
            fingerprint: "private-pin".into(),
        };
        assert!(!format!("{p:?}").contains("private"));
    }

    #[tokio::test]
    async fn a_stream_that_never_starts_gives_up() {
        let r = within(Duration::from_millis(20), std::future::pending::<()>()).await;
        assert!(matches!(r, Err(HubError::Offline)));
    }

    #[tokio::test]
    async fn a_slow_server_and_a_missing_hub_are_told_apart() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap(); // accepts, never answers
        let url = format!("http://{}/", l.local_addr().unwrap());
        let get = async || {
            // As in `HubClient::new`: connecting has its own, shorter limit.
            let c = reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(Duration::from_millis(300))
                .timeout(Duration::from_millis(900))
                .build()
                .unwrap();
            classify(c.get(&url).send().await.unwrap_err())
        };
        assert_eq!(get().await, HubError::Slow);
        // The link breaks after the request went out: it may have been carried out.
        let taken = l.try_clone().unwrap();
        let cut = std::thread::spawn(move || {
            use std::io::Read;
            // The first connection is the one above that never got its answer.
            for _ in 0..2 {
                let (mut c, _) = taken.accept().unwrap();
                let _ = c.read(&mut [0; 512]);
            }
        });
        assert_eq!(get().await, HubError::Slow);
        cut.join().unwrap();
        drop(l);
        // Windows retries a refused connection for longer than the limit for connecting.
        assert!(matches!(get().await, HubError::Down | HubError::Offline));
    }

    #[test]
    fn stored_endpoints_are_checked_before_sending_tokens() {
        for url in [
            "http://100.64.0.10/",
            "https://example.org/",
            "https://100.64.0.10/?bad",
            "https://100.64.0.10/../",
        ] {
            assert!(HubClient::new(url, &"aa".repeat(32), None).is_err());
        }
        assert!(HubClient::new("https://100.64.0.10/", "bad", None).is_err());
    }
    #[test]
    fn pairing_uri_round_trips_and_rejects_junk() {
        let fp = "ab".repeat(32);
        let s = pairing_uri("https://100.64.0.10:8870/", &fp, "K7Q2M9XW3T");
        let p = parse_pairing(&s).unwrap();
        // The emulator's dev hub, in debug builds only.
        assert_eq!(
            parse_pairing(&pairing_uri("https://10.0.2.2:8870/", &fp, "A")).is_ok(),
            cfg!(debug_assertions)
        );
        assert_eq!(p.url, "https://100.64.0.10:8870/");
        assert_eq!(
            (p.fingerprint.as_str(), p.code.as_str()),
            (fp.as_str(), "K7Q2M9XW3T")
        );
        for bad in [
            "https://example.org",
            &pairing_uri("http://100.64.0.10:8870/", &fp, "A"),
            &pairing_uri("https://100.64.0.10:8870/x", &fp, "A"),
            &pairing_uri("https://100.64.0.10:8870/", "abc", "A"),
            &pairing_uri("https://100.64.0.10:8870/", &fp, "A B"),
            &format!("{s}&x=1"),
            &format!("{s}&c=SECOND"),
            &format!("{s}&f={fp}"),
            &format!("{s}&u=https://100.64.0.10/"),
            &pairing_uri("https://user@100.64.0.10/", &fp, "A"),
            &pairing_uri("https://100.64.0.10/#hidden", &fp, "A"),
            &pairing_uri("https://100.64.0.10:0/", &fp, "A"),
            // Not on NetBird: never.
            &pairing_uri("https://example.org/", &fp, "A"),
            &pairing_uri("https://8.8.8.8/", &fp, "A"),
            &pairing_uri("https://100.128.0.1/", &fp, "A"),
            &pairing_uri("https://192.168.1.2:8870/", &fp, "A"),
            &pairing_uri("https://[::1]:8870/", &fp, "A"),
        ] {
            assert!(parse_pairing(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn chat_events_parse_and_unknown_ones_are_skipped() {
        let get = |n: &str, d: &str| chat_event(n, d).map(|r| r.unwrap());
        // As hubs before v2 send it.
        assert_eq!(
            get("delta", r#"{"id":3,"text":"hi"}"#),
            Some(ChatLive::Delta {
                id: 3,
                text: "hi".into(),
                conversation_id: "main".into()
            })
        );
        assert_eq!(
            get("removed", r#"{"conversation_id":"c","ids":[4]}"#),
            Some(ChatLive::Removed {
                conversation_id: "c".into(),
                ids: vec![4]
            })
        );
        let tool = r#"{"conversation_id":"c","entry_id":4,"tool":{"call_id":"t","name":"web","preview":"","state":"running","started_at":"x","ended_at":null,"result":null}}"#;
        assert!(matches!(
            get("tool", tool),
            Some(ChatLive::Tool { entry_id: 4, .. })
        ));
        let conv = r#"{"id":"c","title":"Jobs","kind":"cron","model":null,"provider":null,"effort":null,"pinned_at":null,"last_entry_at":null,"created_at":"x"}"#;
        assert!(matches!(
            get("conversation", conv),
            Some(ChatLive::Conversation { conversation }) if conversation.kind == "cron"
        ));
        assert_eq!(get("from_the_future", "{}"), None);
        assert!(chat_event("entry", "{}").unwrap().is_err());
    }

    #[test]
    fn peek_setting_reads_without_writing() {
        let p = std::env::temp_dir().join(format!("pulse-peek-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&p);
        assert_eq!(peek_setting(&p, "hub.url"), None); // no file: nothing, and none created
        assert!(!p.exists());
        let mut d = Db::open(&p).unwrap();
        d.set_sync_state("hub.url", "https://100.64.0.10:8870/")
            .unwrap();
        d.set_sync_state("hub.fp", "").unwrap();
        assert_eq!(
            peek_setting(&p, "hub.url").as_deref(),
            Some("https://100.64.0.10:8870/")
        );
        assert_eq!(peek_setting(&p, "hub.fp"), None);
        drop(d);
        let _ = std::fs::remove_file(&p);
    }
}
