//! Client for Hermes's runs API (Wren's brain) on 127.0.0.1:8642.
//!
//! Wire facts, checked live against Hermes 1.0.2 on 2026-12-19:
//! - `POST /v1/runs` `{input, session_id, instructions?, model?}` -> 202 `{run_id}`. Hermes returns
//!   no session id, so the hub makes one. `input` is a string, or `[{role, content: [parts]}]` with
//!   `text` and `image_url` parts. `instructions` add to the system prompt, for that run only. An
//!   unknown model is accepted silently. `Idempotency-Key` gives the same run back for 24 hours.
//!   `conversation_history` replaces the session's for one run and is never stored: not used.
//! - `GET /v1/runs/{id}/events` is SSE: `id:` (from 0) + `data:` JSON frames with an `event` name.
//!   It replays from the start, or after `Last-Event-ID`; then `: stream closed`.
//! - `message.delta` (`delta`); `tool.started` (`tool`, `preview`, `tool_call_id`) and
//!   `tool.completed` (the same, `error: bool`); `approval.request` (`request_id` or `prompt_id`,
//!   `command`, `description`, `execution_generation`); `clarify.request` (`prompt_id`,
//!   `execution_generation`, `question`); and terminal `run.completed` (`output`), `run.failed`,
//!   `run.cancelled`, `run.interrupted` (optional `error`).
//! - Never seen live, so read leniently: `tool.failed`, `subagent.*`, `run.queued`,
//!   `message.interim`, `reasoning.available`.
//! - `GET /v1/runs/{id}`: `status` and `output`. `POST /v1/runs/{id}/stop`: then `run.cancelled`.
//! - `POST /v1/runs/{id}/approval` `{choice: once|deny, request_id, execution_generation}`; only
//!   those two choices, and Hermes answers 400 without the generation.
//! - `POST /v1/runs/{id}/clarify` `{request_id, execution_generation, answer}`, exactly these keys.
//!
//! The key is read from a file, sent only as a bearer header, and never put in an error string.

use futures_util::Stream;
use pulse_types::ChatModel;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);
const IDLE: Duration = Duration::from_secs(60);
/// Pause between looks at a run whose stream broke.
const PAUSE: Duration = Duration::from_secs(5);
/// Failed looks in a row before a run counts as lost.
const TRIES: u32 = 8;
/// The hub lost the events stream; the run itself may still be waiting on Hermes.
pub const LOST: &str = "lost connection to Wren";
/// Hermes doesn't know the run (any more), so nothing waits there.
pub const GONE: &str = "Wren was restarted and lost this reply";

pub struct Hermes {
    pub(crate) cloud: Option<crate::cloud::Cloud>,
    base: String,
    key: String,
    http: reqwest::Client,
    idle: Duration,
}

impl std::fmt::Debug for Hermes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hermes")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunEvent {
    Delta(String),
    /// A whole message in the middle of a run; its deltas may have come already.
    Interim(String),
    /// A tool call or subagent started or ended. All text went through [`tidy`].
    Tool {
        call_id: String,
        name: String,
        preview: String,
        /// running, done or failed
        state: &'static str,
        result: Option<String>,
    },
    /// `queued` or `reasoning`, until the next event. Never the reasoning itself.
    Status(&'static str),
    Approval {
        request_id: String,
        command: String,
        description: String,
        generation: Option<i64>,
    },
    Clarify {
        request_id: String,
        question: String,
        generation: i64,
    },
    Finished {
        ok: bool,
        error: Option<String>,
        output: Option<String>,
    },
    Other,
}

const GATEWAY_LIMIT: usize = 8 << 20;

async fn gateway_json(response: reqwest::Response) -> Result<Value, String> {
    let body = pulse_core::http_body::read(response, GATEWAY_LIMIT)
        .await
        .map_err(|_| "Wren's reply was incomplete or too large".to_owned())?;
    // A successful stop can have an empty body.
    Ok(serde_json::from_slice(&body).unwrap_or(Value::Null))
}

