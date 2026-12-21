-- devices.db exactly as pulse-hub made it before conversations (commit c3a6279).
CREATE TABLE IF NOT EXISTS messages (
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
         );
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
-- The one shared Wren conversation, shown by Pulse and Vela.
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
