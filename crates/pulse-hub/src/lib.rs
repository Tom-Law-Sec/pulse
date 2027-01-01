//! pulse-hub (W2): the phone's sync peer on home-server.
//!
//! HTTPS with a self-signed certificate that the phone pins (fingerprint in the pairing QR).
//! Devices pair with a one-time code and then use a 256-bit bearer token; the hub keeps only
//! the token's SHA-256. Sync goes through `pulse_core::sync` on `hub.db`.
//!
//! Wren's messages to the phone (D42) live in `devices.db`, not `hub.db`, so they never change
//! the synced schema. Phones read them with `GET /v1/messages` or keep `/v1/messages/stream`
//! (SSE) open, and answer with `POST /v1/messages/{id}/answer`.

pub mod access;
pub mod ada;
pub mod caldav;
pub mod chat;
mod cloud;
pub mod conversations;
pub mod events;
pub mod files;
mod foods;
pub mod hermes;
pub mod itinerary;
pub mod monitor;
pub mod nightly;
pub mod ops;
pub mod tools;
pub mod vela;
pub mod voice;
pub mod wren;

use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use pulse_core::Db;
use pulse_types::{
    ApprovalCard, HubHealth, PairReply, PairRequest, PullReply, PushReply, PushRequest, WrenAnswer,
    WrenMessage,
};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PAIR_TTL_MIN: i64 = 10;
/// A bulk delete waiting for the user's yes expires after this; a late Done does nothing.
pub const CONFIRM_HOURS: i64 = 24;
/// Wrong pairing codes before every open code is cancelled.
const PAIR_MAX_FAILURES: u32 = 10;
const MAX_BODY: usize = 32 * 1024 * 1024;

pub(crate) fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(crate) fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn random(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).expect("OS random source");
    b
}

/// Crockford base32 without I, L, O, U: easy to read out and type.
fn pair_code() -> String {
    const A: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    random(10)
        .iter()
        .map(|b| A[(*b & 31) as usize] as char)
        .collect()
}

/// Devices and pairing codes. Separate from hub.db, which holds only Pulse data.
pub struct Store {
    conn: Connection,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub revoked_at: Option<String>,
}

const APPROVAL_COLS: &str = "id, kind, plan_json, digest, prompt, run_id, request_id, state, answer_text, answered_by, result_json, created_at, answered_at, generation, conversation_id";

#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRow {
    pub id: String,
    pub kind: String,
    pub plan_json: Option<String>,
    pub digest: Option<String>,
    pub prompt: Option<String>,
    pub run_id: Option<String>,
    pub request_id: Option<String>,
    pub state: String,
    pub answer_text: Option<String>,
    pub answered_by: Option<String>,
    pub result_json: Option<String>,
    pub created_at: String,
    pub answered_at: Option<String>,
    /// Hermes's `execution_generation`, echoed back when answering.
    pub generation: Option<i64>,
    /// The conversation that asked; None means `main`.
    pub conversation_id: Option<String>,
}