impl Hermes {
    pub fn cloud_only(dir: &Path) -> Result<Self, String> {
        let cloud = crate::cloud::Cloud::read(dir)?;
        Ok(Self {
            cloud: Some(cloud),
            base: String::new(),
            key: String::new(),
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "client unavailable")?,
            idle: IDLE,
        })
    }

    pub fn new(base: &str, key_file: &Path) -> Result<Hermes, String> {
        let endpoint = reqwest::Url::parse(base).map_err(|_| "Invalid local gateway URL")?;
        if !matches!(endpoint.scheme(), "http" | "https")
            || !matches!(
                endpoint.host_str(),
                Some("127.0.0.1" | "[::1]" | "localhost")
            )
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err("Use a loopback Hermes gateway URL without credentials".into());
        }
        let key = std::fs::read_to_string(key_file)
            .map_err(|e| format!("cannot read Hermes key file: {}", e.kind()))?
            .trim()
            .to_string();
        if key.is_empty() {
            return Err("Hermes key file is empty".into());
        }
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| "http client".to_string())?;
        Ok(Hermes {
            cloud: None,
            base: base.trim_end_matches('/').to_string(),
            key,
            http,
            idle: IDLE,
        })
    }

    /// Errors carry the status or a fixed phrase only: reqwest errors can embed the URL.
    async fn post(&self, path: &str, body: Value) -> Result<Value, String> {
        let r = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(&self.key)
            .timeout(TIMEOUT)
            .json(&body)
            .send()
            .await
            .map_err(|_| "cannot reach Wren".to_string())?;
        if !r.status().is_success() {
            return Err(format!("Wren answered HTTP {}", r.status().as_u16()));
        }
        gateway_json(r).await
    }

    /// Idle limit between chunks of the events stream (Hermes keeps alive every 10 s).
    pub fn with_idle(mut self, d: Duration) -> Self {
        self.idle = d;
        self
    }

    async fn get(&self, path: &str) -> Result<(u16, Value), String> {
        let r = self
            .http
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.key)
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(|_| "cannot reach Wren".to_string())?;
        let code = r.status().as_u16();
        Ok((code, gateway_json(r).await?))
    }

    /// Starts a run and returns its id. `key` is the turn's: asking again with it, after a reply
    /// that got lost, gives the same run instead of a second one.
    pub async fn start(&self, key: &str, body: &Value) -> Result<String, String> {
        let ask = || {
            self.http
                .post(format!("{}/v1/runs", self.base))
                .bearer_auth(&self.key)
                .header("Idempotency-Key", key)
                .timeout(TIMEOUT)
                .json(body)
                .send()
        };
        let r = match ask().await {
            Ok(r) => r,
            Err(_) => ask().await.map_err(|_| "cannot reach Wren".to_string())?,
        };
        if !r.status().is_success() {
            return Err(format!("Wren answered HTTP {}", r.status().as_u16()));
        }
        let v = gateway_json(r).await?;
        match v["run_id"].as_str() {
            // It goes into paths.
            Some(id)
                if !id.is_empty()
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)) =>
            {
                Ok(id.to_string())
            }
            _ => Err("Wren sent no run id".into()),
        }
    }

    /// Asks Hermes to end a run; its stream then ends with `run.cancelled`.
    pub async fn stop(&self, run_id: &str) -> Result<(), String> {
        self.post(&format!("/v1/runs/{run_id}/stop"), json!({}))
            .await
            .map(|_| ())
    }

    /// The models Hermes has a route for. The first is its own default, sent as no model at all.
    pub async fn models(&self) -> Result<Vec<ChatModel>, String> {
        if let Some(cloud) = &self.cloud {
            return Ok(cloud.models());
        }
        let (code, v) = self.get("/v1/models").await?;
        if code != 200 {
            return Err(format!("Wren answered HTTP {code}"));
        }
        let own = |m: &Value| m["parent"].is_null();
        let list = v["data"].as_array().cloned().unwrap_or_default();
        Ok(list
            .iter()
            .filter_map(|m| {
                Some(ChatModel {
                    id: m["id"].as_str()?.to_string(),
                    name: match own(m) {
                        true => "Wren's default".into(),
                        false => tidy(m["root"].as_str().or(m["id"].as_str())?, 80),
                    },
                    provider: tidy(m["owned_by"].as_str().unwrap_or("hermes"), 80),
                    // None of the effort fields changed anything on /v1/runs.
                    efforts: vec![],
                    default: own(m),
                })
            })
            .collect())
    }

    /// Follows a run to its end, which is always one `Finished`. Each event comes with its stream
    /// id. `after`: the last id handled before, with `text` the reply written so far; the stream
    /// goes on behind it. When it breaks it is resumed, and when there is nothing left to resume
    /// the run's status is polled. `run.completed.output` fills in text that no delta brought.
    pub fn events(
        &self,
        run_id: &str,
        after: Option<u64>,
        text: &str,
    ) -> impl Stream<Item = (Option<u64>, RunEvent)> + '_ {
        let f = Follow {
            h: self,
            run: run_id.to_string(),
            conn: None,
            parser: SseParser::default(),
            queue: VecDeque::new(),
            last: after,
            blind: false,
            look: false,
            tries: 0,
            polled: false,
            text: text.to_string(),
            done: false,
        };
        futures_util::stream::unfold(f, |mut f| async move {
            let e = f.next().await?;
            Some((e, f))
        })
    }

    pub async fn approve(
        &self,
        run_id: &str,
        request_id: &str,
        generation: i64,
        once: bool,
    ) -> Result<(), String> {
        let choice = if once { "once" } else { "deny" };
        self.post(
            &format!("/v1/runs/{run_id}/approval"),
            json!({"choice": choice, "request_id": request_id, "execution_generation": generation}),
        )
        .await
        .map(|_| ())
    }

    pub async fn clarify(
        &self,
        run_id: &str,
        request_id: &str,
        generation: i64,
        text: &str,
    ) -> Result<(), String> {
        let body =
            json!({"request_id": request_id, "execution_generation": generation, "answer": text});
        self.post(&format!("/v1/runs/{run_id}/clarify"), body)
            .await
            .map(|_| ())
    }
}

