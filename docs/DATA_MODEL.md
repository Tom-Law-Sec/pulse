# Pulse — data model (M1 habits and to-dos, M2 notes and links, M3 finance and nutrition, M4 workouts, M5 calendar)

Source of truth: `crates/pulse-core/src/db.rs` (migrations) and `engine.rs` (rules). This file explains them.

## Conventions (every table)
- `id TEXT PRIMARY KEY` is normally UUIDv7. File-based programmes derive deterministic IDs as described under v10.
- `created_at`, `updated_at`: UTC ISO-8601 with milliseconds (`2026-12-14T07:13:00.123Z`).
- `deleted_at`: soft-delete tombstone. Reads filter `deleted_at IS NULL`. Restore clears it.
- Day-bucketed data stores `local_date TEXT` (`YYYY-MM-DD`), the **phone's local date when the entry was made**. Streaks and heatmaps work only on these dates, never on timestamps. So DST and timezone changes can't move a check-in to another day.
- Every write appends one `change_log` row in the same transaction:
  `(seq INTEGER AUTOINCREMENT, entity, entity_id, op ∈ insert|update|delete, source ∈ ui|import|caldav|wren, at)`.
  This makes writes replayable for the later phone→server sync, and lets "undo import" find a batch.
- Money (M3): `amount_minor INTEGER` + `currency TEXT`. Never floats.

## Migrations
- Hand-rolled on `PRAGMA user_version` (see DECISIONS D15). Migrations are forward-only. Each runs in one transaction together with its `user_version` bump.
- A database newer than the app is refused (`Error::DbTooNew`), never downgraded.
- Tests (`crates/pulse-core/tests/habits_db.rs`): migrate from empty, migrate the M0 (v0) database keeping its data, refuse a newer database.

## Tables (schema v1: M1)

| Table | Purpose | Notes |
|---|---|---|
| `settings` | key/value | from M0 |
| `change_log` | append-only write journal | index `(entity, entity_id)` |
| `habits` | definition | `kind` ∈ check/amount/avoid; `schedule_json` (below); `target REAL > 0` (amount goal; 1 otherwise); `unit`; `colour` `#rrggbb`; `icon` (Lucide name); `steps_json` (checklist); `start_date`; `archived_at`; `sort` |
| `habit_schedule_history` | schedule in force from a date | `UNIQUE(habit_id, effective_from)`; one row at creation, one more each time the schedule changes (dated today) |
| `habit_logs` | one row per habit per local day | `UNIQUE(habit_id, local_date)`; `value REAL >= 0`; `steps_json` (bool per step); `note`. Clearing a day soft-deletes the row; logging again revives it |
| `todos` | to-dos on Habits/Today | `due_local_date`, `done_at` + `done_local_date`, optional `habit_id` |

`schedule_json` is tagged JSON: `{"type":"daily"}`, `{"type":"weekdays","days":[0,2,4]}` (0 = Monday), `{"type":"every_n_days","n":3}`, `{"type":"per_week","n":3}`, `{"type":"per_month","n":10}`.

Value meaning per kind:
- **check:** 1 = done. With checklist steps, value = number of steps ticked, and the day is done when all are ticked.
- **amount:** the quantity (e.g. 6 glasses). Done when value ≥ goal.
- **avoid:** value > 0 means a slip/relapse that day. Avoid habits are always daily.

## Tables added in schema v2 (M2)

| Table | Purpose | Notes |
|---|---|---|
| `notes` | Markdown notes | `title` (may be empty, shown as "Untitled"), `body_md` (≤ 1 MB), `folder` (flat name, no `/`), `pinned` |
| `notes_fts` | FTS5 index | standalone; columns `note_id UNINDEXED, title, body`. Kept in step by `notes.rs` in the same transaction (D18) |
| `tags` | tag names | lower-case, letters/digits/`-_/`; unique among live rows |
| `note_tags` | note ↔ tag | soft-deleted when a tag is removed from a note |
| `links` | cross-module links | `(from_type, from_id) → (to_type, to_id)`, types ∈ habit/note/workout/event/transaction/meal; stored once from the note's side (D19); unique among live rows |

