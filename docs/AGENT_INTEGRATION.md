# Pulse ↔ Wren: agent integration

Wren is the user's agent on `home-server`. The first part below is what is built (Part A, D43, D44). The sections after "Original design" are the pre-v1 sketch, kept for history: Part A replaced the proposals inbox with direct writes plus undo.

## Built: Wren's access (Part A)

Rule: Wren can see and use every piece of non-secret data. A gap is a top-severity bug (CLAUDE.md → Wren).

```
phone (Pulse) ──HTTPS, pinned, NetBird──► pulse-hub ◄──Unix socket── pulse-mcp ◄──stdio── Hermes (Wren)
                                             │
                                             └──CalDAV──► Nextcloud (the hub's own account file)
```

- **Data path.** The phone syncs every synced table to `hub.db` (D41) within ~3 s of an edit and every 10 s while open (that pulls Wren's writes too). Offline edits go out on reconnect. After a sync it sends its non-secret settings, time zone and display preferences to `device_settings`. Calendars reach the hub through its own CalDAV sync (D43).
- **Tools** (`crates/pulse-hub/src/tools.rs`; `tools/list` gives each one's schema):
  - Read anything: `pulse.schema`, `pulse.query` (SQL over `wren_*` views, see `docs/DATA_MODEL.md`), `search_everything`.
  - Typed reads: `today_overview`, `habits.list/get`, `todos.list`, `notes.search/get`, `calendar.range`, `workouts.history/get/sessions`, `health.day`, `nutrition.day`, `finance.month/categories/dashboard/uncategorised`, `notifications.history`, `actions.list`.
  - Writes: `habits.log`, `todos.add/set_done/delete`, `notes.create/update/link/delete`, `calendar.create/update/delete`, `nutrition.log_meal/delete_meals/set_targets`, `workouts.add_session/skip_session/move_session/start/add_set/update_set/finish`, `finance.add_transaction/add_category/categorise/delete_transactions`, `reminders.create`, `actions.undo`.
  - Chat files: `chat.files`, `chat.read_file` (UTF-8 text and .docx), `chat.send_file` (25 MB; `pulse-mcp` cuts a big one into lines the hub takes).
- **Every result** carries `as_of` (the last phone sync), `generated_at` and the untrusted-data notice.
- **Write rails** (writes only; reads are never limited): `source = "wren"`, an `agent_actions` entry, undo for 24 h, a phone yes for deleting more than 3 items in an hour, no money movement.

### Deploying on home-server (needs the user's OK)

1. Build `pulse-hub` and `pulse-mcp` there (`nice`, limited `-j`).
2. Run `pulse-hub serve --wren-socket /run/pulse-hub/wren.sock --caldav ~/.config/pulse-hub/caldav.conf`. The socket is mode 0660; Hermes's user must be in the hub's group.
3. The user creates `caldav.conf` (mode 0600): `url=`, `username=`, `password=` (a Nextcloud app password), optional `ca_pem_file=`.
4. Add to Hermes's `mcp_servers`: command `pulse-mcp`, args `["--socket", "/run/pulse-hub/wren.sock"]`.

### Approvals: Wren's fixes on the servers (D51)

Wren proposes a fix plan with `ops.propose` and reads its state with `ops.status`; it can never approve, deny or stop anything (those are routes, not tools). A plan that is not routine becomes a card, which the owner answers in Pulse or Vela; an approved plan runs once as root through `wren-execd`, and the outcome comes back to Wren as a hub note, with command output fenced as untrusted. The emergency stop (Settings, or Vela) blocks every run.

The card text is the real guard: the shell denylist is best effort, so the owner must read each Shell step before approving. Plans with invisible or bidi characters are refused (Hermes prompts show them escaped), so the plan text reads as it runs. Output the executor prints back is untrusted text, on the card and in `ops.status` (which reports a lost outcome as state `unknown`). Routine plans (read-only commands, listed units, ordinary containers) run without a tap and return their result inline; execd enforces which those are. Automatic unit restarts need the root-owned allowlist. Reading files takes one tap per host and hour, and an approved fix can carry steps that run by themselves when the same thing fails again (`ops.saved_fixes`, `ops.forget_fix`). Details, limits and upgrades: D51 in `DECISIONS.md`.

### Known gaps (reported, not hidden)

| Gap | Why | What closes it |
|---|---|---|
| Wren chat history | The in-app chat is still the demo (D39); no real conversation is stored anywhere. | When chat goes through Hermes, store messages in a synced table. |
| App usage signals | Pulse records none (no analytics, by design). Wren sees sync times (`devices.last_seen_at`, `as_of`) and every timestamped row. | Add a local, synced usage table only if the user wants one. |
| Quiet hours, proactivity, trigger settings | Not built in the app yet. | Build them as settings; they reach `device_settings` automatically. |
| Calendar events on a phone without a Nextcloud account | Calendars meet at Nextcloud (D43). | Use the Nextcloud account, or sync events by UID (W3+). |
| Edits made while the app is closed, and Wren's writes reaching a closed app | Nothing syncs in the background; the open app syncs within ~3 s of an edit and pulls every 10 s. | A WorkManager sync job, or a "sync now" nudge on the message stream. |
| Wren can't change the phone's own settings (currency, Open Food Facts contact) | Settings are per device and don't sync (D41); Wren reads them in `device_settings`. | A hub → phone settings channel. |
| Open Food Facts lookups by barcode | The phone does them; the hub has no OFF access. | Wren adds foods with `nutrition.create_food`; give the hub OFF access only if wanted. |

## Original design (pre-v1, superseded where Part A differs)

## Principles

- **Opt-in.** Off by default. Turned on in Settings with a clear statement of what is shared.
- **VPN-only.** The phone talks to `home-server` only over the user's private VPN. There is no cloud relay and no public endpoint.
- **Read-only first.** Phase 1 shares data one way: phone → server. Writes come later (phase 2), limited and reviewable.
- **Same rules as the UI.** Every Wren write goes through the same `pulse-core` service methods as a UI write, with the same validation. Each is tagged `source = "wren"` in `change_log`.
- **No new HTTP from the webview.** All traffic stays in Rust, and the server's host joins the outbound allowlist only when sync is enabled.

## Phase 1: one-way snapshot sync (read-only)

The phone pushes; the server never pulls. The phone can be offline for days, and nothing listens on the phone.

1. After a change, or at most every N minutes while the app is open, the phone collects the `change_log` rows written since the last acknowledged sequence number.
2. For each entity touched, it serialises the current row using the existing `pulse-types` DTOs. These are the same structs the UI gets, so there is no second format to maintain.
3. It sends them as a batch, `POST /pulse/v1/batch`, over HTTPS to the VPN address of `home-server`. Soft-deleted rows are sent as deletions.
4. The server stores them in its own SQLite copy (Wren's read model) and acknowledges the highest sequence number it applied. The phone records that number.

Why `change_log`: every write already lands there in the same transaction (a CLAUDE.md convention). It is a complete, ordered change feed with no extra triggers.

What is excluded by default: note bodies, transaction notes and payees, and imported raw files (CSV, Gadgetbridge). Each is a separate opt-in toggle. Secrets never leave the secrets plugin.

## Auth

- **Pairing.** The server shows a one-time code; the user types it into Pulse. The phone then generates a random 256-bit token and stores it in `tauri-plugin-secrets`.
- **Requests.** Every request carries the token in a header. The server stores only a hash of it.
- **TLS.** The server's certificate is pinned at pairing, or a private CA is added as for CalDAV (D28).
- **Unpairing.** Revoking on either side ends sync. No accounts, no cloud identity.

## Phase 2: limited writes (later, needs the user's go-ahead)

- Wren proposes changes. Pulse never accepts remote writes blindly.
- **Proposals.** The phone fetches them (`GET /pulse/v1/proposals`). They appear in an in-app inbox. Each proposal is applied only when the user accepts it, through the normal service method with `source = "wren"`.
- **Low-risk kinds.** Some kinds can be pre-approved, but only by the user in Settings. Examples: "check off a habit", "add a to-do".
- **Never automatic.** Deletes, money and calendar changes are never auto-applied.
- **Reversible.** Every applied proposal is logged and can be undone, like CSV import batches.

## API surface Pulse already has

`pulse_core::Db` methods return `pulse-types` DTOs. See the Read API in `docs/DATA_MODEL.md`. Main reads:
- habits overview;
- notes list and search;
- finance month summary;
- nutrition day, health day and workout history;
- calendar range;
- insights.

## Open questions for the user

1. Which data should Wren see first? Proposal: habits, workouts and nutrition totals, then finance totals. Note bodies only if asked.
2. Push interval when the app is open (proposal: 15 min) and whether to also push on app close.
3. Server side: a small Rust service next to Wren, or does Wren read the SQLite read model directly?
4. Retention on the server, and whether the server copy should be encrypted at rest.