/// One run being followed, see [`Hermes::events`].
struct Follow<'a> {
    h: &'a Hermes,
    run: String,
    conn: Option<reqwest::Response>,
    parser: SseParser,
    queue: VecDeque<(Option<u64>, RunEvent)>,
    last: Option<u64>,
    /// Events came without ids: connecting again would repeat them.
    blind: bool,
    /// The last connection brought nothing: look at the run's status before the next one.
    look: bool,
    tries: u32,
    /// The end was read from the status, so deltas before it may be missing.
    polled: bool,
    text: String,
    done: bool,
}

impl Follow<'_> {
    async fn next(&mut self) -> Option<(Option<u64>, RunEvent)> {
        loop {
            if let Some((id, e)) = self.queue.pop_front() {
                let e = match e {
                    RunEvent::Interim(t) => match self.missing(&t) {
                        Some(t) => RunEvent::Delta(t),
                        None => continue,
                    },
                    RunEvent::Finished {
                        ok: true,
                        output: Some(o),
                        ..
                    } if (self.polled || self.text.trim().is_empty())
                        && self.missing(&o).is_some() =>
                    {
                        let rest = self.missing(&o).unwrap_or_default();
                        self.queue.push_front((
                            id,
                            RunEvent::Finished {
                                ok: true,
                                error: None,
                                output: None,
                            },
                        ));
                        RunEvent::Delta(rest)
                    }
                    e => e,
                };
                match &e {
                    RunEvent::Delta(d) => self.text.push_str(d),
                    RunEvent::Finished { .. } => {
                        self.done = true;
                        self.queue.clear();
                    }
                    _ => {}
                }
                return Some((id, e));
            }
            if self.done {
                return None;
            }
            if let Some(r) = &mut self.conn {
                match tokio::time::timeout(self.h.idle, r.chunk()).await {
                    Ok(Ok(Some(b))) => self.take(&b),
                    _ => self.conn = None, // ended, broke or fell silent
                }
                continue;
            }
            if !self.look && !self.blind {
                self.look = true;
                self.parser = SseParser::default();
                self.conn = self.connect().await;
                if self.conn.is_some() {
                    continue;
                }
            }
            self.poll().await;
        }
    }

    fn take(&mut self, b: &[u8]) {
        for (id, e) in self.parser.push(b) {
            if id.is_some() && id <= self.last {
                continue; // sent again
            }
            self.look = false;
            self.tries = 0;
            match id {
                Some(_) => self.last = id,
                None => self.blind = true,
            }
            self.queue.push_back((id, e));
        }
    }

    async fn connect(&self) -> Option<reqwest::Response> {
        let mut r = self
            .h
            .http
            .get(format!("{}/v1/runs/{}/events", self.h.base, self.run))
            .bearer_auth(&self.h.key);
        if let Some(id) = self.last {
            r = r.header("Last-Event-ID", id.to_string());
        }
        let r = tokio::time::timeout(TIMEOUT, r.send()).await.ok()?.ok()?;
        r.status().is_success().then_some(r)
    }

    /// Reads the run's status: its end goes into the queue, otherwise the stream is tried again.
    async fn poll(&mut self) {
        let end = |error: &str| RunEvent::Finished {
            ok: false,
            error: Some(error.into()),
            output: None,
        };
        match self.h.get(&format!("/v1/runs/{}", self.run)).await {
            Ok((404, _)) => return self.queue.push_back((None, end(GONE))),
            Ok((200, v)) => match v["status"].as_str().unwrap_or("") {
                "completed" => {
                    self.polled = true;
                    let output = v["output"].as_str().map(str::to_string);
                    return self.queue.push_back((
                        None,
                        RunEvent::Finished {
                            ok: true,
                            error: None,
                            output,
                        },
                    ));
                }
                n @ ("failed" | "cancelled" | "interrupted" | "unknown") => {
                    let why = [&v["error"], &v["output"]]
                        .into_iter()
                        .find_map(|x| x.as_str().filter(|t| n == "failed" && !t.is_empty()));
                    let why = why.map_or(format!("run ended: {n}"), |t| tidy(t, 300));
                    return self.queue.push_back((None, end(&why)));
                }
                "queued" | "started" | "running" | "stopping" => self.tries = 0,
                _ => self.tries += 1,
            },
            _ => self.tries += 1,
        }
        if self.tries >= TRIES {
            return self.queue.push_back((None, end(LOST)));
        }
        self.look = false;
        tokio::time::sleep(PAUSE.min(self.h.idle)).await;
    }

    /// The part of a whole message `m` that is not in the text so far.
    fn missing(&self, m: &str) -> Option<String> {
        let m = m.trim();
        if m.is_empty() || self.text.contains(m) {
            return None;
        }
        if self.text.trim().is_empty() {
            return Some(m.to_string());
        }
        // The text may end in the beginning of `m`. A few letters in common are chance.
        let cut = m
            .char_indices()
            .map(|(i, _)| i)
            .rev()
            .find(|i| *i >= 8 && self.text.ends_with(&m[..*i]));
        Some(match cut {
            Some(i) => m[i..].to_string(),
            None => format!("\n\n{m}"),
        })
    }
}

