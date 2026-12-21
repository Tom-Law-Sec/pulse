# Phase 3 Part B report: "Graphite and ember" UI overhaul

Date 2026-12-15. Test build. Checked on the `Pulse_S23` emulator (release build, demo data). The new UI is **not on the phone yet**: it needs a Forgejo release, and none of these commits are pushed.

Method: unslop (Damir Sokolovsky, CC BY 4.0). Signs found, per-screen checklist and accessibility numbers: `docs/UI_AUDIT.md`. Tokens: `crates/pulse-ui/tokens.css`, `docs/DESIGN_TOKENS.md`.

## Commits (local `main`, after `26587fc` on Forgejo)

| Commit | What |
|---|---|
| `9cf055e` | Tokens, Geist fonts, shared components, style guide |
| `a515ac9` | Drawer and Today |
| `d33ea62` | Habits, Health, Workouts |
| `5790e50` | Finance, Notes, Calendar |
| `4f76c7e` | Settings, Wren chat, list dividers |
| `3b26ab4` | Android: message box stays above the keyboard |
| (this one) | Audit results, accessibility fixes, this report |

`974293e` (scanner fix) sits in the same unpushed range but isn't part of the UI work.

## What changed

- **Palette.**
  - GitHub-style blue-on-navy is replaced by graphite surfaces and one ember accent.
  - Ember is used only for Wren marks, the focus ring and one key figure per screen.
- **Type.**
  - Geist and Geist Mono replace Roboto.
  - Sizes 12/13/15/20/28, weights 400/500, sentence case. No uppercase labels.
  - Figures, times and counts are in mono.
- **Icons.** lucide, 18 px, stroke 1.5, in text colours.
- **Surfaces.**
  - No glass, glow or shadows on dark.
  - Depth comes from surface steps and 8% hairlines.
  - List rows have dividers.
- **Motion.**
  - One easing curve; reduced motion is respected.
  - Skeleton shimmer removed.
- **Per screen.**
  - Today's title is the date.
  - Finance: the donut and three tiles become one figures card plus single-colour category bars, with the peak day in ember.
  - Calendar: agenda gets a time column; the setup card is now a compact row.
  - Settings: a new **Heatmap colour** choice (Ember, default; or Green).
  - Licences now list the fonts.

## Behaviour changes

The brief said to ask first; these are visual-only or fix bugs.
- Finance no longer shows per-category colours. Calendar no longer shows per-calendar colour dots. The data is kept; only the display changed.
- Keyboard fix (`3b26ab4`):
  - Bug: the Wren chat message box was hidden behind the soft keyboard. It already happened before the restyle.
  - Fix: Android glue in `MainActivity.kt` now pads the content by the keyboard height.
  - Side effect: any bar fixed to the bottom of a screen now rises above the keyboard.

## Accessibility

| Check | Result |
|---|---|
| Contrast 4.5:1 | All text tokens pass on every surface, dark and light. Four tokens were nudged from the brief's values to pass (listed in the audit). |
| Touch 44 dp | Rows and buttons pass. Chips, small buttons and section-head buttons get an invisible 44 dp hit area. Health day strip reaches 42 × 53 dp, the most seven days fit beside the arrows. |
| TalkBack labels | Every control has a label. No by-ear walkthrough. |
| Font 130% | All drawer screens wrap. Fixed two clips found here: Finance Net figure, Today/Calendar time column. |

## Checks

- `bash scripts/check.sh`: passes (fmt, clippy `-D warnings`, tests, licence list).
- Release APK builds and installs on the emulator.
- Screenshots:
  - Before: `docs/screenshots/p3-before/`.
  - After: `docs/screenshots/p3-after/`, including before/after composites, the 130% captures and `chat-keyboard.png`.

## Not verified

- On a physical phone: nothing from this phase.
- Bank CSV import screen: needs a file pick.
- Welcome card: needs an empty DB.
- Not reviewed one by one: note editor, transaction editor, workout logger, program screens.
- Light theme: only checked in the style guide.
- TalkBack by ear.

## Next

Phase 3 Part A:
- Wren gets full read access to all non-secret data.
- Write guardrails.
- The CLAUDE.md rule.
