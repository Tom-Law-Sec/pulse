//! Schema migrations (forward-only, tracked in `PRAGMA user_version`) and write helpers.
//! Hand-rolled instead of `rusqlite_migration`: see DECISIONS.md D15.

use crate::Error;
use rusqlite::{Connection, Transaction, params};

/// Index = version - 1. Append only; never edit a shipped migration.
/// Schema version of a database at the latest migration. The phone and the hub must match to sync.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

pub(crate) const MIGRATIONS: &[&str] = &[
    // v1 (M1): change log, habits, schedule history, logs, to-dos.
    // `settings` already exists on M0 databases (user_version 0), hence IF NOT EXISTS.
    "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);

     CREATE TABLE change_log (
       seq INTEGER PRIMARY KEY AUTOINCREMENT,
       entity TEXT NOT NULL,
       entity_id TEXT NOT NULL,
       op TEXT NOT NULL CHECK (op IN ('insert','update','delete')),
       source TEXT NOT NULL CHECK (source IN ('ui','import','caldav','wren')),
       at TEXT NOT NULL
     );
     CREATE INDEX change_log_entity ON change_log(entity, entity_id);

     CREATE TABLE habits (
       id TEXT PRIMARY KEY,
       name TEXT NOT NULL,
       kind TEXT NOT NULL CHECK (kind IN ('check','amount','avoid')),
       schedule_json TEXT NOT NULL,
       target REAL NOT NULL DEFAULT 1 CHECK (target > 0),
       unit TEXT,
       colour TEXT NOT NULL,
       icon TEXT NOT NULL,
       steps_json TEXT NOT NULL DEFAULT '[]',
       start_date TEXT NOT NULL,
       archived_at TEXT,
       sort INTEGER NOT NULL,
       created_at TEXT NOT NULL,
       updated_at TEXT NOT NULL,
       deleted_at TEXT
     );

     CREATE TABLE habit_schedule_history (
       id TEXT PRIMARY KEY,
       habit_id TEXT NOT NULL REFERENCES habits(id),
       effective_from TEXT NOT NULL,
       schedule_json TEXT NOT NULL,
       created_at TEXT NOT NULL,
       updated_at TEXT NOT NULL,
       deleted_at TEXT,
       UNIQUE (habit_id, effective_from)
     );

     CREATE TABLE habit_logs (
       id TEXT PRIMARY KEY,
       habit_id TEXT NOT NULL REFERENCES habits(id),
       local_date TEXT NOT NULL,
       value REAL NOT NULL CHECK (value >= 0),
       steps_json TEXT NOT NULL DEFAULT '[]',
       note TEXT,
       created_at TEXT NOT NULL,
       updated_at TEXT NOT NULL,
       deleted_at TEXT,
       UNIQUE (habit_id, local_date)
     );

     CREATE TABLE todos (
       id TEXT PRIMARY KEY,
       title TEXT NOT NULL,
       due_local_date TEXT,
       done_at TEXT,
       done_local_date TEXT,
       habit_id TEXT REFERENCES habits(id),
       sort INTEGER NOT NULL,
       created_at TEXT NOT NULL,
       updated_at TEXT NOT NULL,
       deleted_at TEXT
     );",
    // v2 (M2): notes, standalone FTS5 index (maintained in Rust, D18), tags, links.
    "CREATE TABLE notes (
        id TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        body_md TEXT NOT NULL,
        folder TEXT,
        pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE INDEX notes_live ON notes (deleted_at, pinned, updated_at);
    CREATE VIRTUAL TABLE notes_fts USING fts5 (
        note_id UNINDEXED, title, body, tokenize = 'unicode61 remove_diacritics 2'
    );
    CREATE TABLE tags (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX tags_name ON tags (name) WHERE deleted_at IS NULL;
    CREATE TABLE note_tags (
        id TEXT PRIMARY KEY,
        note_id TEXT NOT NULL REFERENCES notes (id),
        tag_id TEXT NOT NULL REFERENCES tags (id),
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX note_tags_live ON note_tags (note_id, tag_id) WHERE deleted_at IS NULL;
    CREATE INDEX note_tags_tag ON note_tags (tag_id);
    CREATE TABLE links (
        id TEXT PRIMARY KEY,
        from_type TEXT NOT NULL CHECK (from_type IN ('habit', 'note', 'workout', 'event', 'transaction', 'meal')),
        from_id TEXT NOT NULL,
        to_type TEXT NOT NULL CHECK (to_type IN ('habit', 'note', 'workout', 'event', 'transaction', 'meal')),
        to_id TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX links_live ON links (from_type, from_id, to_type, to_id) WHERE deleted_at IS NULL;
    CREATE INDEX links_to ON links (to_type, to_id);",
    // v3 (M3): finance (D22) and nutrition (D23).
    "CREATE TABLE categories (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('in', 'out')),
        colour TEXT NOT NULL,
        icon TEXT NOT NULL,
        monthly_budget_minor INTEGER CHECK (monthly_budget_minor IS NULL OR monthly_budget_minor >= 0),
        sort INTEGER NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX categories_name ON categories (name COLLATE NOCASE, kind) WHERE deleted_at IS NULL;
    CREATE TABLE import_profiles (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        mapping_json TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX import_profiles_name ON import_profiles (name COLLATE NOCASE) WHERE deleted_at IS NULL;
    CREATE TABLE import_batches (
        id TEXT PRIMARY KEY,
        kind TEXT NOT NULL,
        source_filename TEXT NOT NULL,
        profile TEXT NOT NULL,
        stats_json TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE TABLE transactions (
        id TEXT PRIMARY KEY,
        local_date TEXT NOT NULL,
        amount_minor INTEGER NOT NULL CHECK (amount_minor > 0),
        currency TEXT NOT NULL CHECK (length(currency) = 3),
        direction TEXT NOT NULL CHECK (direction IN ('in', 'out')),
        category_id TEXT REFERENCES categories (id),
        payee TEXT NOT NULL,
        note TEXT NOT NULL,
        source TEXT NOT NULL,
        import_batch_id TEXT REFERENCES import_batches (id),
        dedupe_hash TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE INDEX transactions_date ON transactions (deleted_at, local_date);
    CREATE INDEX transactions_batch ON transactions (import_batch_id);
    CREATE UNIQUE INDEX transactions_dedupe ON transactions (dedupe_hash)
        WHERE deleted_at IS NULL AND dedupe_hash IS NOT NULL;
    CREATE TABLE category_rules (
        id TEXT PRIMARY KEY,
        pattern TEXT NOT NULL,
        category_id TEXT NOT NULL REFERENCES categories (id),
        sort INTEGER NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE TABLE foods (
        id TEXT PRIMARY KEY,
        barcode TEXT,
        name TEXT NOT NULL,
        brand TEXT,
        kcal_100g REAL,
        protein_100g REAL,
        fat_100g REAL,
        carbs_100g REAL,
        sugar_100g REAL,
        salt_100g REAL,
        serving_g REAL,
        source TEXT NOT NULL CHECK (source IN ('off', 'custom')),
        fetched_at TEXT,
        raw_json TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX foods_barcode ON foods (barcode) WHERE deleted_at IS NULL AND barcode IS NOT NULL;
    CREATE TABLE meals (
        id TEXT PRIMARY KEY,
        local_date TEXT NOT NULL,
        slot TEXT NOT NULL CHECK (slot IN ('breakfast', 'lunch', 'dinner', 'snacks')),
        food_id TEXT NOT NULL REFERENCES foods (id),
        grams REAL NOT NULL CHECK (grams > 0),
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE INDEX meals_date ON meals (deleted_at, local_date);
    CREATE INDEX meals_food ON meals (food_id);
    CREATE TABLE nutrition_targets (
        id TEXT PRIMARY KEY,
        effective_from TEXT NOT NULL,
        kcal REAL,
        protein_g REAL,
        fat_g REAL,
        carbs_g REAL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX nutrition_targets_from ON nutrition_targets (effective_from) WHERE deleted_at IS NULL;",
    // v4 (M4): exercise library, programs, schedules, workouts, Gadgetbridge (D24-D27).
    "CREATE TABLE exercises (
        id TEXT PRIMARY KEY,
        seed_key TEXT,
        name TEXT NOT NULL,
        aliases_json TEXT NOT NULL DEFAULT '[]',
        primary_muscles TEXT NOT NULL DEFAULT '[]',
        secondary_muscles TEXT NOT NULL DEFAULT '[]',
        equipment TEXT,
        category TEXT NOT NULL,
        instructions TEXT NOT NULL DEFAULT '',
        media_json TEXT NOT NULL DEFAULT '[]',
        source TEXT NOT NULL,
        license TEXT NOT NULL,
        attribution TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX exercises_seed ON exercises (seed_key) WHERE seed_key IS NOT NULL;
    CREATE INDEX exercises_name ON exercises (name COLLATE NOCASE);
    CREATE TABLE programs (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        raw_text TEXT NOT NULL,
        parsed_json TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE TABLE program_days (
        id TEXT PRIMARY KEY,
        program_id TEXT NOT NULL REFERENCES programs (id),
        name TEXT NOT NULL,
        sort INTEGER NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE INDEX program_days_program ON program_days (program_id, sort);
    CREATE TABLE program_items (
        id TEXT PRIMARY KEY,
        day_id TEXT NOT NULL REFERENCES program_days (id),
        exercise_id TEXT REFERENCES exercises (id),
        exercise_name TEXT NOT NULL,
        sets INTEGER CHECK (sets IS NULL OR sets > 0),
        reps_min INTEGER,
        reps_max INTEGER,
        duration_s INTEGER,
        amrap INTEGER NOT NULL DEFAULT 0,
        to_failure INTEGER NOT NULL DEFAULT 0,
        load_text TEXT,
        load_kg REAL,
        load_pct REAL,
        rpe REAL,
        rest_s INTEGER,
        notes TEXT NOT NULL DEFAULT '',
        sort INTEGER NOT NULL,
        superset_group TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE INDEX program_items_day ON program_items (day_id, sort);
    CREATE TABLE workout_schedule (
        id TEXT PRIMARY KEY,
        program_id TEXT NOT NULL REFERENCES programs (id),
        mode TEXT NOT NULL CHECK (mode IN ('weekdays', 'rotate')),
        mapping_json TEXT NOT NULL,
        start_date TEXT NOT NULL,
        end_date TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE TABLE workouts (
        id TEXT PRIMARY KEY,
        local_date TEXT NOT NULL,
        started_at TEXT NOT NULL,
        ended_at TEXT,
        program_day_id TEXT REFERENCES program_days (id),
        source TEXT NOT NULL CHECK (source IN ('manual', 'gadgetbridge')),
        activity_type TEXT NOT NULL,
        duration_s INTEGER,
        avg_hr INTEGER,
        max_hr INTEGER,
        steps INTEGER,
        kcal REAL,
        external_key TEXT,
        merged_into TEXT REFERENCES workouts (id),
        import_batch_id TEXT REFERENCES import_batches (id),
        note TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE INDEX workouts_date ON workouts (deleted_at, local_date);
    CREATE UNIQUE INDEX workouts_external ON workouts (external_key)
        WHERE deleted_at IS NULL AND external_key IS NOT NULL;
    CREATE TABLE scheduled_sessions (
        id TEXT PRIMARY KEY,
        schedule_id TEXT REFERENCES workout_schedule (id),
        original_date TEXT,
        program_day_id TEXT NOT NULL REFERENCES program_days (id),
        local_date TEXT NOT NULL,
        status TEXT NOT NULL CHECK (status IN ('scheduled', 'in_progress', 'done', 'skipped')),
        workout_id TEXT REFERENCES workouts (id),
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX scheduled_sessions_slot ON scheduled_sessions (schedule_id, original_date)
        WHERE deleted_at IS NULL AND schedule_id IS NOT NULL;
    CREATE INDEX scheduled_sessions_date ON scheduled_sessions (deleted_at, local_date);
    CREATE TABLE workout_sets (
        id TEXT PRIMARY KEY,
        workout_id TEXT NOT NULL REFERENCES workouts (id),
        exercise_id TEXT NOT NULL REFERENCES exercises (id),
        exercise_order INTEGER NOT NULL,
        set_index INTEGER NOT NULL,
        target_text TEXT NOT NULL DEFAULT '',
        weight_kg REAL CHECK (weight_kg IS NULL OR weight_kg >= 0),
        reps INTEGER CHECK (reps IS NULL OR reps >= 0),
        duration_s INTEGER CHECK (duration_s IS NULL OR duration_s >= 0),
        rpe REAL CHECK (rpe IS NULL OR (rpe >= 1 AND rpe <= 10)),
        is_warmup INTEGER NOT NULL DEFAULT 0,
        done_at TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE INDEX workout_sets_workout ON workout_sets (workout_id, exercise_order, set_index);
    CREATE INDEX workout_sets_exercise ON workout_sets (exercise_id, done_at);
    CREATE TABLE workout_feel (
        workout_id TEXT PRIMARY KEY REFERENCES workouts (id),
        score INTEGER NOT NULL CHECK (score BETWEEN 1 AND 10),
        note TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE TABLE daily_activity (
        id TEXT PRIMARY KEY,
        local_date TEXT NOT NULL,
        steps INTEGER NOT NULL CHECK (steps >= 0),
        source TEXT NOT NULL,
        import_batch_id TEXT REFERENCES import_batches (id),
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX daily_activity_date ON daily_activity (local_date, source) WHERE deleted_at IS NULL;",
    // v5 (M5): CalDAV calendars, events, sync runs (D28-D29); cardio program days.
    "CREATE TABLE calendars (
        id TEXT PRIMARY KEY,
        href TEXT NOT NULL,
        name TEXT NOT NULL,
        color TEXT,
        enabled INTEGER NOT NULL DEFAULT 1,
        is_default INTEGER NOT NULL DEFAULT 0,
        ctag TEXT,
        sync_token TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX calendars_href ON calendars (href) WHERE deleted_at IS NULL;
    CREATE TABLE events (
        id TEXT PRIMARY KEY,
        calendar_id TEXT NOT NULL REFERENCES calendars (id),
        uid TEXT NOT NULL,
        href TEXT NOT NULL,
        etag TEXT,
        ical_raw TEXT NOT NULL,
        summary TEXT NOT NULL DEFAULT '',
        location TEXT NOT NULL DEFAULT '',
        all_day INTEGER NOT NULL DEFAULT 0,
        recurring INTEGER NOT NULL DEFAULT 0,
        first_day TEXT NOT NULL,
        last_day TEXT NOT NULL,
        last_modified TEXT,
        sync_state TEXT NOT NULL DEFAULT 'synced'
            CHECK (sync_state IN ('synced', 'pending_create', 'pending_update', 'pending_delete', 'conflict')),
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX events_href ON events (href) WHERE deleted_at IS NULL;
    CREATE INDEX events_days ON events (first_day, last_day) WHERE deleted_at IS NULL;
    CREATE TABLE sync_runs (
        id TEXT PRIMARY KEY,
        started_at TEXT NOT NULL,
        finished_at TEXT,
        status TEXT NOT NULL CHECK (status IN ('running', 'ok', 'offline', 'error', 'partial')),
        error TEXT,
        pushed INTEGER NOT NULL DEFAULT 0,
        pulled INTEGER NOT NULL DEFAULT 0,
        removed INTEGER NOT NULL DEFAULT 0,
        conflicts_json TEXT NOT NULL DEFAULT '[]',
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    ALTER TABLE program_days ADD COLUMN kind TEXT NOT NULL DEFAULT 'strength' CHECK (kind IN ('strength', 'cardio'));",
    // v6 (W2): phone <-> hub sync. `origin` is NULL for changes made here, else the peer they came from.
    "ALTER TABLE change_log ADD COLUMN origin TEXT;
    CREATE TABLE sync_conflicts (
        id TEXT PRIMARY KEY,
        entity TEXT NOT NULL,
        entity_id TEXT NOT NULL,
        reason TEXT NOT NULL CHECK (reason IN ('both_changed', 'same_key')),
        kept_json TEXT NOT NULL,
        lost_json TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE TABLE sync_aliases (
        loser TEXT PRIMARY KEY,
        winner TEXT NOT NULL,
        entity TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );",
    // v7 (Part A): Wren's writes, with the rows each one touched so it can be undone for 24 h.
    // `status` 'pending' is a bulk delete waiting for the user's yes on the phone.
    "CREATE TABLE agent_actions (
        id TEXT PRIMARY KEY,
        tool TEXT NOT NULL,
        args_json TEXT NOT NULL,
        summary TEXT NOT NULL DEFAULT '',
        touched_json TEXT NOT NULL DEFAULT '[]',
        status TEXT NOT NULL CHECK (status IN ('applied', 'undone', 'pending', 'declined', 'failed')),
        error TEXT,
        undo_until TEXT,
        undone_at TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE INDEX agent_actions_created ON agent_actions (created_at);",
    // v8: read-only views of the user's finance app (Ada Finance), written by the hub (D47).
    // One live row per `kind` (net_worth, investments, isa_allowance, ...); `data_json` is
    // Ada's answer as it came, minus its `generated` stamp, which is `source_at`.
    "CREATE TABLE finance_snapshots (
        id TEXT PRIMARY KEY,
        kind TEXT NOT NULL,
        data_json TEXT NOT NULL,
        source_at TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX finance_snapshots_kind ON finance_snapshots (kind) WHERE deleted_at IS NULL;",
    // v9: daily health values from a watch (Gadgetbridge, e.g. Garmin), one row per day, metric
    // and source (D48). Raw samples stay in the export; only daily figures are kept and synced.
    "CREATE TABLE health_metrics (
        id TEXT PRIMARY KEY,
        local_date TEXT NOT NULL,
        metric TEXT NOT NULL,
        value REAL NOT NULL,
        source TEXT NOT NULL,
        import_batch_id TEXT REFERENCES import_batches (id),
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    );
    CREATE UNIQUE INDEX health_metrics_day ON health_metrics (local_date, metric, source) WHERE deleted_at IS NULL;",
    // v10. Keep immutable logging context separate from replaceable programme targets.
    "CREATE TABLE programme_items (
        id TEXT PRIMARY KEY REFERENCES program_items(id),
        stable_id TEXT NOT NULL,
        comparison TEXT NOT NULL,
        target TEXT NOT NULL,
        detail_json TEXT NOT NULL,
        created_at TEXT NOT NULL, updated_at TEXT NOT NULL, deleted_at TEXT
    );
    CREATE TABLE programme_actuals (
        id TEXT PRIMARY KEY,
        instance_id TEXT NOT NULL REFERENCES programs(id),
        occurrence TEXT NOT NULL,
        item_id TEXT NOT NULL,
        workout_id TEXT NOT NULL REFERENCES workouts(id),
        exercise_order INTEGER NOT NULL,
        comparison TEXT NOT NULL,
        target TEXT NOT NULL,
        detail_json TEXT NOT NULL,
        result TEXT,
        created_at TEXT NOT NULL, updated_at TEXT NOT NULL, deleted_at TEXT
    );
    CREATE UNIQUE INDEX programme_occurrence ON programme_actuals(instance_id, occurrence, item_id) WHERE deleted_at IS NULL;
    CREATE INDEX programme_workout ON programme_actuals(workout_id, exercise_order);
    CREATE INDEX programme_comparable ON programme_actuals(instance_id, comparison, occurrence);",
];

pub(crate) fn migrate(conn: &mut Connection) -> Result<(), Error> {
    migrate_to(conn, MIGRATIONS.len())
}

/// Migrates up to `target` (tests use this to build databases at earlier versions).
pub(crate) fn migrate_to(conn: &mut Connection, target: usize) -> Result<(), Error> {
    let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if current as usize > MIGRATIONS.len() {
        return Err(Error::DbTooNew(current));
    }
    for (i, sql) in MIGRATIONS
        .iter()
        .enumerate()
        .take(target)
        .skip(current as usize)
    {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

/// Who made a change. Stored in `change_log.source`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Ui,
    Import,
    Caldav,
    Wren,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Source::Ui => "ui",
            Source::Import => "import",
            Source::Caldav => "caldav",
            Source::Wren => "wren",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Op {
    Insert,
    Update,
    Delete,
}

pub(crate) fn now_utc() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Every write calls this inside its own transaction.
pub(crate) fn log_change(
    tx: &Transaction,
    entity: &str,
    id: &str,
    op: Op,
    source: Source,
) -> Result<(), Error> {
    log_change_from(tx, entity, id, op, source.as_str(), None)
}

/// `log_change` for rows applied by sync: keeps the original `source` and records the peer.
pub(crate) fn log_change_from(
    tx: &Transaction,
    entity: &str,
    id: &str,
    op: Op,
    source: &str,
    origin: Option<&str>,
) -> Result<(), Error> {
    let op = match op {
        Op::Insert => "insert",
        Op::Update => "update",
        Op::Delete => "delete",
    };
    // Local changes leave `origin` out, so code still runs on pre-v6 test databases.
    match origin {
        None => tx.execute(
            "INSERT INTO change_log (entity, entity_id, op, source, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![entity, id, op, source, now_utc()],
        )?,
        Some(o) => tx.execute(
            "INSERT INTO change_log (entity, entity_id, op, source, at, origin) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![entity, id, op, source, now_utc(), o],
        )?,
    };
    Ok(())
}
