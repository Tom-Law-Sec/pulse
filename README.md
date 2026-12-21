# Pulse

A local-first personal tracker for Android: habits, notes, finance, workouts, nutrition and calendar. Everything stays on the phone. There are no accounts, analytics, crash reports or cloud backend. The only outbound connections are your Nextcloud server, `world.openfoodfacts.org` for barcode look-ups, and the exercise media pack when you ask for it.

This is a test build, not a production release. Background is in `docs/PLAN.md`, `DECISIONS.md` and `docs/ARCHITECTURE.md`. `FINAL_REPORT.md` lists what works and what still needs checking by hand.

## Prerequisites (Windows 11, as used for development)

- Rust stable (edition 2024) with targets:
  `rustup target add wasm32-unknown-unknown x86_64-linux-android aarch64-linux-android`
- Tauri CLI and Trunk: `cargo install tauri-cli --version "^2" --locked` and `cargo install trunk --locked`
- JDK 17+ (Android Studio's bundled JBR works).
- Android SDK with platform 36, build-tools, platform-tools, emulator and **NDK 30.0.16248370**. Keep cmdline-tools at **v19**: newer "Android CLI" releases collect usage data.
- Environment variables (PowerShell; adjust the paths):

```powershell
setx ANDROID_HOME "$env:LOCALAPPDATA\Android\Sdk"
```

```powershell
setx NDK_HOME "$env:LOCALAPPDATA\Android\Sdk\ndk\30.0.16248370"
```

On Debian (the later build host) the same tools apply; `scripts/check.sh` is portable.

## Build and run

Quality gates (format, clippy with warnings as errors, all tests, licence list up to date):

```powershell
bash scripts/check.sh
```

Debug APK for the x86_64 emulator. Redirect the output to a file; piping it hangs because the Gradle daemons keep the pipe open:

```powershell
cargo tauri android build --debug --apk --target x86_64 > build.log 2>&1
```

Install on the emulator (`Pulse_S23`, android-36 google_apis x86_64):

```powershell
adb -s emulator-5554 install -r src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
```

Live reload during development: `cargo tauri android dev`.

**Physical phone (arm64):** build with `--target aarch64` and install with `adb -s <phone-serial> install -r <apk>`. USB debugging must be on. Debug builds can talk to plain `http://` only on `127.0.0.1`, `localhost` and `10.0.2.2`; everything else must be `https://`.

## First launch and demo data

A new install is empty. Today offers **Load demo data**; Settings → Data has the same button. Demo data loads only into an empty app, so it never mixes with your own. While it is loaded the calendar account can't be connected. **Remove demo data** clears the app.

To get a demo database file on the desktop (for timing or inspection):

```powershell
cargo run -p seed-demo -- demo.db --filler-notes 2000
```

## Connect Nextcloud (calendar)

1. In Nextcloud's web UI: avatar → **Personal settings → Security → Devices & sessions**. Enter a name such as "Pulse" and choose **Create new app password**. Copy the password.
2. In Pulse: Today → Settings (gear) → **Nextcloud calendar**. Enter the server URL (e.g. `https://cloud.example.org/remote.php/dav/`), your username and the app password, then **Save and test**.
3. If your server uses a certificate from your own CA, paste the CA certificate (PEM) in the same screen.
4. Choose which calendars to show and which one new events go to. Pull down on the calendar, or tap the sync button, to sync. The **Sync log** shows each run and any conflicts.

The app password is stored only in Android Keystore-backed storage. It is never written to the database, logs or backups.

## Pair with Wren's hub (optional)
`pulse-hub` runs on your server and keeps a copy of your Pulse data for Wren. Pulse reaches it only over NetBird, and only once paired.
1. On the server, run `pulse-hub pair`. It prints a QR code that works once, for 10 minutes.
2. In Pulse: Settings → Wren hub → **Scan pairing code** (or paste the `pulse-hub:1?…` line).
3. Pulse syncs at start, every 5 minutes while open, and with **Sync now**. If the hub can't be reached, Today shows "Wren offline · last synced …".

`pulse-hub devices` lists paired phones; `pulse-hub revoke <id>` cuts one off. Unpairing in the app keeps the phone's data.
For development, run a local hub with `cargo run -p pulse-hub -- serve --data <dir> --bind 127.0.0.1:8870` and pair the emulator with `cargo run -p pulse-hub -- pair --data <dir> --url https://10.0.2.2:8870/`.

## Import from Gadgetbridge

1. In Gadgetbridge: **Settings → Data management → Export DB** (or turn on auto-export). This writes a file named `Gadgetbridge` (or a zip) to the phone.
2. In Pulse: Health → Workouts → **Import from Gadgetbridge**, pick the file, check the preview, then import. Importing the same file again adds nothing.

## Bank CSV import

Finance → import icon → pick the CSV. Map the columns, check the preview and import. Re-importing the same file skips rows already imported. A batch can be undone from the **Imports** list on the Finance screen.

## Backup and restore

Settings → Data:
- **Back up** saves the whole database to a file you choose. The file is not encrypted.
- **Restore…** checks the file, shows what it holds and asks for confirmation. A safety copy of the current data is kept on the phone first (the newest three are kept).
- **Delete all data…** needs `DELETE` typed. It never deletes anything on your Nextcloud server.

## Tests

- All tests: `cargo test --workspace` (part of `scripts/check.sh`). The CalDAV suite runs against `tools/caldav-mock`, a small in-memory server.
- Run the mock by hand for the emulator: `cargo run -p caldav-mock -- 5232`, then use `http://10.0.2.2:5232/dav/`, user `demo`, password `demo-app-password`.
- Opt-in live tests (marked `#[ignore]`, never run by default). Credentials come only from the environment; never write them to a file:
  - CalDAV: `PULSE_CALDAV_URL=… PULSE_CALDAV_USER=… PULSE_CALDAV_PASS=… cargo test -p pulse-core --test caldav_sync -- --ignored` (optional `PULSE_CALDAV_CA` with a PEM path).
  - Open Food Facts: `cargo test -p pulse-core --test off_http -- --ignored`.
- Fixtures: `fixtures/` holds synthetic data and is committed. Real exports go in `private-fixtures/`, which is gitignored and must never be committed.

## Manual test checklist

Run on the emulator after a fresh install, unless marked "phone".

**General**
- [ ] First launch shows the Welcome card. Load demo data: every tab has content. Remove demo data: the app is empty again.
- [ ] Kill and reopen the app: data is still there.
- [ ] Settings → Theme: System, Dark and Light all apply at once and survive a restart.
- [ ] Android back gesture closes sheets first, then goes back a screen.

**Habits**
- [ ] Create a daily check habit, a 3×/week habit and an amount habit. Tick today; the heatmap and streak update.
- [ ] Open a habit, tap a past day on its heatmap and log it; the streak recalculates.
- [ ] Error path: save a habit with no name: the field shows an error.

**Notes**
- [ ] Create a note with markdown, a `[[wiki link]]` and a tag. Search finds it with a snippet.
- [ ] Link it to a habit, a workout and a calendar event; each of those screens lists the note.
- [ ] Export all notes to a zip.

**Finance**
- [ ] Choose the currency. Add an expense with the keypad; the month summary updates.
- [ ] Import `fixtures/csv/semicolon_comma_dmy_bom.csv`, then import it again: 0 new rows. Undo the batch.

**Workouts and Health**
- [ ] Paste a program, preview, save, schedule it. Start today's session, log sets, finish with a feel score.
- [ ] A program with a CARDIO section gives a cardio day, logged by duration and feel.
- [ ] Import the Gadgetbridge fixture twice: the second import adds 0 rows.
- [ ] Download the exercise media pack (shows size first; can cancel).

**Nutrition**
- [ ] Add a food by manual barcode entry (live Open Food Facts look-up) and by custom entry. Rings update.
- [ ] **Phone:** Scan with camera on a real product barcode: the number is filled in and looked up. Close and Back return to Add food. Denying the camera permission shows a clear message.
- [ ] **Phone (S23):** open the sidebar by swiping from the left edge, and check that the system back gesture still works.
- [ ] With "Remove animations" on, Wren shows still frames everywhere (Today, sidebar, chat).
- [ ] Error path: airplane mode, look up a barcode: a clear offline message, nothing saved.
- [ ] (phone) Camera barcode scan. Not built: waiting for approval of the scanner plugin (D5).

**Calendar**
- [ ] With the mock server: connect, sync, create, edit and delete an event. Stop the mock, create an event: the offline banner and "Not synced" badge appear. Start the mock and sync: the event is sent.
- [ ] (real Nextcloud over the VPN) the same, then check the events in Nextcloud's web calendar.
- [ ] Edit an event in Nextcloud and in Pulse, sync: the Sync log shows the conflict and the kept version.

**Data**
- [ ] Back up to a file, add a note, restore the backup: the note is gone and a safety copy exists.
- [ ] Error path: restore from a file that isn't a Pulse backup: "That file isn't a Pulse backup."
- [ ] Delete all data with `DELETE`: the app is empty; the calendar password is gone.
- [ ] Restore a backup that has a calendar account, after Delete all data: Calendar shows "Calendar password needed" with Enter password; Sync now says the password is needed. After entering it, sync works.

**Wren hub**
- [ ] Pair by pasting the code: status shows Connected; a note made on the phone appears in the hub (and one made on the hub appears in Pulse).
- [ ] **Phone:** pair by scanning the QR from `pulse-hub pair`.
- [ ] Stop the hub: within 5 minutes (or Sync now) Today shows "Wren offline · last synced …" and Wren sleeps. Start it: the banner goes.
- [ ] `pulse-hub revoke` the phone: the next sync says to pair again. Unpair keeps local data.
- [ ] **Phone:** after pairing, a silent "Wren · Connected" notification appears (channel "Wren connection"; long-press it to minimise).
- [ ] `pulse-hub notify "Did you stretch?" "Ten minutes counts."`: a check-in from Wren arrives within seconds, with Done / Not yet / Reply.
- [ ] `pulse-hub notify --kind reminder "Dentist" "15:30"`: a reminder, with Done / Snooze 1h / Reply. Snooze brings it back after an hour.
- [ ] Reply inline: your answer shows under Wren's message.
- [ ] **Phone:** Settings → Wren hub → Allow in background; lock the phone for 30 min, then notify: it still arrives (within 15 min at worst).
- [ ] **Phone:** reboot: the connection notification comes back without opening Pulse.

**Accessibility**
- [ ] TalkBack: tabs, habit check buttons, icon buttons and the heatmap are announced with names.
- [ ] Android font size at the largest setting: text scales and nothing important is cut off.
