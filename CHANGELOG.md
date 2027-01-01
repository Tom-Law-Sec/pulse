# Changelog

## 0.1.19

- Check the paired hub for exact barcode matches and UK food searches. Keep saved foods offline and fall back to Open Food Facts when needed.
- Allow a second exact index to answer when the main product API fails.
- Add an optional server-side Open Food Facts catalogue with daily updates. Keep the last working snapshot if a refresh fails.
- Use the existing schema 10 for phone and hub.

## 0.1.18

- Preview a JSON attachment directly from Wren chat before confirming in Workouts. The paired app fetches the original bytes with a 2 MiB limit.
- Read local files through the same file reader as chat, with a second system picker available. Check the selection name and byte count before saving.
- Accept marked UTF-16 as well as UTF-8. Identify PDF files, saved web pages, archives and unsupported text so a wrong download is easier to fix.
- Uses the same database schema as 0.1.17.

## 0.1.17

- Import [multi-week programmes](docs/PROGRAMMES.md) in Workouts or from a Wren JSON attachment. Review dates, exercise matches and targets before confirming.
- Follow a finite plan or repeat its final weeks. Moves and skips preserve future dates. Track actuals and compare loads without rewriting previous sessions on reimport.
- Read pages of text-based PDF attachments in Wren. Image-only scans require OCR.
- Back up data before upgrading. Update the hub and all paired apps together for schema 10. Older versions cannot open upgraded databases.

## 0.1.16

Security, reliability and UK grocery scanning for Android and the optional self-hosted hub.

- Added GS1 Digital Link QR and GS1 Data Matrix scanning alongside the existing EAN and UPC formats.
- Added exact barcode fallback using the Open Food Facts search index, English product names and UK-first search ranking.
- Added 2,856 offline UK food references. If a pack is missing, review a suggestion against its label and save it under the scanned barcode for reuse offline.

- Updated ammonia to 4.2.7 for [RUSTSEC-2026-0716](https://rustsec.org/advisories/RUSTSEC-2026-0716.html). Notes and Wren use it to sanitize rendered text.
- Protected Wren notification actions while the phone is locked and cleared stale notifications when disconnecting a hub.
- Limited response sizes, kept sensitive details out of diagnostics and tightened validation of local service addresses.
- Made interrupted sync safer and fixed offline notes after repeated tag merges.
- Improved News loading and link validation and replaced an unavailable feed.

Self-hosters should also update pulse-hub to 0.1.16 for the server-side fixes.

## 0.1.15

- News headlines come from several sites per topic, not mainly the BBC.

## 0.1.14

- New bottom bar: Today, Habits, Train, Money and More.
- Wren has a new crane look, and it is now the app icon.
- Refreshed Today, Habits, Workouts, Finance, Calendar and Notes screens.
- Redrawn home screen widgets.

## 0.1.13

- Fixed: a phone syncing from scratch could stop with "Storage error", leaving finances missing. Update your hub.
- Finance opens on your newest month without asking for the currency again on a newly synced phone.
- Connect your own finance server (one offering Ada Finance's read-only API) from the Finance screen.
- Fixed: a background sync could wipe what you were typing on the Finance screen.
- Connect your own AI provider to the hub for chat.
- Daily news headlines for the topics you pick.
- Habit heatmap widget: your habits (and, if you like, workouts) as a contribution grid with 7 and 30 day consistency.
- Server: Wren's tools come back after a reboot, and a full chat session recovers by itself.

## 0.1.11

- Home screen widgets: Today, Habits, Fitness, Nutrition, Finance, Calendar and tasks, Quick capture and Wren. See [docs/WIDGETS.md](docs/WIDGETS.md).
- Settings → Widgets adds and customises them.
- The database format is unchanged.

Earlier versions: see the [releases page](https://github.com/Tom-Law-Sec/pulse/releases).
