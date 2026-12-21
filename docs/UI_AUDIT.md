# UI audit (phase 3)

Method: [unslop](https://heydamir.design/unslop) by Damir Sokolovsky ([@heydamir](https://x.com/heydamir)), CC BY 4.0. The audit follows its `signs.md` list and its nine passes; the direction step was skipped because the direction below was approved in the phase 3 brief.

"Before" screenshots: `docs/screenshots/p3-before/` (release build, dark theme, demo data, emulator Pulse_S23, 2026-12-14). Every screen in the drawer, plus Settings → Developer → Style guide.

## Direction (approved, not re-asked)

- **Product.** A private tracker for one person's habits, training, food, money and calendar, with their own assistant, Wren, keeping them on track.
- **Character.** Attentive, steady, a little warm.
- **World.** A training log and a pocket notebook, early in the day.
- **Moments.** Wren's sprite, the habit heatmap, and one main chart inside Health and Finance.
- **Signature.** A 16 px ember `message-circle` mark, only on items Wren is waiting on.

## Signs found (before)

Severity: heavy slop in colour, type and components; light in copy and motion. Full process applies.

### Surfaces and colour
- The whole palette is GitHub Primer dark (`#0d1117`, `#151b23`, blue accent `#5c9dff`). Template look: it reads as GitHub, not as this product. → graphite ramp, ember accent. (`tokens.css`)
- Blue accent on nearly everything: primary buttons, every text button (Open, Reorder, Log a workout, Move, Skip), the active drawer row (tint + blue text + blue icon), selected chips, selected day, calendar dots, nutrition ring and macro bars, the weekly bar chart, toggles, my chat bubbles, the note pin icon, "last time" text. Nothing stands out because everything is highlighted. → accent only on Wren marks, focus ring and one figure per screen.
- Habit icons each carry their own colour on a tinted tile (green, blue, purple, red). Icons with their own colours. (`.habit-icon`, Habits and Today)
- Finance "Spending" donut in five hues (purple, green, orange, yellow, blue): a rainbow chart where nothing leads. (Finance)
- Heatmap uses GitHub green. Brief makes ember the default, green an option. (Today, Habits, style guide)
- Banners use tinted fills (blue, green, amber, red) behind the whole row. (`.banner`)
- Glass: the top bar and chat composer use `backdrop-filter: blur`. Sheets and toasts carry drop shadows on dark. (`.topbar`, `.composer`, `.sheet`, `.toast`, `.rest-bar`)
- Danger button is a red-tinted pill-ish block ("Delete all data..."). Acceptable as semantic, but its fill is louder than the primary action next to it.

### Type
- System font (Roboto) that nobody chose. → Geist + Geist Mono, bundled.
- Uppercase tracked section labels everywhere: INSIGHTS, CALENDAR, HABITS, TO-DOS, LAST 3 MONTHS, WORKOUTS AND ACTIVITY, PROGRAMS, HISTORY, TRANSACTIONS, COLOUR, TYPE, BUTTONS. (`.section-title`, `.sg h2`)
- Weight 650–700 on titles, card titles, buttons, tile numbers, ring and donut centres. → 400/500 only.
- Page titles at 28 px bold ("Today", "Habits"). → 20 px, 500.
- Numbers in several formats: `2,500.00` (tile) vs `-2.80 GBP` (list) vs `−€42.10` (style guide) vs `950.00 GBP`. Not all figures are tabular.
- Italic on a disabled link (`.link-main:disabled`).

### Icons
- Mixed sizes: 16, 20, 22, 24 px (`.drawer-item`, `.icon-btn`, `.row-icon`, `.check`). → 18 px, 1.5 stroke.
- Icons tinted with the accent (active drawer row, note pin, chat). → text-role colours.

### Spacing
- Row heights vary: 48 (touch), 52 (to-dos), 56 (rows), 64 (habits). → 44, or 52 for two-line rows.
- Page edge 16 is right, but section gap mixes 12 and 24; section label sits 8–12 from its card with a 48 px-tall head. → 24 between sections, 8 label to card.

### Copy
- Greeting headline "Good evening" on Today. → the date as the page title.
- Title "Today" names the module, not the context. → "Monday 14 December".
- Trailing periods on short strings ("No events today.", insight lines, empty states).
- "Keep it going." on a streak insight: mild cheerleading.
- Placeholder "Ask Wren…" with an ellipsis. → "Ask Wren".

### Components
- Everything is a pill: chips, search, "Ask Wren", status pills, quick-question chips. → radius by size.
- Finance: three equal-width stat tiles (In / Out / Net) side by side. → one card with two rows, varied.
- Status pills ("Scheduled") as coloured badges. → quiet mono text.
- Checkboxes are 44 px circles with a 2 px border; habit check fills with the habit colour.

### Motion
- Skeleton rows shimmer on a loop (`.sk-row`). → static raised surface.
- Easing `cubic-bezier(0.2, 0, 0, 1)` and durations 120/200/320. → `cubic-bezier(0.22, 1, 0.36, 1)`, 120–180 / 160–220 / 300.
- Kept: the sync spinner (live work) and the exercise demo crossfade (it explains the movement).

### Visuals
- No decorative filler found. Wren's sprite is the one real visual and stays.

## Not changed in this phase
- Features, data and behaviour. Layout changes that need behaviour changes get listed and asked first.

## Checklist results

Checked 2026-12-15 on the release build of the final phase 3 commit, emulator Pulse_S23, demo data. After screenshots: `docs/screenshots/p3-after/`.

### Whole app (grep over `style.css`, `tokens.css`, `src/*.rs`)

| Sign | After |
|---|---|
| Primer palette (`#0d1117`, `#5c9dff`) | Gone. Graphite ramp, ember accent. |
| Glass (`backdrop-filter`) | 0 uses. |
| Uppercase tracked labels | 0 uses. Section titles are sentence case. |
| Weights 600/700 | 0 uses. 400 and 500 only. |
| Italic | 0 uses. |
| Drop shadows on dark | None. Shadows left are 1 px inset hairlines (`--highlight`). The sheet shadow is `none` on dark, 6% on light. |
| Looping motion | Kept only the sync spinner and the exercise demo crossfade (both show live work). Skeleton shimmer removed. One easing curve. `prefers-reduced-motion` zeroes durations. |
| Font | Geist and Geist Mono, bundled (OFL, listed under Settings → Licences). |
| Icons | lucide, 18 px, stroke 1.5, text-role colours. |

### Per screen

| Screen | Moment | Accent use | Notes |
|---|---|---|---|
| Drawer | none | none (active row is a raised surface) | |
| Today | Wren panel | Wren badge, focus ring | Title is the date. Greeting removed. |
| Wren chat | Wren sprite | Wren badge | The message box stays above the keyboard (fixed in `3b26ab4`). |
| Habits / habit detail | heatmap | heatmap scale | Habit icons in the text colour, not their own colours. Ember or green heatmap (Settings). |
| Health | nutrition ring | ring fill | Day strip is a raised surface when selected. |
| Workouts | none | none | Media pack download is a secondary button. |
| Finance | daily spending bars | peak-day bar, top category bar | Donut and stat tiles replaced by one figures card and one-colour category bars. Category colours are no longer shown (data kept). |
| Notes | none | none | Rows have dividers. |
| Calendar | none | today in month view | Time column, compact setup row. Per-calendar colour dots removed. |
| Settings | none | none | Heatmap colour choice. Rows have dividers. |

### Accessibility

**Contrast (WCAG 2.1, text on each surface)**

| Token | Dark: bg / card / raised | Light: bg / card / raised |
|---|---|---|
| text | 15.7 / 15.0 / 13.4 | 17.2 / 17.9 / 16.3 |
| muted | 7.2 / 6.8 / 6.1 | 7.5 / 7.8 / 7.1 |
| faint | 5.4 / 5.2 / 4.6 | 5.1 / 5.3 / 4.9 |
| accent (text) | 7.7 / 7.4 / 6.6 | 5.7 / 6.0 / 5.5 |
| error-text | 5.6 / 5.3 / 4.8 | 6.2 / 6.5 / 5.9 |
| success | 8.3 / 7.9 / 7.1 | 4.8 / 5.0 / 4.6 |
| warn | 8.9 / 8.5 / 7.6 | 4.9 / 5.1 / 4.8 |

Every pair passes 4.5:1. Primary button 15.7:1 dark, 17.9:1 light.

Deviations from the brief's palette, all to reach 4.5:1 on the raised surface:
- Dark `--text-faint` is `#8b8b91`, not `#85858b` (4.28:1).
- Dark `--error-text` is `#ec5f63`, not `#e5484d` (4.01:1). `#e5484d` stays as `--error` for non-text marks.
- Light `--text-faint` `#6b6b6b`, `--accent-text` `#9a4f16` (ember is 2.4:1 on white, so text uses a darker ember).
- Light `--warn` `#9a5e06`, was `#a16207` (4.48:1).

Heatmap steps are not text. The ember steps run from 1.1:1 to 7.4:1 against the card. The completion percentages under each heatmap carry the same data as text.

**Touch targets (uiautomator, every drawer screen, 44 dp target)**
- All rows, icon buttons and normal buttons are at least 44 dp.
- Chips, small buttons and section-head text buttons ("Reorder", "Rules", "Set up") are drawn 28–33 dp tall. Each has an invisible `::after` that makes the touch area 44 dp. I checked this on Calendar: a tap 4 dp below "Month" selects it.
- Health day strip: 38 dp wide, 53 dp tall. The touch area fills the 4 dp gap, so 42 dp. Seven days beside the two arrows don't fit at 44 dp without a layout change. Left as is.

**TalkBack labels**
- Every clickable node in the dump has text or a content description, except text inputs.
- The inputs carry `aria-label` ("Ask Wren", "Message Wren", "New to-do", "Search notes"). The WebView exposes it as the hint, which `uiautomator` doesn't print.
- I didn't do a by-ear TalkBack walkthrough.

**Font scale 130%** (`font130-a.png`, `font130-b.png`, `font130-time.png`)
- Every drawer screen wraps without clipping. `font130-a.png` was taken before the two fixes below.
- Two fixes came out of this:
  - Finance In/Out/Net: Net was cut off at the right edge. The figures now wrap to a second line.
  - Time column on Today and Calendar: "16:00" ran into the title. It is now sized in `ch`.

### Not checked
- Bank CSV import: it needs a file pick.
- Welcome card: it only shows when the DB is empty.
- Note editor, transaction editor, workout logger and program screens: they share the restyled components but weren't reviewed one by one.
- Light theme screens beyond the style guide.