impl ApprovalRow {
    fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get(0)?,
            kind: r.get(1)?,
            plan_json: r.get(2)?,
            digest: r.get(3)?,
            prompt: r.get(4)?,
            run_id: r.get(5)?,
            request_id: r.get(6)?,
            state: r.get(7)?,
            answer_text: r.get(8)?,
            answered_by: r.get(9)?,
            result_json: r.get(10)?,
            created_at: r.get(11)?,
            answered_at: r.get(12)?,
            generation: r.get(13)?,
            conversation_id: r.get(14)?,
        })
    }

    /// What the chat shows for this approval.
    pub fn card(&self) -> ApprovalCard {
        // Hermes's text is not validated by the hub: invisible characters are shown escaped.
        let prompt = wren_ops::visible(self.prompt.as_deref().unwrap_or_default());
        let (host, summary, steps, shell_steps, risk, undo) = match self
            .plan_json
            .as_deref()
            .and_then(|j| serde_json::from_str::<wren_ops::Plan>(j).ok())
        {
            Some(p) => (
                serde_json::to_value(p.host)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from)),
                p.summary,
                p.steps.iter().map(wren_ops::render).collect(),
                p.steps
                    .iter()
                    .map(|s| matches!(s, wren_ops::Step::Shell { .. }))
                    .collect(),
                serde_json::to_value(p.risk)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from)),
                Some(p.undo),
            ),
            None if self.kind == "hermes_approval" => (
                None,
                prompt.clone(),
                vec![prompt],
                vec![true],
                Some("high".into()),
                None,
            ),
            None => (None, prompt, vec![], vec![], None, None),
        };
        ApprovalCard {
            id: self.id.clone(),
            kind: self.kind.clone(),
            host,
            summary,
            steps,
            shell_steps,
            risk,
            undo,
            state: self.state.clone(),
            answer_text: self.answer_text.clone(),
            result: self.result_json.clone(),
            auto: self.answered_by.as_deref() == Some("auto"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AnswerOutcome {
    Taken(ApprovalRow),
    AlreadyAnswered(ApprovalRow),
    NotFound,
}

/// `messages` under a given name; `approval` is "Wren needs your OK" for a plan card.
fn messages_ddl(name: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {name} (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             kind TEXT NOT NULL CHECK (kind IN ('checkin', 'reminder', 'approval')),
             title TEXT NOT NULL,
             body TEXT NOT NULL,
             answer TEXT,
             answer_text TEXT,
             answered_by TEXT,
             answered_at TEXT,
             created_at TEXT NOT NULL,
             updated_at TEXT NOT NULL,
             deleted_at TEXT
         );"
    )
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;")?;
        conn.execute_batch(&messages_ddl("messages"))?;
        // A table from before `approval` messages has the old CHECK: rebuild it, rows kept.
        let ddl: String = conn.query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'messages'",
            [],
            |r| r.get(0),
        )?;
        if !ddl.contains("'approval'") {
            let cols = "id, kind, title, body, answer, answer_text, answered_by, answered_at, created_at, updated_at, deleted_at";
            let tx = conn.transaction()?;
            tx.execute_batch(&format!(
                "{}
                 INSERT INTO messages_new ({cols}) SELECT {cols} FROM messages;
                 DROP TABLE messages;
                 ALTER TABLE messages_new RENAME TO messages;",
                messages_ddl("messages_new")
            ))?;
            tx.commit()?;
        }
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS devices (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL,
                 token_hash TEXT NOT NULL UNIQUE,
                 last_seen_at TEXT,
                 revoked_at TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 deleted_at TEXT
             );
             CREATE TABLE IF NOT EXISTS pair_codes (
                 code_hash TEXT PRIMARY KEY,
                 expires_at TEXT NOT NULL,
                 used_at TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 deleted_at TEXT
             );
             -- Part A: the phone's non-secret settings, so Wren can read them.
             CREATE TABLE IF NOT EXISTS device_settings (
                 device_id TEXT NOT NULL,
                 key TEXT NOT NULL,
                 value TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 PRIMARY KEY (device_id, key)
             );
             -- Part A: a bulk delete waiting for the user's yes (message answer done = yes).
             -- `tool` and `args_json` live here, not in the synced agent_actions row, so what
             -- runs on yes is exactly what the user was asked about.
             CREATE TABLE IF NOT EXISTS confirmations (
                 message_id INTEGER PRIMARY KEY,
                 action_id TEXT NOT NULL,
                 tool TEXT NOT NULL,
                 args_json TEXT NOT NULL,
                 answer TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 deleted_at TEXT
             );
             CREATE TABLE IF NOT EXISTS device_sync (
                 device_id TEXT PRIMARY KEY,
                 last_push_at TEXT NOT NULL
             );
             -- Wren approvals: plans Wren proposes and questions Hermes asks, answered once.
             CREATE TABLE IF NOT EXISTS approvals (
                 id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL CHECK (kind IN ('plan', 'hermes_approval', 'hermes_clarify')),
                 plan_json TEXT,
                 digest TEXT,
                 prompt TEXT,
                 run_id TEXT,
                 request_id TEXT,
                 state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN
                     ('pending', 'approved', 'denied', 'detail', 'expired', 'running', 'done', 'failed')),
                 answer_text TEXT,
                 answered_by TEXT,
                 result_json TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 answered_at TEXT,
                 generation INTEGER,
                 deleted_at TEXT
             );
             -- Every Wren conversation's entries, shown by Pulse and Vela.
             CREATE TABLE IF NOT EXISTS chat_log (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 role TEXT NOT NULL CHECK (role IN ('owner', 'wren', 'card', 'error', 'system')),
                 text TEXT NOT NULL,
                 approval_id TEXT,
                 run_id TEXT,
                 done INTEGER NOT NULL DEFAULT 1,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 deleted_at TEXT
             );
             -- Small hub state, e.g. wren.session_id. Never put secrets here.
             CREATE TABLE IF NOT EXISTS hub_kv (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             -- Threads with Wren. `main` always exists: the one older clients know.
             CREATE TABLE IF NOT EXISTS conversations (
                 id TEXT PRIMARY KEY,
                 title TEXT NOT NULL DEFAULT '',
                 kind TEXT NOT NULL DEFAULT 'chat' CHECK (kind IN ('chat', 'cron', 'background')),
                 session_id TEXT,
                 model TEXT,
                 provider TEXT,
                 effort TEXT,
                 pinned_at TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 deleted_at TEXT
             );
             -- What Wren did while writing a chat_log entry.
             CREATE TABLE IF NOT EXISTS chat_tools (
                 id TEXT PRIMARY KEY,
                 entry_id INTEGER NOT NULL,
                 call_id TEXT NOT NULL,
                 name TEXT NOT NULL,
                 preview TEXT NOT NULL DEFAULT '',
                 state TEXT NOT NULL DEFAULT 'running' CHECK (state IN ('running', 'done', 'failed')),
                 result TEXT,
                 started_at TEXT NOT NULL,
                 ended_at TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 deleted_at TEXT,
                 UNIQUE (entry_id, call_id)
             );
             -- Files in the chat; the bytes are on disk under the same id (Hub::files_dir).
             -- Both links are empty between upload and send.
             CREATE TABLE IF NOT EXISTS chat_files (
                 id TEXT PRIMARY KEY,
                 conversation_id TEXT,
                 entry_id INTEGER,
                 direction TEXT NOT NULL CHECK (direction IN ('in', 'out')),
                 name TEXT NOT NULL,
                 mime TEXT NOT NULL,
                 bytes INTEGER NOT NULL,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 deleted_at TEXT
             );
             CREATE INDEX IF NOT EXISTS chat_files_entry ON chat_files (entry_id);
             -- One row per turn: the entry being answered and how that went.
             CREATE TABLE IF NOT EXISTS chat_turns (
                 id TEXT PRIMARY KEY,
                 conversation_id TEXT NOT NULL,
                 entry_id INTEGER NOT NULL,
                 state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN
                     ('queued', 'running', 'done', 'failed', 'stopped', 'interrupted')),
                 run_id TEXT,
                 model TEXT,
                 provider TEXT,
                 effort TEXT,
                 tool_hints_json TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 deleted_at TEXT
             );",
        )?;
        // Columns added since a table was first made. IMMEDIATE, because the CLI can open the
        // file while the hub runs, and two processes must not both find a column missing.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (table, col, ddl) in [
            (
                "chat_log",
                "conversation_id",
                "TEXT NOT NULL DEFAULT 'main'",
            ),
            ("chat_log", "model", "TEXT"),
            ("approvals", "conversation_id", "TEXT"),
            // When Hermes took the owner's answer to its prompt; NULL until then.
            ("approvals", "delivered_at", "TEXT"),
            // The card a notification is about; NULL for check-ins and reminders.
            ("messages", "approval_id", "TEXT"),
        ] {
            let there: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
                [table, col],
                |r| r.get(0),
            )?;
            if !there {
                tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {ddl}"))?;
                if col == "delivered_at" {
                    // Older hubs didn't record it: answers they stored count as given, but an
                    // `approved` prompt (which became `done` once given) was not.
                    tx.execute(
                        "UPDATE approvals SET delivered_at = updated_at WHERE state != 'approved'",
                        [],
                    )?;
                }
            }
        }
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS chat_log_conversation ON chat_log (conversation_id, id)",
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO conversations (id, title, created_at, updated_at) VALUES ('main', 'Wren', ?1, ?1)",
            [now()],
        )?;
        // The session older hubs kept in hub_kv, so Wren keeps the thread.
        tx.execute_batch(
            "UPDATE conversations SET session_id = (SELECT value FROM hub_kv WHERE key = 'wren.session_id')
             WHERE id = 'main' AND session_id IS NULL",
        )?;
        tx.commit()?;
        Ok(Self { conn })
    }

    /// Files an approval. `plan` kinds store the plan and its digest and take the plan's id; the
    /// hermes kinds keep `prompt`.
    pub fn add_approval(
        &self,
        kind: &str,
        plan: Option<&wren_ops::Plan>,
        run_id: Option<&str>,
        request_id: Option<&str>,
        prompt: &str,
        generation: Option<i64>,
    ) -> rusqlite::Result<String> {
        let id = match (kind, plan) {
            ("plan", Some(p)) => p.id.clone(),
            _ => uuid::Uuid::now_v7().to_string(),
        };
        let t = now();
        let (pj, dg, prompt) = match (kind, plan) {
            ("plan", Some(p)) => (
                Some(serde_json::to_string(p).unwrap_or_default()),
                Some(wren_ops::digest(p)),
                None,
            ),
            _ => (None, None, Some(prompt)),
        };
        self.conn.execute(
            "INSERT INTO approvals (id, kind, plan_json, digest, prompt, run_id, request_id, created_at, updated_at, generation)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)",
            params![id, kind, pj, dg, prompt, run_id, request_id, t, generation],
        )?;
        Ok(id)
    }

    pub fn approval(&self, id: &str) -> rusqlite::Result<Option<ApprovalRow>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {APPROVAL_COLS} FROM approvals WHERE id = ?1 AND deleted_at IS NULL"
                ),
                [id],
                ApprovalRow::from_row,
            )
            .optional()
    }

    /// Plans in this state that were filed since `since`, newest first.
    pub fn plans(&self, state: &str, since: &str) -> rusqlite::Result<Vec<ApprovalRow>> {
        self.conn
            .prepare(&format!(
                "SELECT {APPROVAL_COLS} FROM approvals WHERE kind = 'plan' AND state = ?1
                 AND created_at >= ?2 AND deleted_at IS NULL ORDER BY created_at DESC"
            ))?
            .query_map([state, since], ApprovalRow::from_row)?
            .collect()
    }

    /// First answer wins: `choice` is approve, deny or detail. Later answers get the row back.
    pub fn answer_approval(
        &self,
        id: &str,
        choice: &str,
        text: Option<&str>,
        by: &str,
    ) -> rusqlite::Result<AnswerOutcome> {
        let state = match choice {
            "approve" => "approved",
            "deny" => "denied",
            "detail" => "detail",
            _ => return Err(rusqlite::Error::InvalidParameterName(choice.into())),
        };
        let t = now();
        let n = self.conn.execute(
            "UPDATE approvals SET state = ?2, answer_text = ?3, answered_by = ?4, answered_at = ?5, updated_at = ?5
             WHERE id = ?1 AND state = 'pending' AND deleted_at IS NULL",
            params![id, state, text, by, t],
        )?;
        Ok(match (self.approval(id)?, n) {
            (Some(a), 1) => AnswerOutcome::Taken(a),
            (Some(a), _) => AnswerOutcome::AlreadyAnswered(a),
            (None, _) => AnswerOutcome::NotFound,
        })
    }

    /// Records a run's state and result. Only an approved or running approval moves; false
    /// if nothing changed.
    pub fn set_approval_result(
        &self,
        id: &str,
        state: &str,
        result: &serde_json::Value,
    ) -> rusqlite::Result<bool> {
        Ok(self.conn.execute(
            "UPDATE approvals SET state = ?2, result_json = ?3, updated_at = ?4
             WHERE id = ?1 AND state IN ('approved', 'running')",
            params![id, state, result.to_string(), now()],
        )? == 1)
    }

    /// An automatic plan that execd refused to run without the owner goes back to pending. execd
    /// answers so only before it uses up the approval id, so the plan has not run.
    pub fn return_to_owner(&self, id: &str) -> rusqlite::Result<bool> {
        Ok(self.conn.execute(
            "UPDATE approvals SET state = 'pending', answered_by = NULL, answered_at = NULL,
                 result_json = NULL, updated_at = ?2
             WHERE id = ?1 AND kind = 'plan' AND state = 'running' AND answered_by = 'auto'",
            params![id, now()],
        )? == 1)
    }

    /// An answer Hermes never received: a Hermes card goes back to pending. Never a plan, which
    /// could then run twice.
    pub fn unanswer_approval(&self, id: &str) -> rusqlite::Result<bool> {
        Ok(self.conn.execute(
            "UPDATE approvals SET state = 'pending', answer_text = NULL, answered_by = NULL,
                 answered_at = NULL, result_json = NULL, updated_at = ?2
             WHERE id = ?1 AND state IN ('approved', 'denied', 'detail')
                 AND kind IN ('hermes_approval', 'hermes_clarify')",
            params![id, now()],
        )? == 1)
    }

    /// Records that Hermes took the answer to a prompt.
    pub fn mark_delivered(&self, id: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE approvals SET delivered_at = ?2 WHERE id = ?1 AND delivered_at IS NULL",
            params![id, now()],
        )?;
        Ok(())
    }

    /// Hermes prompts the owner answered but Hermes may never have heard about.
    pub fn undelivered_prompts(&self) -> rusqlite::Result<Vec<ApprovalRow>> {
        let ids: Vec<String> = self
            .conn
            .prepare(
                "SELECT id FROM approvals WHERE kind IN ('hermes_approval', 'hermes_clarify')
                   AND state IN ('approved', 'denied', 'detail') AND delivered_at IS NULL
                   AND deleted_at IS NULL",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut rows = Vec::new();
        for id in ids {
            rows.extend(self.approval(&id)?);
        }
        Ok(rows)
    }

    /// A prompt whose answer can't be given any more.
    pub fn expire_undelivered(&self, id: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE approvals SET state = 'expired', delivered_at = ?2, updated_at = ?2
             WHERE id = ?1 AND state IN ('approved', 'denied', 'detail')",
            params![id, now()],
        )?;
        Ok(())
    }

    /// After a restart: plans still approved or running are marked failed with an unknown
    /// outcome; returns their ids.
    pub fn interrupt_plans(&self) -> rusqlite::Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "UPDATE approvals SET state = 'failed', updated_at = ?1,
                 result_json = '{\"ok\":false,\"error\":\"the hub restarted during the run; outcome unknown, check the executor ledger\"}'
             WHERE kind = 'plan' AND state IN ('approved', 'running') AND deleted_at IS NULL
             RETURNING id",
        )?;
        st.query_map([now()], |r| r.get(0))?.collect()
    }

    /// Hermes prompts still pending for `run` (for every run if `None`) become `expired`: the run
    /// ended, so nobody waits for the answer. Returns their ids.
    pub fn expire_prompts(&self, run: Option<&str>) -> rusqlite::Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "UPDATE approvals SET state = 'expired', updated_at = ?2
             WHERE kind IN ('hermes_approval', 'hermes_clarify') AND state = 'pending'
                 AND (?1 IS NULL OR run_id = ?1) AND deleted_at IS NULL RETURNING id",
        )?;
        st.query_map(params![run, now()], |r| r.get(0))?.collect()
    }

    /// Ids of the plans that start with `prefix` (all of them if empty), newest first, at most 5.
    pub(crate) fn plan_ids(&self, prefix: &str) -> rusqlite::Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT id FROM approvals WHERE kind = 'plan' AND deleted_at IS NULL
             AND substr(id, 1, length(?1)) = ?1 ORDER BY created_at DESC, id DESC LIMIT 5",
        )?;
        st.query_map([prefix], |r| r.get(0))?.collect()
    }

    /// Pending approvals older than 24 h become `expired`; returns their ids.
    pub fn expire_approvals(
        &self,
        now_utc: chrono::DateTime<chrono::Utc>,
    ) -> rusqlite::Result<Vec<String>> {
        let cutoff = (now_utc - chrono::Duration::hours(24))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut st = self.conn.prepare(
            "UPDATE approvals SET state = 'expired', updated_at = ?2
             WHERE state = 'pending' AND created_at < ?1 AND deleted_at IS NULL RETURNING id",
        )?;
        st.query_map(params![cutoff, now()], |r| r.get(0))?
            .collect()
    }

    pub fn kv(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM hub_kv WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()
    }

    pub fn set_kv(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO hub_kv (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = ?2, updated_at = ?3",
            params![key, value, now()],
        )?;
        Ok(())
    }

    /// Queues a message from Wren for every paired phone.
    pub fn add_message(&self, kind: &str, title: &str, body: &str) -> Result<i64, String> {
        self.add_message_for(kind, title, body, None)
    }

    /// An approval notification: the phone reads the card's text and digest from the card itself.
    pub fn add_approval_message(
        &self,
        approval: &str,
        title: &str,
        body: &str,
    ) -> Result<i64, String> {
        self.add_message_for("approval", title, body, Some(approval))
    }

    fn add_message_for(
        &self,
        kind: &str,
        title: &str,
        body: &str,
        approval: Option<&str>,
    ) -> Result<i64, String> {
        if !matches!(kind, "checkin" | "reminder" | "approval") {
            return Err("kind must be checkin, reminder or approval".into());
        }
        if title.trim().is_empty() || title.len() > 200 || body.len() > 4000 {
            return Err("title must be 1-200 bytes and body at most 4000".into());
        }
        let t = now();
        self.conn
            .execute(
                "INSERT INTO messages (kind, title, body, created_at, updated_at, approval_id)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                params![kind, title.trim(), body, t, approval],
            )
            .map_err(|e| e.to_string())?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Whether a message whose title starts with `prefix` was queued at or after `since`.
    pub fn sent_since(
        &self,
        prefix: &str,
        since: &chrono::DateTime<chrono::Utc>,
    ) -> rusqlite::Result<bool> {
        let since = since.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM messages WHERE substr(title, 1, length(?1)) = ?1 AND created_at >= ?2)",
            params![prefix, since],
            |r| r.get(0),
        )
    }

    /// Messages for `device` newer than `after`, oldest first. A phone sees only messages
    /// queued after it paired, so a new phone doesn't get the whole backlog.
    pub fn messages_after(
        &self,
        device: &str,
        after: i64,
        limit: u32,
    ) -> rusqlite::Result<Vec<WrenMessage>> {
        let mut st = self.conn.prepare(
            "SELECT m.id, m.kind, m.title, m.body, m.created_at, m.approval_id FROM messages m
             JOIN devices d ON d.id = ?1
             WHERE m.id > ?2 AND m.deleted_at IS NULL AND m.created_at >= d.created_at
             ORDER BY m.id LIMIT ?3",
        )?;
        let rows = st.query_map(params![device, after, limit], |r| {
            Ok(WrenMessage {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                body: r.get(3)?,
                created_at: r.get(4)?,
                approval_id: r.get(5)?,
                ..Default::default()
            })
        })?;
        let mut out = Vec::new();
        for m in rows {
            let mut m = m?;
            // Read now, not stored: the card text, digest and verdict always come from the card.
            if let Some(a) = m
                .approval_id
                .clone()
                .and_then(|a| self.approval(&a).ok().flatten())
            {
                let (text, approvable) = ops::shown(&a);
                m.digest = Some(ops::digest_hex(&text));
                m.card_text = Some(text);
                m.approvable = approvable;
                m.approval_kind = Some(a.kind.clone());
                m.conversation_id = Some(
                    a.conversation_id
                        .clone()
                        .unwrap_or_else(|| pulse_types::MAIN.into()),
                );
            }
            out.push(m);
        }
        Ok(out)
    }

    /// Records a phone's answer. The latest answer wins. False if there is no such message.
    pub fn answer(&self, id: i64, device: &str, a: &WrenAnswer) -> rusqlite::Result<bool> {
        let t = now();
        Ok(self.conn.execute(
            "UPDATE messages SET answer = ?2, answer_text = ?3, answered_by = ?4,
                 answered_at = ?5, updated_at = ?5
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, a.action, a.text, device, t],
        )? == 1)
    }

    /// Links a yes/no message to the bulk delete it asks about.
    pub fn add_confirmation(
        &self,
        message_id: i64,
        action_id: &str,
        tool: &str,
        args: &serde_json::Value,
    ) -> rusqlite::Result<()> {
        let t = now();
        self.conn.execute(
            "INSERT INTO confirmations (message_id, action_id, tool, args_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![message_id, action_id, tool, args.to_string(), t],
        )?;
        Ok(())
    }

    /// The open confirmation for a message: (action_id, tool, args). Marks it answered, so an
    /// answer runs the delete at most once.
    pub fn take_confirmation(
        &self,
        message_id: i64,
        answer: &str,
    ) -> rusqlite::Result<Option<(String, String, serde_json::Value)>> {
        let row: Option<(String, String, String)> = self
            .conn
            .query_row(
                "SELECT action_id, tool, args_json FROM confirmations
                 WHERE message_id = ?1 AND answer IS NULL AND deleted_at IS NULL AND created_at > ?2",
                params![message_id, (chrono::Utc::now() - chrono::Duration::hours(CONFIRM_HOURS))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if row.is_some() {
            self.conn.execute(
                "UPDATE confirmations SET answer = ?2, updated_at = ?3 WHERE message_id = ?1",
                params![message_id, answer, now()],
            )?;
        }
        Ok(row.map(|(a, t, j)| (a, t, serde_json::from_str(&j).unwrap_or_default())))
    }

    /// When a paired phone last synced: how fresh the hub's copy is.
    /// A phone finished pushing its changes (every sync starts with a push).
    pub fn mark_pushed(&self, device: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO device_sync (device_id, last_push_at) VALUES (?1, ?2)
             ON CONFLICT(device_id) DO UPDATE SET last_push_at = excluded.last_push_at",
            params![device, now()],
        )?;
        Ok(())
    }

    /// When a phone last synced (pushed). Not `last_seen_at`: any request moves that, synced or
    /// not.
    pub fn last_sync(&self) -> rusqlite::Result<Option<String>> {
        self.conn.query_row(
            "SELECT max(s.last_push_at) FROM device_sync s JOIN devices d ON d.id = s.device_id
             WHERE d.revoked_at IS NULL",
            [],
            |r| r.get(0),
        )
    }

    /// A phone-reported setting from the most recently seen phone.
    pub fn device_setting(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT s.value FROM device_settings s JOIN devices d ON d.id = s.device_id
                 WHERE s.key = ?1 AND d.revoked_at IS NULL ORDER BY d.last_seen_at DESC LIMIT 1",
                [key],
                |r| r.get(0),
            )
            .optional()
    }

    /// Replaces a phone's reported settings.
    pub fn set_device_settings(
        &mut self,
        device: &str,
        settings: &[(String, String)],
    ) -> rusqlite::Result<()> {
        let t = now();
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM device_settings WHERE device_id = ?1", [device])?;
        for (k, v) in settings {
            tx.execute(
                "INSERT INTO device_settings (device_id, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params![device, k, v, t],
            )?;
        }
        tx.commit()
    }

    /// Every message sent and what the user did with it, newest first.
    pub fn message_history(&self, limit: u32) -> rusqlite::Result<Vec<serde_json::Value>> {
        let mut st = self.conn.prepare(
            "SELECT id, kind, title, body, answer, answer_text, answered_at, created_at FROM messages
             WHERE deleted_at IS NULL ORDER BY id DESC LIMIT ?1",
        )?;
        st.query_map([limit], |r| {
            Ok(serde_json::json!({
                "id": r.get::<_, i64>(0)?,
                "kind": r.get::<_, String>(1)?,
                "title": r.get::<_, String>(2)?,
                "body": r.get::<_, String>(3)?,
                "answer": r.get::<_, Option<String>>(4)?.unwrap_or_else(|| "none (ignored or not seen yet)".into()),
                "answer_text": r.get::<_, Option<String>>(5)?,
                "answered_at": r.get::<_, Option<String>>(6)?,
                "sent_at": r.get::<_, String>(7)?,
            }))
        })?
        .collect()
    }

    /// A new one-time code, valid for `PAIR_TTL_MIN` minutes.
    pub fn new_pair_code(&self) -> rusqlite::Result<String> {
        let code = pair_code();
        let n = now();
        let exp = (chrono::Utc::now() + chrono::Duration::minutes(PAIR_TTL_MIN))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("UPDATE pair_codes SET deleted_at=?1,updated_at=?1 WHERE deleted_at IS NULL AND used_at IS NULL",[&n])?;
        tx.execute(
            "INSERT INTO pair_codes (code_hash, expires_at, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
            params![sha256_hex(&code), exp, n],
        )?;
        tx.commit()?;
        Ok(code)
    }

    /// Uses up `code` and registers a device. `None` if the code is unknown, used or expired.
    pub fn redeem(&mut self, code: &str, name: &str) -> rusqlite::Result<Option<(String, String)>> {
        let n = now();
        let tx = self.conn.transaction()?;
        let hit = tx.execute(
            "UPDATE pair_codes SET used_at = ?2, updated_at = ?2
             WHERE code_hash = ?1 AND used_at IS NULL AND deleted_at IS NULL AND expires_at > ?2",
            params![sha256_hex(&code.to_ascii_uppercase()), n],
        )?;
        if hit != 1 {
            return Ok(None);
        }
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random(32));
        let id = uuid::Uuid::now_v7().to_string();
        let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
        tx.execute(
            "INSERT INTO devices (id, name, token_hash, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id, name, sha256_hex(&token), n],
        )?;
        tx.commit()?;
        Ok(Some((id, token)))
    }

    /// Cancels every open code (after too many wrong guesses).
    pub fn cancel_codes(&self) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE pair_codes SET deleted_at = ?1, updated_at = ?1 WHERE used_at IS NULL AND deleted_at IS NULL",
            [now()],
        )?;
        Ok(())
    }

    /// The same, without counting it as the device being seen: for the polls of an open stream.
    fn device_of(&self, token: &str) -> rusqlite::Result<Option<String>> {
        self
            .conn
            .query_row(
                "SELECT id FROM devices WHERE token_hash = ?1 AND revoked_at IS NULL AND deleted_at IS NULL",
                [sha256_hex(token)],
                |r| r.get(0),
            )
            .optional()
    }

    /// The device a token belongs to, if it isn't revoked.
    pub fn device_for(&self, token: &str) -> rusqlite::Result<Option<String>> {
        let id = self.device_of(token)?;
        if let Some(id) = &id {
            self.conn.execute(
                "UPDATE devices SET last_seen_at = ?2 WHERE id = ?1",
                params![id, now()],
            )?;
        }
        Ok(id)
    }

    pub fn devices(&self) -> rusqlite::Result<Vec<Device>> {
        let mut st = self.conn.prepare(
            "SELECT id, name, created_at, last_seen_at, revoked_at FROM devices WHERE deleted_at IS NULL ORDER BY created_at",
        )?;
        st.query_map([], |r| {
            Ok(Device {
                id: r.get(0)?,
                name: r.get(1)?,
                created_at: r.get(2)?,
                last_seen_at: r.get(3)?,
                revoked_at: r.get(4)?,
            })
        })?
        .collect()
    }

    pub fn revoke(&self, id: &str) -> rusqlite::Result<bool> {
        let n = now();
        Ok(self.conn.execute(
            "UPDATE devices SET revoked_at = ?2, updated_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
            params![id, n],
        )? == 1)
    }
}

