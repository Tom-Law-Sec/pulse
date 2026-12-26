//! All Pulse domain logic. No Tauri dependency; tested with `cargo test` on the host.

pub mod agent;
pub mod backup;
pub mod caldav;
pub mod caldav_sync;
pub mod calendar;
pub mod csv_import;
mod db;
pub mod demo;
pub mod engine;
pub mod exercises;
pub mod gadgetbridge;
pub mod ical;
pub mod insights;
pub mod media;
pub mod news;
pub mod program_parse;
mod programme;
mod programs;
pub use programme::MAX_PROGRAM_FILE_BYTES;
pub mod schedule;
pub mod speech;
pub mod workouts;
pub use workouts::StartFrom;
mod finance;
mod habits;
pub mod markdown;
mod notes;
mod nutrition;
pub mod off;
pub mod uk_foods;
pub use finance::{ImportMeta, valid_currency, validate_tx};
pub use nutrition::{portion, validate_food};
pub mod http_body;
pub mod hub_client;
pub mod sync;
mod todos;
pub mod widgets;
pub mod wren_mock;

use std::path::Path;

use pulse_types::Counter;
use rusqlite::{Connection, OptionalExtension, params};

pub use db::{SCHEMA_VERSION, Source};
pub use habits::validate as validate_habit;
pub use notes::{fts_query, validate as validate_note};

/// Typed errors. Commands map these to user-facing messages (`Display`).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Storage error. Your data was not changed.")]
    Db(#[from] rusqlite::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("That {0} no longer exists.")]
    NotFound(&'static str),
    #[error("Stored data is damaged: {0}")]
    Corrupt(String),
    #[error("This database (version {0}) is newer than the app. Update Pulse.")]
    DbTooNew(i64),
}

/// The service API. One connection; callers serialise access (the app holds it in a Mutex).
pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self, Error> {
        Self::init(Connection::open(path)?)
    }

    /// Test support: open a database migrated only up to `version` (to test later upgrades).
    #[doc(hidden)]
    pub fn open_at_version(path: &Path, version: usize) -> Result<Self, Error> {
        let mut conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        db::migrate_to(&mut conn, version)?;
        Ok(Self { conn })
    }

    pub fn open_in_memory() -> Result<Self, Error> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self, Error> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;",
        )?;
        db::migrate(&mut conn)?;
        let mut db = Self { conn };
        db.ensure_default_categories()?;
        db.ensure_exercise_library()?;
        Ok(db)
    }

    /// Schema version (`PRAGMA user_version`).
    pub fn schema_version(&self) -> Result<i64, Error> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    pub fn counter(&self) -> Result<Counter, Error> {
        let value: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'm0.counter'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(Counter {
            value: value.and_then(|v| v.parse().ok()).unwrap_or(0),
        })
    }

    pub fn bump_counter(&self) -> Result<Counter, Error> {
        let next = self.counter()?.value + 1;
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES ('m0.counter', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![next.to_string()],
        )?;
        Ok(Counter { value: next })
    }

    /// FTS5 must be compiled into the bundled SQLite (notes search depends on it).
    pub fn has_fts5(&self) -> bool {
        self.conn
            .execute_batch(
                "CREATE VIRTUAL TABLE temp.fts_probe USING fts5(x); DROP TABLE temp.fts_probe;",
            )
            .is_ok()
    }
}

/// Table names of an untrusted SQLite file (e.g. a Gadgetbridge export), opened read-only.
pub fn sqlite_tables(path: &Path) -> Result<Vec<String>, Error> {
    sqlite_tables_inner(path).map_err(Error::from)
}

fn sqlite_tables_inner(path: &Path) -> rusqlite::Result<Vec<String>> {
    use rusqlite::OpenFlags;
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut stmt =
        conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?;
    stmt.query_map([], |r| r.get(0))?.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_tables_lists_tables_read_only() {
        let path = std::env::temp_dir().join(format!("pulse-m0-tables-{}.db", std::process::id()));
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE b(x); CREATE TABLE a(y);")
            .unwrap();
        assert_eq!(sqlite_tables(&path).unwrap(), ["a", "b"]);
        std::fs::remove_file(&path).unwrap();
        assert!(sqlite_tables(Path::new("does-not-exist.db")).is_err());
    }

    #[test]
    fn counter_persists_across_reopen() {
        let dir = std::env::temp_dir().join(format!("pulse-m0-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pulse.db");
        {
            let db = Db::open(&path).unwrap();
            assert_eq!(db.counter().unwrap().value, 0);
            db.bump_counter().unwrap();
            assert_eq!(db.bump_counter().unwrap().value, 2);
        }
        assert_eq!(Db::open(&path).unwrap().counter().unwrap().value, 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bundled_sqlite_has_fts5() {
        assert!(Db::open_in_memory().unwrap().has_fts5());
    }
}