Wiki links in note text (`[[habit:Gym]]`, `[[Shopping list]]`) are **not** stored. They resolve each time the note is shown. Explicit links (the "Link" buttons) are rows in `links`.

## Tables added in schema v3 (M3)

| Table | Purpose | Notes |
|---|---|---|
| `categories` | finance categories | `kind` in/out, `color`, `icon`, `monthly_budget_minor` (nullable), `sort`; name unique per kind among live rows (case-insensitive). Defaults seeded once (D22) |
| `transactions` | money in/out | `local_date`, `amount_minor > 0`, `currency` (3 letters), `direction` in/out, `category_id`, `payee`, `note`, `source`, `import_batch_id`, `dedupe_hash` (unique among live rows) |
| `import_profiles` | CSV mapping per bank | `name` (unique among live rows), `mapping_json` (`CsvMapping`) |
| `import_batches` | one row per import | `kind` (csv), `source_filename`, `profile`, `stats_json`; undo soft-deletes the batch and its transactions |
| `category_rules` | "description contains X → category" | `pattern`, `category_id`; first match wins |
| `foods` | OFF cache + custom foods | `barcode` (unique among live rows), `name`, `brand`, `kcal_100g`…`salt_100g` (REAL, NULL = unknown), `serving_g`, `source` off/custom, `fetched_at`, `raw_json` |
| `meals` | meal log | `local_date`, `slot` breakfast/lunch/dinner/snacks, `food_id`, `grams` (0 < g ≤ 5000) |
| `nutrition_targets` | daily targets | `effective_from` (unique among live rows), `kcal`, `protein_g`, `fat_g`, `carbs_g` (all nullable) |

Settings rows used in M3: `finance.currency`, `off.contact`.

## Tables added in schema v4 (M4)

| Table | Purpose | Notes |
|---|---|---|
| `exercises` | library + custom | `seed_key` (unique among live rows, NULL for custom), `name`, `aliases_json`, `primary_muscles`/`secondary_muscles` (JSON), `equipment`, `category`, `instructions`, `media_json` (image paths), `source`, `license`, `attribution` (D24) |
| `programs` | pasted programs | `name`, `raw_text` (kept verbatim), `parsed_json` |
| `program_days` | days of a program | `program_id`, `name`, `sort` |
| `program_items` | prescribed exercises | `day_id`, `exercise_id`, `exercise_name`, `sets > 0`, `reps_min/max`, `duration_s`, `amrap`, `to_failure`, `load_text`, `load_kg`, `load_pct`, `rpe`, `rest_s`, `notes`, `superset_group`, `sort` |
| `workout_schedule` | when a program runs | `program_id`, `mode` weekdays/rotate, `mapping_json`, `start_date`, `end_date` (D26) |
| `scheduled_sessions` | overrides only | `schedule_id` (NULL = one-off), `original_date`, `program_day_id`, `local_date`, `status` scheduled/in_progress/done/skipped, `workout_id`; unique (schedule_id, original_date) among live rows |
| `workouts` | logged + imported | `local_date`, `started_at`, `ended_at`, `program_day_id`, `source` manual/gadgetbridge, `activity_type`, `duration_s`, `avg_hr`, `max_hr`, `steps`, `kcal`, `external_key` (unique among live rows), `merged_into`, `import_batch_id`, `note` |
| `workout_sets` | logged sets | `workout_id`, `exercise_id`, `exercise_order`, `set_index`, `target_text`, `weight_kg ≥ 0`, `reps`, `duration_s`, `rpe` 1–10, `is_warmup`, `done_at` |
| `workout_feel` | "How did it feel?" | `workout_id` (PK), `score` CHECK 1–10, `note` |
| `daily_activity` | steps per day | `local_date`, `steps ≥ 0`, `source`, `import_batch_id`; unique (local_date, source) among live rows |

`import_batches.kind` is now `csv` or `gadgetbridge`; undo also soft-deletes the batch's workouts and daily_activity rows. Settings rows used in M4: `exercises.seed_version`. Downloaded media lives in app data `exercise-media/`, outside SQLite.

## Tables added in schema v5 (M5)