/// Files under the data directory.
pub struct Paths {
    pub dir: PathBuf,
}

impl Paths {
    pub fn hub_db(&self) -> PathBuf {
        self.dir.join("hub.db")
    }
    pub fn store(&self) -> PathBuf {
        self.dir.join("devices.db")
    }
    pub fn cert(&self) -> PathBuf {
        self.dir.join("tls").join("cert.der")
    }
    pub fn key(&self) -> PathBuf {
        self.dir.join("tls").join("key.der")
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)?.write_all(bytes)
}

/// The hub's certificate and key (DER), made on first run. The key file is 0600.
pub fn load_or_make_cert(p: &Paths) -> Result<(Vec<u8>, Vec<u8>), String> {
    if p.cert().exists() && p.key().exists() {
        caldav::private_file(&p.key())?;
        if !p.key().symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err("Expected a regular TLS key file".into());
        }
        let c = std::fs::read(p.cert()).map_err(|e| e.to_string())?;
        let k = std::fs::read(p.key()).map_err(|e| e.to_string())?;
        return Ok((c, k));
    }
    std::fs::create_dir_all(p.cert().parent().unwrap()).map_err(|e| e.to_string())?;
    let ck = rcgen::generate_simple_self_signed(vec!["pulse-hub".to_string()])
        .map_err(|e| e.to_string())?;
    let (c, k) = (ck.cert.der().to_vec(), ck.signing_key.serialize_der());
    write_private(&p.key(), &k).map_err(|e| e.to_string())?;
    std::fs::write(p.cert(), &c).map_err(|e| e.to_string())?;
    Ok((c, k))
}

