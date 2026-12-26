//! Phone <-> hub sync (W2, D-P2): row-level, change_log driven, last write wins.
//!
//! - `sync_changes` reads local changes after a cursor as whole rows (`SyncRow`).
//! - `sync_apply` applies a peer's rows: newer `updated_at` wins; a tie is broken by the row's
//!   canonical JSON, so both sides pick the same winner. Rows applied here are logged with
//!   `origin = peer`, so they are never sent back to that peer.
//! - Two rows with the same natural key (a unique index, e.g. tag name) are merged: the older id
//!   (UUIDv7 sorts by time) is kept, the newer content wins, children are moved to the kept id,
//!   and `sync_aliases` maps the dropped id so later rows that still use it are rewritten.
//! - A row changed on both sides since the peer last saw it is written to `sync_conflicts`.
//!
//! Not synced: `settings` (device-local), and `calendars`/`events`/`sync_runs`, which each side
//! syncs with Nextcloud itself (D-P5).

use crate::db::{Op, log_change_from, new_id, now_utc};
use crate::notes::{fts_del, fts_put};
use crate::{Db, Error};
use pulse_types::{ApplyReport, SyncBatch, SyncConflictEntry, SyncRow};
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{OptionalExtension, Transaction, params, params_from_iter};
use serde_json::{Map, Value};

/// Synced tables, parents before children.
pub const SYNCED: &[&str] = &[
    "habits",
    "habit_schedule_history",
    "habit_logs",
    "todos",
    "notes",
    "tags",
    "note_tags",
    "links",
    "categories",
    "import_profiles",
    "import_batches",
    "transactions",
    "category_rules",
    "finance_snapshots",
    "foods",
    "meals",
    "nutrition_targets",
    "exercises",
    "programs",
    "program_days",
    "program_items",
    "programme_items",
    "workout_schedule",
    "workouts",
    "scheduled_sessions",
    "workout_sets",
    "programme_actuals",
    "workout_feel",
    "daily_activity",
    "health_metrics",
    "agent_actions",
];

const SOURCES: &[&str] = &["ui", "import", "caldav", "wren"];
const DB_ID: &str = "sync.db_id";

type Row = Map<String, Value>;

struct Unique {
    cols: Vec<(String, String)>, // (column, collation)
    partial: Option<String>,
}

struct Table {
    name: &'static str,
    pk: String,
    cols: Vec<String>,
    fks: Vec<String>,
    uniques: Vec<Unique>,
}

/// All synced tables, read once per batch.
struct Schema {
    tables: Vec<Table>,
    /// (child table, column, parent table); `links` ids may point at any table.
    refs: Vec<(&'static str, String, Option<String>)>,
}

impl Schema {
    fn load(conn: &rusqlite::Connection) -> Result<Self, Error> {
        let mut tables = Vec::new();
        let mut refs = Vec::new();
        for name in SYNCED {
            tables.push(table(conn, name)?);
            if *name == "links" {
                refs.push((*name, "from_id".to_string(), None));
                refs.push((*name, "to_id".to_string(), None));
                continue;
            }
            let mut st = conn.prepare(&format!("PRAGMA foreign_key_list({name})"))?;
            for r in st.query_map([], |r| Ok((r.get::<_, String>(2)?, r.get::<_, String>(3)?)))? {
                let (parent, col) = r?;
                refs.push((*name, col, Some(parent)));
            }
        }
        Ok(Self { tables, refs })
    }

