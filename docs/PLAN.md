# Pulse — Plan (end of M0)

Status: **M6 done except where `FINAL_REPORT.md` says otherwise (notably: camera barcode scan not built, D5; real Nextcloud and real Gadgetbridge export not verified). Moving the repo to `home-server` waits for the user.**
- M0: themed 5-tab shell, the UI→Rust→SQLite round-trip, spikes a–e (DECISIONS D4–D8).
- M1: design tokens + style guide (D14), migrations (D15), habit engine + rules (D16, `docs/DATA_MODEL.md`), back gesture (D17).
- M2: notes + FTS5 search (D18), markdown/wiki links/link storage (D19), zip export (D20).
- `docs/AGENT_INTEGRATION.md` written in M5 (design only).

## 1. Architecture

```
┌──────────── Android app (Tauri 2 shell, WebView) ─────────────┐
│ pulse-ui (Leptos CSR → WASM)                                  │
│   screens · components · design tokens (CSS vars) · SVG charts│
│   typed invoke wrapper ──► window.__TAURI__.core.invoke       │
├──────────────────────── IPC (JSON, serde DTOs from pulse-types)
│ src-tauri (thin): #[tauri::command] wrappers, plugin wiring,  │
│   app-data paths, capability = core:default + dialog:open     │
├───────────────────────────────────────────────────────────────┤
│ pulse-core (no Tauri): domain services + repositories         │
│   rusqlite (bundled, FTS5) · migrations · streaks · heatmap   │
│   parsers (program, CSV, Gadgetbridge) · insights · OFF client│
│   CalDAV sync (libdav + hyper-rustls) · change_log            │
├───────────────────────────────────────────────────────────────┤
│ Kotlin glue (allowed): tauri-plugin-secrets (Keystore)        │
│                        [proposed] CameraX + ZXing scanner     │
└───────────────────────────────────────────────────────────────┘
 Network (Rust only, allowlist): Nextcloud host · world.openfoodfacts.org
                                 · exercise-media hosts (explicit download only)
```

Rules:
- The UI never touches SQLite, the filesystem or the network. Everything goes through commands.
- Commands are thin: parse the DTO, call `pulse-core`, map the error to a user-facing message. There is no domain logic in `src-tauri`.
- The `pulse-core` service API (e.g. `habits::today()`, `finance::month_summary(ym)`) is also the future read API for Wren (see §7).

## 2. Crate layout (current + planned)

| Path | Role | State |
|---|---|---|
| `crates/pulse-types` | serde DTOs and enums shared by UI and backend | M0 stub |
| `crates/pulse-core` | all logic. Modules: `db` (migrations), `habits`, `todos`, `notes`, `links`, `finance`, `importers` (trait + csv, gadgetbridge), `workouts` (exercises, program parser, sessions), `nutrition` (foods, meals, off), `calendar` (ical, sync), `insights`, `change_log` | M0 stub |
| `crates/pulse-ui` | Leptos app: `tokens.css`, `components/`, `screens/`, `ipc.rs` | M0 stub |
| `src-tauri` | commands and plugin setup | M0 |
| `plugins/tauri-plugin-secrets` | Keystore secrets (Rust-only API) | M0 done |
| `tools/` | `seed-demo`, exercise DB snapshot builder | M4/M6 |
| `fixtures/` / `private-fixtures/` | synthetic, committed / real data, gitignored | M1+ |
| `scripts/check.sh` | fmt + clippy `-D warnings` + tests | M0 done |

## 3. Data model (summary; full version in `docs/DATA_MODEL.md`)

The tables are the brief's §7 list. Conventions that apply to every table:
- `id TEXT PRIMARY KEY`: UUIDv7. `created_at` and `updated_at` are UTC ISO-8601. `deleted_at` is a soft-delete tombstone.
- Every write also appends `change_log(seq, entity, entity_id, op[insert|update|delete], source[ui|import|caldav|wren], at)` in the same transaction. This makes changes replayable for the future phone-to-server sync, and it powers "undo import batch".
- Money is `amount_minor INTEGER` plus `currency TEXT`. Day-bucketed rows use `local_date TEXT (YYYY-MM-DD)` taken at entry time.
- `habits.schedule_json` is versioned. Schedule changes go into `habit_schedule_history(habit_id, effective_from, schedule_json)`, so streaks apply the schedule that was in force on each day. That avoids the simplification the brief allows.
- Migrations: hand-rolled on `user_version` (D15). Tests run every migration from empty and from each earlier version.

## 4. Screen map

- **Today** (header: Settings ⚙, Calendar 📅): events · habits due · to-dos · last workout · spend vs budget · macros · insights
- **Habits**: list (reorder, check-off, long-press to backfill) → detail (12-month heatmap, streaks, stats, linked notes) → edit. To-dos sub-section.
- **Health**
  - Workouts: history · programs (paste → preview → save) · session logger · exercise library · Gadgetbridge import
  - Nutrition: day log (slots, rings) · scan/manual barcode → product → add · foods (cached/custom) · targets