pub fn tls_acceptor(cert: Vec<u8>, key: Vec<u8>) -> Result<tokio_rustls::TlsAcceptor, String> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    #[allow(deprecated)] // ring has no post-quantum key exchange; pinned, NetBird-only link.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
        )
        .map_err(|e| e.to_string())?;
    Ok(tokio_rustls::TlsAcceptor::from(Arc::new(cfg)))
}

/// An automatic plan to run, and who waits for its note.
pub(crate) type AutoRun = (ApprovalRow, std::sync::mpsc::Sender<String>);

pub struct Hub {
    pub db: Mutex<Db>,
    pub store: Mutex<Store>,
    pub hub_db_id: String,
    failures: AtomicU32,
    /// hub.db and devices.db on disk, for Wren's read-only query connection.
    pub files: Option<(PathBuf, PathBuf)>,
    pub food_catalogue: Option<PathBuf>,
    pdf_worker: Option<PathBuf>,
    /// Wakes the CalDAV loop after Wren changes an event.
    pub caldav_kick: tokio::sync::Notify,
    /// Quiet hours on the phone's clock (D46): messages wait until the window ends.
    pub quiet: Option<(chrono::NaiveTime, chrono::NaiveTime)>,
    /// Wren's chat gateway, set once after the hub is shared (`chat::spawn` needs the `Arc`).
    /// Empty when the hub runs without `--hermes`.
    pub chat: std::sync::OnceLock<chat::Chat>,
    /// `wren-execd`'s socket: approved plans run there.
    pub execd: PathBuf,
    /// The emergency stop: while this file exists no plan is approved (execd refuses too).
    pub stop_flag: PathBuf,
    /// wren-execd serves one connection at a time: plans queue here, so the time limit counts
    /// only the run, not the wait.
    pub exec_lock: tokio::sync::Mutex<()>,
    /// How long the hub waits for wren-execd's reply once connected.
    pub exec_timeout: std::time::Duration,
    /// `--auto-approve`: routine plans run without a tap (D51).
    pub auto_approve: bool,
    /// How long `ops.propose` waits for an automatic plan's result.
    pub inline_wait: std::time::Duration,
    /// Speech to text and back (`--voice`); None: those routes answer 503.
    pub voice: Option<voice::Voice>,
    /// Auto-approved plans wait here for [`ops::spawn_auto`], which needs the shared `Arc<Hub>`.
    pub(crate) auto_tx: tokio::sync::mpsc::UnboundedSender<AutoRun>,
    auto_rx: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<AutoRun>>>,
}