    fn get(&self, entity: &str) -> Result<&Table, Error> {
        self.tables
            .iter()
            .find(|t| t.name == entity)
            .ok_or_else(|| Error::Invalid(format!("sync: unknown table {entity}")))
    }
}

fn ident_ok(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn table(tx: &rusqlite::Connection, entity: &str) -> Result<Table, Error> {
    let name = *SYNCED
        .iter()
        .find(|t| **t == entity)
        .ok_or_else(|| Error::Invalid(format!("sync: unknown table {entity}")))?;
    let mut cols = Vec::new();
    let mut pk = None;
    let mut st = tx.prepare(&format!("PRAGMA table_info({name})"))?;
    for r in st.query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, i64>(5)?)))? {
        let (c, is_pk) = r?;
        if is_pk == 1 {
            pk = Some(c.clone());
        }
        cols.push(c);
    }
    let pk = pk.ok_or_else(|| Error::Corrupt(format!("{name} has no primary key")))?;
    let mut st = tx.prepare(&format!("PRAGMA foreign_key_list({name})"))?;
    let mut fks: Vec<String> = st
        .query_map([], |r| r.get::<_, String>(3))?
        .collect::<Result<_, _>>()?;
    if name == "links" {
        // Polymorphic references, no declared foreign key.
        fks.extend(["from_id".to_string(), "to_id".to_string()]);
    }
    let mut uniques = Vec::new();
    let mut st = tx.prepare(&format!("PRAGMA index_list({name})"))?;
    let idx: Vec<(String, bool, String)> = st
        .query_map([], |r| Ok((r.get(1)?, r.get::<_, i64>(2)? == 1, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    for (iname, unique, origin) in idx {
        if !unique || origin == "pk" {
            continue;
        }
        let mut st = tx.prepare(&format!("PRAGMA index_xinfo(\"{iname}\")"))?;
        let icols: Vec<(String, String)> = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?
            .filter_map(|r| match r {
                Ok((Some(c), coll, 1)) => Some(Ok((c, coll))),
                Ok(_) => None,
                Err(e) => Some(Err(e)),
            })
            .collect::<Result<_, _>>()?;
        let sql: Option<String> = tx
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?1",
                [&iname],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let partial = sql.and_then(|s| {
            let up = s.to_ascii_uppercase();
            up.rfind(" WHERE ").map(|i| s[i + 7..].to_string())
        });
        uniques.push(Unique {
            cols: icols,
            partial,
        });
    }
    Ok(Table {
        name,
        pk,
        cols,
        fks,
        uniques,
    })
}

fn to_json(v: ValueRef) -> Result<Value, Error> {
    Ok(match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(_) => return Err(Error::Corrupt("sync: blob column".into())),
    })
}

fn to_sql(v: &Value) -> Result<Sql, Error> {
    Ok(match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(*b as i64),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Sql::Integer(i),
            None => Sql::Real(
                n.as_f64()
                    .ok_or_else(|| Error::Invalid("sync: bad number".into()))?,
            ),
        },
        Value::String(s) => Sql::Text(s.clone()),
        _ => return Err(Error::Invalid("sync: nested value".into())),
    })
}

fn read(tx: &rusqlite::Connection, t: &Table, id: &str) -> Result<Option<Row>, Error> {
    let mut st = tx.prepare_cached(&format!("SELECT * FROM {} WHERE {} = ?1", t.name, t.pk))?;
    let names: Vec<String> = st.column_names().map(|s| s.to_string()).collect();
    let mut rows = st.query([id])?;
    let Some(r) = rows.next()? else {
        return Ok(None);
    };
    let mut m = Map::new();
    for (i, n) in names.iter().enumerate() {
        m.insert(n.clone(), to_json(r.get_ref(i)?)?);
    }
    Ok(Some(m))
}

fn str_of<'a>(row: &'a Row, col: &str) -> &'a str {
    row.get(col).and_then(Value::as_str).unwrap_or("")
}

/// Equal apart from id and timestamps: not worth a conflict entry.
fn same_content(t: &Table, a: &Row, b: &Row) -> bool {
    let strip = |r: &Row| {
        let mut r = r.clone();
        for k in [t.pk.as_str(), "created_at", "updated_at"] {
            r.remove(k);
        }
        r
    };
    strip(a) == strip(b)
}

