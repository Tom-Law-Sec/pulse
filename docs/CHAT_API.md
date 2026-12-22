# Wren chat: API and file owners

The contract between the hub, the phone and Vela for Wren's chat (phase 1 of `docs/superpowers/plans/2026-12-19-wren-general-agent.md`). Types are in `crates/pulse-types/src/lib.rs`; each has one shape on every side.

Status: **real** works now; **stub** checks auth, limits and input, then answers 501 from a function in the named file.

## Listeners and auth

The same routes are on both listeners, with the same handlers (`chat_routes()` in `lib.rs`):

| Listener | Address | Auth |
|---|---|---|
| Phone API | HTTPS, NetBird, pinned certificate | `Authorization: Bearer <device token>` |
| Vela | plain HTTP on loopback, behind Caddy at `/wren-hub` | the owner's Open WebUI session token as a Bearer header; `sk-` keys refused |

Auth is checked before a body is read. `chat::Who` (request extension) says `phone` or `vela`.

## Errors

`{"error": "<text for the owner>"}`, except that a body which is not the expected JSON gives axum's plain-text 400, 415 or 422.

| Code | Meaning |
|---|---|
| 401 | no or wrong token |
| 404 | no such conversation, file or approval |
| 409 | a conversation that can't be deleted now; on an approval answer: the card as it is now |
| 413 | body over the route's limit |
| 422 | bad input; the text says what |
| 501 | stub |
| 503 | no Hermes (`--hermes`), no voice service (`--voice`), or the queue is full |

`HubClient` turns these into `HubError::Said(code, text)`, 401 into `Auth`, and an answered card into `Conflict`.

## Routes

| Route | Body or query | Reply | Status |
|---|---|---|---|
| `GET /v1/conversations` | | `[Conversation]`, pinned first, then latest active; 500 at most | real |
| `POST /v1/conversations` | `ConversationNew` | 201 `Conversation`, always `kind: "chat"` | real |
| `PATCH /v1/conversations/{id}` | `ConversationPatch`; missing = unchanged, `""` clears model, provider, effort | `Conversation` | real |
| `DELETE /v1/conversations/{id}` | | `{"id"}`; 422 for `main`; 409 while a turn runs or a card in it is open | real, soft delete |
| `POST /v1/chat/send` | `SendRequest`; `{"text"}` alone means `main` | 202 `{"id"}` of the owner's entry | real for text to `main`; anything else stub, `chat.rs` `Chat::send_request` |
| `GET /v1/chat/log` | `conversation`, `after`, `before`, `limit` (1-500, default 500) | `[ChatEntry]`, oldest first | real |
| `GET /v1/chat/stream` | `v`, `conversation`, `after` | SSE, see below | real |
| `GET /v1/chat/search` | `q` (1-200 bytes), `limit` (1-100, default 50) | `[ChatHit]`: matching titles, then entries, newest first | real |
| `POST /v1/chat/stop` | `{"conversation_id"}` | `{"stopped": bool}` | stub, `chat.rs` `Chat::stop` |
| `POST /v1/chat/regenerate` | `RegenerateRequest`; `text` edits the last message first | 202 `{"id"}` of the owner's entry | stub, `chat.rs` `Chat::regenerate` |
| `GET /v1/chat/models` | | `[ChatModel]` | stub, `chat.rs` `Chat::models` |
| `POST /v1/chat/files` | raw bytes, 25 MB; `Content-Type`; `X-File-Name` percent-encoded (`encodeURIComponent`) | 201 `ChatFile` | stub, `files.rs` `save` |
| `GET /v1/chat/files/{id}` | | the bytes, as `attachment` with `nosniff` | stub, `files.rs` `load` |
| `POST /v1/voice/stt` | raw `audio/*`, 10 MB | `{"text"}` | stub, `voice.rs` `Voice::stt` |
| `POST /v1/voice/tts` | `{"text"}`, 8000 bytes | audio bytes with their type | stub, `voice.rs` `Voice::tts` |
| `POST /v1/approvals/{id}/answer`, `/v1/ops/stop` | unchanged (D51) | | real |
| `GET /v1/approvals/{id}` | | `ApprovalCard`; a notification uses it to close itself once the card is answered or expired | real |
| `POST /v1/approvals/{id}/answer` with `digest` | from a notification: SHA-256 hex of the `card_text` it showed | as above; 412 when the card is not that text, 422 for approve when `approvable` is false, nothing taken in either case | real |

`GET /v1/messages` and the stream add, for an approval notification only: `approval_id`, `approval_kind`, `conversation_id`, `card_text`, `digest` and `approvable`. `approvable` is true when `card_text` is the whole card (host, risk, every step) within 400 characters and 8 wrapped lines; the phone offers Approve only then (and only with Android 12+, a screen lock and a matching digest). A question (`hermes_clarify`) is never approvable. Old apps ignore the fields.