impl Hub {
    pub fn new(mut db: Db, store: Store) -> Result<Self, String> {
        let hub_db_id = db.sync_db_id().map_err(|e| e.to_string())?;
        let (auto_tx, auto_rx) = tokio::sync::mpsc::unbounded_channel();
        Ok(Self {
            db: Mutex::new(db),
            store: Mutex::new(store),
            hub_db_id,
            failures: AtomicU32::new(0),
            files: None,
            food_catalogue: None,
            pdf_worker: None,
            caldav_kick: tokio::sync::Notify::new(),
            quiet: None,
            chat: std::sync::OnceLock::new(),
            execd: PathBuf::from(ops::EXECD),
            stop_flag: PathBuf::from(ops::STOP_FLAG),
            exec_lock: tokio::sync::Mutex::new(()),
            exec_timeout: ops::EXEC_TIMEOUT,
            auto_approve: false,
            inline_wait: ops::INLINE_WAIT,
            voice: None,
            auto_tx,
            auto_rx: Mutex::new(Some(auto_rx)),
        })
    }

    /// The hub's own trusted executable, never supplied by a chat or attachment.
    pub fn with_pdf_worker(mut self, binary: PathBuf) -> Self {
        self.pdf_worker = Some(binary);
        self
    }

    /// Lets routine plans run without a tap (see `wren_ops::auto_ok`).
    pub fn with_auto_approve(mut self, on: bool) -> Self {
        self.auto_approve = on;
        self
    }

