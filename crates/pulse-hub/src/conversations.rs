//! Wren's conversations: the threads, their log, paging and search.
//!
//! `main` is the thread Pulse and Vela have always shared. Reads for clients that know only
//! `main` also carry the approval cards of every other thread, so no card goes unseen.

use crate::chat::{configured, v1_entry, v1_shows};
use crate::{ApiError, Hub, Store, blocking, err, internal, now};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch};
use axum::{Json, Router};
use pulse_types::{
    ChatEntry, ChatFile, ChatHit, ChatLive, Conversation, ConversationNew, ConversationPatch, MAIN,
    ToolCall,
};
use rusqlite::{OptionalExtension, Row, params};
use serde_json::{Value, json};
use std::sync::Arc;

/// Most entries in one reply of `/v1/chat/log` or one stream replay.
pub const PAGE: u32 = 500;
const MAX_TITLE: usize = 200;
const MAX_QUERY: usize = 200;
/// Characters kept on each side of a search match.
const AROUND: usize = 80;

/// Characters of one message, and bytes of all of them, that a new Hermes session is told.
const MESSAGE: usize = 4000;
const RECORD: usize = 40_000;
/// Characters of a title made from the first message.
const AUTO_TITLE: usize = 60;
/// Characters kept of a background job's result.
const MAX_RESULT: usize = 50_000;

/// A row of `chat_turns`.
#[derive(Debug, Clone)]
pub(crate) struct Turn {
    pub id: String,
    pub conversation: String,
    /// The `owner` or `system` entry it answers.
    pub entry: i64,
    pub run: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct RunPosition {
    pub after: Option<u64>,
    /// The entry being written, and whether its text is still empty.
    pub open: Option<(i64, bool)>,
    pub text: String,
    pub parked: bool,
}

/// What to read from the log.
pub struct LogPage<'a> {
    pub conversation: &'a str,
    /// Only newer entries, oldest first. 0: the newest ones.
    pub after: i64,
    /// Only older entries, the newest of them.
    pub before: Option<i64>,
    pub limit: u32,
    /// Also the approval cards of other conversations: the pending ones, and when catching up
    /// (`after` > 0) the ones that waited for the owner and were answered meanwhile.
    pub cards: bool,
}

const CONVERSATION: &str =
    "SELECT c.id, c.title, c.kind, c.model, c.provider, c.effort, c.pinned_at,
        (SELECT l.created_at FROM chat_log l WHERE l.conversation_id = c.id AND l.deleted_at IS NULL
         ORDER BY l.id DESC LIMIT 1) AS last_entry_at, c.created_at
     FROM conversations c WHERE c.deleted_at IS NULL";

fn conversation_row(r: &Row) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: r.get(0)?,
        title: r.get(1)?,
        kind: r.get(2)?,
        model: r.get(3)?,
        provider: r.get(4)?,
        effort: r.get(5)?,
        pinned_at: r.get(6)?,
        last_entry_at: r.get(7)?,
        created_at: r.get(8)?,
    })
}

impl Store {
    /// Pinned ones first, then the latest active.
    pub fn conversations(&self) -> rusqlite::Result<Vec<Conversation>> {
        // shortcut: the 500 most relevant; page when cron runs make more threads than that.
        let mut st = self.conn.prepare(&format!(
            "SELECT * FROM ({CONVERSATION}) ORDER BY pinned_at IS NULL, pinned_at DESC,
                 coalesce(last_entry_at, created_at) DESC LIMIT 500"
        ))?;
        st.query_map([], conversation_row)?.collect()
    }

    pub fn conversation(&self, id: &str) -> rusqlite::Result<Option<Conversation>> {
        self.conn
            .query_row(
                &format!("{CONVERSATION} AND c.id = ?1"),
                [id],
                conversation_row,
            )
            .optional()
    }

    /// `kind`: chat, cron or background.
    pub fn add_conversation(&self, kind: &str, c: &ConversationNew) -> rusqlite::Result<String> {
        let id = uuid::Uuid::now_v7().to_string();
        self.conn.execute(
            "INSERT INTO conversations (id, title, kind, model, provider, effort, created_at, updated_at)
             VALUES (?1, ?2, ?3, nullif(?4, ''), nullif(?5, ''), nullif(?6, ''), ?7, ?7)",
            params![id, c.title, kind, c.model, c.provider, c.effort, now()],
        )?;
        Ok(id)
    }

