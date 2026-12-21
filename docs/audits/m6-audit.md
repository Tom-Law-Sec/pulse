# M6 audit: states, accessibility, performance

Date 2026-12-14. Emulator `Pulse_S23` (android-36, x86_64), debug build unless stated.

## Empty, loading and error states

How it was checked: every screen that loads data uses a `LocalResource`. Each match on its value was read for a `None` arm (loading), an `Ok(empty)` arm (empty state) and an `Err` arm (error).

| File | Resources | Loading | Error arms | Empty texts |
|---|---|---|---|---|
| today_ui.rs | 4 + welcome | skeleton or hidden card | yes | each card has its own text (e.g. "No workouts yet") |
| habits_ui.rs | 3 | yes | yes | yes |
| notes_ui.rs | 9 | yes | yes | yes |
| finance_ui.rs | 5 | yes | yes | yes (currency picker first) |
| health_ui.rs | 3 | yes | yes | yes |
| workouts_ui.rs | 8 | yes | yes | yes |
| calendar_ui.rs | 5 | yes | yes | yes ("No syncs yet", empty agenda) |
| settings_ui.rs | 2 | yes | yes | n/a |

Found and fixed during M6: the Settings currency row read the setting once, before it had loaded, so it showed "Not set" while Finance showed USD. It now updates when the value arrives.

A first launch shows a Welcome card on Today with **Load demo data**, so a new install isn't a blank page.

## Accessibility

- **Names (TalkBack):** checked with `uiautomator dump` on Habits and on a habit's detail screen.
  - All 21 clickable nodes on Habits have a name, e.g. "Mark Read 20 pages done today" (ToggleButton), "Log a slip for No doomscrolling today", "Done: Buy bookmarks" (CheckBox), "Delete to-do", and the five tabs.
  - The to-do field exposes hint "New to-do".
  - The heatmap is exposed as "No doomscrolling, last 12 months: active on 293 of 301 due days". The weekday chart reads "No doomscrolling completions by weekday, last year".
- **Static check:** every icon-only button goes through `IconButton`, which requires a label. Raw `<button>`s without visible text all carry an `aria-label` (calendar day, Health day strip, weekday picker, pin). The only SVG without a role is the heatmap legend, which is inside an `aria-hidden` span.
- **Font scaling:** Android font size set to 1.3 (`settings put system font_scale 1.3`, then reset to 1.0). The WebView scaled the text and rows wrapped; nothing was clipped on Today. Text sizes are px tokens, but the WebView's text zoom follows the system setting, so no Android glue was needed. Not tested: the largest setting (2.0), and every screen at 1.3.
- **Contrast:** ratios are computed for both themes in `docs/DESIGN_TOKENS.md`. All body text meets WCAG AA (≥ 4.5:1). In the light theme, success (4.48) and warn (4.29) on `--surface-2` are used only for icons or large/bold text, per the rule recorded there.
- **Not done:** a full TalkBack walkthrough by ear (needs a person), and the Notes, Finance and Workouts screens in `uiautomator`.

## Performance

| Measure | Result |
|---|---|
| Cold start (`am start -W`, debug build, emulator) | TotalTime 2055 ms |
| Host query timings on demo year + 2000 notes (`data_db::timings_on_demo_data`, release) | habits overview 365 d 0.78 ms · insights 2.67 ms · month summary 0.08 ms · notes search 2.31 ms · notes list (all 2004) 2.58 ms · workout history 1.22 ms |
| Demo seed (whole year + 2000 notes, host) | 744 ms in memory; `seed-demo` to a file 4.3 s |
| Heatmap mount (M1, emulator release WASM) | 15–39 ms for 365 cells |
| APK size | release arm64 unsigned 31.1 MB (31,133,272 bytes); debug x86_64 386 MB (symbols) |

- The notes list loads every note without paging. It takes 2.6 ms for 2004 notes on the host. This is acceptable for a personal notes count; page it if lists reach tens of thousands. It is recorded here rather than built.
- Phone-side timings beyond cold start were not measured. The emulator runs on a desktop CPU, so its numbers are not phone numbers.