| Table | Purpose | Notes |
|---|---|---|
| `calendars` | CalDAV calendars (VEVENT only) | `href` (unique among live rows), `name`, `color`, `enabled`, `is_default`, `ctag`, `sync_token` |
| `events` | cached + queued events | `calendar_id`, `uid`, `href` (unique among live rows), `etag`, `ical_raw` (source of truth), cache columns `summary`, `location`, `all_day`, `recurring`, `first_day`/`last_day` (UTC dates; recurring = 9999-12-31), `last_modified`, `sync_state` synced/pending_create/pending_update/pending_delete/conflict (D29) |
| `sync_runs` | Sync log | `started_at`, `finished_at`, `status` running/ok/offline/error/partial, `error`, `pushed`, `pulled`, `removed`, `conflicts_json`; last 200 kept |

`program_days.kind` is new: `strength` (default) or `cardio` (D31). Settings rows used in M5: `caldav.url`, `caldav.username`, `caldav.ca_pem`. The app password lives only in the secrets plugin.

## Rules (engine.rs, all pure functions of `today`)
- **Due:** daily, always. Weekdays: listed days. Every N days: every N days from the date that schedule took effect. Per week (Mon–Sun) / per month: due on each day until the period target is met.
- **Units** (what a streak counts): a scheduled day, or one period for per-week/per-month. Today, or the current unmet period, is *in progress*. It never breaks a streak.
- **Streak:** consecutive met units, skipping in-progress ones. Each unit is judged by the schedule in force on its date. Best = the longest run ever. Everything is recomputed from the logs on each read, so a backfill or delete is reflected at once.
- **Avoid streak:** whole days since the last slip (or since the start date). Best = the longest clean gap.
- **Heatmap cell (per habit):** `None` before the habit existed and on unscheduled days with no log (drawn as "nothing due"). Otherwise level 0–4 = `ceil(4 · value / target)`, where only a full day reaches 4. Avoid: 4 = clean, 0 = slip.
- **Heatmap cell (overall):** done/due across non-archived habits that day. `None` if nothing was due.
- **Completion rate (7/30/365):** met units ÷ finished units whose date falls in the window. Today counts only once done. Avoid: clean days ÷ days.

### Habit strength (0–100)
An exponential moving average over finished units, oldest first:

```
alpha = 1 − 0.5^(1/14)          # a unit's weight halves after 14 units
s ← s·(1 − alpha) + alpha·met   # met ∈ {0, 1}; starts at 0
strength = round(100·s)
```

Recent consistency counts most. One missed day costs a few points, not the whole score. Avoid habits use every finished day.

## Read API (for the UI now, and a future local assistant / Wren)
All reads go through `pulse_core::Db`. These are plain Rust methods returning `pulse-types` DTOs (serde, so they serialise to JSON as they are). The UI reaches them through Tauri commands in `src-tauri/src/habits_cmd.rs`:
- `overview(today, days) → Overview`: habits with today's state and streak, to-dos for today, overall heatmap, rates.
- `habit_detail(id, today) → HabitDetail`: one habit, its stats and its 365-day heatmap.
- `list_habits(include_archived) → Vec<Habit>`, `habit(id)`, `todos_for(today)`.

Notes:
- `list_notes(filter) → Vec<NoteSummary>` (folder/tag filter; sort by updated, created or title; pinned first).
- `search_notes(q, limit) → Vec<SearchHit>`: ranked (title weighted ×10), with match markers.
- `note_detail(id) → NoteDetail`: note, sanitised HTML, links in both directions.
- `note_facets()`, `notes_linked_to(kind, id)`, `export_notes_zip(ids)`.

Calendar and Today (M5, `calendar_cmd.rs`):
- `events_in_range(from, to, tz) → Vec<EventItem>`: occurrences on local dates, recurring ones expanded; `event_detail(id, tz)`.
- `sync_status(configured)`, `sync_runs(limit)`, `calendars()`.
- `insights(today) → Vec<Insight>` (D30).
- `link_candidates(kind, query) → Vec<LinkedEntity>`: notes can link to habits, notes, workouts, events, transactions and meals.

Writes (`create_habit`, `set_log`, `add_todo`, `create_note`, `link_note`, …) all take a `Source` and validate at this boundary (`validate_habit`, title and date checks). So a future `source = wren` write gets exactly the validation and `change_log` entry a UI write gets. The sync/agent design is in `docs/AGENT_INTEGRATION.md` (M5).