    /// False if there is no such conversation. An empty model, provider or effort clears it.
    pub fn patch_conversation(&self, id: &str, p: &ConversationPatch) -> rusqlite::Result<bool> {
        Ok(self.conn.execute(
            "UPDATE conversations SET
                 title = coalesce(?2, title),
                 pinned_at = CASE WHEN ?3 IS NULL THEN pinned_at WHEN ?3 THEN coalesce(pinned_at, ?7) END,
                 model = nullif(coalesce(?4, model), ''),
                 provider = nullif(coalesce(?5, provider), ''),
                 effort = nullif(coalesce(?6, effort), ''),
                 updated_at = ?7
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, p.title, p.pinned, p.model, p.provider, p.effort, now()],
        )? == 1)
    }

    /// Soft-deletes a conversation with its entries and files.
    pub fn delete_conversation(&mut self, id: &str) -> rusqlite::Result<()> {
        let t = now();
        let tx = self.conn.transaction()?;
        for (table, key) in [
            ("conversations", "id"),
            ("chat_log", "conversation_id"),
            ("chat_files", "conversation_id"),
        ] {
            tx.execute(
                &format!(
                    "UPDATE {table} SET deleted_at = ?2, updated_at = ?2 WHERE {key} = ?1 AND deleted_at IS NULL"
                ),
                params![id, t],
            )?;
        }
        tx.commit()
    }

    /// Wren is working in it, or one of its cards is still open.
    pub fn conversation_busy(&self, id: &str) -> rusqlite::Result<bool> {
        self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM chat_turns
                 WHERE conversation_id = ?1 AND state IN ('queued', 'running') AND deleted_at IS NULL)
             OR EXISTS (SELECT 1 FROM chat_log l JOIN approvals a ON a.id = l.approval_id
                 WHERE l.conversation_id = ?1 AND l.deleted_at IS NULL
                   AND a.state IN ('pending', 'approved', 'running'))",
            [id],
            |r| r.get(0),
        )
    }

    /// Hermes's session for a conversation; None before its first run. Stored as "" when the next
    /// run must start a new one: on NULL, `Store::open` brings back the one of older hubs.
    pub fn session(&self, conversation: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT session_id FROM conversations WHERE id = ?1",
                [conversation],
                |r| r.get(0),
            )
            .optional()
            .map(|s| s.flatten().filter(|s: &String| !s.is_empty()))
    }

    pub fn set_session(&self, conversation: &str, session: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE conversations SET session_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![conversation, session, now()],
        )?;
        Ok(())
    }

    /// Files a queued turn answering `entry`, under an id made by the caller.
    pub fn add_turn(&self, id: &str, conversation: &str, entry: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO chat_turns (id, conversation_id, entry_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id, conversation, entry, now()],
        )?;
        Ok(())
    }

    /// `state`: queued, running, done, failed, stopped or interrupted.
    pub fn set_turn(&self, id: &str, state: &str, run: Option<&str>) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE chat_turns SET state = ?2, run_id = coalesce(?3, run_id), updated_at = ?4 WHERE id = ?1",
            params![id, state, run, now()],
        )?;
        Ok(())
    }

    /// What the owner picked for one turn.
    pub(crate) fn set_turn_choice(
        &self,
        id: &str,
        model: &Option<String>,
        hints: &[String],
    ) -> rusqlite::Result<()> {
        let hints = (!hints.is_empty()).then(|| json!(hints).to_string());
        self.conn.execute(
            "UPDATE chat_turns SET model = nullif(?2, ''), tool_hints_json = ?3 WHERE id = ?1",
            params![id, model, hints],
        )?;
        Ok(())
    }

    /// The model and tool hints of a turn.
    pub(crate) fn turn_choice(&self, id: &str) -> rusqlite::Result<(Option<String>, Vec<String>)> {
        self.conn.query_row(
            "SELECT model, tool_hints_json FROM chat_turns WHERE id = ?1",
            [id],
            |r| {
                let hints: Option<String> = r.get(1)?;
                let hints = hints.and_then(|h| serde_json::from_str(&h).ok());
                Ok((r.get(0)?, hints.unwrap_or_default()))
            },
        )
    }

    /// The oldest queued turn of a conversation that is not in `busy`.
    pub(crate) fn next_turn(&self, busy: &[String]) -> rusqlite::Result<Option<Turn>> {
        self.turns("queued")
            .map(|v| v.into_iter().find(|t| !busy.contains(&t.conversation)))
    }

    /// Every turn in `state`, oldest first.
    pub(crate) fn turns(&self, state: &str) -> rusqlite::Result<Vec<Turn>> {
        self.conn
            .prepare_cached(
                "SELECT id, conversation_id, entry_id, run_id FROM chat_turns
                 WHERE state = ?1 AND deleted_at IS NULL ORDER BY rowid",
            )?
            .query_map([state], |r| {
                Ok(Turn {
                    id: r.get(0)?,
                    conversation: r.get(1)?,
                    entry: r.get(2)?,
                    run: r.get(3)?,
                })
            })?
            .collect()
    }

    pub(crate) fn queued_in(&self, conversation: &str) -> rusqlite::Result<i64> {
        self.conn.query_row(
            "SELECT count(*) FROM chat_turns
             WHERE conversation_id = ?1 AND state = 'queued' AND deleted_at IS NULL",
            [conversation],
            |r| r.get(0),
        )
    }

    /// The owner's waiting messages won't be answered. Notes from the hub stay queued: Wren must
    /// still hear how a plan went.
    pub(crate) fn stop_queued(&self, conversation: &str) -> rusqlite::Result<usize> {
        self.conn.execute(
            "UPDATE chat_turns SET state = 'stopped', updated_at = ?2
             WHERE conversation_id = ?1 AND state = 'queued' AND deleted_at IS NULL
               AND entry_id IN (SELECT id FROM chat_log WHERE role = 'owner')",
            params![conversation, now()],
        )
    }

    /// What a restarted hub needs to go on with a run: the last event it handled, and the open
    /// entry and text it wrote. None if that isn't known, so events can't be told apart.
    pub(crate) fn run_position(&self, run: &str) -> rusqlite::Result<Option<RunPosition>> {
        let after = self
            .kv(&format!("run.{run}"))?
            .and_then(|v| v.parse::<u64>().ok());
        let mut at = RunPosition {
            after,
            ..Default::default()
        };
        let mut st = self.conn.prepare(
            "SELECT id, text, done FROM chat_log
             WHERE run_id = ?1 AND role = 'wren' AND deleted_at IS NULL ORDER BY id",
        )?;
        let rows = st.query_map([run], |r| {
            Ok((r.get(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?))
        })?;
        for row in rows {
            let (id, text, done) = row?;
            at.text.push_str(&text);
            at.open = (!done).then_some((id, text.is_empty()));
        }
        at.parked = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM approvals
                 WHERE run_id = ?1 AND state = 'pending' AND deleted_at IS NULL)",
            [run],
            |r| r.get(0),
        )?;
        let written = !at.text.is_empty() || at.open.is_some() || at.parked;
        Ok((after.is_some() || !written).then_some(at))
    }

    /// Remembers the last event of a run that was handled; None forgets the run.
    pub(crate) fn set_run_position(&self, run: &str, id: Option<u64>) -> rusqlite::Result<()> {
        let key = format!("run.{run}");
        match id {
            Some(id) => self.set_kv(&key, &id.to_string()),
            None => self
                .conn
                .execute("DELETE FROM hub_kv WHERE key = ?1", [key])
                .map(|_| ()),
        }
    }

    /// Hermes prompts still pending whose run is none of `alive` become `expired`.
    pub(crate) fn expire_orphans(&self, alive: &[String]) -> rusqlite::Result<Vec<String>> {
        if alive.is_empty() {
            return self.expire_prompts(None);
        }
        let runs: Vec<String> = self
            .conn
            .prepare(
                "SELECT DISTINCT coalesce(run_id, '') FROM approvals
                 WHERE kind IN ('hermes_approval', 'hermes_clarify') AND state = 'pending'
                   AND deleted_at IS NULL",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for run in runs.iter().filter(|r| !alive.contains(r)) {
            out.extend(self.expire_prompts(Some(run))?);
        }
        Ok(out)
    }

    /// Whether this prompt of a run has its card already.
    pub(crate) fn prompt_filed(&self, run: &str, request: &str) -> rusqlite::Result<bool> {
        self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM approvals WHERE run_id = ?1 AND request_id = ?2)",
            [run, request],
            |r| r.get(0),
        )
    }

    /// Where an approval's card and its result are shown. It says nothing about who may answer.
    pub(crate) fn set_approval_conversation(
        &self,
        id: &str,
        conversation: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE approvals SET conversation_id = ?2 WHERE id = ?1",
            [id, conversation],
        )?;
        Ok(())
    }

    /// Turns still queued or running, in every conversation.
    pub fn open_turns(&self) -> rusqlite::Result<i64> {
        self.conn.query_row(
            "SELECT count(*) FROM chat_turns WHERE state IN ('queued', 'running') AND deleted_at IS NULL",
            [],
            |r| r.get(0),
        )
    }

    /// At start-up: turns the last process was running become `interrupted`, except those of the
    /// runs in `alive`. A turn with no run id yet is started again (see `Chat::take_over`). True if
    /// there were any, including in the counter that older hubs kept in `hub_kv`. Queued ones were never started and stay. Not part of [`Store::open`], which the
    /// CLI also calls while the hub runs.
    pub fn interrupt_turns(&self, alive: &[String]) -> rusqlite::Result<bool> {
        const OLD: &str = "wren.pending_turns";
        let old = self.kv(OLD)?.is_some_and(|v| v != "0");
        self.conn
            .execute("DELETE FROM hub_kv WHERE key = ?1", [OLD])?;
        let n = self.conn.execute(
            "UPDATE chat_turns SET state = 'interrupted', updated_at = ?1
             WHERE state = 'running' AND deleted_at IS NULL AND run_id IS NOT NULL
               AND run_id NOT IN (SELECT value FROM json_each(?2))",
            params![now(), json!(alive).to_string()],
        )?;
        Ok(old || n > 0)
    }

    /// Adds an entry to `main`.
    pub fn log_add(
        &self,
        role: &str,
        text: &str,
        approval_id: Option<&str>,
        run_id: Option<&str>,
        done: bool,
    ) -> rusqlite::Result<i64> {
        self.log_add_in(MAIN, role, text, approval_id, run_id, done)
    }

    pub fn log_add_in(
        &self,
        conversation: &str,
        role: &str,
        text: &str,
        approval_id: Option<&str>,
        run_id: Option<&str>,
        done: bool,
    ) -> rusqlite::Result<i64> {
        self.conn.execute(
            "INSERT INTO chat_log (conversation_id, role, text, approval_id, run_id, done, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![conversation, role, text, approval_id, run_id, done, now()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    fn has_run(&self, conversation: &str, run: &str) -> rusqlite::Result<bool> {
        self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM chat_log WHERE conversation_id = ?1 AND run_id = ?2)",
            [conversation, run],
            |r| r.get(0),
        )
    }

    /// The chat entry showing an approval's card.
    pub fn log_card(&self, approval_id: &str) -> rusqlite::Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT id FROM chat_log WHERE approval_id = ?1 AND role = 'card' AND deleted_at IS NULL",
                [approval_id],
                |r| r.get(0),
            )
            .optional()
    }

    /// After a restart: `wren` entries still streaming are closed and their tools marked failed,
    /// except those of the runs in `alive`. Returns how many entries.
    pub fn log_close_inflight(&self, alive: &[String]) -> rusqlite::Result<usize> {
        let alive = json!(alive).to_string();
        self.conn.execute(
            "UPDATE chat_tools SET state = 'failed', ended_at = ?1, updated_at = ?1
             WHERE state = 'running' AND entry_id IN (SELECT id FROM chat_log
                 WHERE coalesce(run_id, '') NOT IN (SELECT value FROM json_each(?2)))",
            params![now(), alive],
        )?;
        self.conn.execute(
            "UPDATE chat_log SET done = 1, updated_at = ?1 WHERE role = 'wren' AND done = 0
               AND coalesce(run_id, '') NOT IN (SELECT value FROM json_each(?2))",
            params![now(), alive],
        )
    }

    pub(crate) fn set_entry_model(&self, id: i64, model: Option<&str>) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE chat_log SET model = ?2 WHERE id = ?1",
            params![id, model],
        )?;
        Ok(())
    }

    /// The entry of a run that shows this tool call.
    pub(crate) fn tool_entry(&self, run: &str, call: &str) -> rusqlite::Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT l.id FROM chat_tools t JOIN chat_log l ON l.id = t.entry_id
                 WHERE l.run_id = ?1 AND t.call_id = ?2 ORDER BY l.id DESC LIMIT 1",
                [run, call],
                |r| r.get(0),
            )
            .optional()
    }

    /// Adds a tool call to an entry, or moves it on. Returns it as it is now.
    pub(crate) fn put_tool(
        &self,
        entry: i64,
        call: &str,
        name: &str,
        preview: &str,
        state: &str,
        result: Option<&str>,
    ) -> rusqlite::Result<Option<ToolCall>> {
        let t = now();
        let ended = (state != "running").then_some(&t);
        self.conn.execute(
            "INSERT INTO chat_tools (id, entry_id, call_id, name, preview, state, result,
                 started_at, ended_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?8, ?8)
             ON CONFLICT (entry_id, call_id) DO UPDATE SET state = excluded.state,
                 preview = CASE excluded.preview WHEN '' THEN preview ELSE excluded.preview END,
                 result = coalesce(excluded.result, result),
                 ended_at = excluded.ended_at, updated_at = excluded.updated_at",
            params![
                uuid::Uuid::now_v7().to_string(),
                entry,
                call,
                name,
                preview,
                state,
                result,
                t,
                ended
            ],
        )?;
        Ok(self
            .tools_of(entry)?
            .into_iter()
            .find(|t| t.call_id == call))
    }

    /// A run ended: its tool calls that never did are settled. Returns the entries that changed.
    pub(crate) fn close_tools(&self, run: &str, state: &str) -> rusqlite::Result<Vec<i64>> {
        let mut ids: Vec<i64> = self
            .conn
            .prepare(
                "UPDATE chat_tools SET state = ?2, ended_at = ?3, updated_at = ?3
                 WHERE state = 'running' AND entry_id IN (SELECT id FROM chat_log WHERE run_id = ?1)
                 RETURNING entry_id",
            )?
            .query_map(params![run, state, now()], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    /// What was said before `entry` gets its answer, for a new Hermes session: the newest
    /// messages that fit, one per paragraph. Text in it can't pass for another speaker, or end
    /// the fence it is put in.
    pub(crate) fn record(&self, conversation: &str, entry: i64) -> rusqlite::Result<String> {
        // Replies after `entry` answer messages that were queued before it.
        let mut st = self.conn.prepare(
            "SELECT role, text FROM chat_log
             WHERE conversation_id = ?1 AND deleted_at IS NULL AND text != ''
               AND ((id < ?2 AND role IN ('owner', 'wren', 'system')) OR (id > ?2 AND role = 'wren'))
             ORDER BY id DESC LIMIT 60",
        )?;
        let rows = st.query_map(params![conversation, entry], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let (mut all, mut left) = (Vec::new(), RECORD);
        for row in rows {
            let (role, text) = row?;
            let who = match role.as_str() {
                "owner" => "Owner",
                "wren" => "Wren",
                _ => "Hub note",
            };
            let cut = text.chars().take(MESSAGE).collect::<String>();
            let more = if cut.len() < text.len() { " …" } else { "" };
            let line = format!(
                "{who}: {}{more}\n",
                crate::ops::defang(cut.trim()).replace('\n', "\n  ")
            );
            if line.len() > left {
                break;
            }
            left -= line.len();
            all.push(line);
        }
        all.reverse();
        Ok(all.concat())
    }

    /// The owner's last message, and whether Wren was given anything after it.
    pub(crate) fn last_owner_entry(
        &self,
        conversation: &str,
    ) -> rusqlite::Result<Option<(i64, bool)>> {
        self.conn
            .query_row(
                "SELECT l.id, EXISTS (SELECT 1 FROM chat_turns t
                     WHERE t.conversation_id = ?1 AND t.entry_id > l.id AND t.deleted_at IS NULL)
                 FROM chat_log l WHERE l.conversation_id = ?1 AND l.role = 'owner'
                   AND l.deleted_at IS NULL
                   -- A command the hub handled has no turn, and must never reach Wren.
                   AND (EXISTS (SELECT 1 FROM chat_turns t WHERE t.entry_id = l.id)
                     OR NOT (trim(l.text) IN ('/stop', '/emergency-stop', '/access')
                       OR trim(l.text) LIKE '/access %'))
                 ORDER BY l.id DESC LIMIT 1",
                [conversation],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }

    /// The answers to `entry`, errors included. Cards stay: they show what the owner allowed.
    pub(crate) fn answers(&self, conversation: &str, entry: i64) -> rusqlite::Result<Vec<i64>> {
        // Without a turn (from before chat_turns) everything after it is the answer.
        self.conn
            .prepare(
                "WITH t AS (SELECT id, run_id FROM chat_turns WHERE entry_id = ?2)
                 SELECT id FROM chat_log WHERE conversation_id = ?1 AND id > ?2
                   AND role IN ('wren', 'error', 'system') AND deleted_at IS NULL
                   AND (NOT EXISTS (SELECT 1 FROM t)
                     OR run_id IN (SELECT id FROM t UNION SELECT run_id FROM t WHERE run_id IS NOT NULL))
                 ORDER BY id",
            )?
            .query_map(params![conversation, entry], |r| r.get(0))?
            .collect()
    }

    pub(crate) fn remove_entries(&self, ids: &[i64]) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE chat_log SET deleted_at = ?2, updated_at = ?2
             WHERE id IN (SELECT value FROM json_each(?1))",
            params![json!(ids).to_string(), now()],
        )?;
        Ok(())
    }

    pub(crate) fn set_text(&self, id: i64, text: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE chat_log SET text = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, text, now()],
        )?;
        Ok(())
    }

    /// Where something from Wren's tools belongs: the conversation it named if there is one,
    /// otherwise `main`. It only picks a place to show things; it never gives anyone a say.
    pub fn route(&self, conversation: Option<&str>) -> rusqlite::Result<String> {
        Ok(match conversation {
            Some(id) if self.conversation(id)?.is_some() => id.into(),
            _ => MAIN.into(),
        })
    }

    pub fn log_append(&self, id: i64, delta: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE chat_log SET text = text || ?2, updated_at = ?3 WHERE id = ?1",
            params![id, delta, now()],
        )?;
        Ok(())
    }

    pub fn log_finish(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE chat_log SET done = 1, updated_at = ?2 WHERE id = ?1",
            params![id, now()],
        )?;
        Ok(())
    }

    /// One entry with its card's current state, tool calls and files.
    pub fn log_entry(&self, id: i64) -> rusqlite::Result<Option<ChatEntry>> {
        let mut st = self.conn.prepare_cached(
            "SELECT role, text, approval_id, done, created_at, conversation_id, model FROM chat_log
             WHERE id = ?1 AND deleted_at IS NULL",
        )?;
        let row = st
            .query_row([id], |r| {
                let approval: Option<String> = r.get(2)?;
                let e = ChatEntry {
                    id,
                    role: r.get(0)?,
                    text: r.get(1)?,
                    done: r.get(3)?,
                    card: None,
                    created_at: r.get(4)?,
                    conversation_id: r.get(5)?,
                    tools: vec![],
                    files: vec![],
                    model: r.get(6)?,
                };
                Ok((e, approval))
            })
            .optional()?;
        let Some((mut e, approval)) = row else {
            return Ok(None);
        };
        if let Some(a) = approval {
            e.card = self.approval(&a)?.map(|a| a.card());
        }
        e.tools = self.tools_of(id)?;
        e.files = self
            .conn
            .prepare_cached(
                "SELECT id, name, mime, bytes, direction FROM chat_files
                 WHERE entry_id = ?1 AND deleted_at IS NULL ORDER BY id",
            )?
            .query_map([id], |r| {
                Ok(ChatFile {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    mime: r.get(2)?,
                    bytes: r.get(3)?,
                    direction: r.get(4)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(Some(e))
    }

    pub(crate) fn tools_of(&self, entry: i64) -> rusqlite::Result<Vec<ToolCall>> {
        self.conn
            .prepare_cached(
                "SELECT call_id, name, preview, state, started_at, ended_at, result FROM chat_tools
                 WHERE entry_id = ?1 AND deleted_at IS NULL ORDER BY started_at, id",
            )?
            .query_map([entry], |r| {
                Ok(ToolCall {
                    call_id: r.get(0)?,
                    name: r.get(1)?,
                    preview: r.get(2)?,
                    state: r.get(3)?,
                    started_at: r.get(4)?,
                    ended_at: r.get(5)?,
                    result: r.get(6)?,
                })
            })?
            .collect()
    }

    fn log_entries(&self, ids: Vec<i64>) -> rusqlite::Result<Vec<ChatEntry>> {
        ids.into_iter()
            .filter_map(|id| self.log_entry(id).transpose())
            .collect()
    }

    /// Entries of every conversation with id > `after`, oldest first.
    pub fn log_after(&self, after: i64, limit: u32) -> rusqlite::Result<Vec<ChatEntry>> {
        let ids = self
            .conn
            .prepare(
                "SELECT id FROM chat_log WHERE id > ?1 AND deleted_at IS NULL ORDER BY id LIMIT ?2",
            )?
            .query_map(params![after, limit], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        self.log_entries(ids)
    }

    /// One page, oldest first. When catching up, or with `cards`, it starts with older entries
    /// that can still change: the client may have missed live updates, and replaces them by id.
    pub fn log_page(&self, p: &LogPage) -> rusqlite::Result<Vec<ChatEntry>> {
        let newest = p.after <= 0 || p.before.is_some();
        let mut ids: Vec<i64> = self
            .conn
            .prepare(&format!(
                "SELECT l.id FROM chat_log l LEFT JOIN approvals a ON a.id = l.approval_id
                 WHERE l.deleted_at IS NULL AND l.id > ?2 AND l.id < ?3
                   AND (l.conversation_id = ?1 OR (?4 AND l.role = 'card'
                        AND (a.state = 'pending' OR (?2 > 0 AND a.answered_by IS NOT 'auto'))))
                 ORDER BY l.id {} LIMIT ?5",
                if newest { "DESC" } else { "ASC" }
            ))?
            .query_map(
                params![
                    p.conversation,
                    p.after.max(0),
                    p.before.unwrap_or(i64::MAX),
                    p.cards,
                    p.limit
                ],
                |r| r.get(0),
            )?
            .collect::<Result<_, _>>()?;
        if newest {
            ids.reverse();
        }
        if p.before.is_none() && (p.cards || p.after > 0) {
            let upto = match p.after {
                a if a > 0 => a,
                _ => ids.first().map_or(0, |i| i - 1),
            };
            let mut open = self.log_open(p.conversation, upto, p.cards)?;
            open.append(&mut ids);
            ids = open;
        }
        self.log_entries(ids)
    }

    /// Ids up to `upto` that can still change: streaming `wren` entries and cards whose approval
    /// is pending, approved or running; with `cards`, also other conversations' pending cards.
    fn log_open(&self, conversation: &str, upto: i64, cards: bool) -> rusqlite::Result<Vec<i64>> {
        self.conn
            .prepare(
                "SELECT l.id FROM chat_log l LEFT JOIN approvals a ON a.id = l.approval_id
                 WHERE l.id <= ?2 AND l.deleted_at IS NULL
                   AND ((l.conversation_id = ?1 AND l.role = 'wren' AND l.done = 0)
                     OR (l.conversation_id = ?1 AND l.role = 'card' AND a.state IN ('approved', 'running'))
                     OR ((l.conversation_id = ?1 OR ?3) AND l.role = 'card' AND a.state = 'pending'))
                 ORDER BY l.id",
            )?
            .query_map(params![conversation, upto, cards], |r| r.get(0))?
            .collect()
    }

    /// Conversations whose title, then entries whose text, contains `q` exactly as typed (ASCII
    /// letters in either case), newest first.
    pub fn search_chat(&self, q: &str, limit: u32) -> rusqlite::Result<Vec<ChatHit>> {
        // shortcut: scans the whole log; add an FTS5 table if searching ever feels slow.
        let mut st = self.conn.prepare(
            "SELECT * FROM (SELECT c.id, c.title, NULL AS entry, NULL, c.title, c.created_at AS at
                 FROM conversations c
                 WHERE c.deleted_at IS NULL AND instr(lower(c.title), lower(?1)) > 0
             UNION ALL SELECT c.id, c.title, l.id, l.role, l.text, l.created_at
                 FROM chat_log l JOIN conversations c ON c.id = l.conversation_id
                 WHERE l.deleted_at IS NULL AND c.deleted_at IS NULL
                   AND instr(lower(l.text), lower(?1)) > 0)
             ORDER BY entry IS NOT NULL, entry DESC, at DESC LIMIT ?2",
        )?;
        st.query_map(params![q, limit], |r| {
            Ok(ChatHit {
                conversation_id: r.get(0)?,
                title: r.get(1)?,
                entry_id: r.get(2)?,
                role: r.get(3)?,
                snippet: snippet(&r.get::<_, String>(4)?, q),
                created_at: r.get(5)?,
            })
        })?
        .collect()
    }
}

/// The text around the first match, with … where it was cut.
fn snippet(text: &str, q: &str) -> String {
    // ASCII lowercasing keeps byte offsets.
    let at = text
        .to_ascii_lowercase()
        .find(&q.to_ascii_lowercase())
        .unwrap_or(0);
    let start = text[..at]
        .char_indices()
        .rev()
        .take(AROUND)
        .last()
        .map_or(at, |(i, _)| i);
    let end = text[at..]
        .char_indices()
        .nth(q.chars().count() + AROUND)
        .map_or(text.len(), |(i, _)| at + i);
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        &text[start..end],
        if end < text.len() { "…" } else { "" }
    )
}

fn unprocessable(msg: &str) -> ApiError {
    err(StatusCode::UNPROCESSABLE_ENTITY, msg)
}

/// Names that go on to Hermes: short and plain. Empty means the default.
pub(crate) fn check_names(names: &[&Option<String>]) -> Result<(), ApiError> {
    let ok = |s: &str| {
        s.len() <= 200
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-:/@+".contains(c))
    };
    match names.iter().filter_map(|n| n.as_deref()).all(ok) {
        true => Ok(()),
        false => Err(unprocessable("bad model, provider or effort")),
    }
}

fn title(t: &str) -> Result<String, ApiError> {
    let t = t.trim();
    if t.len() > MAX_TITLE || t.chars().any(char::is_control) {
        return Err(unprocessable("title must be one line of at most 200 bytes"));
    }
    Ok(t.to_string())
}

/// A conversation's title from its first message: the first line, cut at a word.
pub(crate) fn title_from(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = wren_ops::visible(line.unwrap_or("")).replace('\t', " ");
    match line.char_indices().nth(AUTO_TITLE) {
        None => line,
        Some((i, _)) => {
            let cut = &line[..i];
            // One long word is cut where it is.
            let at = cut.rfind(' ').filter(|a| *a > i / 2).unwrap_or(i);
            format!("{}…", cut[..at].trim_end())
        }
    }
}

/// `POST /internal/v1/cron`: what a background job of Hermes found.
#[derive(serde::Deserialize)]
pub(crate) struct JobResult {
    /// The job's own id: one conversation per job.
    job: String,
    #[serde(default)]
    title: String,
    text: String,
    /// The run's id: the same one again changes nothing.
    run_id: Option<String>,
    /// `cron` (the default) or `background`.
    kind: Option<String>,
}

/// Files a result in its job's conversation, made on first use. No turn for Wren and no phone
/// message: the job has told the owner already if it wanted to. All of it is untrusted text.
pub(crate) fn file_result(hub: &Hub, r: &JobResult) -> Result<String, ApiError> {
    let kind = r.kind.as_deref().unwrap_or("cron");
    if !matches!(kind, "cron" | "background") {
        return Err(unprocessable("kind must be cron or background"));
    }
    let id_ok = |s: &str| (1..=200).contains(&s.len()) && !s.chars().any(wren_ops::invisible);
    if !id_ok(&r.job) || !r.run_id.as_deref().is_none_or(id_ok) || r.text.trim().is_empty() {
        return Err(unprocessable(
            "job and text are required, ids at most 200 bytes",
        ));
    }
    let mut text: String = r.text.trim().chars().take(MAX_RESULT).collect();
    if text.len() < r.text.trim().len() {
        text.push_str("\n\n[cut short]");
    }
    let key = format!("thread.{kind}.{}", r.job);
    let s = hub.store.lock().map_err(internal)?;
    let live = hub.chat.get().map(|c| &c.live);
    let known = s.kv(&key).map_err(internal)?;
    let known = known.filter(|id| matches!(s.conversation(id), Ok(Some(_))));
    let id = match known {
        Some(id) => id,
        None => {
            let name = [&r.title, &r.job]
                .into_iter()
                .find(|t| !t.trim().is_empty());
            let new = ConversationNew {
                title: title_from(name.unwrap_or(&r.job)),
                ..Default::default()
            };
            let id = s.add_conversation(kind, &new).map_err(internal)?;
            s.set_kv(&key, &id).map_err(internal)?;
            id
        }
    };
    let run = r.run_id.as_deref();
    if let Some(run) = run
        && s.has_run(&id, run).map_err(internal)?
    {
        return Ok(id);
    }
    let entry = s
        .log_add_in(&id, "wren", &wren_ops::visible(&text), None, run, true)
        .map_err(internal)?;
    if let Some(live) = live {
        let _ = live.send(ChatLive::Conversation {
            conversation: existing(&s, &id)?,
        });
        crate::chat::rebroadcast(&s, live, entry).map_err(internal)?;
    }
    Ok(id)
}

/// The conversation, or 404.
pub(crate) fn existing(s: &Store, id: &str) -> Result<Conversation, ApiError> {
    s.conversation(id)
        .map_err(internal)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "no such conversation"))
}