/// Text from a tool as a chat may show it: one line, secrets masked, invisible characters shown,
/// at most `max` characters. It stays untrusted.
pub fn tidy(s: &str, max: usize) -> String {
    let line: Vec<&str> = s.split_whitespace().collect();
    let t = wren_ops::visible(&mask(&line.join(" ")));
    match t.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &t[..i]),
        None => t,
    }
}

const MASK: &str = "•••";

/// Replaces what looks like a secret: values named like one, bearer tokens, known key formats,
/// long random-looking words, passwords in URLs and private keys.
/// shortcut: a heuristic, e.g. `sshpass -p x` gets through; have Hermes mask its previews if that
/// ever matters.
fn mask(s: &str) -> String {
    let named = |w: &str| {
        let w = w.to_ascii_lowercase();
        let w = w.trim_start_matches('-');
        [
            "passw",
            "passphrase",
            "secret",
            "token",
            "apikey",
            "api_key",
            "api-key",
            "credential",
            "authorization",
            "cookie",
        ]
        .iter()
        .any(|k| w.contains(k))
            || ["pass", "pwd", "auth", "key"].contains(&w)
            || ["_key", "-key", "_pass", "_pwd"]
                .iter()
                .any(|k| w.ends_with(k))
    };
    let random = |w: &str| {
        let has = |f: fn(&char) -> bool| w.chars().any(|c| f(&c));
        let prefixed = [
            "sk-",
            "sk_",
            "ghp_",
            "gho_",
            "ghs_",
            "ghu_",
            "github_pat_",
            "glpat-",
            "xox",
            "AKIA",
            "AIza",
            "hf_",
            "eyJ",
        ]
        .iter()
        .any(|p| w.starts_with(p));
        (prefixed && w.len() >= 12)
            || (w.len() >= 32
                && has(char::is_ascii_digit)
                && has(char::is_ascii_alphabetic)
                && uuid::Uuid::parse_str(w).is_err())
    };
    // An invisible character must not split a secret into harmless pieces.
    let in_word = |c: char| c.is_ascii_alphanumeric() || "_-".contains(c) || wren_ops::invisible(c);
    let until = |t: &str, f: &dyn Fn(char) -> bool| t.find(f).unwrap_or(t.len());

    let (mut out, mut rest) = (String::new(), s);
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("-----BEGIN") {
            out.push_str(MASK);
            break;
        }
        if let Some(r) = rest.strip_prefix("://") {
            out.push_str("://");
            let host = until(r, &|c| "/ \"'".contains(c));
            rest = match r[..host].rfind('@') {
                Some(at) => {
                    out.push_str(MASK);
                    &r[at..]
                }
                None => r,
            };
            continue;
        }
        if !in_word(c) {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let (w, after) = rest.split_at(until(rest, &|c| !in_word(c)));
        rest = after;
        let bearer = ["bearer", "basic"].contains(&w.to_ascii_lowercase().as_str());
        if !bearer && !named(w) {
            out.push_str(if random(w) { MASK } else { w });
            continue;
        }
        out.push_str(w);
        // From the name to its value: `=`, `:`, quotes; only a space after a flag or a scheme.
        let gap = until(rest, &|c| !"\"'=: \\".contains(c));
        let sep = &rest[..gap];
        if !(sep.contains(['=', ':']) || (sep.starts_with(' ') && (bearer || w.starts_with('-')))) {
            continue;
        }
        out.push_str(sep);
        rest = &rest[gap..];
        let scheme = rest.split(' ').next().unwrap_or("").to_ascii_lowercase();
        if ["bearer", "basic"].contains(&scheme.as_str()) {
            continue; // the next word is the value
        }
        let quote = sep.chars().rev().find(|c| "\"'".contains(*c));
        let end = match quote {
            Some(q) => until(rest, &|c| c == q || c == '\\'),
            None => until(rest, &|c| " \"'\\&,;)}".contains(c)),
        };
        if end > 0 {
            out.push_str(MASK);
        }
        rest = &rest[end..];
    }
    out
}