## Tables added in schema v7 (Part A)

- `agent_actions`: every Wren write. Holds the tool, its args, a one-line summary and the rows it touched (`before`/`after` JSON), plus status (`applied`, `undone`, `pending`, `declined`, `failed`) and `undo_until` (24 h). Synced to the phone. Undo works only on the database where the action was written.

## Tables added in schema v10

[Multi-week programmes](PROGRAMMES.md) use the existing program, day, item, schedule, override and workout tables. A file ID and local start date identify one instance. A session ID within that instance identifies a template day. The SQL schedule mode stays `rotate` and the tagged mapping uses `sequence` for ordered weeks with an optional repeating tail. Original weekdays and Rotate mappings keep their previous meaning.

- `programme_items` extends each imported `program_items` row with its stable item key, comparison group, target and structured prescription.
- `programme_actuals` freezes those details at Start. The live key is `(instance_id, occurrence, item_id)`. The occurrence is the original local date, including for a moved session. Actual set values join by `(workout_id, exercise_order)`. Optional item results capture checks and other non-set outcomes.
- The two new tables sync with tombstones and Wren change tracking. Upgrade both peers together. Older schemas cannot interpret the additional rows or the sequence mapping.

## Wren's read access (Part A)

Wren can read every table on the hub through a `wren_<table>` view. The hub generates the views from the live schema, so a new table or column shows up automatically. Wren reads them with `pulse.query` (SELECT only, read-only connection, time limit and row cap), and `pulse.schema` returns this list.

Never readable:
- `devices.token_hash` and `pair_codes.code_hash`: credentials.
- Passwords, app passwords and tokens: they are never stored in SQLite at all.

`tests/wren.rs` in pulse-hub keeps the table below in step with the schema. To update it after a schema change, run `PULSE_BLESS=1 cargo test -p pulse-hub --test wren`.