/// Sends a conversation as it is now to every v2 stream, and returns it.
fn changed(hub: &Hub, s: &Store, id: &str) -> Result<Conversation, ApiError> {
    let conversation = existing(s, id)?;
    let _ = configured(hub)?.live.send(ChatLive::Conversation {
        conversation: conversation.clone(),
    });
    Ok(conversation)
}

async fn list(State(hub): State<Arc<Hub>>) -> Result<Json<Vec<Conversation>>, ApiError> {
    configured(&hub)?;
    let s = hub.store.lock().map_err(internal)?;
    Ok(Json(s.conversations().map_err(internal)?))
}

async fn create(
    State(hub): State<Arc<Hub>>,
    Json(mut b): Json<ConversationNew>,
) -> Result<(StatusCode, Json<Conversation>), ApiError> {
    configured(&hub)?;
    b.title = title(&b.title)?;
    check_names(&[&b.model, &b.provider, &b.effort])?;
    let s = hub.store.lock().map_err(internal)?;
    let id = s.add_conversation("chat", &b).map_err(internal)?;
    Ok((StatusCode::CREATED, Json(changed(&hub, &s, &id)?)))
}

async fn update(
    State(hub): State<Arc<Hub>>,
    UrlPath(id): UrlPath<String>,
    Json(mut b): Json<ConversationPatch>,
) -> Result<Json<Conversation>, ApiError> {
    configured(&hub)?;
    b.title = b.title.as_deref().map(title).transpose()?;
    check_names(&[&b.model, &b.provider, &b.effort])?;
    let s = hub.store.lock().map_err(internal)?;
    s.patch_conversation(&id, &b).map_err(internal)?;
    Ok(Json(changed(&hub, &s, &id)?))
}