/// Incremental SSE splitter: bytes in, events with their ids out. Holds raw bytes so a UTF-8
/// char split across chunks survives.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
}

impl SseParser {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<(Option<u64>, RunEvent)> {
        // Only the last three bytes can start a delimiter split across reads.
        let mut start = self.buf.len().saturating_sub(3);
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            let frame = find_blank_line(&self.buf[start..]).map(|(a, b)| (a + start, b + start));
            if frame.map_or(self.buf.len() > GATEWAY_LIMIT + 3, |(size, _)| {
                size > GATEWAY_LIMIT
            }) {
                self.buf = Vec::new();
                out.push((
                    None,
                    RunEvent::Finished {
                        ok: false,
                        error: Some(
                            "Wren's event was too large. Check the task before retrying.".into(),
                        ),
                        output: None,
                    },
                ));
                break;
            }
            let Some(i) = frame else { break };
            start = 0;
            let frame: Vec<u8> = self.buf.drain(..i.1).collect();
            let frame = String::from_utf8_lossy(&frame[..i.0]).replace('\r', "");
            let field = |k: &'static str| {
                frame
                    .lines()
                    .filter_map(move |l| l.strip_prefix(k))
                    .map(|d| d.strip_prefix(' ').unwrap_or(d))
            };
            let data: Vec<&str> = field("data:").collect();
            if data.is_empty() {
                continue; // comment (`: open`) or id-only frame
            }
            let id = field("id:").next().and_then(|i| i.trim().parse().ok());
            match serde_json::from_str::<Value>(&data.join("\n")) {
                Ok(v) => out.push((id, map_event(&v))),
                // Content-free: only the SSE event name, cut to safe characters.
                Err(_) => eprintln!(
                    "pulse-hub: hermes: dropped unparsable event {:?}",
                    event_name(&frame)
                ),
            }
        }
        out
    }
}

/// The frame's `event:` field, if any, as at most 40 plain characters.
fn event_name(frame: &str) -> String {
    frame
        .lines()
        .find_map(|l| l.strip_prefix("event:"))
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
        .take(40)
        .collect()
}

/// (end of frame text, end including the blank line)
fn find_blank_line(b: &[u8]) -> Option<(usize, usize)> {
    (0..b.len().saturating_sub(1)).find_map(|i| {
        if b[i] == b'\n' && b[i + 1] == b'\n' {
            Some((i, i + 2))
        } else if b[i..].starts_with(b"\r\n\r\n") {
            Some((i, i + 4))
        } else {
            None
        }
    })
}