<!-- wren-views:start -->
| View | What it holds | Columns |
|---|---|---|
| `wren_agent_actions` | Wren's own writes: tool, args, rows touched (before/after), status, undo window. | id, tool, args_json, summary, touched_json, status, error, undo_until, undone_at, created_at, updated_at, deleted_at |
| `wren_calendars` | Nextcloud calendars the hub syncs. | id, href, name, color, enabled, is_default, ctag, sync_token, created_at, updated_at, deleted_at |
| `wren_categories` | Finance categories with monthly budgets. | id, name, kind, colour, icon, monthly_budget_minor, sort, created_at, updated_at, deleted_at |
| `wren_category_rules` | Payee rules that auto-categorise transactions. | id, pattern, category_id, sort, created_at, updated_at, deleted_at |
| `wren_change_log` | Every change ever made: entity, id, op, source (ui/import/caldav/wren), time. | seq, entity, entity_id, op, source, at, origin |
| `wren_daily_activity` | Daily step counts from Gadgetbridge imports. Heart rate and kcal per activity are in wren_workouts. | id, local_date, steps, source, import_batch_id, created_at, updated_at, deleted_at |
| `wren_events` | Calendar events with raw iCalendar, summary, location, days, recurring flag, sync state. | id, calendar_id, uid, href, etag, ical_raw, summary, location, all_day, recurring, first_day, last_day, last_modified, sync_state, created_at, updated_at, deleted_at |
| `wren_exercises` | Exercise library: built-in and custom, muscles, equipment. | id, seed_key, name, aliases_json, primary_muscles, secondary_muscles, equipment, category, instructions, media_json, source, license, attribution, created_at, updated_at, deleted_at |
| `wren_finance_snapshots` | Latest copy of each Ada Finance view (net worth, accounts, investments, allocation, ISA allowance, fees, budgets...): kind + data_json (amounts in pence) + source_at. | id, kind, data_json, source_at, created_at, updated_at, deleted_at |
| `wren_foods` | Foods: Open Food Facts cache, custom foods and barcodes, per-100 g nutrients. | id, barcode, name, brand, kcal_100g, protein_100g, fat_100g, carbs_100g, sugar_100g, salt_100g, serving_g, source, fetched_at, raw_json, created_at, updated_at, deleted_at |
| `wren_habit_logs` | Every check-in, amount and backfill per habit and local date, with checklist steps and a note. | id, habit_id, local_date, value, steps_json, note, created_at, updated_at, deleted_at |
| `wren_habit_schedule_history` | Past schedules of each habit, so old days are judged by the schedule they had. | id, habit_id, effective_from, schedule_json, created_at, updated_at, deleted_at |
| `wren_habits` | Habit definitions: kind (check/amount/avoid), schedule JSON, target, unit, icon, archived, order. | id, name, kind, schedule_json, target, unit, colour, icon, steps_json, start_date, archived_at, sort, created_at, updated_at, deleted_at |
| `wren_health_metrics` | Daily watch figures from Gadgetbridge (e.g. Garmin), one per day and metric: resting_hr, stress_avg, body_battery_high/low, spo2_avg, respiratory_rate, hrv_last_night, sleep_score, intensity_moderate_min/vigorous_min, resting_kcal, sleep_stage_<code>_min (raw Garmin stage codes, meaning not yet confirmed). Sleep counts on the wake-up date. | id, local_date, metric, value, source, import_batch_id, created_at, updated_at, deleted_at |
| `wren_import_batches` | Every import (CSV, Gadgetbridge): when, what, how many rows, undone or not. | id, kind, source_filename, profile, stats_json, created_at, updated_at, deleted_at |
| `wren_import_profiles` | Saved CSV column mappings for bank imports. | id, name, mapping_json, created_at, updated_at, deleted_at |
| `wren_links` | Cross-links between notes and other items (habits, workouts, events, transactions). | id, from_type, from_id, to_type, to_id, created_at, updated_at, deleted_at |
| `wren_meals` | Every logged food with grams/servings, meal slot and local date. | id, local_date, slot, food_id, grams, created_at, updated_at, deleted_at |
| `wren_note_tags` | Which tags each note has. | id, note_id, tag_id, created_at, updated_at, deleted_at |
| `wren_notes` | Notes: title, full Markdown body, folder, pinned. | id, title, body_md, folder, pinned, created_at, updated_at, deleted_at |
| `wren_nutrition_targets` | Daily kcal and macro targets, with the date each took effect. | id, effective_from, kcal, protein_g, fat_g, carbs_g, created_at, updated_at, deleted_at |
| `wren_program_days` | Days of each program (strength or cardio). | id, program_id, name, sort, created_at, updated_at, deleted_at, kind |
| `wren_program_items` | Exercises, sets, reps and targets per program day. | id, day_id, exercise_id, exercise_name, sets, reps_min, reps_max, duration_s, amrap, to_failure, load_text, load_kg, load_pct, rpe, rest_s, notes, sort, superset_group, created_at, updated_at, deleted_at |
| `wren_programme_actuals` | Snapshots of targets and results by programme instance, occurrence and item. Join sets by workout_id and exercise_order. | id, instance_id, occurrence, item_id, workout_id, exercise_order, comparison, target, detail_json, result, created_at, updated_at, deleted_at |
| `wren_programme_items` | Imported programme items with stable keys, full prescriptions and comparison groups. | id, stable_id, comparison, target, detail_json, created_at, updated_at, deleted_at |
| `wren_programs` | Training programs, including the raw pasted text. | id, name, raw_text, parsed_json, created_at, updated_at, deleted_at |
| `wren_scheduled_sessions` | Planned sessions per date: scheduled, moved, skipped, done. | id, schedule_id, original_date, program_day_id, local_date, status, workout_id, created_at, updated_at, deleted_at |
| `wren_settings` | Hub-local key/value state (sync cursors). Phone settings are in wren_device_settings. | key, value |
| `wren_sync_aliases` | Ids merged by sync (old id -> kept id). | loser, winner, entity, created_at, updated_at, deleted_at |
| `wren_sync_conflicts` | Phone/hub sync conflicts with both versions. | id, entity, entity_id, reason, kept_json, lost_json, created_at, updated_at, deleted_at |
| `wren_sync_runs` | Hub CalDAV sync runs: status, counts, errors. | id, started_at, finished_at, status, error, pushed, pulled, removed, conflicts_json, created_at, updated_at, deleted_at |
| `wren_tags` | Note tags. | id, name, created_at, updated_at, deleted_at |
| `wren_todos` | To-dos, including done and deleted (deleted_at) ones, optionally tied to a habit. | id, title, due_local_date, done_at, done_local_date, habit_id, sort, created_at, updated_at, deleted_at |
| `wren_transactions` | Every money transaction in integer minor units plus currency; direction, category, payee, note, source. | id, local_date, amount_minor, currency, direction, category_id, payee, note, source, import_batch_id, dedupe_hash, created_at, updated_at, deleted_at |
| `wren_workout_feel` | The 1-10 feel score and note per workout. | workout_id, score, note, created_at, updated_at, deleted_at |
| `wren_workout_schedule` | Which program day falls on which weekday, including ordered multi-week programmes with optional repeat tails. | id, program_id, mode, mapping_json, start_date, end_date, created_at, updated_at, deleted_at |
| `wren_workout_sets` | Every set: weight, reps, RPE, warm-up flag, order. | id, workout_id, exercise_id, exercise_order, set_index, target_text, weight_kg, reps, duration_s, rpe, is_warmup, done_at, created_at, updated_at, deleted_at |
| `wren_workouts` | Workouts: started, finished, duration, program day, notes. | id, local_date, started_at, ended_at, program_day_id, source, activity_type, duration_s, avg_hr, max_hr, steps, kcal, external_key, merged_into, import_batch_id, note, created_at, updated_at, deleted_at |
| `wren_approvals` | Fix plans Wren proposed and questions Hermes asked: plan or prompt, state (pending/approved/denied/detail/expired/running/done/failed), who answered, result. | id, kind, plan_json, digest, prompt, run_id, request_id, state, answer_text, answered_by, result_json, created_at, updated_at, answered_at, generation, deleted_at, conversation_id, delivered_at |
| `wren_chat_files` | Files in the chat: name, type, size, direction (in = from the owner, out = from Wren), the entry they belong to. The bytes are on the hub's disk. | id, conversation_id, entry_id, direction, name, mime, bytes, created_at, updated_at, deleted_at |
| `wren_chat_log` | The Wren chat in Pulse and Vela: owner and Wren messages, errors and approval cards, per conversation (conversation_id, see wren_conversations). | id, role, text, approval_id, run_id, done, created_at, updated_at, deleted_at, conversation_id, model |
| `wren_chat_tools` | Tool calls Wren made while writing a chat entry (entry_id): name, short input and result, state, times. | id, entry_id, call_id, name, preview, state, result, started_at, ended_at, created_at, updated_at, deleted_at |
| `wren_chat_turns` | Every message queued for Wren and how it ended (done/failed/stopped/interrupted), with its run, model and tool hints. | id, conversation_id, entry_id, state, run_id, model, provider, effort, tool_hints_json, created_at, updated_at, deleted_at |
| `wren_confirmations` | Bulk deletes waiting for or answered by the user's yes on the phone. | message_id, action_id, tool, args_json, answer, created_at, updated_at, deleted_at |
| `wren_conversations` | Threads with Wren: title, kind (chat/cron/background), Hermes session, chosen model, pinned. 'main' is the original shared one. | id, title, kind, session_id, model, provider, effort, pinned_at, created_at, updated_at, deleted_at |
| `wren_device_settings` | Non-secret settings each paired phone reported (currency, units, targets, Wren preferences). | device_id, key, value, updated_at |
| `wren_device_sync` | When each phone last synced (pushed its changes); the source of as_of. | device_id, last_push_at |
| `wren_devices` | Paired phones: name, paired, last seen (= last sync), revoked. | id, name, last_seen_at, revoked_at, created_at, updated_at, deleted_at |
| `wren_hub_kv` | Small hub state such as the Wren session id. | key, value, updated_at |
| `wren_messages` | Every proactive message sent to the phone and the user's answer (done/not_yet/snooze/reply text), or none if ignored. | id, kind, title, body, answer, answer_text, answered_by, answered_at, created_at, updated_at, deleted_at, approval_id |
| `wren_pair_codes` | Pairing code history (the code itself is never shown). | expires_at, used_at, created_at, updated_at, deleted_at |
<!-- wren-views:end -->
