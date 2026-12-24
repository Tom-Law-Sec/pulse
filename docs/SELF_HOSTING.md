# Self-host Pulse

## Prepare Linux

Use a regular, dedicated account with a systemd user session, Python 3.10+, Git, iproute2, a C compiler and current stable Rust. On Debian or Ubuntu an administrator can install the OS packages with

```sh
sudo apt update
sudo apt install git build-essential pkg-config libssl-dev python3 iproute2 ca-certificates
```

Install Rust from [rustup](https://rustup.rs/) as the account that will run Pulse. Log in again and check `cargo --version`. For unattended operation after logout, an administrator can enable lingering for this account with `sudo loginctl enable-linger "$USER"`.

Connect Android and the server to the same private VPN, such as NetBird or Tailscale. The release app accepts IPv4 addresses in 100.64.0.0/10. The address range alone does not authenticate a VPN. Restrict inbound TCP 8870 to your own phone in your VPN policy and firewall. Never port-forward it.

## Install

```sh
git clone --branch v0.1.13 --depth 1 https://github.com/Tom-Law-Sec/pulse.git
cd pulse
python3 scripts/pulse-server check
python3 scripts/pulse-server install
~/.local/bin/pulse-server status
```

If several VPN addresses are active, add `--ip YOUR_VPN_IPV4` to check and install. The address must be assigned to an active interface. Installation builds with the lockfile and two jobs, then enables a user service. It does not install a VPN, change firewall rules, grant sudo, start a model, install the root executor or enable automation.

| Location | Purpose |
| --- | --- |
| `~/.local/bin/pulse-server` | Management command |
| `~/.config/systemd/user/pulse-server.service` | User unit |
| `~/.local/share/pulse-server/data` | Private databases, attachments and TLS identity |
| `~/.local/share/pulse-server/config` | Bind address and optional provider files |

## Pair a phone

Download the [ARM64 APK and checksum](https://github.com/Tom-Law-Sec/pulse/releases/tag/v0.1.7). To verify on Linux, put both files in one directory and run `sha256sum -c Pulse-0.1.7-arm64.sha256`. Install the APK on Android.

In a private terminal run `~/.local/bin/pulse-server pair`. The QR code and paste alternative contain the same one-time credential. Keep them out of messages, logs and screenshots. A new code invalidates its predecessor. The phone pins the server certificate during pairing.

In **Settings → Wren hub**, scan the QR within ten minutes or paste the entire pairing line. Tap **Sync now** and check the last successful sync. Run `~/.local/bin/pulse-server devices` to confirm registration. Only pair your own phones. All paired devices share the same data and administrative access.

To block a lost phone, run `~/.local/bin/pulse-server revoke DEVICE_ID`. Revocation prevents new authenticated requests and ends the phone's open streams within seconds. It does not erase the phone.

## Optional chat

Add any combination of the following providers. Use a separate API key with a spending limit where available. API access and consumer chat subscriptions are separate. Never pass a key as the model argument.

| Provider | API account | Management command |
| --- | --- | --- |
| OpenAI GPT | [OpenAI Platform](https://platform.openai.com/api-keys) | `pulse-server provider openai YOUR_GPT_MODEL_ID` |
| Anthropic Claude | [Claude Console](https://platform.claude.com/) | `pulse-server provider claude YOUR_CLAUDE_MODEL_ID` |
| Google Gemini | [Google AI Studio](https://aistudio.google.com/apikey) | `pulse-server provider gemini YOUR_GEMINI_MODEL_ID` |

Use the full path `~/.local/bin/pulse-server` if needed. Enter a text model ID from your account and paste the key at the hidden prompt. Provider changes restart this user service. Choose a quiet time. The key stays in a mode-0600 file in the server account. Protect that account and the disk. Use `pulse-server disable gemini` or the corresponding provider name to remove the local key. Revoke compromised keys with the provider too.

If you installed before this version, run `pulse-server install` again once. You can also connect a provider from a paired phone: **Settings → Wren hub → Your AI provider**. **Other server** takes any OpenAI-compatible address, such as OpenRouter or a model on the hub itself (`http://` is accepted only for `127.0.0.1` or `localhost`). The phone does not keep the key.

In **Wren → + → Model for this chat** choose a provider. The choice persists for the conversation. Start a new conversation to keep topics separate. The usual default is inactive in direct cloud mode. A provider receives the current owner message and at most 12 preceding text entries within a 24,000-byte history budget. Context stops at a different provider or model, a system message, a tool call or a file. Text you paste is included. No raw tracker queries, attachments, commands, approval cards or agent tools are sent automatically. Replies arrive as completed text. Stopping a reply cannot undo a request the provider already received.

For local models, use a separately managed Hermes gateway with the runs API on loopback. Direct cloud mode and local Hermes are separate deployment modes. See [advanced integration](AGENT_INTEGRATION.md). The installer does not change an existing agent.

## Operations

- Check service health with `systemctl --user status pulse-server`. Pulse says what failed. **No answer from your server** usually means the VPN is off on the phone. **Wren's hub isn't running on it** means the server is reachable and the service is down. Changes made meanwhile stay on the phone and are sent once it reconnects. Pair again only if Pulse asks you to. Otherwise check the VPN on both devices, port policy, service status and clock. If the IP changed, reinstall with the new IP and pair again.
- If the code expires, generate another. If the phone warns about the certificate, verify the server identity before pairing again.
- If the model picker is empty, check `pulse-server status`, reopen the chat and confirm the provider has access to that model. A provider HTTP error does not trigger a fallback.
- Back up the entire private data directory while the service is stopped. Encrypt the backup. Keep provider keys separately. SQLite files hold personal records. Losing the TLS identity requires pairing again.
- To upgrade, check out a reviewed release, back up first and rerun install. The installer retains the previous binary. Database migrations may require restoring the matching backup to roll back.
- To stop self-hosting, unpair the phone, then run `systemctl --user disable --now pulse-server.service`. This preserves local data. Revoke any cloud keys with the provider.