async fn remove(
    State(hub): State<Arc<Hub>>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let chat = configured(&hub)?;
    if id == MAIN {
        return Err(unprocessable("the main conversation can't be deleted"));
    }
    let mut s = hub.store.lock().map_err(internal)?;
    existing(&s, &id)?;
    // Deleting would hide a card that still blocks a run.
    if s.conversation_busy(&id).map_err(internal)? {
        return Err(err(
            StatusCode::CONFLICT,
            "Wren is still working in this conversation, or a card waits for your answer",
        ));
    }
    s.delete_conversation(&id).map_err(internal)?;
    let _ = chat.live.send(ChatLive::Removed {
        conversation_id: id.clone(),
        ids: vec![],
    });
    Ok(Json(json!({ "id": id })))
}

#[derive(serde::Deserialize)]
pub(crate) struct LogQuery {
    /// Missing: an older client, which gets `main` and every pending card in the old format.
    conversation: Option<String>,
    #[serde(default)]
    after: i64,
    before: Option<i64>,
    limit: Option<u32>,
}

pub(crate) async fn log_inner(hub: Arc<Hub>, q: LogQuery) -> Result<Response, ApiError> {
    configured(&hub)?;
    blocking(move || {
        let s = hub.store.lock().map_err(internal)?;
        if let Some(c) = &q.conversation {
            existing(&s, c)?;
        }
        let v = s
            .log_page(&LogPage {
                conversation: q.conversation.as_deref().unwrap_or(MAIN),
                after: q.after,
                before: q.before,
                limit: q.limit.unwrap_or(PAGE).clamp(1, PAGE),
                cards: q.conversation.is_none(),
            })
            .map_err(internal)?;
        Ok(match q.conversation {
            Some(_) => Json(v).into_response(),
            None => {
                let v = v.iter().filter(|e| v1_shows(e));
                Json(v.map(v1_entry).collect::<Vec<_>>()).into_response()
            }
        })
    })
    .await
}