/// Last write wins; a tie is broken by content so both sides agree.
fn newer(a: &Row, b: &Row) -> bool {
    let ka = (
        str_of(a, "updated_at"),
        Value::Object(a.clone()).to_string(),
    );
    let kb = (
        str_of(b, "updated_at"),
        Value::Object(b.clone()).to_string(),
    );
    ka > kb
}

fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if f.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE)
}

/// INSERT (or UPDATE when the id exists) of a full row. Returns the raw error so callers can
/// spot unique violations.
fn write(tx: &Transaction, t: &Table, row: &Row, exists: bool) -> Result<(), rusqlite::Error> {
    let cols: Vec<&String> = row.keys().collect();
    let vals: Vec<Sql> = row
        .values()
        .map(|v| to_sql(v).unwrap_or(Sql::Null))
        .collect();
    let sql = if exists {
        let set: Vec<String> = cols
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c} = ?{}", i + 1))
            .collect();
        let pk_pos = cols.iter().position(|c| **c == t.pk).unwrap_or(0) + 1;
        format!(
            "UPDATE {} SET {} WHERE {} = ?{pk_pos}",
            t.name,
            set.join(", "),
            t.pk
        )
    } else {
        let marks: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
        let names: Vec<&str> = cols.iter().map(|c| c.as_str()).collect();
        format!(
            "INSERT INTO {} ({}) VALUES ({})",
            t.name,
            names.join(", "),
            marks.join(", ")
        )
    };
    tx.execute(&sql, params_from_iter(vals))?;
    Ok(())
}

pub(crate) fn refresh_fts(tx: &Transaction, entity: &str, id: &str) -> Result<(), Error> {
    if entity != "notes" {
        return Ok(());
    }
    let row: Option<(String, String, Option<String>)> = tx
        .query_row(
            "SELECT title, body_md, deleted_at FROM notes WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match row {
        Some((title, body, None)) => fts_put(tx, id, &title, &body),
        _ => fts_del(tx, id),
    }
}

fn alias(tx: &Transaction, id: &str) -> Result<Option<String>, Error> {
    // A third peer may introduce an older copy of a row that already won a
    // merge. Follow every hop, including chains left by previous versions.
    let mut lookup = tx.prepare_cached("SELECT winner FROM sync_aliases WHERE loser = ?1")?;
    let mut winner: Option<String> = None;
    loop {
        let current = winner.as_deref().unwrap_or(id);
        let Some(next) = lookup
            .query_row([current], |r| r.get::<_, String>(0))
            .optional()?
        else {
            return Ok(winner);
        };
        // merge() always keeps the smaller id. Reject corrupt cycles.
        if next.as_str() >= current {
            return Err(Error::Corrupt("invalid sync alias".into()));
        }
        winner = Some(next);
    }
}

fn conflict(
    tx: &Transaction,
    t: &Table,
    id: &str,
    reason: &str,
    kept: &Row,
    lost: &Row,
) -> Result<(), Error> {
    let now = now_utc();
    tx.execute(
        "INSERT INTO sync_conflicts (id, entity, entity_id, reason, kept_json, lost_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        params![
            new_id(),
            t.name,
            id,
            reason,
            Value::Object(kept.clone()).to_string(),
            Value::Object(lost.clone()).to_string(),
            now
        ],
    )?;
    Ok(())
}

struct Ctx<'a> {
    schema: &'a Schema,
    peer: &'a str,
    since: i64,
    source: &'a str,
}