/// Parse a whole SSE capture (tests, fixtures).
pub fn parse_frames(s: &str) -> Vec<RunEvent> {
    let got = SseParser::default().push(s.as_bytes());
    got.into_iter().map(|(_, e)| e).collect()
}

/// A call id as a key: plain characters only, so it can't hide anything.
fn tidy_id(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || "_-:.".contains(*c))
        .take(100)
        .collect()
}

fn map_event(v: &Value) -> RunEvent {
    let s = |k: &str| v[k].as_str().map(str::to_string);
    let failed = v["error"].as_bool().unwrap_or(v["error"].is_string())
        || matches!(v["status"].as_str(), Some("failed" | "error"));
    let tool = |state: &'static str| {
        let sub = v["event"]
            .as_str()
            .is_some_and(|e| e.starts_with("subagent."));
        let id = ["tool_call_id", "subagent_id", "task_id"].iter();
        let name = match sub {
            true => "subagent".to_string(),
            false => tidy(&s("tool").unwrap_or_else(|| "tool".into()), 80),
        };
        // shortcut: without an id (never seen live) calls of one tool share a line.
        let call_id = id
            .clone()
            .find_map(|k| s(k))
            .map_or(name.clone(), |i| tidy_id(&i));
        let text = |keys: &[&str], max| keys.iter().find_map(|k| s(k)).map(|t| tidy(&t, max));
        let (preview, result) = match state {
            "running" => (text(&["preview", "goal"], 200).unwrap_or_default(), None),
            _ => (
                String::new(),
                text(&["error", "preview", "summary"], 400).filter(|t| !t.is_empty()),
            ),
        };
        RunEvent::Tool {
            call_id,
            name,
            preview,
            state,
            result,
        }
    };
    match v["event"].as_str().unwrap_or("") {
        "message.delta" => match s("delta") {
            Some(d) if !d.is_empty() => RunEvent::Delta(d),
            _ => RunEvent::Other, // boundary between segments
        },
        "approval.request" => RunEvent::Approval {
            request_id: s("request_id")
                .or_else(|| s("prompt_id"))
                .unwrap_or_default(),
            command: s("command").unwrap_or_default(),
            description: s("description").unwrap_or_default(),
            generation: v["execution_generation"].as_i64(),
        },
        "clarify.request" => RunEvent::Clarify {
            request_id: s("request_id")
                .or_else(|| s("prompt_id"))
                .unwrap_or_default(),
            question: s("question").unwrap_or_default(),
            generation: v["execution_generation"].as_i64().unwrap_or(0),
        },
        "message.interim" => match ["text", "content", "message"].iter().find_map(|k| s(k)) {
            Some(t) => RunEvent::Interim(t),
            None => RunEvent::Other,
        },
        "run.queued" => RunEvent::Status("queued"),
        "reasoning.available" => RunEvent::Status("reasoning"),
        "tool.started" => tool("running"),
        "tool.completed" => tool(if failed { "failed" } else { "done" }),
        "tool.failed" => tool("failed"),
        n if n.starts_with("subagent.") => match &n[9..] {
            "start" | "started" | "spawned" => tool("running"),
            "complete" | "completed" | "finished" => tool(if failed { "failed" } else { "done" }),
            "failed" | "cancelled" | "interrupted" => tool("failed"),
            _ => RunEvent::Other, // its progress may carry its thoughts
        },
        "run.completed" => RunEvent::Finished {
            ok: true,
            error: None,
            output: s("output"),
        },
        n @ ("run.failed" | "run.cancelled" | "run.interrupted") => RunEvent::Finished {
            ok: false,
            error: Some(match s("error") {
                Some(e) => tidy(&e, 300),
                None => format!("run ended: {}", &n[4..]),
            }),
            output: None,
        },
        _ => RunEvent::Other,
    }
}

#[test]
fn gateway_event_limit_covers_incomplete_and_complete_frames() {
    for terminated in [false, true] {
        let mut parser = SseParser::default();
        let data = vec![b'a'; GATEWAY_LIMIT];
        assert!(parser.push(&data).is_empty());
        let next = if terminated {
            &b"x\n\n"[..]
        } else {
            &b"xxxx"[..]
        };
        let events = parser.push(next);
        assert!(matches!(
            events.as_slice(),
            [(None, RunEvent::Finished { ok: false, .. })]
        ));
        assert!(parser.buf.is_empty());
    }
}
