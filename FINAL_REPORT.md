# Pulse: final report (M0–M6)

Date 2026-12-14. Test build, not a production release. Built and checked on the Windows desktop with the `Pulse_S23` emulator (android-36, x86_64). Nothing has been run on a physical phone.

Status words used below:
- **Works**: checked, and the line says how.
- **Stubbed**: visible but fixed or not built yet, on purpose.
- **Broken**: known not to work.
- **Not verified**: needs a manual check by you (see README → Manual test checklist).

## Per module

| Module | Works (verified how) | Stubbed | Broken | Not verified – needs manual check |
|---|---|---|---|---|
| Habits | Check, count and amount habits, streaks, backfill, to-dos. Streak and heatmap unit tests pass. Heatmap and detail on the emulator (`m1-habit-detail.png`, `m1-habits-list.png`). TalkBack names checked with `uiautomator` (M6 audit). | Week always starts Monday (D35). | None known. | TalkBack walkthrough by ear. |
| Notes | Markdown with ammonia sanitising (tests), FTS5 search with snippets (`m2-search.png`), tags and folders, zip export. Habit link shown on the emulator (`m2-habit-notes.png`). 2000+ notes: search 2.3 ms, list 2.6 ms on the host. | None. | None known. | Workout and event links are covered by unit tests only; not re-checked on the device. |
| Finance | Manual entry with keypad, month summary (`m3-finance-summary.png`), CSV import with mapping profiles. Re-import showed "0 new · 6 already imported" on the emulator, plus undo (D22). Money is integer minor units. | None. | None known. | Your real bank CSV. |
| Nutrition | Live Open Food Facts lookup by typed barcode on the emulator returned real data (`m3-off-product.png`). Custom foods, meal log, targets, cache-first (D23). | Meal-notes screen. | **Camera barcode scan not built** (D5, waiting for your OK). | Camera scan on the phone, once built. |
| Workouts | Program parser on the fixture corpus and on your real program (M4, D25; the program stays in `private-fixtures/`). Scheduling, session logger, 1–10 feel, cardio days (`m4-*`, `m5-5-cardio.png`). Gadgetbridge fixture import twice adds 0 rows (tests, D27). | Weight in kg only, no lb (D35). | None known. | Your real Gadgetbridge export (watch model still unknown). Media pack download on a phone network. |
| Calendar | CalDAV sync against the Rust mock: full mock suite incl. a 412 conflict passes. Offline queue, banner and Sync log on the emulator (`m5-3-synclog.png`, `m5-4-offline.png`). | Recurring events are read-only (brief non-goal). | None known. Gap: after a restore or wipe the app password is gone but URL and user stay. Calendar then shows "Connect your calendar" and **Sync now** does nothing visible (checked on the emulator). Enter the password in Settings → Nextcloud calendar to resume. | **A real Nextcloud over the VPN**, incl. a private CA. |
| Today | Insights, calendar, habits, Health summary (`m5-1-today.png`). Welcome card when empty (`m6-5-welcome-after-wipe.png`). | None. | None known. | None. |
| Settings and data (M6) | All checked on the emulator on 2026-12-14 (details below). Theme System/Dark/Light, Dark survives a restart. Currency row. Backup, restore, delete all, demo load and remove. Licences (386 crates + data sources). | Weight unit and week start are read-only. | None known. | None. |
| Wren (agent) | Design only (`docs/AGENT_INTEGRATION.md`). | Not built (after v1). | n/a | n/a |

### M6 device checks (emulator, debug build of `3145fea`)

You approved wiping and restoring the emulator's Pulse database for these.

1. Added a note "Restore-marker", then restored `pulse-backup-2026-12-14.db`. Toast: "Backup restored. Your previous data was saved first." The marker note is gone. Safety copy present: `./backups/pre-restore-20261214-150849.db`.
2. Delete all data: the button stays disabled until `DELETE` is typed. After it: "All data deleted.", the Welcome card shows, every list is empty, and `backups/` no longer exists.
3. Load demo data: every tab has content (`m6-6-demo-data.png`, currency GBP).
4. With demo data loaded, saving a calendar account is refused: "Remove the demo data first (Settings → Data), then connect your calendar." (`m6-7-demo-blocks-caldav.png`)
5. Remove demo data: back to the empty app.
6. Restored the backup again: 5 habits, 2005 notes, 7 transactions, 5 workouts and 5 events are back. The calendar password was deleted by step 2, so the calendar stays unsynced until it is entered again (see the Calendar row). The restore sheet says the password is needed only "if the backup uses another account". That is incomplete: it is also needed after a wipe or on a new phone.

Also checked: picking a non-Pulse file shows "That file isn't a Pulse backup." Font scale 1.3 wraps and does not clip (`m6-4-font130.png`). Cold start is 2055 ms (debug build). More in `docs/audits/m6-audit.md`.

## Definition of done (brief §13)

