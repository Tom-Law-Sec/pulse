# Pulse

A local-first Android app for daily planning, habits, workouts, nutrition, notes and finances. Pulse keeps the core records on the device so everyday tracking works offline. Optional integrations connect calendar data, food lookups and a self-hosted assistant.

[Build for Android](docs/DEVELOPMENT.md) · [Architecture](docs/ARCHITECTURE.md) · [Data model](docs/DATA_MODEL.md) · [More projects](https://github.com/Tom-Law-Sec/Projects)

## Inside the app

| Component | Responsibility |
| --- | --- |
| [pulse-core](crates/pulse-core/) | Local persistence, [CSV imports](crates/pulse-core/src/csv_import.rs), [calendar sync](crates/pulse-core/src/caldav_sync.rs) and [backup and recovery](crates/pulse-core/src/backup.rs). |
| [pulse-ui](crates/pulse-ui/) | Leptos screens and interaction logic. |
| [Android shell](src-tauri/) | Tauri integration with the device. |
| [pulse-hub](crates/pulse-hub/) | Optional paired service that receives a copy of app data for assistant access. |

## Getting started

This is a development build. The [setup guide](docs/DEVELOPMENT.md) covers the Rust and Android toolchains, emulator builds, demo data, optional integrations and device checks. Start with demo data to explore the app before importing personal records.

For a narrower check with the Rust toolchain installed, run the core tests from the repository root.

```sh
cargo test -p pulse-core
```

The [workspace check script](scripts/check.sh) also checks formatting, Clippy and the dependency license list. Android permissions, background behavior and recovery still need device testing.
