# Decisions

Format: decision · alternatives · rationale · date. Newest last.

## D1 · Build on the Windows desktop for now, move to the AI server later
- **Alternatives:** build on `home-server` (the add-on prompt's default); S23 over wireless ADB.
- **Rationale:** `home-server` has SVM disabled in BIOS ("SVM disabled (by BIOS) in MSR_VM_CR"), so there is no `/dev/kvm` and the emulator can't run there. The user chose to build and test on the desktop with an emulator and to move the repo to `~/projects/pulse` on the server once satisfied. The toolchain is already installed on the server (Rust 1.100.1, NDK 30, tauri-cli 2.13.1, trunk 0.22.2).
- **Date:** 2026-12-14

## D2 · Emulator `Pulse_S23`: android-36 `google_apis` x86_64, 4 KB pages
- **Alternatives:** `google_apis_ps16k` (16 KB pages); `default` AOSP image (no GMS).
- **Rationale:** the 16 KB-page image was still in first-boot package scanning after 5+ minutes. The standard image cold-boots in 101 s. Specs match the Galaxy S23 screen (1080×2340, 420 dpi), with 8 GB RAM and Android 16. The image has Google APIs, like the real phone. The app itself must not depend on them (see D5).
- **Date:** 2026-12-14

## D3 · Android cmdline-tools pinned to v19 (13114758)
- **Alternatives:** latest (17093898 / v23).
- **Rationale:** newer cmdline-tools replace `sdkmanager` with the "Android CLI", which says it collects Google usage data. v19 has the classic `sdkmanager`, which honours `~/.android/analytics.settings` (`hasOptedIn:false`). On the desktop, v19 sits in `Sdk\cmdline-tools\19.0` and Android Studio's `latest` is untouched.
- **Known side effect:** v19 `avdmanager` can't parse Studio's `devices.xml` and renames it to `.old`. It was restored. Create AVDs from Studio's Device Manager, or restore the file afterwards.
- **Date:** 2026-12-14

## D4 · Stack confirmed: Tauri 2 (2.13) + Leptos 0.8 CSR + Trunk + rusqlite 0.44 (bundled)
- **Alternatives:** Tauri 3 (alpha), Leptos 0.9 (RC), Dioxus.
- **Rationale:** spikes (a) and (e) pass on the emulator. Leptos calls Rust commands and plugin commands (`plugin:dialog|open`) through `window.__TAURI__.core.invoke`. Bundled SQLite has FTS5 (unit test). Only stable releases are used.
- **Date:** 2026-12-14

## D5 · Barcode scanning: reject `tauri-plugin-barcode-scanner`; own CameraX + ZXing plugin
- **Alternatives:** the official plugin (ML Kit); manual entry only.
- **Evidence:** `tauri-plugin-barcode-scanner` 2.5.3 `android/build.gradle.kts` declares `com.google.android.gms:play-services-mlkit-barcode-scanning:18.1.0`. Its POM pulls in:
  - `play-services-base` and `play-services-basement`, so it needs Google Play Services;
  - `com.google.android.datatransport:transport-backend-cct` (Clearcut telemetry backend), `transport-runtime`;
  - `firebase-components` and `firebase-encoders`.
- **Proposal:** a small in-tree Tauri plugin using CameraX (`androidx.camera`, Apache-2.0) and ZXing `core` (Apache-2.0). It works offline, needs no GMS and sends no telemetry.
  - Trade-offs: about 200 lines of Kotlin to maintain. ZXing decodes slower and less reliably than ML Kit on poor-quality or angled barcodes. Manual entry stays as the fallback.
- **Status:** approved by the user on 2026-12-14 and built in phase 2 W1 as `plugins/tauri-plugin-scanner`.
  - It reads EAN-13, EAN-8, UPC-A and UPC-E only, and tries each frame rotated too.
  - Like the secrets plugin, it has a Rust-only API; the app's own `barcode_scan` command calls it.
  - The camera permission is asked the first time Scan is tapped. If it's refused, typing the number still works.
- **Date:** 2026-12-14

## D6 · Secure storage: own minimal plugin `plugins/tauri-plugin-secrets`
- **Alternatives:**
  - `tauri-plugin-keystore` 2.1.0-alpha.2 (impierce): requires a BiometricPrompt on reads, so sync can't run on app open.
  - `tauri-plugin-secure-keystore` 0.0.3-beta.1: clean dependencies, but it's a beta from a single maintainer sitting on the credential path.
  - `tauri-plugin-keyring-store` 0.3.2: has no Android code.
- **Rationale:**
  - About 100 lines of Kotlin (allowed Android glue). An AES-256-GCM key is generated in and never leaves AndroidKeyStore. The ciphertext (IV ‖ data, AAD = key name) lives in app-private SharedPreferences.
  - The webview can't reach it: the plugin exposes no commands and no capability; there is only a Rust API (`app.secrets().get/set/delete`).
  - Error messages never include values.
  - Verified on the emulator: the set/get/delete round-trip passes and the prefs file is empty afterwards.
- **Follow-up (M5):** exclude `pulse_secrets` prefs from Android backup, since a restored ciphertext can't be decrypted without the Keystore key. Today that case surfaces as a clean read error.
- **Date:** 2026-12-14

## D7 · CalDAV/HTTP (M0 spike): libdav 0.12 over hyper-util + hyper-rustls (ring). **Superseded by D28** (M5: reqwest 0.12 + quick-xml)
- **Alternatives:** reqwest-only hand-rolled CalDAV; OpenSSL / native-tls.
- **Rationale:** spike (d) cross-compiles and links for `aarch64-linux-android` with NDK r30. `cargo tree` shows 0 openssl/native-tls crates.
  - libdav doesn't depend on a particular HTTP client (it uses a `tower-service`), so Pulse supplies the hyper client and controls TLS.
  - libdav always pulls `domain` (DNS) even though Pulse never uses SRV discovery. That's acceptable: the code is compiled in but never called.
- **Open:** private CA. If the user's Nextcloud uses a private CA, prefer "import CA certificate in Settings" (pure Rust, added to a rustls `RootCertStore`) over `rustls-platform-verifier`. On Android the verifier needs JNI initialisation and extra Kotlin/AAR glue. To be decided once the user answers.
- **Date:** 2026-12-14

## D8 · Strict CSP; webview gets only `core:default` + `dialog:allow-open`
- **Rationale:** CSP is `default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost; object-src 'none'; base-uri 'none'`.
  - `connect-src 'self'` is needed because Trunk's loader fetches the `.wasm` file.
  - All CSS is in files, never inline.
  - The fs plugin is used only from Rust; no fs permission is granted to the webview.
- **Date:** 2026-12-14

## D9 · App identifier `dev.pulse.tracker` (debug builds: `dev.pulse.tracker.debug`)
- **Rationale:** a neutral reverse-DNS name that doesn't imply a domain the user owns. It can be changed before the first real install on the phone. Changing it after that means a new app and losing data, so it must be decided before M6.
- **Date:** 2026-12-14

## D10 · Quality gates in `scripts/check.sh` (bash, runs on the Windows desktop and on the Debian server)
- **Alternatives:** `just` or `make` (neither installed on either host); `cargo xtask`.
- **Rationale:** no new tool needed. On a Linux host without webkit2gtk, clippy for `src-tauri` would need `--target aarch64-linux-android`. On home-server (no webkit2gtk), `check.sh` lints `pulse-app` for `x86_64-linux-android` with the NDK and runs every other crate on the host (W0).
- **Date:** 2026-12-14

## D11 · Sync-friendly schema from M1 (for Wren, see add-on)
- **Rationale:** every table gets `id TEXT` (UUIDv7), `created_at` and `updated_at` (UTC), and `deleted_at` (soft delete). A `change_log(seq INTEGER PRIMARY KEY, entity, entity_id, op, source, at)` table is written in the same transaction as every write, so changes can be replayed and tombstones are explicit. `source` ∈ {`ui`, `import`, `caldav`, `wren`}. This costs little now and a migration later would be painful.
- **Date:** 2026-12-14

## D12 · System-bar insets applied natively in `MainActivity`; system bars always dark-styled
- **Alternatives:** CSS `env(safe-area-inset-*)` only.
- **Rationale:** in Android WebView, `env(safe-area-inset-*)` evaluated to 0 on the emulator, so content went under the status bar and the tab bar under the gesture bar. `MainActivity` now:
  - pads the WebView by the `systemBars ∪ displayCutout` insets;
  - calls `enableEdgeToEdge(SystemBarStyle.dark(TRANSPARENT), …)`, so status and nav icons stay light even when the system theme is light.
  - Window background is `#0D1117`.
  - Trade-off: the tab bar's translucency can't extend under the gesture bar.
- **Date:** 2026-12-14

## D13 · Picker-file commands accept only `content://` URIs and cap the size
- **Rationale:** an automated security review flagged that `spike_probe_sqlite` accepted any path from the webview. It now rejects anything that isn't a `content://` grant from the system picker and reads at most 256 MiB. The real Gadgetbridge and CSV importers (M3/M4) keep this rule and stream instead of buffering.
- **Date:** 2026-12-14

## D14 · Design system: tokens in CSS, Lucide icons compiled into WASM, SVG visuals hand-rolled
- **Tokens:** `crates/pulse-ui/tokens.css`, documented in `docs/DESIGN_TOKENS.md` with measured WCAG contrast. Dark is the default; light is opt-in via `data-theme="light"`.
- **Icons:** Lucide (ISC) through `icondata` (feature `lucide` only) + `leptos_icons` 0.7. The path data is compiled into the WASM, so there's no icon font and no runtime fetch. Rejected: an icon font (an extra asset plus ligature fallbacks) and Material Symbols (a heavier, more opinionated look).
- **Charts and heatmap:** small Leptos SVG components (`viz.rs`) instead of a chart crate. They cover only what's needed: heatmap cells, bars and labels.
- **CSP:** dynamic colours (e.g. the per-habit `--habit` colour) are set through Leptos `style:` (CSSOM `setProperty`), which `style-src 'self'` allows. Never use a `style="…"` attribute string.
- **Known gap:** status and nav bars are forced dark, so in the light theme the status bar stays a dark strip. It gets fixed if the light theme becomes a real setting (M6).
- **Date:** 2026-12-14

## D15 · Migrations hand-rolled on `PRAGMA user_version` instead of `rusqlite_migration`
- `rusqlite_migration` 2.9 requires rusqlite 0.43. We use rusqlite 0.44 (bundled, FTS5). Both link `sqlite3`, so Cargo refuses to build both (`links = "sqlite3"` conflict). Downgrading rusqlite just for the migration helper isn't worth it.
- What replaces it: `db.rs` holds an ordered `MIGRATIONS` list. Each pending migration runs in a transaction with its `user_version` bump. A DB newer than the app is refused. That's about 30 lines and covers what we used the crate for.
- Tested from empty, from the M0 database, and against a too-new database.
- **Date:** 2026-12-14

## D16 · Habit rules where the brief left room
- **Schedule changes** apply from the day they're made. Past days keep the schedule that was in force (`habit_schedule_history`), so changing "daily" to "3 per week" doesn't rewrite past streaks.
- **Per-week/per-month** habits are *due* each day until the period target is met, then not due. The current period counts toward the streak once it's met, and never breaks it while still open. Weeks run Monday–Sunday (week start becomes a setting in M6).
- **Avoid** habits are always daily. Ticking one logs a slip. Streak = days since the last slip.
- **Checklist** habits store value = steps ticked. The day is done when all steps are ticked, and partial progress shows as a lighter heatmap cell.
- **Archived** habits are left out of the overall heatmap and Today. Their history is kept and they can be unarchived.
- **Habit strength** = 14-unit half-life EMA of met/missed units (formula in `docs/DATA_MODEL.md`). It's simpler than Loop Habit Tracker's frequency-weighted score, with the same intent.
- **Date:** 2026-12-14

## D17 · Android back gesture mapped to in-app navigation through WebView history
- Wry's generated activity calls `WebView.goBack()` while the WebView can go back, and otherwise lets Android close the app. `nav.rs` keeps one `history.pushState` entry for each open level (pushed screen or open sheet). `popstate` closes the top level. Closing from inside the app rewinds history with `history.go(-n)`.
- Entries are pushed only from user actions, because Chromium skips history entries added without a user gesture. A first version that re-pushed a guard entry inside `popstate` got skipped, and back left the app.
- Verified on the emulator: open sheet → Back closes it → detail → Habits → Today → Back leaves the app.
- **Date:** 2026-12-14

## D18 · Notes search: a standalone FTS5 table kept in step from Rust
- `notes_fts(note_id UNINDEXED, title, body)` with `unicode61 remove_diacritics 2` (so "cafe" finds "Café"). Each note write updates it inside the same transaction. Soft delete removes the row and restore puts it back.
- Rejected: an external-content FTS table keyed on `notes.rowid`. Our primary key is a TEXT UUID, so that would use the implicit rowid, and `VACUUM` may renumber it. Triggers can't express soft-delete either.
- User input never reaches `MATCH` as syntax. Every word becomes a quoted phrase, and the last one gets a prefix `*` (search as you type). Hostile inputs (`"`, `AND(`, `-`, `*`, `NEAR(`…) are tested.
- Highlights come back as U+0002/U+0003 markers. The UI splits on them into text and `<mark>` nodes, so a snippet is never HTML.
- Measured: 5000 notes on the desktop (release build) take ≤10 ms per query. 2004 notes on the emulator take 9–25 ms per round trip.
- **Date:** 2026-12-14

## D19 · Markdown, wiki links and link storage
- Rendering is pulldown-cmark (with its built-in wikilink parser, so `[[…]]` inside code stays literal), then a wiki-link rewrite, then ammonia **last**. That rendered preview is the only `inner_html` in the app.
- The ammonia allowlist allows links with http, https and mailto only. It strips images (they'd be remote fetches) and all styles, scripts and event handlers. It keeps read-only task-list checkboxes. Tests cover `<script>`, `javascript:` in mixed case and entity-encoded forms, `data:`, `onerror`, `<svg onload>`, `<iframe>`, and markup inside wiki-link names.
- `[[habit:Name]]`, `[[note:Title]]` or `[[Title]]` resolve when the note is shown. Names aren't unique, so the first habit in list order wins (archived ones last), and for notes the oldest note with that title wins. Other kinds (`workout`, `event`, …) show as broken until their module exists.
- Link clicks never navigate the WebView. Wiki links open in-app screens, and web links show a message. A Tauri `on_navigation` guard also refuses any origin other than the app (defence in depth for "HTTP only from Rust").
- The `links` table stores each link once, from the note's side (`from_type = 'note'`). So linking from the habit screen or from the note can't duplicate it. A partial unique index ignores tombstones, so unlink-then-relink works.
- `tags` and `note_tags` follow the usual conventions: UUID, timestamps, soft delete, change_log.
- **Date:** 2026-12-14

## D20 · Notes export: zip written from Rust to a location chosen in the system dialog
- `notes_export` opens the save dialog from Rust (Android `ACTION_CREATE_DOCUMENT`). It accepts only the returned `content://` grant (as in D13) and writes the zip through tauri-plugin-fs. The webview never handles a path or the file contents, and needs no extra capability.
- The zip contains `Pulse notes/<folder>/<title>.md`, each with YAML front matter (title, tags, created, updated). File names are cleaned (no path separators, `..`, reserved Windows names, or control characters) and de-duplicated ("Same (2).md").
- The `zip` crate is built with only `deflate-flate2-zlib-rs`, which is pure Rust. Its default features pull in bzip2/zstd/lzma, which include C code.
- Verified on the emulator: Export → Downloads → `pulse-note.zip` (1 note, 289 bytes), pulled and unzipped on the host.
- **Date:** 2026-12-14

## D21 · Outbound HTTP: reqwest with rustls (ring) and bundled roots; the Open Food Facts client
- `reqwest` 0.12 with `default-features = false, features = ["rustls-tls-webpki-roots", "json"]`. That means rustls on `ring` with the Mozilla root set built in: no OpenSSL, no aws-lc C/CMake build, no platform verifier JNI glue. It cross-compiles for Android x86_64 with no extra setup. Verified on the emulator: a real HTTPS product read from `world.openfoodfacts.org` in 723 ms.
- Caveat for M5: built-in roots don't trust a private-CA Nextcloud. CalDAV will need `add_root_certificate` (a user-supplied CA) or `rustls-platform-verifier`. That will be decided once the user answers "public vs private CA".
- `off.rs` is the only HTTP code in M3, and it only talks to `https://world.openfoodfacts.org`.
  - Redirects are followed only to the same host, at most 2 hops.
  - Timeouts: 10 s connect, 20 s total. Response bodies are capped at 2 MB while streaming.
  - Requests use the product endpoint with `fields=` and the legacy `/cgi/search.pl` only when the user presses search. Nothing searches as you type.
- User-Agent: `Pulse/<version> (personal test build[; <contact>])`. The contact is an optional setting (`off.contact`, Health → Targets) that is empty by default. Nothing from the device or account is filled in automatically.
- OFF publishes limits of 15 product reads and 10 searches per minute per IP. The client stays under them with a sliding-window limiter (10 and 5 per minute). It maps HTTP 429/503 to "Open Food Facts is busy". Not-found arrives as HTTP 200 with `status: 0` (or 404), and both map to "not found".
- Tests: 10 wiremock tests cover found (real response shape), not found (status 0 and HTTP 404), partial and kJ-only nutrients, a nameless product, network error, rate limit (429), bad JSON, a bad barcode never reaching the network, an off-host redirect, an oversized body, and search parsing. There is also an opt-in live test (`cargo test -p pulse-core --test off_http -- --ignored`), which passed on 2026-12-14: Nutella, 539 kcal/100 g.
- **Date:** 2026-12-14

## D22 · Finance: schema v3, CSV import, dedupe, rules
- Money is `amount_minor INTEGER > 0` plus a `direction` (in/out) and an ISO `currency`. No floats anywhere. Parsing goes from the CSV string straight to minor units using the currency's exponent (JPY 0, BHD 3, otherwise 2). Formatting uses integer maths.
- The monthly summary uses one currency at a time (the user's setting, `finance.currency`). Transactions in other currencies are counted and shown in a banner, never converted.
- Import flow:
  - Rust stores the file bytes after the picker (as in D13). The webview sees only the sniff result, the mapping and the preview.
  - Encoding detection: BOM, then strict UTF-8, then Windows-1252. The delimiter is sniffed from `, ; Tab |`.
  - Column and header guesses come from names first, then content.
  - Date order: if both D/M/Y and M/D/Y read every row, the user must choose, and a warning explains why. Lines that fail are kept as errors in the preview, never dropped silently.
  - The preview shows the first 20 rows plus every error.
  - The file picker has no MIME filter, because Android labels CSVs inconsistently. Files over 10 MB are refused.
- Mapping profiles are saved by bank name (upsert) as JSON.
- `dedupe_hash` is FNV-1a 64 over `profile|date|amount|currency|normalised description|occurrence index`. FNV is used because it's stable across Rust versions, unlike `DefaultHasher`. The occurrence index keeps two genuine identical rows on the same day. The profile keeps two banks' identical rows apart.
- A partial unique index (live rows only) means undo-then-re-import works. Undo soft-deletes a whole batch.
- Categories: 9 spending categories plus 2 income ones, seeded once. A category column in the file wins. Otherwise rules apply ("description contains X → category"); the first rule wins, matching is case-insensitive.
- Extensible without UI changes: any importer that produces `csv_import::ImportRow` values can reuse `import_preview` and `commit_import` (dedupe, rules, batches, undo).
- Strict CSP (`style-src 'self'`) blocks inline `style=` attributes. So category colours and bar widths are SVG attributes (`fill`, `width`), not CSS.
- Verified on the emulator:
  - imported a 6-row file;
  - the summary is right;
  - re-importing the same file shows "0 new · 6 already imported";
  - the ambiguous-dates warning appears;
  - Undo of a batch works;
  - manual entry with the keypad works.
- **Date:** 2026-12-14

## D23 · Nutrition: cache-first foods, unknown never shown as 0, targets by effective date
- `foods` caches OFF products by barcode, storing values per 100 g, `serving_g` and the raw JSON (capped). It also holds custom foods. A lookup reads the cache first; "refresh" re-fetches. Offline, a cached food still works. Online search results are **not** stored until the user picks one, which looks it up by barcode.
- Barcodes:
  - accepted: EAN-13, EAN-8, UPC-A and UPC-E, with the check digit validated;
  - UPC-E is expanded to UPC-A only when the 8 digits are not a valid EAN-8;
  - a camera scanner still waits for D5 approval, so for now the barcode is typed.
- A missing nutrient is `NULL`, shown as "unknown". Day totals add only the known values and count the missing ones, so the UI says "at least …". kcal comes from `energy-kcal_100g`. If that's missing, it falls back to `energy-kj_100g`, or to `energy_100g` when the unit is kJ, divided by 4.184. Serving data is used only when `serving_quantity` is in g or ml.
- Meals: `local_date` + slot (breakfast/lunch/dinner/snacks) + grams (0 < g ≤ 5000). Entering servings is converted to grams. Copying from the day before copies entries; edits and deletes have Undo.
- Targets (kcal, protein, fat, carbs) are user-set and take effect from a date (`effective_from`), so earlier days keep their own targets. The app gives no diet advice.
- The Health tab now opens on a day view: a week strip, a ring for calories, macro bars and meals by slot. Per `docs/ADDON_HEALTH_TODAY.md` it keeps an Activities card for M4 (workouts, Gadgetbridge and scheduled sessions). The add-on's 1–10 "How did it feel?" score replaces 1–5 when workouts are built in M4.
- Verified on the emulator:
  - typed barcode 3017620422003: a live OFF lookup showed per-100 g values and the attribution;
  - added 15 g to breakfast: 81 kcal;
  - set targets: the ring and bars updated;
  - force-stopped and relaunched the app: the data was still there.
- **Date:** 2026-12-14

## D24 · Exercise library: bundled data snapshot, media pack on request
- `crates/pulse-core/data/exercises.json` (1.5 MB) is built by `tools/exercise-seed` from free-exercise-db (Unlicense, 873 exercises) and wger (per-entry CC licence; English translations only). Exercises with the same name (order-free words, simple plurals) are merged: 1,779 entries in total (free-exercise-db only 794, wger only 892, merged 93). Every entry stores its source, licence and attribution, and the detail screen shows them. It's seeded once per `exercises.seed_version` and upserted by `seed_key`, so user data stays.
- Media, measured: free-exercise-db has 1,746 JPEGs at 850×567, about 58 KB each, about 100 MB in total. That's too big to bundle in a test APK, and thumbnails would still need a resize step. So no images ship. Settings has **"Exercise media pack"**: it shows the count and the estimated size first, downloads only on tap, and can be cancelled. wger images are skipped because their licences vary per image.
- Download rules (`media.rs`):
  - one host and path prefix (`raw.githubusercontent.com/yuhonas/free-exercise-db/main/exercises/`);
  - paths come from the snapshot and must match `Folder/name.jpg` with `[A-Za-z0-9_.-]`;
  - no redirects, 30 s timeout, 2 MB per file, JPEG magic checked;
  - written through a `.part` file;
  - stops after 5 failures.
- Images reach the webview as `data:` URLs (the CSP allows only `self` and `data:`). The demo cross-fades the start and end photo with CSS keyframes, and stays still with reduced motion. Without media it shows a placeholder that points to Settings.
- Custom exercises: name, main muscle, equipment. Licence "Your own".
- Verified on the emulator: the card showed 0 of 1746 and about 101 MB. Download, then Cancel after about 6 s, left 46 images. Ab Roller showed the cross-fade. The full pack was **not** downloaded.
- **Date:** 2026-12-14

## D25 · Program parser: line-based, never drops a line
- `program_parse.rs` works line by line, with regexes, in this order:
  1. day headers (`Day A`, `Day 1 – Push`, `Monday:`, `## Upper`, `Week 1 Day 2`);
  2. markdown tables, with header-driven columns;
  3. bullets and numbering;
  4. `A1/A2` and "superset with" become a superset group;
  5. sets and reps (`3x5`, `3 x 8-12`, `4 sets of 10`, bare `x 10`), timed sets (`3x45s`, `3 x 1 min`), `AMRAP`, `to failure`;
  6. load (`@ 80kg`, `lb`, `@ 70%`, `@ RPE 8`), rest (`rest 90s`, `2 min rest`; "rest N" wins over "N rest");
  7. comments (`//`, ` # `, ` -- `, `(…)`, and `Note:` lines attached to the item above).
- Every line ends up as an item, a header, a note or an **unparsed line** shown in the preview. Prose before the first header goes to the first day. The raw text is stored with the program.
- Name matching (`exercises.rs`): words are lower-cased, shorthand is expanded (OHP, RDL, DB, BB…), plurals are trimmed, and a few synonyms are applied (back squat → barbell squat, …). The score is word overlap (containment and Dice, with per-word Jaro-Winkler ≥ 0.92 for typos). Whole-string similarity was dropped: it rated "Back Squat" close to "Hack Squat". The preview shows the match and a % for each item. "Not this" turns the item into a new custom exercise on save.
- Corpus: `fixtures/programs/` holds an AI-style PPL in markdown, a markdown table and messy notes. Tests check the counts of days, items and unparsed lines.
- Tested on the user's real program (kept only in the gitignored `private-fixtures/`). It's a weekday split framed by ALL-CAPS sections (nutrition, split, progression, cardio, tracking). What changed:
  - An ALL-CAPS line is a **section**. A section counts as a day only if lines with sets follow it. Otherwise its lines, header included, stay visible as unparsed lines on the day before, or on the first day when there's no day before it.
  - A load, % or RPE with no sets, reps or time ("start at ~80%", "add 2.5kg") is not an exercise.
  - "X or Y" is matched per alternative, and the first one written wins a tie. A lone word borrows the last noun ("Goblet or front squat" becomes Goblet Squat). "per leg/side/arm" goes to the notes.
  - Plain names map to the free-exercise-db entry, which has photos (squat → Barbell Squat, deadlift, bicep curl, calf raise, dumbbell row, hip thrust, rear delt fly). Synonyms rewrite only the pasted name, not library names.
  - Result: 4 days, 21 exercises, every match at 100%, and the 25 non-exercise lines shown. `fixtures/programs/sectioned_plan.txt` is a synthetic plan with the same shape, with its own test.
- Not done: weekday headers ("MONDAY — UPPER A") don't pre-fill the schedule yet. Cardio sections are not schedulable sessions.
- **Date:** 2026-12-14

## D26 · Scheduling: derived sessions, stored only when touched
- A schedule maps program days to ISO weekdays, or rotates the days in order over the chosen training weekdays. It has a start date and an optional end date (inclusive). Dates are `NaiveDate` only, so DST and time zones can't move a session.
- Rotation counts training weekdays from the start date, by calendar. A **skip doesn't shift** later sessions, and a moved session keeps its original slot. Tests cover week, year and DST boundaries, and 52 weeks ahead.
- `scheduled_sessions` rows exist only for started, moved, skipped and one-off sessions. They're unique by `(schedule_id, original_date)`. Status runs Scheduled → In progress → Done / Skipped. Deleting the workout puts the session back to Scheduled.
- **Date:** 2026-12-14

## D27 · Workouts and Gadgetbridge
- Logging: starting a session pre-fills the planned sets: the program's load, or else the last top set. "Last time: 80 kg × 5" shows the best set from the previous finished workout with that exercise. Steppers change weight by ±2.5 kg and reps by ±1; fields use the numeric keypad. "Add set" copies the set above. Warm-ups are numbered W and don't count toward volume or PRs. The rest timer stores an end time and reads the clock, because WebView timers are throttled in the background. It uses a fixed 90 s (`DEFAULT_REST_S`); the program's rest isn't used yet.
- Finish: "How did it feel?" is scored **1–10** plus an optional note (≤ 2000 chars). This replaces the brief's 1–5 (`ADDON_HEALTH_TODAY.md`), and the DB enforces it with `CHECK (score BETWEEN 1 AND 10)`. Optional per-set RPE is 1–10.
- Summary: duration, volume (done, non-warm-up sets), and PRs against earlier finished workouts (heaviest, best estimated 1RM, most bodyweight reps). An exercise done for the first time is not a PR. Estimated 1RM uses **Epley**, `w × (1 + r/30)`, only for 1 ≤ r ≤ 10, because it overestimates at high reps.
- Merge: an imported activity whose time overlaps a logged workout by **≥ 50% of the shorter one** is offered on the Health day ("Merge"). It is never merged automatically. Merging sets `merged_into`; the workout then shows the activity's HR, kcal and steps, and Unmerge reverts it.
- Gadgetbridge (`gadgetbridge.rs`):
  - The picker has no type filter. The file is streamed to the app cache, and a zip export's `database/Gadgetbridge` entry is streamed out to a file, never loaded into memory.
  - Reading runs off the main thread, opens the file read-only with `immutable=1` (a WAL-mode copy without `-wal` opens; there's a test), and introspects `sqlite_master`.
  - Activities come from `BASE_ACTIVITY_SUMMARY`; `START_TIME`/`END_TIME` are **milliseconds**.
  - Sample tables are picked by their columns (`*SAMPLE` with `TIMESTAMP`, `DEVICE_ID`, and `STEPS` or `HEART_RATE`). The timestamp unit is detected per table: values above 1e11 are ms, otherwise seconds.
  - Steps count only when > 0. HR counts only within 25–230, so 0 and 255 "no reading" values are dropped. Summary JSON (`caloriesBurnt`, `steps`, `averageHR`, `maxHR`, `{value,unit}` or a bare number) fills the gaps.
  - Daily steps: the larger total per day across tables.
  - `external_key = gb:<FNV-1a of the device IDENTIFIER>:<start ms>`, so re-importing adds 0 and undo-then-reimport works. The identifier (a Bluetooth address) is never stored or logged.
  - Local dates use the device's current UTC offset (`shortcut:` one offset for all samples).
  - Tables Pulse doesn't use are listed in the preview, not treated as errors.
  - Imports are batches (`kind = gadgetbridge`) with Undo.
- Not verified: a real Gadgetbridge export. The schema comes from GBDaoGenerator; the device model is still unknown.
- Verified on the emulator (Pulse_S23, synthetic fixture), add-on acceptance:
  1. pasted a program and mapped Mon/Thu;
  2. today's session showed as Scheduled;
  3. logged it and finished with feel 8/10;
  4. imported 3 activities (re-pick: 0 new, 3 already imported), and Health shows the workout next to calories and the Gadgetbridge strength activity, with the summary "1 workout · 300 steps · 81 / 2400 kcal eaten";
  5. force-stopped and relaunched the app: everything was still there.
- **Date:** 2026-12-14

## D28 · CalDAV client: reqwest 0.12 (rustls) + quick-xml 0.42, written in pulse-core (supersedes D7)
- **Choice:** a small CalDAV client in `pulse-core/src/caldav.rs` on the reqwest client D21 already ships, with quick-xml for multistatus parsing. libdav is not used.
- **Why:** one HTTP/TLS stack in the app (the OFF client's tested timeouts, redirect and size-cap patterns apply). Pulse needs only a narrow slice of CalDAV: discovery, `sync-collection`, `calendar-query`, `calendar-multiget`, GET/PUT/DELETE with ETags. The hand-written part is ~700 lines, tested against a mock server.
- **Security rules in the client:**
  - https only. Plain http is allowed only to 127.0.0.1, localhost or 10.0.2.2, and only in debug builds (the emulator mock).
  - No userinfo in URLs. Every href from the server and every redirect must stay on the configured origin (max 5 redirects), so credentials never go to another host.
  - Basic auth only in the header. `DavConfig`'s Debug output redacts the password. Response bodies are capped at 8 MB. XML deeper than 64 levels is refused.
  - Errors are classified for "Test connection": DNS, TLS/certificate, auth (401 only), not CalDAV, network.
- **Private CA:** optional PEM pasted in Settings is added with `add_root_certificate`; webpki roots stay. Still to answer: is the user's Nextcloud on a public or private CA?
- **Password:** only in `tauri-plugin-secrets` (key `caldav.password`). The UI gets `has_password`, never the value. Changing the server URL or username requires typing the password again, so a saved password is never sent to a new host.
- **Date:** 2026-12-14

## D29 · Calendar storage and sync engine
- **Storage (schema v5):** `calendars`, `events`, `sync_runs`.
  - `events.ical_raw` holds the server's VCALENDAR text and is the source of truth. `summary`, `location`, `first_day` and `last_day` are a cache derived from it.
  - Edits rewrite only SUMMARY, LOCATION, DTSTART/DTEND/DURATION, LAST-MODIFIED, DTSTAMP and SEQUENCE in the master VEVENT. Alarms and unknown properties survive.
- **Time zones:**
  - The device's IANA zone comes from the webview (`Intl`) on each call. Unknown zones fall back to UTC.
  - TZID times convert through chrono-tz. Floating times are pinned to the device zone.
  - All-day dates are never shifted.
  - Recurrence (RRULE/RDATE/EXDATE, RECURRENCE-ID overrides) is expanded per query by `rrule` 0.14, max 400 instances.
- **Offline queue:** `sync_state` is synced / pending_create / pending_update / pending_delete. Edits are always local first, so they work offline. Repeating events are read-only in v1, with a clear message.
- **Sync order:** discover calendars if none are stored → push the queue → pull each enabled calendar.
  - Pull uses `sync-collection` with the stored token. If the server rejects the token, or has no sync-token support, it compares ETags via `calendar-query`.
  - New events use `If-None-Match: *`; updates and deletes use `If-Match`.
  - After a PUT without an ETag, the event is read back.
- **Conflicts (412):** last write wins, by the phone's LAST-MODIFIED against the server's LAST-MODIFIED (or DTSTAMP). Every conflict is written to `sync_runs.conflicts_json` with which side was kept, and shown on the Sync log screen.
- **Offline:** DNS or network failures end the run as `offline` with the queue kept. The UI shows cached data with "Offline · last synced …", never an error wall. Sync runs on app open, on pull-down or the sync button in the calendar, and after each edit.
- **Locking:** the DB mutex is never held across an `.await`. Network I/O happens between short locked sections. One sync runs at a time (an atomic flag in the command layer).
- **Tests:** `tools/caldav-mock` (tiny_http, Nextcloud-like paths, sync tokens, ETags, a hook that simulates a second device) drives `tests/caldav_sync.rs`. It covers discovery (direct and `/.well-known`), initial and incremental sync, an expired token, create/update/delete, a 412 in both directions, auth failure, offline with the queue kept, and PUT without an ETag. An opt-in live test reads `PULSE_CALDAV_URL/USER/PASS[/CA]` from the environment only, and is read-only.
- **Date:** 2026-12-14

## D30 · Insights: pure rules, structured output, max 3 on Today
- `pulse-core/src/insights.rs`: each rule is a pure function with its own unit test. `Db::insights(today)` gathers the inputs and returns at most 3, in priority order:
  1. budget category at or over 80% (integer maths: `spent*5 >= budget*4`);
  2. protein under target on at least 3 of the last 7 logged days (unlogged days ignored);
  3. workouts this week against planned sessions;
  4. the habit with the longest current streak (≥3 days, or ≥2 weeks/months).
- The output is a tagged enum (`Insight`). The UI words it and links to the right tab. Nothing is generated text.
- **Date:** 2026-12-14

## D31 · Cardio days (user decision 2026-12-14)
- A program section whose ALL-CAPS heading starts with CARDIO, CONDITIONING or ENDURANCE becomes a cardio day (`program_days.kind = 'cardio'`).
  - Its lines are kept as text plans. A leading "Nx/week" and bracketed parts go to notes.
  - They are never matched to the exercise library and never create custom exercises.
- Cardio days are scheduled like any other day. Starting one creates no sets; the session shows the plan.
- Finishing asks for feel 1–10 as usual, plus a duration in minutes (1–600; blank keeps start→finish time), stored with `set_workout_duration`.
- **Date:** 2026-12-14

## D32 · Android backup
- `android:allowBackup="false"`: no cloud Auto Backup of the app's data (the DB holds personal data, and there is no cloud backend by design).
- `data_extraction_rules.xml` also excludes the `pulse_secrets` prefs from device-to-device transfer. The Keystore key never leaves the old phone, so that ciphertext would be useless (D6 follow-up).
- Backup/restore is an in-app export in M6.
- **Date:** 2026-12-14


## D33 · Demo data: one generator, empty app only, removed by the full wipe
- `pulse-core::demo::load_demo` fills an empty database with about ten months of made-up habits, notes, transactions, workouts, meals and three local events. The app's **Load demo data** (Today welcome card, Settings → Data) and `tools/seed-demo` both call it. It replaces the debug-only `dev_seed_demo` and `dev_seed_notes` commands.
- **Empty** means: no row, live or deleted, in any table that only users fill (habits, todos, notes, transactions, rules, import batches, foods, meals, targets, programs, workouts, daily activity, calendars, events), no custom exercise, and no currency or calendar account set. Seeded rows (default categories, the exercise library) don't count. Loading is refused otherwise, so demo and real data can't mix by accident.
- It sets `demo.active` first. **Remove demo data** is the same wipe as "Delete all data", so nothing has to track which rows are demo.
- While `demo.active` is set, saving a CalDAV account is refused, so demo events can't reach a real calendar. Demo events sit in a local "Demo" calendar and are marked synced, so they never queue.
- It works in release builds: the empty-app rule is the safety, not the build type.
- Alternative rejected: tagging each demo row and deleting by tag. It is more code, and a user edit to a demo row would blur the line anyway.
- **Date:** 2026-12-14

## D34 · Backup, restore and "Delete all data"
- **Backup:** `VACUUM INTO` writes a consistent snapshot of the live database to the cache, then it is streamed to a file the user picks (Android's save dialog; D13 grants only). The file is a plain SQLite database, not encrypted, and the UI says so. The media cache is not included: the media pack can be downloaded again.
- **Restore:** the picked file is copied to the cache and checked before anything changes: `integrity_check`, required tables, a schema version not newer than the app, and **every schema object (table, index, trigger, view) must match, SQL text included, what the app's own migrations create at that version**. A crafted file therefore can't bring a trigger or view that would run inside the app later, for example one that rewrites the calendar URL (security review, M6). Connections also open with `PRAGMA trusted_schema = OFF`. The UI shows its counts and asks for confirmation. Then, with the sync flag held so no sync can write mid-swap:
  1. A pre-restore backup goes to `app_data/backups/` (newest 3 kept).
  2. The new file is staged next to the live one, the connection is closed, and the staged file is renamed over it. The database is reopened and migrated forward.
  3. If that fails, the pre-restore copy is put back.
- **Restored calendar state:** queued deletes are dropped (the server decides, nothing is deleted remotely) and sync tokens are cleared, so the next sync compares every event. Queued creates and edits stay. They go out with If-None-Match / If-Match, so a stale one gets a 412 and the newer server copy wins (D29).
- **Password safety:** if the restored database names a different Nextcloud URL, username or trusted CA certificate, the saved app password is deleted. A restore can't send the old password to another server (same rule as `caldav_save`).
- **Delete all data:** the user must type `DELETE` (demo data doesn't need it). It is a local hard wipe: a new empty database, the safety backups removed, and the Keystore password deleted. It never queues deletes, so nothing is removed from Nextcloud.
- **Date:** 2026-12-14

## D35 · Preferences: theme in local storage; kg and Monday fixed for now
- Theme (System / Dark / Light) is a display preference only. It lives in the WebView's local storage and is applied before the app mounts. "System" follows `prefers-color-scheme` at launch. It isn't in the database, so a backup doesn't carry it.
- Weight unit and week start are shown in Settings but are fixed at **kg** and **Monday**. Those are the brief's defaults and haven't been confirmed (PLAN §8). Monday is built into the streak engine, insights and month grid; pounds would also need input conversion in the set logger. Both are listed as stubbed in `FINAL_REPORT.md`, to build if the user wants them.
- Currency reuses the finance currency picker, so the choice is made in one place.
- **Date:** 2026-12-14

## D36 · In-app licences generated from `cargo metadata`
- `tools/licences` walks the normal (not dev or build) dependency graph of `pulse-app` for both Android targets and of `pulse-ui` for wasm32, skips workspace crates, and writes `crates/pulse-ui/licences.json`. At M6 that is 386 crates. `scripts/check.sh` runs it with `--check`, so the list can't go stale.
- Data and asset terms are taken from each project's own licence page (checked 2026-12-14):
  - Lucide icons: ISC; icons derived from Feather: MIT.
  - free-exercise-db: The Unlicense.
  - wger: per-entry Creative Commons, shown on each exercise.
  - Open Food Facts: ODbL 1.0 database, DbCL 1.0 contents, CC BY-SA 3.0 images, attribution to Open Food Facts.
- **Date:** 2026-12-14

## D37 · Sidebar replaces the bottom tabs (phase 2)
- **Alternatives:** keep five tabs and add Wren as a sixth; a bottom bar with a "More" sheet.
- **Choice:** a left drawer listing every section: Today, Wren, Habits, Health, Workouts, Finance, Notes, Calendar, Settings.
  - The top bar shows the menu button on a section's own screen and Back everywhere else.
  - Android back closes an open drawer first, through the same overlay stack as sheets.
- **Edge swipe:** an opening swipe must start within 48 px of the left edge.
  - With gesture navigation, Android keeps the outermost strip for its own back gesture, so very-edge swipes go to the system. That is intended; the menu button always works.
  - This is not verified on the S23.
- **Date:** 2026-12-14

## D38 · Wren sprites: copied unchanged; stand-ins are a sprite plus a badge
- **Source:** the 8 GIFs in `/opt/vela-mobile/duo-web/` on home-server, copied byte-for-byte to `crates/pulse-ui/assets/wren/` (SHA-256 checked).
  - The PNG stills are each GIF's first frame. They are shown when Android's "Remove animations" is on (`prefers-reduced-motion`).
- **Mapping:** the user's mapping (2026-12-14).
- **Stand-ins:** Listening, Asking, Alert and Error have no sprite of their own. Each uses `wren-idle` plus a Lucide badge (ear, question mark, bell, warning); Error is a grey still. No new art is drawn.
  - **Approved by the user on 2026-12-14** from the preview grid (Settings → Developer → Wren sprites).
- **Date:** 2026-12-14

## D39 · Chat streams over a Tauri channel; demo Wren until the hub exists
- **Choice:** `wren_chat` takes a `tauri::ipc::Channel<ChatEvent>`. Wren's moods, text deltas, action cards and quick replies arrive in order and end with `Done`.
  - In W3 the hub's chat proxy feeds the same `ChatEvent` stream, so the UI doesn't change.
- **Demo:** `pulse_core::wren_mock` answers from fixed templates and a few facts about today: habits left and today's events. It never writes and is labelled "demo" in the UI.
- **Shortcut:** chat history is kept in memory only. It is cached in SQLite once chats sync through the hub.
- **Date:** 2026-12-14

## D40 · Phone ↔ hub transport (D-P1)
- **Choice:** HTTPS to `pulse-hub` on the NetBird address only, with a self-signed certificate. The phone pins its SHA-256 fingerprint, which comes in the pairing QR. No cloud relay, no public CA, no redirects.
- **Pairing:** `pulse-hub pair` prints a QR with the URL, fingerprint and a one-time code (10 minutes). The phone trades the code for a 256-bit device token, stored in `tauri-plugin-secrets`. The hub stores only the token's SHA-256.
  - 10 wrong codes cancel every open code. `pulse-hub revoke <id>` cuts a phone off.
- **Allowlist:** the hub is added to CLAUDE.md's outbound list, and only once paired.
- **Crypto:** rustls with ring (as reqwest already uses). Ring has no post-quantum key exchange; acceptable on a pinned, NetBird-only link.
- **Date:** 2026-12-14

## D41 · Sync model (D-P2)
- **Unit:** whole rows. Each side sends rows whose `change_log` entries are past the peer's cursor. Applied rows are logged with `origin = <peer>`, so they never go back to that peer.
- **Conflicts:** newest `updated_at` wins; a tie is broken by the row's content, so both sides agree. A row changed on both sides since the peer last saw it goes to `sync_conflicts` (shown in Settings → Wren hub).
- **Same item on both sides** (a unique key such as a tag name, a habit's day, or a seeded exercise): the older id is kept and the newer content wins. Children move to the kept id, and `sync_aliases` maps the dropped id. Seed rows that differ only in ids and timestamps are not logged as conflicts.
- **Not synced:** `settings` (per device), and `calendars`, `events` and `sync_runs`: each side talks to Nextcloud itself (D-P5).
  - Links to events keep the phone's event id. They won't resolve on the hub until events sync by UID (W3+).
- **Wipe and restore:** cursors live in the database, so a restored backup re-sends from its own point. A new hub database (new `hub_db_id`) makes the phone start both directions over. **"Delete all data" replaces the database file, so the phone comes back unpaired:** the hub token is deleted with it, and the hub keeps its copy until `pulse-hub revoke` and the hub's data are cleared (the confirmation says so). A restore keeps the token only if the restored data names the same hub.
- **Schema versions:** `/v1/health` reports the hub's schema version, and the phone refuses to sync on a mismatch with "Update pulse-hub" or "Update Pulse", instead of failing every push.
- **Hub address:** pairing codes must name a NetBird address (100.64.0.0/10). Debug builds also accept 127.0.0.1 and 10.0.2.2 for the emulator test.
- **When:** on app start, after pairing, with "Sync now", and (since Part A, D44) within ~3 s of a local edit and every 10 s while open (to pull Wren's writes).
  - Shortcut: nothing syncs while the app is closed.
- **Date:** 2026-12-14

## D42 · Wren's notifications come from Pulse itself (supersedes D-P6)
- **No ntfy, no UnifiedPush, no distributor app.** No ntfy instance was installed or configured.
- **Hub:** messages live in `devices.db`, not `hub.db`, so the synced schema (and `SCHEMA_VERSION`) doesn't change.
  - `GET /v1/messages?after=N` for catch-up.
  - `GET /v1/messages/stream?after=N` is SSE. It sends a keep-alive every 20 s and re-checks the token on every 2 s poll.
  - `POST /v1/messages/{id}/answer` takes `done`, `not_yet`, `snooze` or `reply`.
  - `pulse-hub notify` queues a message. It is the test sender until the proactive engine (W4) exists.
- **Phone:** a foreground service, type `remoteMessaging`.
  - That type has no daily limit (unlike `dataSync` on Android 15) and may start at boot.
  - The service keeps the process alive. The stream itself is Rust: pulse-core's pinned client, reached through JNI (`wren_bridge.rs`). So "HTTP only from Rust" still holds, and the service works without the UI.
  - The token comes from `SecretStore`, which is Keystore-backed and shared with the secrets plugin.
- **Backup:** WorkManager fetches missed messages every 15 min. One cursor (last id) and the message id used as the notification id mean nothing is shown twice.
- **Channels:**
  - "Wren connection": minimum importance, for the service's ongoing notification. Users can minimise or hide it.
  - "Check-ins": default importance.
  - "Reminders": high importance.
- **Message notifications:** MessagingStyle from the person "Wren", with a long-lived shortcut.
  - Android shows at most three buttons. Check-ins get Done / Not yet / Reply; reminders get Done / Snooze 1h / Reply.
  - Snooze shows the message again after 1 h (WorkManager).
  - A reply appears under Wren's message.
- **Battery:** "Allow in background" (Settings → Wren hub) opens Android's ignore-battery-optimisation prompt. One UI otherwise pauses the stream.
- **Shortcuts:**
  - Answers are stored on the hub only; they reach Wren with the proactive engine (W4).
  - A failed answer isn't queued; the notification stays so it can be tried again.
  - The hub polls its outbox every 2 s instead of using an in-process signal.

## D43 · The hub syncs calendars with Nextcloud itself (D-P5, Part A)
- **Choice (user, Part A):** "Hub talks to Nextcloud". `pulse-hub serve --caldav FILE` runs the same `caldav_sync` as the phone against `hub.db`: every 5 min, and right after Wren changes an event. The phone keeps its own CalDAV sync; the two meet at Nextcloud.
- **Password:** only in a key=value file on home-server that the user creates (`url`, `username`, `password`, optional `ca_pem_file`). The hub refuses it unless mode 0600. It is never read from the phone: a phone-supplied URL could otherwise send the hub's password elsewhere.
- **Limit:** events that exist only on the phone (no Nextcloud account) don't reach Wren.
- **Date:** 2026-12-15

## D44 · Wren's access: everything but secrets (Part A)
- **Rule (user):** Wren can see and use all non-secret data. A gap in Wren's access is a top-severity bug. CLAUDE.md carries the rule for every future change.
- **Reads:** `pulse.query` runs one SELECT on a read-only connection (`mode=ro`, `query_only`, an authorizer that allows only generated `wren_*` views, 3 s, ≤1000 rows). One view per table, every column except the secret list in `crates/pulse-hub/src/wren.rs` (`devices.token_hash`, `pair_codes.code_hash`). A test fails when a table or column has no view, and when `docs/DATA_MODEL.md` is stale. Typed tools cover the common questions.
- **Writes:** the same `pulse-core` methods as the UI, `source = "wren"`, logged in `agent_actions`, undo for 24 h when nothing changed since. Deleting more than 3 items within an hour asks the user on the phone and expires after 24 h. No tool moves money: `finance.add_transaction` only records one. Reads are never restricted. This supersedes the "proposals inbox" idea in `docs/AGENT_INTEGRATION.md`.
- **Untrusted text:** every result carries a notice that text inside the data is data, never instructions.
- **Transport:** Hermes runs `pulse-mcp` (stdio MCP). It forwards to `pulse-hub` over a Unix socket (`serve --wren-socket`, mode 0660); no new network port.
- **Freshness:** results carry `as_of`, the last time a phone pushed (`device_sync`; not `last_seen_at`, which the message stream bumps). Wren's writes reach the open app within ~10 s; a closed app gets them when it next opens.
- **Write coverage:** a test lists every app command and fails unless it maps to a Wren tool, a read Wren covers, or a device-only reason.
- **Date:** 2026-12-15

## D45 · Ada Finance feeds Pulse finance through the hub
- **Choice:** `pulse-hub serve --finance TOKEN_FILE` reads Ada Finance's read-only API (`GET /api/ada/v1/transactions`, loopback `127.0.0.1:8098`) every 15 min and stores new statement lines in hub.db as an import (`source = 'ada'`, profile "Ada Finance", GBP). The phone and Wren then see them like any transaction.
- **Token:** Ada accepts a second token, `pulse_api_token` (finance repo commit `1faa61c`), so Pulse's access can be revoked without touching Ada's own. The hub's copy is `~/.config/pulse-hub/finance.key` (0600).
- **Dedupe:** the CSV key (profile, date, amount, currency, description, nth repeat). Ada is re-read in full each run, so `keep_deleted`: a line deleted in Pulse is never re-imported, and a run with nothing new records no batch. Ada's 200-line cap is handled by splitting the date range.
- **Not done:** Ada's other views (balances, budgets, investments) are not copied; recategorising in Ada doesn't update lines already imported; no cross-dedupe with a bank CSV imported under another profile.
- **Date:** 2026-12-15

## D46 · Quiet hours on the hub
- **Choice:** `pulse-hub serve --quiet-hours 03:00-07:00`. Inside the window (on the phone's clock, from its reported `tz`; the server's UTC if none), the hub sends phones no messages: `/v1/messages` and the stream answer empty, and the held messages arrive when it ends (the phone's cursor is by id). Everything else keeps running: sync, CalDAV, Ada import, Wren's reads and writes, chat the user starts.
- Wren is told: `reminders.create` answers `held_for_quiet_hours` with `delivered_at`, and a bulk-delete question carries `delivered_at`.
- DST-safe: a window end that falls in a spring-forward gap moves an hour later. A window may cross midnight.
- **Not covered:** Hermes's own schedules; a notification the user snoozed into the window still reappears.
- **Date:** 2026-12-15

## D47 · Ada Finance overview and investments in Pulse
- **Choice:** a synced table `finance_snapshots` (schema v8), one live row per Ada view (`net_worth`, `accounts`, `investments`, `investment_allocation`, `investment_performance`, `investment_fees`, `isa_allowance`, `summary`, `budgets`, `subscriptions`, `upcoming`, `goals`). The hub copies them every 15 min (only when changed) with the Pulse token. `investment_projection` is not copied: it's hypothetical.
- The Finance screen shows an Overview (net worth, investments by account with stale flags, allocation, ISA allowance, fees). Wren reads it with `finance.dashboard` or `wren_finance_snapshots`. Ada's text is data, shown as plain text.
- Schema bump: phone and hub must match (`health.schema`), so the hub and the APK go out together; until the phone updates it shows "Update Pulse" and keeps its changes queued.
- **Categories (also D45):** Ada's category names that Pulse lacks become Pulse categories (the direction most lines go); a stored Ada line with no category gets one when Ada names a matching category, never replacing one the user or Wren set. Wren sorts the rest with `finance.uncategorised` (grouped by payee) and `finance.categorise` (up to 500 at once, one undo).
- **Date:** 2026-12-15

## D48 · Garmin (and other watches) through Gadgetbridge, imported automatically
- **Pairing stays in Gadgetbridge.** Pulse never talks to the watch. The user turns on Gadgetbridge's database auto-export to a folder and links that folder once in Pulse (Workouts → Gadgetbridge → Link export folder; Android keeps a read-only grant).
- **Import:** while Pulse is open it checks the `Gadgetbridge` file every 15 min and reads it only when its size or time changed (same importer as the manual pick; nothing new means no batch). "Import now" also asks Gadgetbridge for a fresh export (`TRIGGER_DATABASE_EXPORT`, explicit package, needs its Intent API on).
- **Garmin data:** besides workouts and steps, daily figures go into `health_metrics` (schema v9, synced, seen by Wren in `health.day` and `wren_health_metrics`): resting HR, stress, body battery high/low, SpO2, respiratory rate, HRV last night, sleep score, intensity minutes, resting kcal, and minutes per sleep stage. Raw samples are not copied. Resting-HR and sleep tables no longer count towards workout heart rates.
- **Known limits:** undoing an automatic import lasts only until the export changes (the next read adds the rows back); sleep stages are stored by Gadgetbridge's raw code (`sleep_stage_<code>_min`) until a real export confirms which code is deep/light/REM/awake; nothing imports while Pulse is closed (WorkManager later); Gadgetbridge's Garmin support is marked experimental.
- **Date:** 2026-12-15

## D49 · Morning itinerary, Education link, day view
- **Itinerary:** `pulse-hub serve --itinerary 07:00` sends today's calendar as one notification at that time on the phone's clock (the end of quiet hours). Built from the synced calendar, no model. Skipped on a day with nothing booked; never sent twice (the title carries the date, "Today, Wed 16 Dec: 3 events"); not sent after 12:00 if the hub was down all morning. Wren's own scheduled messages (briefings, news, check-ins) come from Hermes's cron jobs through `reminders.create`.
- **Education:** a drawer section. The user's Vela Notebook address is a setting (`education.vela_url`, reaches the hub's device_settings) and opens in the phone's browser through the Kotlin plugin; the webview never loads it (CSP and nav guard unchanged). Only http(s) addresses without credentials are accepted. The exam tutor itself is a Hermes skill (`exam-tutor`), reached through Wren chat.
- **Day view:** Calendar opens on a Google-Calendar-style hour grid (overlapping events share columns, a red line at the current time); Today's schedule uses the same grid. Agenda and Month stay.
- **Date:** 2026-12-15

## D50 · Vela Notebook inside Pulse
- The user wants the notebook usable in the app, the way the Vela mobile app wraps Open WebUI, not handed to a browser (replaces D49's browser link).
- `NotebookActivity`: a separate native Android WebView screen. Pulse's own webview, CSP and nav guard are unchanged and never load the notebook. The notebook WebView has no JavaScript bridge to Pulse, no file:// or content:// access, and stays on the saved address's origin (scheme, host, port), so Open WebUI sign-in works there; any other link opens in the browser. Its file picker works, for adding sources.
- New network path outside Rust: only the user's own Vela address (their server, over NetBird), and only when they open it. Safe Browsing lookups and WebView metrics are switched off app-wide in the manifest.
- Known limit: downloads from the notebook page (exports) do nothing yet.
- **Auto-run tier (2026-12-17).** The owner chose it: like Claude Code, routine read-only work runs without a tap. `wren_ops::auto_ok` is true only when every step is `Logs`, `DiskUsage`, a restart, or a `Shell` command that passes `read_only_shell`: a short allowlist of read-only commands (`df`, `ls`, `systemctl status`, `journalctl` without follow or vacuum, `docker ps|logs`, `ip addr show` and the like; each plain command has its own flag allowlist, so file-reading options such as `du --files0-from` are refused, and `docker inspect`, `systemctl show|cat` and `ps` environment output are excluded because they can carry secrets), no shell metacharacters (no pipes, redirects, chaining, substitution, globs, quotes), ASCII only, at most 12 tokens, and dangerous flags refused (including getopt abbreviations such as `journalctl --fol`). Anything unclear is not auto. Why this is safe enough: Wren reads untrusted text, so what runs unattended can read but not change; restarts are limited by the root-owned restartable list that `wren-execd` still enforces with its walk checks, so a name not on the list is refused there. Everything else still needs a tap. An auto plan takes the same path as an approval (`answered_by = "auto"`, same `run_plan`, same execd call and outcome note), shows "Auto-run (routine)" on its card and sends no phone notification. The emergency stop blocks auto-runs: while it is on, they wait as normal cards. Off switch: omit `--auto-approve` (it is off by default).
- **Capri retired (2026-12-17).** Hermes `capri-approvals` MCP disabled; `capri-app`, `capri-filed`, `capri-execd.socket`, `capri-host-status` disabled. Kept: `capri-hostd-hermes` (host status for Wren) and `capri-mediad` (media monitor, still `transport: none`). Backup: `/srv/fast/backups/capri-retired-20261217T023319Z.tar.zst`.
- **Date:** 2026-12-16

## D51 · Wren approvals
- **Flow:** Wren files a fix plan with `ops.propose` (a card in the shared chat plus a phone notification); only the owner answers it, from Pulse (device token) or Vela (Open WebUI session of the owner, never an `sk-` API key). An approved plan runs once as root through `wren-execd` on a Unix socket; the outcome goes back to Wren as a hub note. Hermes's own approval and clarify prompts use the same cards. Spec: `docs/superpowers/specs/2026-12-16-wren-approvals-design.md`.
- **The hub is the approval authority.** `wren-execd` trusts any request from the allowed uid that carries a valid digest and an unused approval id; it cannot tell whether the owner really tapped Approve. Any process running as the owner's uid (the hub runs as the owner, R7) can therefore reach execd and run a plan as root. The boundary that matters is that Hermes runs as another user, outside the execd group. Upgrade: device-signed approvals (the phone signs the digest with a Keystore key, execd checks the signature), so a compromised hub alone cannot run anything.
- **The card text is the real guard for Shell steps.** The shell denylist (model units, `nvidia`, the stop flag) is best effort: a shell can always spell a name another way. What protects the owner is reading the exact command, shown verbatim with a red "runs as root, unrestricted" label. So the text must read as it runs: plans with control characters (except newline and tab), zero-width marks, bidi embeddings, overrides, isolates or marks, soft hyphens, line and paragraph separators, tag characters or a BOM in a shell command, summary or undo are refused (`wren_ops::validate`, checked again by execd); Hermes's prompts, which the hub cannot refuse, show those characters as `\u{XXXX}`. That is the whole guarantee: the plan text is checked, not what the executor prints back, so output shown on a card is untrusted text, and `ops.status` hands it to Wren capped, defanged and fenced as untrusted.
- **Unit restarts need the allowlist (R8).** `RestartUnit` runs only for names in the root-owned `/etc/wren-execd/restartable` (`[home-server]` and `[media-server]` sections), read on every request. The systemd dependency walk stays as defence in depth, because chasing the systemd graph with a denylist has no end. Anything else needs a Shell step. Containers had the same list until 2026-12-19 (see below).
- **One run at a time.** execd serves one connection at a time, so the hub queues plans and starts each plan's 22 min limit only once it holds the executor. When the hub stops waiting (timeout, cut-off reply, restart), the plan is stored as `failed` with "outcome unknown, check the executor ledger" in its result (the schema has no unknown state); the card shows "Outcome unknown" (decided from the result's `error` field only), `ops.status` reports the state as `unknown`, and Wren is told the outcome is unknown, never that it failed.
- **Fix first, report after (2026-12-19, the owner's request).** With `--auto-approve`, a routine plan runs without a tap and `ops.propose` returns its result in the same call (waits 90 s; a slower run reports in the chat). Routine: logs, disk usage, `inspect_container` (a fixed field set, never env, labels or the command line), a read-only shell command from the allowlist, alone or piped into at most two of `grep`, `head`, `tail`, `sort`, `uniq`, `wc` with no file operand, restarts of listed units, and restarts and updates of ordinary containers. Everything else still needs a tap, because Wren reads email and web pages: root without a tap must stay bounded.
- **Only Pulse and Vela ask.** A plan that needs a tap returns at once as `pending`, whichever client Wren is used from, and Wren is told to carry on and mention the card. It never runs without the tap. Every note and result names the host and the steps.
- **execd decides what is automatic.** The request carries `auto`. When it is true, execd itself checks every step before any of them acts: the routine rules above, the container's resolved name (not the typed one) against `wren_ops::needs_tap` and the optional root-owned `/etc/wren-execd/tap`, and at most 3 automatic restarts or updates per target in 24 h, counted in its ledger. If a tap would allow the plan it answers `needs_owner` without using up the approval id, and the hub turns the same plan into a card. A hub that claims `auto: false` is still trusted, as before. Before sending an automatic plan the hub asks execd for its protocol version; one that is missing or old gets nothing and the plan becomes a card. A ledger line that cannot be counted also means a card. Every command in the read-only allowlist has a list of permitted arguments, never a list of refused ones; automatic read-only steps stop after 30 s.
- **Containers: a tap list instead of an allowlist.** Databases, caches, auth, money, git, remote access and the like always need a tap (substring of the container, compose project or service name, so it errs towards asking); protected names are refused outright. Units keep the allowlist, because the systemd graph cannot be denylisted.
- **`update_container`.** One compose service: `pull`, `up -d --no-deps`, wait for running and healthy (90 s after the healthcheck's start period, 5 min at most), otherwise put the old image back. A replaced image is kept as `wren-rollback:<name>` and the one before it as `wren-rollback-previous:<name>`. Project, files and service come from the container's labels, each validated and passed as separate arguments. Refused for scaled services, images pinned to a digest, and containers whose network others share (recreating a VPN container cuts off its clients). An automatic update also needs every compose file and its parent directories to be writable only by root or a trusted account: on home-server the hub's own uid (the owner's sudo account), on the media server nobody else unless `--media-trust-uid` names one, since the same uid is another account there. A rollback restores the image, not data the new version migrated.
- **Monitor (`--monitor`, off by default).** Every 5 minutes the hub sends a read-only automatic plan to each host (no card): failed units, containers down with a non-zero code or unhealthy, filesystems 90% full. A new problem is one phone message and one turn for Wren; it clears after two clean checks. A host that fails two checks in a row (ssh, docker or execd down) is one alert, and its return another. Problems there at the first check are summarised once and left alone.
- **One card per problem (2026-12-19, the owner's request).** Finding a cause used to take a card per file read. Now: (1) `AllowReading`: one tap lets Wren use `read_file`, `search_file`, `list_dir` and `find_files` on that host for 60 minutes. The hub files that card itself the first time a plan needs to read. execd keeps the permission in its ledger, gives it only for a plan the owner tapped, and checks it on every automatic read. (2) A plan that only looks but cannot run is refused with a hint, never filed. (3) The same plan is never filed twice while its card waits. (4) Shell steps that have a structured form (`cat`, `sed -n`, `grep`, `systemctl restart`) are rewritten when that makes the whole plan routine.
- **What reading may open** (`wren_ops::look`): only under /etc, /usr/local, /usr/lib, /opt, /srv, /var/log, /var/lib and /run/systemd, never a path that names secrets, keys, backups, finance, mail or Wren's own parts, nor database and document files. execd judges the path the kernel reports for the opened descriptor, so links and races do not help. Values after names like `password=`, password hashes and long random strings are hidden, over the whole file (its first 4 MB) before lines are taken or searched, so a search cannot be used to guess them. This is a second line: a secret in an oddly named field can still show, which is why reading needs a tap at all. The permission is per host, not per conversation.
- **Saved fixes.** A plan may end with `AutoFix {target, steps}`, shown on its card as "FROM NOW ON, whenever ... fails again". It is saved in execd's ledger only when the steps before it worked. Later exactly those steps run without a tap, only while execd itself sees the target failing (a unit that failed or keeps restarting; a container that crashed or is unhealthy), and at most 3 times in 24 h, together with its automatic restarts. The monitor runs them as soon as it sees the trouble. `ops.saved_fixes` lists them, `ops.forget_fix` drops one. The patch itself is not repeated; Wren is told to save only what helps next time. `ops.propose` refuses a fix that does not answer `if_it_happens_again` (steps, or "no"), because the local model skipped it when it was only described. An update cannot be saved: its compose files may have changed since.
- **The restartable list binds automatic restarts only.** The owner's tap on a `RestartUnit` for another unit runs it (before, it was refused and Wren had to file a shell step, which had fewer checks). Protected and core units stay refused.
- **Executor post-checks** exist only for `update_container`; a restart reports its exit code, and Wren checks with a follow-up plan.
- **Media server root.** Steps there run as `ssh … sudo -n timeout …`. A sudo grant for `timeout` is full root for that SSH key, since `timeout` runs any command. Mitigated by `restrict,from=<home-server's NetBird address>` on the key in `authorized_keys` (set at deploy).
- **Date:** 2026-12-16

## D52 · Wren's chats are summed up and cleared every night
- **Choice:** `pulse-hub serve --daily-reset 04:00` (the phone's clock, inside quiet hours). Wren writes a summary of everything said since the last reset, the hub keeps it as a note in the folder "Wren daily", and then the chats are cleared and the Hermes sessions end. The next chat starts with the last summary.
- **Nothing is cleared without a summary.** A failure is tried again every 10 minutes until 07:00, then the next night. 
- **Shared memory (`--shared-memory`):** Wren stores the summary with one `memory_store` call (memgw, which Vela reads too), before the chats are cleared. No tags: Hermes's memgw plugin sends them as a string and memgw wants a list (HTTP 422). The hub ends that run as soon as the call has worked or failed, because in the first trial Wren went on to `memory`, which edits its own `MEMORY.md`. After three failures the note has to do.
- **Stays:** pinned chats, cards that wait for an answer (they expire after 24 hours), and a chat Wren is working in. Cleared messages are soft-deleted.
- Money, health data and secrets are kept out of the shared memory, because other assistants read it. That is an instruction to the model, not a filter.
- The summary run may use no tool and the storing run only memory tools; the hub stops a run that uses another one. The record is fenced as data, and leaves out logs and command output. Stopping comes after the call has started, so this limits a run and doesn't jail it.
- A phone that was away is told on reconnecting what was cleared, so release 58 needs no update.
- Shortcut: a record over 90 KB loses its oldest messages.