    /// Where speech is turned into text and back.
    pub fn with_voice(mut self, v: voice::Voice) -> Self {
        self.voice = Some(v);
        self
    }

    pub(crate) fn take_auto_rx(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<AutoRun>> {
        self.auto_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Where `wren-execd` listens and where the emergency stop flag lives.
    pub fn with_ops(mut self, execd: PathBuf, stop_flag: PathBuf) -> Self {
        self.execd = execd;
        self.stop_flag = stop_flag;
        self
    }

    /// Sets quiet hours, e.g. 03:00 to 07:00 (a window may cross midnight).
    pub fn with_quiet(mut self, from: chrono::NaiveTime, to: chrono::NaiveTime) -> Self {
        self.quiet = Some((from, to));
        self
    }

    /// When the current quiet window ends (UTC), or None outside it. Uses the phone's time zone;
    /// with none reported yet, the server's.
    pub fn quiet_until(&self, s: &Store, at: chrono::DateTime<chrono::Utc>) -> Option<String> {
        let (from, to) = self.quiet?;
        let tz = s.device_setting("tz").ok().flatten();
        quiet_end(from, to, tz.as_deref(), at)
    }

    /// Where hub.db and devices.db live, so Wren's tools can open a read-only connection.
    pub fn with_files(mut self, hub_db: PathBuf, store: PathBuf) -> Self {
        self.files = Some((hub_db, store));
        self
    }
}

/// The end of the quiet window that contains `at`, as UTC RFC 3339; None outside it.
pub fn quiet_end(
    from: chrono::NaiveTime,
    to: chrono::NaiveTime,
    tz: Option<&str>,
    at: chrono::DateTime<chrono::Utc>,
) -> Option<String> {
    use chrono::{Days, TimeZone};
    let tz: chrono_tz::Tz = tz.and_then(|t| t.parse().ok()).unwrap_or(chrono_tz::UTC);
    let local = at.with_timezone(&tz);
    let t = local.time();
    let inside = if from <= to {
        t >= from && t < to
    } else {
        t >= from || t < to
    };
    if !inside {
        return None;
    }
    let day = if t >= to {
        local.date_naive() + Days::new(1)
    } else {
        local.date_naive()
    };
    // A DST gap at `to` is skipped forward by an hour.
    let end = tz
        .from_local_datetime(&day.and_time(to))
        .earliest()
        .or_else(|| {
            tz.from_local_datetime(&(day.and_time(to) + chrono::Duration::hours(1)))
                .earliest()
        })?;
    Some(
        end.with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    )
}

type ApiError = (StatusCode, Json<serde_json::Value>);

fn err(code: StatusCode, msg: &str) -> ApiError {
    (code, Json(serde_json::json!({ "error": msg })))
}

fn internal<E: std::fmt::Display>(e: E) -> ApiError {
    eprintln!("pulse-hub: {e}");
    err(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
}

fn auth(hub: &Hub, h: &HeaderMap) -> Result<String, ApiError> {
    paired(hub, h, Store::device_for)
}

/// `auth` for the polls of an open stream: a phone that has gone silent must not look present.
fn still_paired(hub: &Hub, h: &HeaderMap) -> Result<String, ApiError> {
    paired(hub, h, Store::device_of)
}

fn paired(
    hub: &Hub,
    h: &HeaderMap,
    find: fn(&Store, &str) -> rusqlite::Result<Option<String>>,
) -> Result<String, ApiError> {
    if h.get_all("authorization").iter().count() != 1 {
        return Err(err(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    let token = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "unauthorized"))?;
    let s = hub.store.lock().map_err(internal)?;
    find(&s, token)
        .map_err(internal)?
        .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "unauthorized"))
}

/// For a route whose real work a later package adds.
pub(crate) fn not_yet(what: &str) -> ApiError {
    err(
        StatusCode::NOT_IMPLEMENTED,
        &format!("{what} isn't available on this hub yet"),
    )
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(internal)?
}

async fn pair(
    State(hub): State<Arc<Hub>>,
    Json(req): Json<PairRequest>,
) -> Result<Json<PairReply>, ApiError> {
    blocking(move || {
        let got = hub
            .store
            .lock()
            .map_err(internal)?
            .redeem(&req.code, &req.device_name)
            .map_err(internal)?;
        match got {
            Some((device_id, token)) => {
                eprintln!("pulse-hub: device paired");
                Ok(Json(PairReply {
                    device_id,
                    token,
                    hub_db_id: hub.hub_db_id.clone(),
                }))
            }
            None => {
                if hub.failures.fetch_add(1, Ordering::SeqCst) + 1 >= PAIR_MAX_FAILURES {
                    hub.store
                        .lock()
                        .map_err(internal)?
                        .cancel_codes()
                        .map_err(internal)?;
                    hub.failures.store(0, Ordering::SeqCst);
                    eprintln!("pulse-hub: too many wrong pairing codes; open codes cancelled");
                }
                Err(err(StatusCode::FORBIDDEN, "invalid or expired code"))
            }
        }
    })
    .await
}

async fn health(State(hub): State<Arc<Hub>>, h: HeaderMap) -> Result<Json<HubHealth>, ApiError> {
    blocking(move || {
        auth(&hub, &h)?;
        Ok(Json(HubHealth {
            hub_db_id: hub.hub_db_id.clone(),
            schema: pulse_core::SCHEMA_VERSION,
        }))
    })
    .await
}

async fn push(
    State(hub): State<Arc<Hub>>,
    h: HeaderMap,
    Json(req): Json<PushRequest>,
) -> Result<Json<PushReply>, ApiError> {
    blocking(move || {
        let device = auth(&hub, &h)?;
        if req.since < 0 {
            return Err(err(StatusCode::BAD_REQUEST, "bad cursor"));
        }
        let rep = hub
            .db
            .lock()
            .map_err(internal)?
            .sync_apply(&req.rows, &device, req.since)
            .map_err(|e| err(StatusCode::UNPROCESSABLE_ENTITY, &e.to_string()))?;
        hub.store
            .lock()
            .map_err(internal)?
            .mark_pushed(&device)
            .map_err(internal)?;
        Ok(Json(PushReply {
            hub_db_id: hub.hub_db_id.clone(),
            kept: rep.kept,
            conflicts: rep.conflicts,
        }))
    })
    .await
}

#[derive(serde::Deserialize)]
struct PullQuery {
    since: i64,
    limit: Option<u32>,
}

async fn pull(
    State(hub): State<Arc<Hub>>,
    h: HeaderMap,
    Query(q): Query<PullQuery>,
) -> Result<Json<PullReply>, ApiError> {
    blocking(move || {
        let device = auth(&hub, &h)?;
        let limit = q.limit.unwrap_or(500).clamp(1, 2000);
        let batch = hub
            .db
            .lock()
            .map_err(internal)?
            .sync_changes(q.since.max(0), &device, limit)
            .map_err(internal)?;
        Ok(Json(PullReply {
            hub_db_id: hub.hub_db_id.clone(),
            batch,
        }))
    })
    .await
}

#[derive(serde::Deserialize)]
struct AfterQuery {
    #[serde(default)]
    after: i64,
}

async fn messages(
    State(hub): State<Arc<Hub>>,
    h: HeaderMap,
    Query(q): Query<AfterQuery>,
) -> Result<Json<Vec<WrenMessage>>, ApiError> {
    blocking(move || {
        let device = auth(&hub, &h)?;
        let s = hub.store.lock().map_err(internal)?;
        if hub.quiet_until(&s, chrono::Utc::now()).is_some() {
            return Ok(Json(Vec::new())); // held: the phone's cursor picks them up after
        }
        Ok(Json(
            s.messages_after(&device, q.after, 50).map_err(internal)?,
        ))
    })
    .await
}

/// SSE: every message after `after`, then new ones as they arrive. The token is checked again
/// on every poll, so a revoked phone is cut off within one interval.
async fn stream(
    State(hub): State<Arc<Hub>>,
    h: HeaderMap,
    Query(q): Query<AfterQuery>,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, std::convert::Infallible>>>, ApiError>
{
    let hub2 = hub.clone();
    let h2 = h.clone();
    blocking(move || auth(&hub2, &h2)).await?;
    let s = futures_util::stream::unfold(
        (hub, h, q.after, Vec::<WrenMessage>::new()),
        |(hub, h, mut after, mut queued)| async move {
            loop {
                if !queued.is_empty() {
                    let m = queued.remove(0);
                    after = m.id;
                    let ev = Event::default()
                        .id(m.id.to_string())
                        .json_data(&m)
                        .unwrap_or_else(|_| Event::default().comment("bad message"));
                    return Some((Ok(ev), (hub, h, after, queued)));
                }
                // shortcut: polls devices.db every 2 s so `pulse-hub notify` (another process)
                // is seen; use an in-process channel once the proactive engine lives in the hub.
                tokio::time::sleep(Duration::from_secs(2)).await;
                let (hub2, h2) = (hub.clone(), h.clone());
                let got = blocking(move || {
                    let device = still_paired(&hub2, &h2)?;
                    let s = hub2.store.lock().map_err(internal)?;
                    if hub2.quiet_until(&s, chrono::Utc::now()).is_some() {
                        return Ok(Vec::new());
                    }
                    s.messages_after(&device, after, 50).map_err(internal)
                })
                .await;
                match got {
                    Ok(v) => queued = v,
                    Err(_) => return None, // revoked or broken: end the stream, the phone reconnects
                }
            }
        },
    );
    Ok(Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))))
}