#[derive(serde::Deserialize)]
struct SearchQuery {
    q: String,
    limit: Option<u32>,
}

async fn search(
    State(hub): State<Arc<Hub>>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Vec<ChatHit>>, ApiError> {
    configured(&hub)?;
    let text = q.q.trim().to_string();
    if text.is_empty() || text.len() > MAX_QUERY {
        return Err(unprocessable("q must be 1-200 bytes"));
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    blocking(move || {
        let s = hub.store.lock().map_err(internal)?;
        Ok(Json(s.search_chat(&text, limit).map_err(internal)?))
    })
    .await
}

pub(crate) fn routes() -> Router<Arc<Hub>> {
    Router::new()
        .route("/v1/conversations", get(list).post(create))
        .route("/v1/conversations/{id}", patch(update).delete(remove))
        .route("/v1/chat/search", get(search))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_the_first_line_cut_at_a_word() {
        assert_eq!(title_from("\n Fix the disk \nplease"), "Fix the disk");
        let t = title_from(&"word ".repeat(30));
        assert!(t.ends_with("word…") && t.chars().count() <= 61, "{t}");
        assert_eq!(title_from(&"é".repeat(90)), format!("{}…", "é".repeat(60)));
        assert_eq!(title_from("a\u{202e}b"), "a\\u{202E}b");
    }

    #[test]
    fn snippet_cuts_on_characters_around_the_match() {
        assert_eq!(snippet("Disk is FULL", "full"), "Disk is FULL");
        let long = format!("{}needle{}", "é".repeat(200), "ü".repeat(200));
        assert_eq!(
            snippet(&long, "NEEDLE"),
            format!("…{}needle{}…", "é".repeat(AROUND), "ü".repeat(AROUND))
        );
    }
}