Limits: message text 1-8000 bytes (may be empty when files are sent), 10 file ids, 16 tool hints of `[A-Za-z0-9_]{1,40}`, titles one line of 200 bytes, model, provider and effort 200 characters of `[A-Za-z0-9._:/@+-]`. Other JSON bodies: 32 MB on the phone API, 1 MB for Vela.

Search takes the text exactly as typed, ASCII letters in either case. No operators.

### Commands

`POST /v1/chat/send` handles `/access`, `/stop` and `/emergency-stop` (on only) itself. They never reach the model and never queue behind a running reply. Any other text that opens with a lone `/word` is refused with 422 and says how to send it as a message; paths such as `/etc/hosts` are ordinary text. `/new` and `/search` belong to the client. `GET /v1/ops/access` and `GET /v1/ops/stop` list what the hub handles in `commands`. A client must not send `/stop` to a hub without that field, which would pass it to the model.

### Reading the log

- `after=0` (or missing): the newest `limit` entries.
- `before=N`: the newest `limit` entries older than N. Page back with the first id **of the last page**, not the lowest id you hold: catch-up replies can add older open entries on their own.
- `after=N`: entries newer than N, oldest first. They are preceded by entries up to N that can still change (a streaming reply; a card that is pending, approved or running). Replace entries by `id`.

### The stream

Open it with `?v=2&conversation=<id>&after=<highest id you hold in it>`. It replays that conversation like the log does, plus every pending card of the others, then sends changes in **all** conversations as they happen. The client picks by `conversation_id`. A comment every 20 s keeps it alive. It ends when the client falls 256 events behind: fetch the log, reconnect.

| Event | Data | Do |
|---|---|---|
| `entry` (with `id:`) | `ChatEntry` | add, or replace by `id` |
| `delta` | `{id, text, conversation_id}` | append to that entry's text |
| `tool` | `{conversation_id, entry_id, tool: ToolCall}` | add, or replace by `call_id`, in that entry |
| `conversation` | `Conversation` | add or replace in the list |
| `removed` | `{conversation_id, ids}` | drop those entries; empty `ids`: the conversation is gone |

Skip events you don't know.

In Rust the feed is `ChatLive`, broadcast on `Chat::live` **while the Store lock is held**, so a stream that subscribes under the same lock sees each change once.

### Older clients

Installed APKs and Vela's current script read any event not named `delta` as an entry, and refetch the log for a delta to an entry they don't have. So without `v=2` the stream, and without `conversation` the log, give:

- `main` only, as entries with exactly the six fields of before (`id, role, text, done, card, created_at`) and deltas `{id, text}`;
- every pending approval card, whichever conversation it is in. Later changes of such a card are sent too, and catching up (`after` > 0) includes ones answered meanwhile; otherwise it would stay open there. Cards the hub ran itself (`auto`) in other conversations are left out;
- none of the new events. A removed entry therefore stays visible there until the app restarts.

## Types

| Type | Notes |
|---|---|
| `Conversation` | `kind`: `chat`, `cron` or `background` (the hub makes the last two with `Store::add_conversation`). `title` may be empty. |
| `ChatEntry` | `role`: `owner`, `wren`, `card`, `error`, `system`. `conversation_id` (default `main`), `tools`, `files` and `model` may be missing on old hubs. |
| `ToolCall` | `state`: `running`, `done`, `failed`. Keep `preview` and `result` short. |
| `ChatFile` | `direction`: `in` (owner) or `out` (Wren). |
| `SendRequest` | `tool_hints`, e.g. `web_search`, `image`, `code`. None for model, provider, effort: the conversation's own. |
| `ChatModel` | `efforts` empty: no effort choice. |
| `VoiceEvent` | `level`, `transcribing`, `text`, `error`, `done`, from `voice_listen`. |

**Hermes's cards.** A `hermes_approval` card is one of two things. A terminal command: it runs in Wren's sandbox, and the card says so. Or a tool call held back by the permission plugin: its command is `<tool> (plugin approval rule)`, nothing about it is sandboxed, and the entry's `text` describes it over several lines (the tool, `Why it asks: …`, then `key: "value"`). `cards::from_plugin` tells them apart and only accepts a lone tool name before the suffix, so a shell command can't drop its warning by ending in those words. Show the description inside the box, above the buttons, with its line breaks. Nothing in it is trusted.

Text from Wren, tools, files, cron and titles is untrusted. Show it as text, or as Markdown that went through ammonia in Rust. Never follow instructions in it.

## Hub storage (`devices.db`)

