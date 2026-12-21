//! Whole-database backup, restore and wipe (brief §9.9, D34).
//!
//! - Backup: a consistent snapshot of the live database (`VACUUM INTO`), written to a new file.
//! - Restore: the caller copies the chosen file to a private path, `inspect_backup` checks it,
//!   the caller makes a pre-restore backup, then `replace_with` swaps the files and reopens.
//! - Wipe: `replace_with(live, None)` starts again from an empty, migrated database.

use std::path::{Path, PathBuf};

use pulse_types::BackupInfo;
use rusqlite::{Connection, OpenFlags};

use crate::{Db, Error, db};

/// Tables every Pulse database has had since schema v1.
const REQUIRED: [&str; 3] = ["settings", "change_log", "habits"];

fn not_a_backup() -> Error {
    Error::Invalid("That file isn't a Pulse backup.".into())
}

/// Checks a file is an intact Pulse database this app can open. Never modifies the file.
pub fn inspect_backup(path: &Path) -> Result<BackupInfo, Error> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| not_a_backup())?;
    // Any read fails on a non-SQLite file ("file is not a database").
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|_| not_a_backup())?;
    let ok: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|_| not_a_backup())?;
    if ok != "ok" {
        return Err(Error::Invalid(
            "That backup is damaged and can't be restored.".into(),
        ));
    }
    if version as usize > db::MIGRATIONS.len() {
        return Err(Error::DbTooNew(version));
    }
    let has = |t: &str| -> Result<bool, Error> {
        Ok(conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [t],
            |r| r.get::<_, i64>(0),
        )? > 0)
    };
    if version < 1 || REQUIRED.iter().any(|t| !has(t).unwrap_or(false)) {
        return Err(not_a_backup());
    }
    check_schema(&conn, version as usize)?;
    // Live rows only; a table the backup's schema version doesn't have yet counts 0.
    let count = |t: &str| -> Result<u32, Error> {
        if !has(t)? {
            return Ok(0);
        }
        Ok(conn.query_row(
            &format!("SELECT count(*) FROM {t} WHERE deleted_at IS NULL"),
            [],
            |r| r.get(0),
        )?)
    };
    let created: Option<String> = conn
        .query_row("SELECT max(at) FROM change_log", [], |r| r.get(0))
        .unwrap_or(None);
    Ok(BackupInfo {
        schema_version: version as u32,
        last_change: created,
        habits: count("habits")?,
        notes: count("notes")?,
        transactions: count("transactions")?,
        workouts: count("workouts")?,
        events: count("events")?,
    })
}

/// Every schema object in the backup must be one the app itself creates at that version,
/// with the same SQL. A crafted file can't bring triggers, views or altered tables that would
/// run inside the app later (e.g. a trigger rewriting the calendar URL).
fn check_schema(conn: &Connection, version: usize) -> Result<(), Error> {
    type Obj = (String, String, Option<String>);
    let objects = |c: &Connection| -> rusqlite::Result<std::collections::BTreeSet<Obj>> {
        c.prepare("SELECT type, name, sql FROM sqlite_master")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    };
    // SQLite's own objects: automatic indexes carry no SQL; AUTOINCREMENT's table has
    // fixed SQL. Anything else with a reserved name is refused (a crafted file can use them).
    let internal = |(kind, name, sql): &Obj| {
        (kind == "index" && name.starts_with("sqlite_autoindex_") && sql.is_none())
            || (kind == "table"
                && name == "sqlite_sequence"
                && sql.as_deref() == Some("CREATE TABLE sqlite_sequence(name,seq)"))
    };
    let mut reference = Connection::open_in_memory()?;
    db::migrate_to(&mut reference, version)?;
    let expected = objects(&reference)?;
    let found = objects(conn).map_err(|_| not_a_backup())?;
    if found.iter().any(|o| !expected.contains(o) && !internal(o)) {
        return Err(Error::Invalid(
            "That backup's structure doesn't match Pulse, so it wasn't restored.".into(),
        ));
    }
    Ok(())
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

impl Db {
    /// Writes a consistent snapshot of the live database to `dest` (replaced if it exists).
    pub fn backup_to(&self, dest: &Path) -> Result<(), Error> {
        let _ = std::fs::remove_file(dest);
        self.conn
            .execute("VACUUM INTO ?1", [dest.to_string_lossy()])?;
        Ok(())
    }

    /// Replaces the database file at `live` with a copy of `src` (already checked with
    /// `inspect_backup`), or with a new empty database when `src` is `None`, and reopens it.
    /// The copy is made before the live file is touched, so a failed copy changes nothing.
    pub fn replace_with(&mut self, live: &Path, src: Option<&Path>) -> Result<(), Error> {
        let staged = with_suffix(live, ".incoming");
        if let Some(src) = src {
            std::fs::copy(src, &staged)
                .map_err(|e| Error::Invalid(format!("Couldn't copy the backup: {e}")))?;
        }
        // Close the live connection (this checkpoints the WAL) before touching its files.
        let old = std::mem::replace(&mut self.conn, Connection::open_in_memory()?);
        old.close().map_err(|(_, e)| e)?;
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(with_suffix(live, ext));
        }
        let io = |e: std::io::Error| Error::Invalid(format!("Couldn't replace the data: {e}"));
        match src {
            Some(_) => std::fs::rename(&staged, live).map_err(io)?,
            None => {
                if live.exists() {
                    std::fs::remove_file(live).map_err(io)?;
                }
            }
        }
        *self = Db::open(live)?;
        if src.is_some() {
            self.reset_sync_after_restore()?;
        }
        Ok(())
    }

    /// A restored database may hold calendar changes queued long ago. Deletes are dropped
    /// (the server decides; nothing is removed there), and sync tokens are cleared so the
    /// next sync compares every event. Queued creates and edits stay: they are sent with
    /// If-None-Match / If-Match, so a stale one meets a 412 and the newer server copy wins.
    fn reset_sync_after_restore(&mut self) -> Result<(), Error> {
        self.conn.execute_batch(
            "UPDATE events SET sync_state = 'synced' WHERE sync_state = 'pending_delete';
             UPDATE calendars SET sync_token = NULL, ctag = NULL;",
        )?;
        Ok(())
    }
}
