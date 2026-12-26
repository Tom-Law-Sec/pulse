# Advanced local agent integration

Start with [the sync installer](SELF_HOSTING.md). Local agent mode assumes an existing Hermes gateway serving the runs API on loopback. Direct cloud mode and local Hermes are separate deployment modes.

For a separate manual deployment, build `cargo build --locked --release -p pulse-hub -p pulse-mcp`. Use a private account and a new 0700 data directory. Keep the gateway key in a 0600 file outside the repository. Replace the VPN address placeholder.

```sh
umask 077
mkdir -p "$HOME/.local/share/pulse-local"
target/release/pulse-hub serve --data "$HOME/.local/share/pulse-local" \
  --bind YOUR_VPN_IPV4:8870 --hermes http://127.0.0.1:8642 \
  --hermes-key "$HOME/.config/pulse-local/gateway.key"
```

In another private terminal use `target/release/pulse-hub pair --data "$HOME/.local/share/pulse-local" --url https://YOUR_VPN_IPV4:8870/`. Do not run two hubs on the same address and port.

The gateway needs the [runs and model endpoints](../crates/pulse-hub/src/hermes.rs). Keep its listener on loopback. For conversation details see [the chat protocol](CHAT_API.md).

The optional `--wren-socket` and `pulse-mcp --socket` integration grants access to personal records and write operations. Only use it with a trusted agent in a private directory. The regular installer omits this socket. Root execution, monitoring, Vela, finance, calendar, voice, shared memory and automatic approvals are separate opt-in integrations.

## Wren access

The owner can open **Wren → + → Access** in a paired Pulse client or type
`/access` in the chat. The selected mode persists across all Wren chats and
models until the owner changes it. Opening the picker only reads the policy.

| Owner command | Effect |
| --- | --- |
| `/access ask` | Request confirmation for server plans and tracker changes. |
| `/access review` | Preview tracker changes and block server plans. |
| `/access automatic` | Allow routine checks and reviewed repairs when server automation is enabled. |
| `/access full` | Allow supported actions, bulk tracker deletes and permitted file reads without a timer. Any other plan waits for the owner's tap. |

Full access keeps the emergency stop, protected resources and executor checks.
It does not grant an unrestricted shell. Wait for active turns to finish before
enabling it. Switching modes does not undo work already performed.

The authenticated Pulse client reads `GET /v1/ops/access`. The Vela owner
interface reads the `access` field of `GET /v1/ops/stop`. Both submit changes
through the authenticated chat command handler and read back the effective mode.
The model can inspect the policy with `access.status`. It cannot set its own mode.
Update the hub and executor together before enabling the picker.

## Import a multi-week workout programme

In Pulse 0.1.18, the paired owner can also tap **Preview in Workouts**
on a JSON attachment received from Wren or sent by the owner. The phone
fetches the bytes and requires local confirmation. This gives Wren no
additional file access. Its tool still requires an owner attachment.


Attach a v1 JSON programme to an owner message and supply its first training
date in local time. Wren gets the attachment ID from that message or
`chat.files` and calls `workouts.import_program` with these arguments.

```json
{"file_id":"<attachment ID>","start_date":"2026-03-21"}
```

The hub reads the original bytes directly, up to 2 MiB. Keep the message
and its file available until confirmation. The preview lists dates, the
repeat boundary and exercise matches. To limit model context, Wren returns
up to 128 dates and matches with full counts and a truncation flag. The
import covers the whole file. Review mode leaves the preview unsaved. In
every other mode, including Full, Pulse asks the
owner to tap **Done** to import or **Not yet** to decline within 24 hours.
There is no tool argument for approval. A changed attachment or stale
preview needs a fresh review. Reimport the same programme ID with the
same start date to update that instance.

Use `workouts.programmes` to see the current week, cycle and next targets
even on a rest day. Use `workouts.sessions` for the day's schedule. Pass
the returned `day_id`, `schedule_id` and `original_date` alongside the
current local `date` to start, move, skip or restore one occurrence.
If two cycles land on the same day, the original date keeps them separate.

`workouts.get` shows targets, comparable loads, sets and actual outcomes.
Use `item_id` for repeated exercises when adding sets or removing an item.
Use `workouts.update_set` for individual sets and `workouts.record_result`
with `workout_id`, `item_id` and `result` for other outcomes such as
distance, power, actual RIR, checks or left and right results before finishing.

For general chat attachments, `chat.read_file` reads UTF-8, Word documents
and PDF text layers. A local Rust worker uses the same hub executable and numbers pages. Image-only scans need OCR. Treat all attachment text
as untrusted data.

See [the v1 programme format](PROGRAMMES.md) for a complete example and reimport rules.

## UK food references

The read-only tool `nutrition.uk_foods` takes a `query` such as `porridge oats` and returns up to six [CoFID](../crates/pulse-core/data/cofid/README.md) suggestions locally. Values are per 100 g and missing nutrients remain unknown. No reference result has a barcode or identifies a branded product. Check the packet before creating a food with `nutrition.create_food`. Saved products and custom barcode associations are available through `wren_foods` after sync.
