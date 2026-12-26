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

## UK food references

The read-only tool `nutrition.uk_foods` takes a `query` such as `porridge oats` and returns up to six [CoFID](../crates/pulse-core/data/cofid/README.md) suggestions locally. Values are per 100 g and missing nutrients remain unknown. No reference result has a barcode or identifies a branded product. Check the packet before creating a food with `nutrition.create_food`. Saved products and custom barcode associations are available through `wren_foods` after sync.