/// The phone's non-secret settings (time zone, currency, ...), for Wren to read.
async fn settings(
    State(hub): State<Arc<Hub>>,
    h: HeaderMap,
    Json(v): Json<Vec<(String, String)>>,
) -> Result<StatusCode, ApiError> {
    blocking(move || {
        let device = auth(&hub, &h)?;
        if v.len() > 500 || v.iter().any(|(k, x)| k.len() > 100 || x.len() > 16_000) {
            return Err(err(
                StatusCode::UNPROCESSABLE_ENTITY,
                "too many or too long settings",
            ));
        }
        let v: Vec<_> = v
            .into_iter()
            .filter(|(k, _)| !pulse_core::hub_client::is_secret_key(k))
            .collect();
        let mut s = hub.store.lock().map_err(internal)?;
        s.set_device_settings(&device, &v).map_err(internal)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn answer(
    State(hub): State<Arc<Hub>>,
    h: HeaderMap,
    UrlPath(id): UrlPath<i64>,
    Json(a): Json<WrenAnswer>,
) -> Result<StatusCode, ApiError> {
    blocking(move || {
        let device = auth(&hub, &h)?;
        let text_ok = a.text.as_deref().is_none_or(|t| t.len() <= 2000);
        let needs_text = a.action == "reply";
        if !matches!(a.action.as_str(), "done" | "not_yet" | "snooze" | "reply")
            || !text_ok
            || (needs_text && a.text.as_deref().is_none_or(|t| t.trim().is_empty()))
        {
            return Err(err(StatusCode::UNPROCESSABLE_ENTITY, "bad answer"));
        }
        // shortcut: answers are stored only; the proactive engine (W4) passes them to Wren.
        let found = hub.store.lock().map_err(internal)?.answer(id, &device, &a);
        match found.map_err(internal)? {
            true => {
                // A yes/no to a bulk delete Wren asked about runs or declines it here.
                if let Err(e) = tools::on_answer(&hub, id, &a.action) {
                    eprintln!("pulse-hub: confirmation {id}: {e}");
                }
                Ok(StatusCode::NO_CONTENT)
            }
            false => Err(err(StatusCode::NOT_FOUND, "no such message")),
        }
    })
    .await
}

/// The chat routes that the phone API and Vela's listener share. Each listener puts its own auth
/// around them, which runs before a body is read.
pub(crate) fn chat_routes() -> Router<Arc<Hub>> {
    conversations::routes()
        .merge(chat::routes())
        .merge(files::routes())
        .merge(voice::routes())
}

async fn finance_server_route(
    State(hub): State<Arc<Hub>>,
) -> axum::Json<pulse_types::FinanceServer> {
    axum::Json(ada::current(&hub))
}

async fn finance_server_set_route(
    State(hub): State<Arc<Hub>>,
    axum::Json(new): axum::Json<pulse_types::FinanceServer>,
) -> Result<axum::Json<pulse_types::FinanceServer>, (axum::http::StatusCode, String)> {
    ada::connect(&hub, &new)
        .await
        .map(axum::Json)
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))
}

async fn phone_auth(
    State(hub): State<Arc<Hub>>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    match auth(&hub, req.headers()) {
        Ok(_) => {
            req.extensions_mut().insert(chat::Who("phone"));
            next.run(req).await
        }
        Err(e) => e.into_response(),
    }
}

/// For a route that takes a body without a token: all of it has to arrive within `limit`, or a few
/// stalled requests could keep the phone out.
async fn in_time(
    limit: Duration,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    match tokio::time::timeout(limit, next.run(req)).await {
        Ok(r) => r,
        Err(_) => err(StatusCode::REQUEST_TIMEOUT, "too slow").into_response(),
    }
}

pub fn router(hub: Arc<Hub>) -> Router {
    // Every route that takes a body sits behind the layer, so none is read without a token.
    let authed = chat_routes()
        .route(
            "/v1/foods/lookup",
            post(foods::lookup).layer(DefaultBodyLimit::max(1024)),
        )
        .route(
            "/v1/foods/search",
            post(foods::search).layer(DefaultBodyLimit::max(2048)),
        )
        .route("/v1/sync/push", post(push))
        .route("/v1/messages/{id}/answer", post(answer))
        .route("/v1/settings", post(settings))
        .route("/v1/chat/send", post(chat::send_route))
        // Phone only: these are not in the routes Vela shares.
        .route(
            "/v1/providers",
            get(chat::providers_route).post(chat::provider_set_route),
        )
        .route(
            "/v1/finance-server",
            get(finance_server_route).post(finance_server_set_route),
        )
        .route("/v1/approvals/{id}/answer", post(ops::answer_route))
        .route("/v1/ops/stop", post(ops::stop_route))
        .route_layer(axum::middleware::from_fn_with_state(
            hub.clone(),
            phone_auth,
        ));
    Router::new()
        .merge(authed)
        .route(
            "/v1/pair",
            post(pair)
                .layer(DefaultBodyLimit::max(2048))
                .layer(axum::middleware::from_fn(|req, next| {
                    in_time(HEADER_TIMEOUT, req, next)
                })),
        )
        .route("/v1/health", get(health))
        .route("/v1/sync/pull", get(pull))
        .route("/v1/messages", get(messages))
        .route("/v1/messages/stream", get(stream))
        .route("/v1/chat/log", get(chat::log_route))
        .route("/v1/chat/stream", get(chat::stream_route))
        .route("/v1/approvals/{id}", get(ops::card_route))
        .route("/v1/ops/access", get(ops::access_get_route))
        .route("/v1/ops/stop", get(ops::stop_get_route))
        .layer(axum::middleware::map_response(
            |mut response: axum::response::Response| async move {
                response.headers_mut().insert(
                    axum::http::header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("no-store"),
                );
                response
            },
        ))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(hub)
}

/// How long a connection may take to send a request's headers, and may sit idle between requests.
const HEADER_TIMEOUT: Duration = Duration::from_secs(15);

/// Accepts TLS connections until the process ends.
pub async fn serve(listener: tokio::net::TcpListener, tls: tokio_rustls::TlsAcceptor, app: Router) {
    serve_with(listener, tls, app, HEADER_TIMEOUT).await
}

/// `serve` with its own header time limit. Responses (the streams) are not limited by it.
pub async fn serve_with(
    listener: tokio::net::TcpListener,
    tls: tokio_rustls::TlsAcceptor,
    app: Router,
    headers: Duration,
) {
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    let slots = Arc::new(tokio::sync::Semaphore::new(64));
    loop {
        let Ok((tcp, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        // Best effort: without it the connection still works.
        let _ = drop_dead_peers(&tcp);
        let (tls, app) = (tls.clone(), app.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let Ok(Ok(stream)) =
                tokio::time::timeout(Duration::from_secs(10), tls.accept(tcp)).await
            else {
                return;
            };
            let svc = hyper_util::service::TowerToHyperService::new(app);
            // HTTP/1 only: no ALPN is offered, so clients speak it, and the version sniffing of
            // the auto builder has no time limit.
            let mut server =
                hyper_util::server::conn::auto::Builder::new(TokioExecutor::new()).http1_only();
            server
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(headers);
            // Bound idle and streaming sessions. The app reconnects streams with its cursor.
            let _ = tokio::time::timeout(
                Duration::from_secs(1800),
                server.serve_connection(TokioIo::new(stream), svc),
            )
            .await;
        });
    }
}

/// A phone that vanished is dropped after about a minute: keepalive for a quiet connection, and on
/// Linux a limit on unacknowledged data, which keepalive does not cover.
fn drop_dead_peers(tcp: &tokio::net::TcpStream) -> std::io::Result<()> {
    let s = socket2::SockRef::from(tcp);
    let probe = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(10))
        .with_retries(4);
    s.set_tcp_keepalive(&probe)?;
    #[cfg(target_os = "linux")]
    s.set_tcp_user_timeout(Some(Duration::from_secs(60)))?;
    Ok(())
}

/// One request from pulse-mcp (see `pulse_mcp` for the line protocol) to one reply.
pub fn tool_request(hub: &Hub, line: &str) -> serde_json::Value {
    use serde_json::json;
    let Ok(r) = serde_json::from_str::<serde_json::Value>(line) else {
        return json!({ "error": "bad request" });
    };
    match r["op"].as_str() {
        Some("list") => json!({ "tools": tools::list() }),
        Some("call") => {
            let name = r["name"].as_str().unwrap_or("");
            let args = r.get("args").cloned().unwrap_or(json!({}));
            match tools::call(hub, name, &args) {
                Ok(v) => json!({ "ok": v }),
                Err(e) => json!({ "error": e }),
            }
        }
        _ => json!({ "error": "unknown op" }),
    }
}

/// Wren's socket: pulse-mcp connects here. Access is the socket file's permissions
/// (group pulse-hub, 0660), set up by the deployment.
#[cfg(unix)]
pub async fn serve_wren(listener: tokio::net::UnixListener, hub: Arc<Hub>) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    const MAX_LINE: u64 = 1024 * 1024;
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let hub = hub.clone();
        tokio::spawn(async move {
            let (r, mut w) = stream.into_split();
            let mut r = BufReader::new(r);
            loop {
                let mut line = String::new();
                match (&mut r).take(MAX_LINE).read_line(&mut line).await {
                    Ok(0) => return,
                    Ok(_) if !line.ends_with('\n') => return, // over the limit or cut off
                    Ok(_) => {}
                    Err(_) => return,
                }
                let hub = hub.clone();
                let reply = tokio::task::spawn_blocking(move || tool_request(&hub, &line))
                    .await
                    .unwrap_or_else(|_| serde_json::json!({ "error": "tool crashed" }));
                if w.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
        });
    }
}

