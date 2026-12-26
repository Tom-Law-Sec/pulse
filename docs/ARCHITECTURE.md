# Pulse — Architecture

```
┌──────────── Android app (Tauri 2 shell, system WebView) ──────┐
│ pulse-ui (Leptos 0.8 CSR → WASM, built by Trunk)              │
│   screens · components · tokens.css · SVG charts/heatmaps     │
│   ipc.rs: typed invoke wrapper (the only way out of the UI)   │
├──────────── IPC: JSON, DTOs from pulse-types ─────────────────┤
│ src-tauri (thin): #[tauri::command] wrappers, plugin wiring,  │
│   app paths, Mutex<Db>, one-sync-at-a-time flag               │
├───────────────────────────────────────────────────────────────┤
│ pulse-core (no Tauri): domain services on one rusqlite conn   │
│   migrations · change_log · habits/streaks/heatmap · notes    │
│   (FTS5, markdown + ammonia) · finance + CSV import · foods + │
│   OFF client · exercises + program parser + workouts ·        │
│   Gadgetbridge import · CalDAV client + sync (reqwest/rustls, │
│   quick-xml, rrule) · insights · demo data · backup/restore   │
├───────────────────────────────────────────────────────────────┤
│ Kotlin glue: tauri-plugin-secrets (Android Keystore)          │
└───────────────────────────────────────────────────────────────┘
 Outbound HTTP (Rust only, allowlisted): the user's Nextcloud host ·
 world.openfoodfacts.org + search.openfoodfacts.org · free-exercise-db media (explicit download) ·
 news feeds in news.rs (only once topics are picked)
```

## Rules

- The UI never touches SQLite, the filesystem or the network. Everything goes through commands.
- Commands are thin: parse the DTO, call `pulse-core`, map the typed error to a user-facing message. No domain logic in `src-tauri`.
- The database mutex is never held across an `await`. Network work (CalDAV, Open Food Facts, media) runs between short locked sections.
- Every write appends to `change_log` (entity, id, op, `source` ∈ ui | import | caldav | wren) in the same transaction.
- The WebView may only show the app itself (`nav-guard` plugin plus a strict CSP). Markdown and imported text are sanitised with ammonia.
- Secrets live only in `tauri-plugin-secrets`. Its API is Rust-only and the UI never receives a secret back.

## Crates and tools

| Path | Role |
|---|---|
| `crates/pulse-types` | serde DTOs and enums shared by UI and backend. No I/O. |
| `crates/pulse-core` | All domain logic and SQLite. Tested with `cargo test` on the host. |
| `crates/pulse-ui` | Leptos screens and components; `licences.json` is generated. |
| `src-tauri` | Commands and plugin setup; generated Android project in `gen/android`. |
| `plugins/tauri-plugin-secrets` | Keystore-backed secrets (Kotlin + Rust). |
| `tools/caldav-mock` | In-memory CalDAV server for tests and the emulator. |
| `tools/exercise-seed` | Builds the bundled exercise library snapshot (D24). |
| `tools/seed-demo` | Writes a demo database with the app's demo generator. |
| `tools/licences` | Writes the in-app licence list from `cargo metadata`; `--check` runs in `scripts/check.sh`. |

## Data

`docs/DATA_MODEL.md` has every table. Conventions: UUIDv7 text ids, UTC ISO-8601 timestamps, `created_at`/`updated_at`/`deleted_at` on every table, money as integer minor units plus a currency code, day-bucketed rows keyed by the local date at entry time. Migrations are forward-only on `PRAGMA user_version` (D15) and are tested from empty and from every earlier version.

## Flows worth knowing

- **Calendar sync** (D28–D29): `ical_raw` is the source of truth with cached columns for queries. Local changes queue in `events.sync_state`. A 412 is resolved by last-write-wins on LAST-MODIFIED/DTSTAMP and recorded in `sync_runs`.
- **Imports** (CSV, Gadgetbridge): preview first, then commit in one transaction as an `import_batches` row. A dedupe key makes re-imports idempotent, and a batch can be undone.
- **Backup/restore** (D34): `VACUUM INTO` snapshot. Restore checks the file, keeps a pre-restore copy, swaps the file under the mutex with sync paused, and drops stale queued calendar deletes.
- **Demo data** (D33): loads only into an empty database and blocks CalDAV while active. Removing it is the full wipe.

## Future: Wren

The `pulse-core` service API is the single entry point for reads and later writes. `docs/AGENT_INTEGRATION.md` has the design (opt-in, VPN-only, read-only first, `source="wren"`).
