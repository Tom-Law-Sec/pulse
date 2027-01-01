# Pulse

Pulse is a local-first Android app for daily planning, habits, workouts, nutrition, notes and finances. Use it offline or connect a private server for sync and optional AI chat.

**[Download Pulse 0.1.7 for Android ARM64](https://github.com/Tom-Law-Sec/pulse/releases/download/v0.1.7/Pulse-0.1.7-arm64.apk)** · [Checksum and release notes](https://github.com/Tom-Law-Sec/pulse/releases/tag/v0.1.7)

**[Pulse 0.1.19 for Android ARM64](https://github.com/Tom-Law-Sec/pulse/releases/tag/v0.1.19)** adds a [daily supermarket food catalogue](scripts/foods/README.md) for paired hubs. Install over Pulse 0.1.9 through 0.1.18 or Pulse Preview 0.1.8. The original 0.1.7 app has separate local data.

**Sync** — Pulse 0.1.17 through 0.1.19 use schema 10. If upgrading from an earlier version, back up your data and update the hub and all paired apps together. Older versions cannot open upgraded databases.

## Food scanning

Scan a linear barcode, GS1 Digital Link QR or GS1 Data Matrix. Pulse checks saved foods first. For a new product it asks the paired hub for an exact match. If the hub is unavailable or has no match, Pulse sends the product code to [Open Food Facts](https://world.openfoodfacts.org/) and can check its search index for an exact match. A scanned link is never opened. Submitting an online name search sends the query to the paired hub and may also send it to Open Food Facts to supplement short result lists. Typing alone stays local.

If the product is missing, search by name. Use a saved food, a similar product or one of 2,856 [UK reference foods](crates/pulse-core/data/cofid/README.md) to start your entry. Check the per-100 g values against the packet and save. Pulse remembers that barcode for future offline scans. Reference values are generic estimates and can differ from a branded product. Retailer-specific codes can also differ across shops. Confirm the name and pack before logging.

## Screenshots

The app with its built-in demo data.

| Today | Habits | Workouts |
|---|---|---|
| <img src="docs/screenshots/today.png" width="240" alt="Pulse Today screen"> | <img src="docs/screenshots/habits.png" width="240" alt="Pulse Habits screen"> | <img src="docs/screenshots/workouts.png" width="240" alt="Pulse Workouts screen"> |

| Finance | Calendar | Notes |
|---|---|---|
| <img src="docs/screenshots/finance.png" width="240" alt="Pulse Finance screen"> | <img src="docs/screenshots/calendar.png" width="240" alt="Pulse Calendar screen"> | <img src="docs/screenshots/notes.png" width="240" alt="Pulse Notes screen"> |

## Widgets

Home screen widgets, new in 0.1.11: [how to add and customise them](docs/WIDGETS.md).

## Set up a private server

Start with the [Linux setup guide](docs/SELF_HOSTING.md) for prerequisites. Use a regular account with systemd, Python 3, current stable Rust and build tools. Connect both devices to a private VPN using addresses in 100.64.0.0/10. Keep TCP 8870 off the public internet.

```sh
git clone --branch v0.1.19 --depth 1 https://github.com/Tom-Law-Sec/pulse.git
cd pulse
python3 scripts/pulse-server check
python3 scripts/pulse-server install
~/.local/bin/pulse-server pair
```

Open **Settings → Wren hub → Scan pairing code** on Android. Scan the QR within ten minutes. Pairing shares synced tracker data with your server. Use one hub per person.

## Choose a model

Sync works without AI. Add optional cloud chat using your own API account. Replace the model ID placeholder before running the relevant command. The installer prompts privately for your API key.

```sh
~/.local/bin/pulse-server provider openai YOUR_GPT_MODEL_ID
~/.local/bin/pulse-server provider claude YOUR_CLAUDE_MODEL_ID
~/.local/bin/pulse-server provider gemini YOUR_GEMINI_MODEL_ID
```

In Wren, tap **+ → Model for this chat**. The selected provider receives your message and up to 12 recent text entries from the same chat and model. API usage may cost money.

[Provider setup and privacy](docs/SELF_HOSTING.md#optional-chat) · [Licences and distribution](docs/DISTRIBUTION.md) · [Local Hermes](docs/AGENT_INTEGRATION.md) · [Security](SECURITY.md)

## Development

[Build for Android](docs/DEVELOPMENT.md) · [Architecture](docs/ARCHITECTURE.md) · [Data model](docs/DATA_MODEL.md)

Run `cargo test -p pulse-core` for core tests or `bash scripts/check.sh` for workspace checks. Use synthetic data when reporting issues.