impl Ctx<'_> {
    /// Changed here (or by another peer) after `since`, i.e. not yet seen by `peer`.
    fn changed_here(&self, tx: &Transaction, entity: &str, id: &str) -> Result<bool, Error> {
        Ok(tx
            .query_row(
                "SELECT 1 FROM change_log WHERE entity = ?1 AND entity_id = ?2 AND seq > ?3
                 AND (origin IS NULL OR origin != ?4) LIMIT 1",
                params![entity, id, self.since, self.peer],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    fn log(&self, tx: &Transaction, entity: &str, id: &str, op: Op) -> Result<(), Error> {
        log_change_from(tx, entity, id, op, self.source, Some(self.peer))
    }

    /// For changes this side decided (merges): logged as local, so every peer gets them,
    /// the sender included.
    fn log_local(&self, tx: &Transaction, entity: &str, id: &str, op: Op) -> Result<(), Error> {
        log_change_from(tx, entity, id, op, self.source, None)
    }
}

/// Local rows that share a natural key with `row` (other id).
fn same_key(tx: &Transaction, t: &Table, row: &Row) -> Result<Option<Row>, Error> {
    let id = str_of(row, &t.pk);
    for u in &t.uniques {
        let mut conds = Vec::new();
        let mut vals = Vec::new();
        for (c, coll) in &u.cols {
            let v = row.get(c).cloned().unwrap_or(Value::Null);
            if v.is_null() {
                conds.clear();
                break;
            }
            vals.push(to_sql(&v)?);
            conds.push(format!("{c} = ?{} COLLATE {coll}", vals.len()));
        }
        if conds.is_empty() {
            continue;
        }
        vals.push(Sql::Text(id.to_string()));
        let mut sql = format!(
            "SELECT {pk} FROM {} WHERE {} AND {pk} != ?{}",
            t.name,
            conds.join(" AND "),
            vals.len(),
            pk = t.pk
        );
        if let Some(p) = &u.partial {
            sql.push_str(&format!(" AND ({p})"));
        }
        let other: Option<String> = tx
            .query_row(&sql, params_from_iter(vals), |r| r.get(0))
            .optional()?;
        if let Some(o) = other {
            return read(tx, t, &o);
        }
    }
    Ok(None)
}

/// Points every child of `loser` at `winner`. A child that would then duplicate one the winner
/// already has is removed.
fn remap_children(
    tx: &Transaction,
    cx: &Ctx,
    parent: &str,
    loser: &str,
    winner: &str,
) -> Result<(), Error> {
    for (child, col, p) in &cx.schema.refs {
        if p.as_deref().is_some_and(|p| p != parent) {
            continue;
        }
        let ct = cx.schema.get(child)?;
        let ids: Vec<String> = tx
            .prepare_cached(&format!("SELECT {} FROM {child} WHERE {col} = ?1", ct.pk))?
            .query_map([loser], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for cid in ids {
            let n = tx.execute(
                &format!(
                    "UPDATE OR IGNORE {child} SET {col} = ?1 WHERE {} = ?2",
                    ct.pk
                ),
                params![winner, cid],
            )?;
            let new_id = if *col == ct.pk { winner } else { cid.as_str() };
            if n == 1 {
                if new_id != cid {
                    cx.log_local(tx, child, &cid, Op::Delete)?;
                    cx.log_local(tx, child, new_id, Op::Insert)?;
                } else {
                    cx.log_local(tx, child, &cid, Op::Update)?;
                }
            } else {
                tx.execute(&format!("DELETE FROM {child} WHERE {} = ?1", ct.pk), [&cid])?;
                refresh_fts(tx, child, &cid)?;
                cx.log_local(tx, child, &cid, Op::Delete)?;
            }
        }
    }
    Ok(())
}

/// Merges `inc` with `other` (same natural key, different id).
fn merge(tx: &Transaction, cx: &Ctx, t: &Table, inc: &Row, other: &Row) -> Result<bool, Error> {
    let (a, b) = (
        str_of(inc, &t.pk).to_string(),
        str_of(other, &t.pk).to_string(),
    );
    let (winner, loser) = if a < b { (a, b) } else { (b, a) };
    let (mut content, lost) = if newer(inc, other) {
        (inc.clone(), other)
    } else {
        (other.clone(), inc)
    };
    content.insert(t.pk.clone(), Value::String(winner.clone()));
    remap_children(tx, cx, t.name, &loser, &winner)?;
    if read(tx, t, &loser)?.is_some() {
        tx.execute(
            &format!("DELETE FROM {} WHERE {} = ?1", t.name, t.pk),
            [&loser],
        )?;
        refresh_fts(tx, t.name, &loser)?;
        cx.log_local(tx, t.name, &loser, Op::Delete)?;
    }
    let exists = read(tx, t, &winner)?.is_some();
    write(tx, t, &content, exists)?;
    refresh_fts(tx, t.name, &winner)?;
    // Logged as local (sent to every peer, the sender too) unless the result is exactly what
    // the peer sent: then it already has it.
    let log = if content == *inc {
        Ctx::log
    } else {
        Ctx::log_local
    };
    log(
        cx,
        tx,
        t.name,
        &winner,
        if exists { Op::Update } else { Op::Insert },
    )?;
    let now = now_utc();
    tx.execute(
        "INSERT INTO sync_aliases (loser, winner, entity, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)
         ON CONFLICT (loser) DO UPDATE SET winner = excluded.winner, updated_at = excluded.updated_at",
        params![loser, winner, t.name, now],
    )?;
    // Seeded rows (exercises, default categories) differ only in id and timestamps: not news.
    if same_content(t, &content, lost) {
        return Ok(false);
    }
    conflict(tx, t, &winner, "same_key", &content, lost)?;
    Ok(true)
}

fn check(t: &Table, r: &SyncRow) -> Result<Row, Error> {
    if !SOURCES.contains(&r.source.as_str()) {
        return Err(Error::Invalid(format!("sync: bad source {}", r.source)));
    }
    for k in r.row.keys() {
        if !ident_ok(k) || !t.cols.contains(k) {
            return Err(Error::Invalid(format!(
                "sync: {}.{k} is not a column",
                t.name
            )));
        }
    }
    if str_of(&r.row, &t.pk) != r.id || r.id.is_empty() {
        return Err(Error::Invalid(format!("sync: {} id mismatch", t.name)));
    }
    for v in r.row.values() {
        to_sql(v)?;
    }
    Ok(r.row.clone())
}

impl Db {
    /// This database's sync identity, created on first use. A restored backup keeps it; a new
    /// (wiped) database gets a new one.
    pub fn sync_db_id(&mut self) -> Result<String, Error> {
        if let Some(id) = self.setting(DB_ID)? {
            return Ok(id);
        }
        let id = new_id();
        self.set_sync_state(DB_ID, &id)?;
        Ok(id)
    }

    /// Sync bookkeeping in `settings`, without a change_log entry (settings are not synced).
    pub fn sync_state(&self, key: &str) -> Result<Option<String>, Error> {
        self.setting(key)
    }

    pub fn set_sync_state(&mut self, key: &str, value: &str) -> Result<(), Error> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Changes after `since` (a change_log seq) that `peer` hasn't made itself, as whole rows.
    /// Reads at most `limit` log entries; a row appears once, in its current state.
    pub fn sync_changes(&self, since: i64, peer: &str, limit: u32) -> Result<SyncBatch, Error> {
        let mut st = self.conn.prepare(
            "SELECT seq, entity, entity_id, source, origin FROM change_log WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let log: Vec<(i64, String, String, String, Option<String>)> = st
            .query_map(params![since, limit], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        let more = log.len() as u32 == limit;
        let upto = log.last().map_or(since, |l| l.0);
        let mut picked: Vec<(String, String, String)> = Vec::new();
        for (_, entity, id, source, origin) in log {
            if origin.as_deref() == Some(peer) || !SYNCED.contains(&entity.as_str()) {
                continue;
            }
            match picked.iter_mut().find(|p| p.0 == entity && p.1 == id) {
                Some(p) => p.2 = source,
                None => picked.push((entity, id, source)),
            }
        }
        let schema = Schema::load(&self.conn)?;
        let mut rows = Vec::new();
        let mut sent = std::collections::HashSet::new();
        for (entity, id, source) in picked {
            self.with_parents(&schema, entity, id, source, upto, &mut sent, &mut rows)?;
        }
        Ok(SyncBatch { rows, upto, more })
    }

    /// Adds one row to a batch, after any parent it points to that sorts later than the batch
    /// (edited since): the receiver applies a batch at a time and checks foreign keys.
    /// A loop, not recursion: `workouts.merged_into` chains have no depth limit.
    #[allow(clippy::too_many_arguments)]
    fn with_parents(
        &self,
        schema: &Schema,
        entity: String,
        id: String,
        source: String,
        upto: i64,
        sent: &mut std::collections::HashSet<(String, String)>,
        rows: &mut Vec<SyncRow>,
    ) -> Result<(), Error> {
        // Each row found is kept after its parents by emitting the finds in reverse.
        let mut todo = vec![(entity, id, source)];
        let mut found = Vec::new();
        while let Some((entity, id, source)) = todo.pop() {
            if !sent.insert((entity.clone(), id.clone())) {
                continue;
            }
            let t = schema.get(&entity)?;
            let Some(row) = read(&self.conn, t, &id)? else {
                continue;
            };
            for (child, col, parent) in &schema.refs {
                let (Some(parent), Some(pid)) = (parent, row.get(col).and_then(Value::as_str))
                else {
                    continue;
                };
                if *child != t.name || !SYNCED.contains(&parent.as_str()) {
                    continue;
                }
                let later: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT source FROM change_log WHERE entity = ?1 AND entity_id = ?2 AND seq > ?3 ORDER BY seq DESC LIMIT 1",
                        params![parent, pid, upto],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(source) = later {
                    todo.push((parent.clone(), pid.to_string(), source));
                }
            }
            found.push(SyncRow {
                entity,
                id,
                source,
                row,
            });
        }
        rows.extend(found.into_iter().rev());
        Ok(())
    }

    /// Applies `peer`'s rows in one transaction (all or nothing). `since` is the last local
    /// change_log seq `peer` has seen: local changes after it count as conflicts.
    pub fn sync_apply(
        &mut self,
        rows: &[SyncRow],
        peer: &str,
        since: i64,
    ) -> Result<ApplyReport, Error> {
        self.sync_apply_with_checkpoint(rows, peer, since, |_| Ok(()))
    }

    /// The phone advances the cursor and applies a page in the same transaction.
    /// A rejected page or a failed checkpoint leaves both unchanged.
    pub(crate) fn sync_apply_with_checkpoint(
        &mut self,
        rows: &[SyncRow],
        peer: &str,
        since: i64,
        checkpoint: impl FnOnce(&Transaction<'_>) -> Result<(), Error>,
    ) -> Result<ApplyReport, Error> {
        let mut rep = ApplyReport::default();
        let tx = self.conn.transaction()?;
        checkpoint(&tx)?;
        tx.execute_batch("PRAGMA defer_foreign_keys = ON")?;
        let schema = Schema::load(&tx)?;
        for r in rows {
            let t = schema.get(&r.entity)?;
            let mut row = check(t, r)?;
            let mut merged_away = false;
            for col in t.fks.iter().chain(std::iter::once(&t.pk)) {
                if let Some(id) = row.get(col).and_then(Value::as_str)
                    && let Some(w) = alias(&tx, id)?
                {
                    merged_away |= *col == t.pk;
                    row.insert(col.clone(), Value::String(w));
                }
            }
            let id = str_of(&row, &t.pk).to_string();
            let cx = Ctx {
                schema: &schema,
                peer,
                since,
                source: &r.source,
            };
            let local = read(&tx, t, &id)?;
            match &local {
                Some(l) if *l == row => continue,
                // A copy of a row already merged here: only newer content matters.
                Some(l) if merged_away && !newer(&row, l) => continue,
                Some(l) if !newer(&row, l) => {
                    if !same_content(t, l, &row) && cx.changed_here(&tx, t.name, &id)? {
                        conflict(&tx, t, &id, "both_changed", l, &row)?;
                        rep.conflicts += 1;
                    }
                    rep.kept.push(SyncRow {
                        entity: r.entity.clone(),
                        id: id.clone(),
                        source: r.source.clone(),
                        row: l.clone(),
                    });
                    continue;
                }
                _ => {}
            }
            if let Some(l) = &local
                && !merged_away
                && !same_content(t, l, &row)
                && cx.changed_here(&tx, t.name, &id)?
            {
                conflict(&tx, t, &id, "both_changed", &row, l)?;
                rep.conflicts += 1;
            }
            match write(&tx, t, &row, local.is_some()) {
                Ok(()) => {
                    refresh_fts(&tx, t.name, &id)?;
                    let op = if local.is_some() {
                        Op::Update
                    } else {
                        Op::Insert
                    };
                    cx.log(&tx, t.name, &id, op)?;
                    rep.applied += 1;
                }
                Err(e) if is_unique_violation(&e) => {
                    let other = same_key(&tx, t, &row)?.ok_or(Error::Db(e))?;
                    rep.merged += 1;
                    if merge(&tx, &cx, t, &row, &other)? {
                        rep.conflicts += 1;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        tx.commit()?;
        Ok(rep)
    }

    /// Newest conflicts first.
    pub fn sync_conflicts(&self, limit: u32) -> Result<Vec<SyncConflictEntry>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, entity, entity_id, reason, kept_json, lost_json, created_at FROM sync_conflicts
             WHERE deleted_at IS NULL ORDER BY created_at DESC, rowid DESC LIMIT ?1",
        )?;
        let rows = st
            .query_map([limit], |r| {
                Ok(SyncConflictEntry {
                    id: r.get(0)?,
                    entity: r.get(1)?,
                    entity_id: r.get(2)?,
                    reason: r.get(3)?,
                    kept: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(Value::Null),
                    lost: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or(Value::Null),
                    at: r.get(6)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// Newest change_log seq (a cursor value for "everything so far").
    pub fn sync_head(&self) -> Result<i64, Error> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM change_log", [], |r| {
                r.get(0)
            })?)
    }
}

#[cfg(test)]
mod parent_order_tests {
    use super::*;

    #[test]
    fn a_parent_edited_later_still_arrives_first() {
        let mut hub = Db::open_in_memory().unwrap();
        let cat = hub
            .create_category(
                &pulse_types::CategoryInput {
                    name: "Parent test".into(),
                    kind: pulse_types::Direction::Out,
                    colour: "#112233".into(),
                    icon: "x".into(),
                    budget_minor: None,
                },
                crate::Source::Ui,
            )
            .unwrap();
        let input: pulse_types::TxInput = serde_json::from_value(serde_json::json!({
            "local_date": "2026-12-01", "amount_minor": 100, "currency": "GBP",
            "direction": "out", "payee": "Shop", "note": "", "category_id": cat
        }))
        .unwrap();
        hub.create_transaction(&input, crate::Source::Ui).unwrap();
        // An edit to the category leaves only a log entry after its transaction.
        // As on the live hub, where its earlier entry is gone.
        hub.conn
            .execute("DELETE FROM change_log WHERE entity_id = ?1", [&cat])
            .unwrap();
        hub.conn
            .execute(
                "INSERT INTO change_log (entity, entity_id, op, source, at) VALUES ('categories', ?1, 'update', 'ui', '2026-12-02T00:00:00.000Z')",
                [&cat],
            )
            .unwrap();
        for page in [1, 500] {
            let mut phone = Db::open_in_memory().unwrap();
            let mut since = 0;
            loop {
                let b = hub.sync_changes(since, "phone", page).unwrap();
                phone.sync_apply(&b.rows, "hub", 0).unwrap();
                since = b.upto;
                if !b.more {
                    break;
                }
            }
        }
    }
}