- **Finance**: month summary (donut, ranked list, daily bars) · transactions · add (keypad first) · CSV import (map → preview → commit) · rules · import batches (undo)
- **Notes**: list (folders, tags, pinned) · search (FTS5 snippets) · editor (toolbar, preview) · links panel
- **Calendar** (from Today): agenda · month · event edit · sync log
- **Settings**: units/currency/week start/theme · Nextcloud account · data import/export/backup/restore · media pack · licences · Developer → Style guide
- **Global quick-add (FAB)**: habit check-in · transaction · meal/scan · workout · note · event

## 5. Milestones (risk-first, as in the brief)

| M | Scope | Exit check |
|---|---|---|
| M1 | Tokens, base components, **style-guide screen (show user first)**, migrations framework, habits + streak engine + heatmap + stats, to-dos | Streak and heatmap unit tests; heatmap screenshot looks like GitHub's |
| M2 | Notes, FTS5 search, tags/folders, `links` + UI (habit↔note), sanitised markdown (ammonia), zip export | Search speed, sanitiser tests |
| M3 | Finance (manual, CSV importer with mapping profiles, rules, summary charts), Nutrition (OFF client + wiremock tests, manual barcode, meal log, targets, cache) | CSV re-import adds 0 rows; live OFF opt-in test |
| M4 | Exercise library (free-exercise-db + wger, licences), media decision, program parser (fixture corpus + **user's real program**), session logger, Gadgetbridge importer; **Health day view, workout scheduling, 1–10 feel, merge offer** (`docs/ADDON_HEALTH_TODAY.md`, overrides the brief) | Paste → session → history; fixture re-import adds 0 rows; add-on acceptance 1–5 |
| M5 | CalDAV sync engine (mock server suite), calendar UI, offline queue, sync log, Today dashboard (incl. Health day summary from the add-on), insights, links on all entity types; **schedulable cardio sessions** (user, 2026-12-14: parsed from a program's CARDIO section, e.g. zone 2 / intervals on set weekdays, logged by duration and feel 1–10) | Mock suite incl. a 412 conflict; offline banner |
| M6 | State/accessibility/performance audit, demo seed, docs, FINAL_REPORT, move repo to `home-server` | Definition of done §13 |

## 6. Risks

| Risk | Mitigation |
|---|---|
| Barcode scanning needs GMS (confirmed) | Proposed ZXing plugin (D5). Manual entry ships regardless. |
| Private-CA Nextcloud over VPN from the emulator | Import a CA in Settings. Live sync goes on the manual-check list. |
| Gadgetbridge schema varies by device | Introspect `sqlite_master`, map known tables, report unknown ones (spike e proven). Waiting on the watch model. |
| Heatmap performance (365 cells × N habits) | One SVG per heatmap, levels precomputed in core. **Measured M1** (emulator, release WASM): 365 cells mount in 15–39 ms, 91 cells in 8–35 ms; the first render after launch is the slowest. Acceptable for a screen open; revisit if a screen shows many heatmaps at once. |
| Leptos CSR bundle size / startup | `wasm-opt -z` (set). Measure the cold-start time in M1. |
| Debug APK 142 MB | Release builds strip symbols. Check in M6. |
| Gadgetbridge DB size | The M0 probe buffers up to 256 MiB in memory before copying (`shortcut:` comment). M4 streams the copy to the cache dir. |
| Android back gesture | Done in M1 (D17). |
| Desktop → server move | Toolchain already on the server. `check.sh` is portable. Clippy target note in D10. |

## 7. Wren (agent) readiness: design only in v1

- Schema conventions in §3 (UUIDv7, `updated_at`, soft delete, `change_log` with `source`).
- The `pulse-core` service API stays the single entry point for reads and future writes. Writes from Wren will go through the same validation and be tagged `source="wren"`.
- `docs/AGENT_INTEGRATION.md` (written in M5, once the sync and API surface exist): sync options over the private VPN (opt-in, read-only first), API surface, auth (local scoped token, no cloud), safety rules (logged, reversible, confirmation for destructive actions), open questions.

## 8. Needs the user

1. Fill-ins: watch model, bank(s), currency (and confirm kg / Monday), existing finance tool, how the phone reaches Nextcloud, public vs private CA, Forgejo URL.
2. **Approve the CameraX + ZXing barcode plugin** (D5), or accept manual-entry-only scanning.
3. Is your Nextcloud certificate from a public CA (e.g. Let's Encrypt) or your own CA? Pulse supports both (D28); a private CA needs its PEM pasted in Settings.
4. Go-ahead for M6.

## 9. Manual checks for the user (not done until you confirm)

- [ ] Real Nextcloud over the VPN: Settings → Nextcloud calendar, save + test, sync, create/edit/delete an event, check it in Nextcloud's web calendar.
- [ ] Edit the same event in Nextcloud and in Pulse while offline, sync, and check the Sync log shows the conflict and the kept version.
- [ ] Live CalDAV test from a shell (credentials only in the environment, never on disk): `PULSE_CALDAV_URL=… PULSE_CALDAV_USER=… PULSE_CALDAV_PASS=… cargo test -p pulse-core --test caldav_sync -- --ignored`.
- [ ] Physical phone: install only when you say so.