| # | Item | Result |
|---|---|---|
| 1 | All modules in one app on the emulator; data persists across restarts | **Verified.** All tabs used on the emulator. Data and settings survived app reinstalls (`install -r`) and restarts throughout M1–M6. For example, after today's reinstall the currency (USD) and the Dark theme were still set. |
| 2 | Heatmap like GitHub's (screenshot); streak tests pass | **Verified.** `m1-habit-detail.png`. Streak tests pass in `check.sh` (below). |
| 3 | Notes search works; a note links to a habit, a workout and an event | **Partly verified.** Search and the habit link were checked on the emulator. Workout and event links pass unit tests but were not checked on the device. |
| 4 | CSV imports through the mapping UI without duplicates on re-import | **Verified** on the emulator (M3: "0 new · 6 already imported") and in tests. |
| 5 | Real Open Food Facts data; camera scan path built and on the manual checklist | **Not met.** The live lookup works (`m3-off-product.png`). The camera scan path is **not built**: the official plugin needs Google Play Services and telemetry, and the GMS-free plugin in D5 needs your OK. It is on the manual checklist. |
| 6 | A pasted program parses into a loggable session, incl. your real program | **Verified** in M4 on your real program (D25) and the fixture corpus. |
| 7 | Gadgetbridge fixture imports idempotently; ready for your real export | **Fixture: verified** (second import adds 0). **Real export: not verified**: it needs your file and watch model. The importer reads the schema at run time and reports unknown tables. |
| 8 | Calendar sync passes the mocked suite; live connection on the manual checklist | **Mock suite: verified** (`caldav_sync` tests, incl. a 412 conflict). **Live Nextcloud: not verified**, on the manual checklist. |
| 9 | `cargo fmt --check`, `clippy -D warnings`, `cargo test --workspace` pass | **Verified**: output below. |
| 10 | No secrets, no telemetry dependencies, no hard GMS requirement, no calls outside the allowlist | **Verified, by static checks** (below). No network traffic capture was done. |

### Item 10 evidence

- Android runtime classpath (`./gradlew :app:dependencies --configuration universalReleaseRuntimeClasspath`, rc=0) saved to `docs/audits/m6-android-runtime-deps.txt`. Matches for `gms|firebase|play-services|datatransport|crashlytics|analytics`: **0**. Groups present: `androidx.*`, `com.google.android.material`, `com.google.guava`, `com.google.errorprone`, `com.fasterxml.jackson.*`, `org.jetbrains.*`, `org.jspecify`.
- URL literals in non-UI Rust sources: only `world.openfoodfacts.org` and `raw.githubusercontent.com` (media pack, on tap only). The Nextcloud host comes from Settings. Every other literal is a unit-test value (`cloud.example`, `evil.example`, `127.0.0.1`, …) or an XML namespace (`DAV:`, `apple.com`, `calendarserver.org`). The OFF and CalDAV clients refuse other hosts (tests in `off.rs`, `caldav.rs`).
- The webview cannot reach the network: the CSP in `src-tauri/tauri.conf.json` is `default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost; object-src 'none'; base-uri 'none'`. The UI crate does not use `fetch`, `XMLHttpRequest` or `WebSocket`, and enables no `Request`, `Response`, `WebSocket` or `EventSource` web-sys features. All HTTP is in Rust.
- Rust side: `Cargo.lock` has no `sentry`, `opentelemetry`, `posthog`, `segment`, `mixpanel` or crash-reporting crates.
- `git grep` for hard-coded keys and passwords: no matches. No `private-fixtures/`, `.env`, `.pem` or keystore files are tracked.
- The Nextcloud app password is stored only through `tauri-plugin-secrets` (Android Keystore). Delete-all and an account change after restore remove it (D34).

## Quality gates (`bash scripts/check.sh`)

Run on 2026-12-14 after the M6 device tests (rc=0). `cargo fmt --check` prints nothing on success; the first line is clippy (`-D warnings`, cached build), the second the test build. Shown: every `test result` line with at least one test, the ignored opt-in tests, and the licence check. Removed: per-test `ok` lines and empty test binaries. Totals: **165 passed, 0 failed, 6 ignored** (the ignored ones are opt-in live or helper tests, README → Tests).

```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.49s
    Finished `test` profile [unoptimized + debuginfo] target(s) in 1.28s
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 95 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.34s
test result: ok. 6 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 2.34s
test result: ok. 6 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 1.18s
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.46s
test result: ok. 5 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.25s
test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.46s
test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.00s
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s
test result: ok. 10 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 2.05s
test result: ok. 7 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 2.01s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test live_server_read_only ... ignored
test inspect_backup_file ... ignored
test timings_on_demo_data ... ignored
test write_fixture_file ... ignored
test live_open_food_facts ... ignored
test dump_corpus ... ignored
crates/pulse-ui/licences.json is up to date
rc=0
```

## Roadmap (not in v1)

- Camera barcode scanning (D5), once approved.
- Pounds and a Sunday week start, if you want them.
- Notifications and reminders, widgets, background sync (brief non-goals).
- Editing recurring calendar events.
- Wren read-only sync over the VPN (`docs/AGENT_INTEGRATION.md`).
- Paging the notes list if it reaches tens of thousands of notes.

## Open questions for you

1. May I move the repo to `home-server` (`~/projects/pulse`)?
2. D5: may I build the CameraX + ZXing scanner plugin (about 200 lines of Kotlin, no GMS)?
3. Does your Nextcloud use a public certificate or a private CA?
4. Which watch do you use with Gadgetbridge? A real export would let me check the importer.
5. Do you want pounds and a Sunday week start?
6. Open Food Facts asks apps for a contact in the User-Agent. Which contact should Pulse send, if any?
7. May I delete `pulse-note.zip` from the emulator's Downloads (left from the M2 export test; 289 bytes)?
