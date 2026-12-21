//! Wren's writes (Part A): every write tool runs through `wren_write`, which records the old
//! values of every row it touches (SQLite pre-update hook) in `agent_actions`. `wren_undo` puts
//! them back within 24 h, with a fresh `updated_at`, so the undo syncs like any other change.

use crate::db::{Op, log_change, new_id, now_utc};
use crate::{Db, Error, Source};
use rusqlite::types::ValueRef;
use rusqlite::{OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

pub const UNDO_HOURS: i64 = 24;

/// One row a Wren write changed: `before` is `None` when the write created it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Touched {
    pub table: String,
    pub id: String,
    pub before: Option<Map<String, Value>>,
    pub after: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentAction {
    pub id: String,
    pub tool: String,
    pub args: Value,
    pub summary: String,
    pub touched: Vec<Touched>,
    pub status: String,
    pub error: Option<String>,
    pub undo_until: Option<String>,
    pub undone_at: Option<String>,
    pub created_at: String,
}

/// Bookkeeping tables that a write changes as a side effect; never restored by undo.
fn skipped(table: &str) -> bool {
    table == "change_log"
        || table == "agent_actions"
        || table.starts_with("sqlite_")
        || table.starts_with("notes_fts")
}

/// Undo only restores user data: synced tables and the calendar, never device-local state.
fn undoable(table: &str) -> bool {
    table != "agent_actions"
        && (crate::sync::SYNCED.contains(&table) || matches!(table, "calendars" | "events"))
}

struct Cols {
    names: Vec<String>,
    pk: usize,
}

fn to_json(v: ValueRef) -> Value {
    match v {
        ValueRef::Null | ValueRef::Blob(_) => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
    }
}

fn to_sql(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as S;
    match v {
        Value::Null => S::Null,
        Value::Bool(b) => S::Integer(*b as i64),
        Value::Number(n) => n
            .as_i64()
            .map(S::Integer)
            .unwrap_or_else(|| S::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => S::Text(s.clone()),
        other => S::Text(other.to_string()),
    }
}

impl Db {
    fn table_cols(&self) -> Result<HashMap<String, Cols>, Error> {
        let mut out = HashMap::new();
        let names: Vec<String> = self
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for t in names.into_iter().filter(|t| !skipped(t)) {
            let mut st = self.conn.prepare(&format!("PRAGMA table_info(\"{t}\")"))?;
            let info: Vec<(String, i64)> = st
                .query_map([], |r| Ok((r.get(1)?, r.get(5)?)))?
                .collect::<Result<_, _>>()?;
            let Some(pk) = info.iter().position(|(_, p)| *p == 1) else {
                continue;
            };
            let names = info.into_iter().map(|(n, _)| n).collect();
            out.insert(t, Cols { names, pk });
        }
        Ok(out)
    }

    fn read_row(
        &self,
        cols: &Cols,
        table: &str,
        id: &str,
    ) -> Result<Option<Map<String, Value>>, Error> {
        let pk = &cols.names[cols.pk];
        Ok(self
            .conn
            .query_row(
                &format!("SELECT * FROM \"{table}\" WHERE \"{pk}\" = ?1"),
                [id],
                |r| {
                    let mut m = Map::new();
                    for (i, n) in cols.names.iter().enumerate() {
                        m.insert(n.clone(), to_json(r.get_ref(i)?));
                    }
                    Ok(m)
                },
            )
            .optional()?)
    }

    /// Temp triggers copy the old values of every row a write is about to change.
    fn capture_start(&self, cols: &HashMap<String, Cols>) -> Result<(), Error> {
        let mut sql = String::from(
            "DROP TABLE IF EXISTS temp.wren_capture;
             CREATE TEMP TABLE wren_capture (n INTEGER PRIMARY KEY, tbl TEXT, id TEXT, before TEXT);",
        );
        for (t, c) in cols {
            let pk = &c.names[c.pk];
            let obj: Vec<String> = c
                .names
                .iter()
                .map(|n| format!("'{n}', OLD.\"{n}\""))
                .collect();
            let obj = obj.join(", ");
            sql.push_str(&format!(
                "CREATE TEMP TRIGGER wcap_{t}_i AFTER INSERT ON main.\"{t}\" BEGIN
                   INSERT INTO wren_capture (tbl, id) VALUES ('{t}', NEW.\"{pk}\"); END;
                 CREATE TEMP TRIGGER wcap_{t}_u BEFORE UPDATE ON main.\"{t}\" BEGIN
                   INSERT INTO wren_capture (tbl, id, before) VALUES ('{t}', OLD.\"{pk}\", json_object({obj})); END;
                 CREATE TEMP TRIGGER wcap_{t}_d BEFORE DELETE ON main.\"{t}\" BEGIN
                   INSERT INTO wren_capture (tbl, id, before) VALUES ('{t}', OLD.\"{pk}\", json_object({obj})); END;"
            ));
        }
        self.conn.execute_batch(&sql)?;
        Ok(())
    }

    /// Drops the triggers and returns the first capture of each row, in order.
    fn capture_end(&self, cols: &HashMap<String, Cols>) -> Result<Vec<Touched>, Error> {
        let got: Vec<(String, String, Option<String>)> = self
            .conn
            .prepare("SELECT tbl, id, before FROM temp.wren_capture ORDER BY n")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut sql = String::from("DROP TABLE temp.wren_capture;");
        for t in cols.keys() {
            sql.push_str(&format!(
                "DROP TRIGGER temp.wcap_{t}_i; DROP TRIGGER temp.wcap_{t}_u; DROP TRIGGER temp.wcap_{t}_d;"
            ));
        }
        self.conn.execute_batch(&sql)?;
        let mut out: Vec<Touched> = Vec::new();
        for (table, id, before) in got {
            if out.iter().any(|t| t.table == table && t.id == id) {
                continue;
            }
            let before = before.and_then(|b| serde_json::from_str(&b).ok());
            out.push(Touched {
                table,
                id,
                before,
                after: None,
            });
        }
        Ok(out)
    }

    /// Runs one Wren write and records it in `agent_actions`. A failed write is recorded too.
    pub fn wren_write<T>(
        &mut self,
        tool: &str,
        args: &Value,
        summary: &str,
        f: impl FnOnce(&mut Db) -> Result<T, Error>,
    ) -> Result<(T, String), Error> {
        let cols = self.table_cols()?;
        self.capture_start(&cols)?;
        let result = f(self);
        let mut touched = self.capture_end(&cols)?;
        for t in &mut touched {
            if let Some(c) = cols.get(&t.table) {
                t.after = self.read_row(c, &t.table, &t.id)?;
            }
        }
        let now = now_utc();
        let (status, error, until, touched) = match &result {
            Ok(_) => (
                "applied",
                None,
                Some(
                    (chrono::Utc::now() + chrono::Duration::hours(UNDO_HOURS))
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                ),
                touched,
            ),
            Err(e) => ("failed", Some(e.to_string()), None, Vec::new()),
        };
        let id = new_id();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO agent_actions (id, tool, args_json, summary, touched_json, status, error,
                undo_until, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            params![
                id,
                tool,
                args.to_string(),
                summary,
                serde_json::to_string(&touched).unwrap_or_else(|_| "[]".into()),
                status,
                error,
                until,
                now
            ],
        )?;
        log_change(&tx, "agent_actions", &id, Op::Insert, Source::Wren)?;
        tx.commit()?;
        result.map(|v| (v, id))
    }

    /// Records a write that waits for the user's yes (bulk delete). Nothing is changed yet.
    pub fn wren_pending(
        &mut self,
        tool: &str,
        args: &Value,
        summary: &str,
    ) -> Result<String, Error> {
        let (id, now) = (new_id(), now_utc());
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO agent_actions (id, tool, args_json, summary, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?5)",
            params![id, tool, args.to_string(), summary, now],
        )?;
        log_change(&tx, "agent_actions", &id, Op::Insert, Source::Wren)?;
        tx.commit()?;
        Ok(id)
    }

    /// Ends a pending action: 'declined', or deleted once its approved write has run (the write
    /// has its own `agent_actions` row).
    pub fn wren_settle(&mut self, id: &str, status: &str) -> Result<(), Error> {
        if !matches!(status, "declined" | "failed" | "applied") {
            return Err(Error::Invalid(format!("bad status {status}")));
        }
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE agent_actions SET status = ?2, updated_at = ?3 WHERE id = ?1 AND status = 'pending'",
            params![id, status, now_utc()],
        )?;
        if n == 0 {
            return Err(Error::NotFound("pending action"));
        }
        log_change(&tx, "agent_actions", id, Op::Update, Source::Wren)?;
        tx.commit()?;
        Ok(())
    }

    pub fn agent_action(&self, id: &str) -> Result<AgentAction, Error> {
        self.agent_actions_where("id = ?1", params![id], 1)?
            .pop()
            .ok_or(Error::NotFound("action"))
    }

    /// Items deleted by these Wren tools since `since` that ran without asking the user
    /// (applied or later undone). No row cap, so old actions can't push recent ones out.
    pub fn wren_deleted_since(&self, tools: &[&str], since: &str) -> Result<usize, Error> {
        let list = serde_json::to_string(tools).map_err(|e| Error::Invalid(e.to_string()))?;
        let n: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(json_array_length(json_extract(args_json, '$.ids'))), 0)
             FROM agent_actions
             WHERE created_at >= ?1 AND status IN ('applied', 'undone') AND deleted_at IS NULL
               AND tool IN (SELECT value FROM json_each(?2))",
            rusqlite::params![since, list],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// Newest first.
    pub fn agent_actions(&self, limit: u32) -> Result<Vec<AgentAction>, Error> {
        self.agent_actions_where("1", params![], limit)
    }

    fn agent_actions_where(
        &self,
        cond: &str,
        p: &[&dyn rusqlite::ToSql],
        limit: u32,
    ) -> Result<Vec<AgentAction>, Error> {
        let mut st = self.conn.prepare(&format!(
            "SELECT id, tool, args_json, summary, touched_json, status, error, undo_until, undone_at,
                created_at FROM agent_actions WHERE deleted_at IS NULL AND {cond}
             ORDER BY created_at DESC, id DESC LIMIT {limit}"
        ))?;
        let rows = st.query_map(p, |r| {
            Ok(AgentAction {
                id: r.get(0)?,
                tool: r.get(1)?,
                args: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or(Value::Null),
                summary: r.get(3)?,
                touched: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                status: r.get(5)?,
                error: r.get(6)?,
                undo_until: r.get(7)?,
                undone_at: r.get(8)?,
                created_at: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Puts back every row the action touched. Refused after 24 h, or when a row changed since.
    pub fn wren_undo(&mut self, id: &str) -> Result<AgentAction, Error> {
        let a = self.agent_action(id)?;
        if a.status != "applied" {
            return Err(Error::Invalid(format!(
                "That action is {}, so it can't be undone.",
                a.status
            )));
        }
        let now = now_utc();
        if a.undo_until.as_deref().is_none_or(|u| u < now.as_str()) {
            return Err(Error::Invalid("The 24-hour undo window has passed.".into()));
        }
        // agent_actions syncs, so a row from a peer could carry a crafted payload: only undo
        // actions written on this database, and build SQL from schema names only (below).
        let local: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM change_log WHERE entity = 'agent_actions'
                    AND entity_id = ?1 AND op = 'insert' AND origin IS NULL)
                AND NOT EXISTS (SELECT 1 FROM change_log WHERE entity = 'agent_actions'
                    AND entity_id = ?1 AND origin IS NOT NULL)",
            [id],
            |r| r.get(0),
        )?;
        if !local {
            return Err(Error::Invalid(
                "Undo it on the device where Wren made the change.".into(),
            ));
        }
        let cols = self.table_cols()?;
        for t in &a.touched {
            let c = cols
                .get(&t.table)
                .filter(|_| undoable(&t.table))
                .ok_or_else(|| Error::Corrupt(format!("undo: can't restore {}", t.table)))?;
            let unknown = t
                .before
                .iter()
                .flat_map(|b| b.keys())
                .any(|k| !c.names.contains(k));
            if unknown {
                return Err(Error::Corrupt(format!(
                    "undo: unknown column in {}",
                    t.table
                )));
            }
            if self.read_row(c, &t.table, &t.id)? != t.after {
                return Err(Error::Invalid(format!(
                    "Can't undo: that {} changed after Wren's edit.",
                    t.table
                )));
            }
        }
        let tx = self.conn.transaction()?;
        for t in a.touched.iter().rev() {
            // Table and column names come from sqlite_master, never from the stored payload.
            let (table, c) = cols.get_key_value(&t.table).expect("checked above");
            let t = Touched {
                table: table.clone(),
                ..t.clone()
            };
            let pk = &c.names[c.pk];
            let has = |n: &str| c.names.iter().any(|x| x == n);
            match &t.before {
                None if has("deleted_at") => {
                    tx.execute(
                        &format!(
                            "UPDATE \"{}\" SET deleted_at = ?2{} WHERE \"{pk}\" = ?1",
                            t.table,
                            if has("updated_at") {
                                ", updated_at = ?2"
                            } else {
                                ""
                            }
                        ),
                        params![t.id, now],
                    )?;
                    log_change(&tx, &t.table, &t.id, Op::Delete, Source::Wren)?;
                }
                None => {
                    tx.execute(
                        &format!("DELETE FROM \"{}\" WHERE \"{pk}\" = ?1", t.table),
                        [&t.id],
                    )?;
                    log_change(&tx, &t.table, &t.id, Op::Delete, Source::Wren)?;
                }
                Some(b) => {
                    let mut row = b.clone();
                    if has("updated_at") {
                        row.insert("updated_at".into(), Value::String(now.clone()));
                    }
                    let names: Vec<&String> =
                        c.names.iter().filter(|n| row.contains_key(*n)).collect();
                    let vals: Vec<_> = names.iter().map(|n| to_sql(&row[*n])).collect();
                    let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
                    // UPDATE when the row is still there: REPLACE would delete it and trip foreign keys.
                    let sql = if t.after.is_some() {
                        let pk_pos = names.iter().position(|n| *n == pk).unwrap_or(0) + 1;
                        let set: Vec<String> = quoted
                            .iter()
                            .enumerate()
                            .map(|(i, q)| format!("{q} = ?{}", i + 1))
                            .collect();
                        format!(
                            "UPDATE \"{}\" SET {} WHERE \"{pk}\" = ?{pk_pos}",
                            t.table,
                            set.join(", ")
                        )
                    } else {
                        let marks: Vec<String> =
                            (1..=names.len()).map(|i| format!("?{i}")).collect();
                        format!(
                            "INSERT INTO \"{}\" ({}) VALUES ({})",
                            t.table,
                            quoted.join(", "),
                            marks.join(", ")
                        )
                    };
                    tx.execute(&sql, params_from_iter(vals))?;
                    log_change(&tx, &t.table, &t.id, Op::Update, Source::Wren)?;
                }
            }
            crate::sync::refresh_fts(&tx, &t.table, &t.id)?;
        }
        tx.execute(
            "UPDATE agent_actions SET status = 'undone', undone_at = ?2, updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        log_change(&tx, "agent_actions", id, Op::Update, Source::Wren)?;
        tx.commit()?;
        self.agent_action(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulse_types::{NoteInput, TodoInput};
    use serde_json::json;

    fn note(title: &str, body: &str) -> NoteInput {
        NoteInput {
            title: title.into(),
            body_md: body.into(),
            folder: None,
            pinned: false,
            tags: vec!["gym".into()],
        }
    }

    fn wren_change_count(db: &Db) -> i64 {
        db.conn
            .query_row(
                "SELECT count(*) FROM change_log WHERE source = 'wren'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[test]
    fn undo_a_create_soft_deletes_it() {
        let mut db = Db::open_in_memory().unwrap();
        let input = TodoInput {
            title: "Call physio".into(),
            due: None,
            habit_id: None,
        };
        let (todo, aid) = db
            .wren_write(
                "todos.add",
                &json!({"title": "Call physio"}),
                "Add to-do",
                |d| d.add_todo(&input, Source::Wren),
            )
            .unwrap();
        let a = db.agent_action(&aid).unwrap();
        assert_eq!(a.status, "applied");
        assert_eq!(a.touched.len(), 1);
        assert!(a.touched[0].before.is_none());
        let before = wren_change_count(&db);
        db.wren_undo(&aid).unwrap();
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        assert!(db.todos_for(today).unwrap().iter().all(|t| t.id != todo.id));
        assert!(
            wren_change_count(&db) > before,
            "undo is logged as a wren change, so it syncs"
        );
        assert_eq!(db.agent_action(&aid).unwrap().status, "undone");
        assert!(db.wren_undo(&aid).is_err(), "only once");
    }

    #[test]
    fn undo_an_edit_restores_body_tags_and_search() {
        let mut db = Db::open_in_memory().unwrap();
        let n = db
            .create_note(&note("Plan", "squat heavy"), Source::Ui)
            .unwrap();
        let mut edited = note("Plan", "deadlift instead");
        edited.tags = vec!["rest".into()];
        let (_, aid) = db
            .wren_write("notes.update", &json!({}), "Edit note", |d| {
                d.update_note(&n.id, &edited, Source::Wren)
            })
            .unwrap();
        assert!(
            db.agent_action(&aid).unwrap().touched.len() >= 2,
            "note row plus tag rows"
        );
        db.wren_undo(&aid).unwrap();
        let back = db.note(&n.id).unwrap();
        assert_eq!(back.body_md, "squat heavy");
        assert_eq!(db.search_notes("squat", 10).unwrap().len(), 1);
        assert!(db.search_notes("deadlift", 10).unwrap().is_empty());
    }

    #[test]
    fn undo_refused_when_changed_since_or_expired() {
        let mut db = Db::open_in_memory().unwrap();
        let n = db.create_note(&note("A", "one"), Source::Ui).unwrap();
        let (_, aid) = db
            .wren_write("notes.update", &json!({}), "Edit", |d| {
                d.update_note(&n.id, &note("A", "two"), Source::Wren)
            })
            .unwrap();
        db.update_note(&n.id, &note("A", "three"), Source::Ui)
            .unwrap();
        assert!(
            db.wren_undo(&aid)
                .unwrap_err()
                .to_string()
                .contains("changed after")
        );

        let (_, aid2) = db
            .wren_write("notes.update", &json!({}), "Edit", |d| {
                d.update_note(&n.id, &note("A", "four"), Source::Wren)
            })
            .unwrap();
        db.conn
            .execute(
                "UPDATE agent_actions SET undo_until = '2000-01-01T00:00:00.000Z' WHERE id = ?1",
                [&aid2],
            )
            .unwrap();
        assert!(
            db.wren_undo(&aid2)
                .unwrap_err()
                .to_string()
                .contains("24-hour")
        );
    }

    #[test]
    fn failed_write_is_recorded_and_changes_nothing() {
        let mut db = Db::open_in_memory().unwrap();
        let bad = TodoInput {
            title: "  ".into(),
            due: None,
            habit_id: None,
        };
        assert!(
            db.wren_write("todos.add", &json!({}), "Add", |d| d
                .add_todo(&bad, Source::Wren))
                .is_err()
        );
        let a = &db.agent_actions(5).unwrap()[0];
        assert_eq!(a.status, "failed");
        assert!(a.error.is_some());
        assert!(a.touched.is_empty());
    }

    #[test]
    fn pending_then_settled() {
        let mut db = Db::open_in_memory().unwrap();
        let id = db
            .wren_pending(
                "todos.delete",
                &json!({"ids": ["a", "b", "c", "d"]}),
                "Delete 4 to-dos",
            )
            .unwrap();
        assert_eq!(db.agent_action(&id).unwrap().status, "pending");
        db.wren_settle(&id, "declined").unwrap();
        assert!(db.wren_settle(&id, "declined").is_err());
    }

    #[test]
    fn undo_refuses_actions_that_arrived_by_sync() {
        let mut db = Db::open_in_memory().unwrap();
        let input = TodoInput {
            title: "x".into(),
            due: None,
            habit_id: None,
        };
        let (_, aid) = db
            .wren_write("todos.add", &json!({}), "Add", |d| {
                d.add_todo(&input, Source::Wren)
            })
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO change_log (entity, entity_id, op, source, at, origin)
                 VALUES ('agent_actions', ?1, 'update', 'wren', '2026-12-15T00:00:00.000Z', 'peer')",
                [&aid],
            )
            .unwrap();
        assert!(
            db.wren_undo(&aid)
                .unwrap_err()
                .to_string()
                .contains("device where")
        );
    }
}