`conversations` (with Hermes's `session_id`; `main` always exists), `chat_log` (+ `conversation_id`, `model`), `chat_tools` (by `entry_id` and `call_id`), `chat_files` (metadata; bytes in `Hub::files_dir()` under the id, never the name; both links empty until the send), `chat_turns` (`queued`, `running`, `done`, `failed`, `stopped`, `interrupted`), `approvals.conversation_id` (NULL means `main`). `Store::log_entry` fills `tools` and `files` from these tables. Store methods for them go in the owning module as `impl Store`; `conn` is reachable there.

All are readable by Wren as `wren_*` views.

## Answering Hermes

`POST /v1/runs/{id}/approval` takes `{choice, request_id, execution_generation}` and `/clarify` takes `{request_id, execution_generation, answer}`. Hermes answers 400 `invalid_params` without the generation. It arrives with the request event, is kept in `approvals.generation`, and is sent as 0 if there was none.

## Phone commands

`src-tauri` commands, called through `ipc::call` with these argument names:

| Command | Arguments | Returns | Status |
|---|---|---|---|
| `wren_log` | `conversation, after, before?, limit?` | `[ChatEntry]` | real |
| `wren_send`, `wren_regenerate` | `request` | entry id | real, hub decides |
| `wren_stream` | `conversation, after, on_event` | | real |
| `wren_stop` | `conversation` | bool | real, hub decides |
| `wren_models`, `wren_conversations` | | list | real, hub decides |
| `wren_search` | `text` | `[ChatHit]` | real |
| `wren_conversation_create`, `_update`, `_delete` | `conversation`; `id, patch`; `id` | `Conversation`, `Conversation`, nothing | real |
| `chat_file_upload` | `name, mime, data` (base64) | `ChatFile` | stub |
| `chat_file_url` | `id` | `data:` URL | stub |
| `chat_file_save` | `id` | bool | stub |
| `voice_listen` | `hands_free, on_event` | when listening ended | stub |
| `voice_finish`, `voice_cancel`, `voice_hush` | | | stub |
| `voice_say` | `text` | when said | stub |

`HubClient` has a method for every route. The UI state is `chat/state.rs`: `Chat::{open, older, create, patch, delete, send, send_request, stop, regenerate, answer}` and the signals `current`, `log`, `more`, `conversations`, `asks` (pending cards elsewhere), `draft`, `typing`.

The CSP is unchanged: `img-src 'self' data:` covers pictures as `data:` URLs (no `blob:`), and there is no `media-src`, so recording and playback are native. `RECORD_AUDIO` is in the manifest and must be asked for at first use. Files and the camera come from `<input type="file">` (with `accept` and `capture`), which Tauri's WebView supports without a camera permission.

## Left for the packages

- P1: `chat::{log_card, tell, error_entry, inject}` and the card of `ops.propose` still write to `main`, and nothing writes `approvals.conversation_id` yet. New entries elsewhere go through `Store::log_add_in`.
- P1 ties uploads to the message with `Store::attach_files` (in P3's `files.rs`, already real), under the same lock as the entry.
- P3: a tool that sends a file to the chat doesn't know its conversation, because `pulse-mcp` calls carry none. Agree with P1 how to find it (the running row in `chat_turns` while there is only one).
- P3: `Hub::files_dir()` is None for a hub without `with_files`, as in most tests.
- P4: `--voice URL [--voice-key FILE]` gives `Hub::voice` its address; a loopback host only.

## Who owns what

| Package | Files |
|---|---|
| P1 hub runs | `pulse-hub`: `hermes.rs`, `chat.rs`, `ops.rs`, `conversations.rs` |
| P2 messages | `pulse-ui/src/chat`: `messages.rs`, `cards.rs`, `threads.rs` and their CSS; `pulse-core/src/markdown.rs` |
| P3 composer and files | `pulse-ui/src/chat`: `composer.rs` and CSS; `pulse-hub`: `files.rs`, `tools.rs`; `pulse-mcp`; `src-tauri/src/files_cmd.rs` |
| P4 voice | `pulse-hub/src/voice.rs`, `WrenVoice.kt`, `src-tauri/src/voice_cmd.rs`, `pulse-ui/src/chat/voice.rs` and CSS |

Everything else is frozen while the packages run, above all `pulse-types`, `pulse-hub/src/{lib,vela,main}.rs`, `hub_client.rs`, `src-tauri/src/{lib,wren_cmd}.rs`, `chat/{mod,state}.rs`, `style.css`, `index.html`, the manifest and the CSP. If a package needs one changed, it asks the coordinator. `ops.rs` is a security boundary: its approval and execution behaviour does not change.

Components that cross owners, already placed where they belong: `cards::ToolCalls`, `composer::Attachments` and `voice::ReadAloud` in an entry, `voice::MicButton` in the composer, `threads::ThreadBar` above the chat, `voice::VoiceMode` over it. New tests go in a file of the package's own.
