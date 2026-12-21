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