#[cfg(test)]
mod body_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn a_body_that_never_comes_is_not_waited_for() {
        let slow = axum::middleware::from_fn(|q, n| in_time(Duration::from_millis(100), q, n));
        let app: Router = Router::new().route("/", post(|_: String| async { "ok" }).layer(slow));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await });
        let mut tcp = tokio::net::TcpStream::connect(at).await.unwrap();
        let head = b"POST / HTTP/1.1\r\nhost: x\r\ncontent-length: 100\r\n\r\nab";
        tcp.write_all(head).await.unwrap();
        let mut got = [0; 12];
        let read = tcp.read_exact(&mut got);
        tokio::time::timeout(Duration::from_secs(5), read)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&got, b"HTTP/1.1 408");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod socket_tests {
    use super::*;

    #[tokio::test]
    async fn accepted_sockets_drop_vanished_peers() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp = tokio::net::TcpStream::connect(l.local_addr().unwrap())
            .await
            .unwrap();
        drop_dead_peers(&tcp).unwrap();
        let s = socket2::SockRef::from(&tcp);
        let secs = Duration::from_secs;
        assert!(s.keepalive().unwrap());
        assert_eq!(s.tcp_keepalive_time().unwrap(), secs(30));
        assert_eq!(s.tcp_keepalive_interval().unwrap(), secs(10));
        assert_eq!(s.tcp_keepalive_retries().unwrap(), 4);
        assert_eq!(s.tcp_user_timeout().unwrap(), Some(secs(60)));
    }
}
