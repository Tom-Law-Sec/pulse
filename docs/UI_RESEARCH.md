# Pulse UI research

Researched 2026-12-14. Every claim below comes from a page that was opened. "Not verified" means no primary source was found. The "Borrow" items are recommendations for Pulse. They are tied to a reference app only where a source supports it.

---

## 1. Streak (`com.streak.app`, GPL-3.0-only)
A minimal, offline habit tracker with no accounts, ads or analytics. Built with Flutter.
Sources: [F-Droid](https://f-droid.org/en/packages/com.streak.app/), [GitHub InlitX/streak](https://github.com/InlitX/streak)

- **Borrow: the GitHub-style activity grid at three zoom levels.** The README lists week, month and whole-year views. Tapping the grid widget opens that habit. Put the same per-habit grid on the habit detail screen in Pulse.
- **Borrow: streak stats as a compact row.** Show current streak, best streak and completion rate side by side. Streak also has a "perfect day" streak for days when every habit is done, plus a "Streak evolution" chart (README).
- **Borrow: flexible schedules and habit types in the data model.** Schedules: daily, X times per week or month, chosen weekdays, every N days (README). Habit types: normal, avoid and amount-based (F-Droid). Other features: backfilling, vacation mode, and an "when are you most consistent?" analysis by hour of day.
- **Avoid: spreading into too many styles and widgets.** The sources disagree. F-Droid lists Classic and Minimal styles and 4 widgets. The README lists Classic, Minimal and Express and 7 widgets. Pulse should ship one coherent style. The habit-strength formula is **not verified**: no source documents it.

## 2. "Graphite" (markdown notes): not identified
F-Droid search found no app called "Graphite" ([F-Droid search API](https://search.f-droid.org/api/search_apps?q=graphite)). Searches of IzzyOnDroid and Play listings also found none. GitHub has several unrelated "Graphite" projects ([repo search](https://api.github.com/search/repositories?q=graphite+markdown)):
- an iPad, iPhone and Mac Swift app (Graphite-Note/Graphite)
- Electron and Tauri desktop apps (SuboptimalEng/graphite, bukamasedo/graphite)
- an Android handwriting and eBook app that is not markdown (ayushmanchakraborty254-create/Graphite)

None of these is a confident match. **Substitute reference: Markor** (`net.gsantner.markor`, Apache-2.0). It is a markdown, todo.txt and Zim editor that stores plain files in a folder you choose and works offline.
Sources: [F-Droid](https://f-droid.org/en/packages/net.gsantner.markor/), [GitHub gsantner/markor](https://github.com/gsantner/markor)
- **Borrow: notes as plain files in a folder the user chooses.** This keeps notes private and exportable.
- **Borrow: an edit view with syntax highlighting plus a separate rendered preview.** Add quick-insert actions for checkbox, image and link. Markor also exports to HTML and PDF.
- **Avoid: an editor-first UI with no structure layer.** Markor does not mention wikilinks or backlinks. Pulse should take its linking model from Obsidian (section 8).

## 3. wger Workout Manager (`de.wger.flutter`, AGPL-3.0-or-later)
A FOSS workout, nutrition and weight tracker with a self-hostable server and a REST API.
Sources: [F-Droid](https://f-droid.org/en/packages/de.wger.flutter/), [GitHub wger-project/flutter](https://github.com/wger-project/flutter)
- **Borrow: a "Gym Mode" that walks through the session step by step.** wger logs a set's weight with one tap (F-Droid). In Pulse, build this as a full-screen, one-set-at-a-time view with large tap targets.
- **Borrow: a nutrition diary shown on a calendar.** Back it with a food database (wger cites 78k+ products), and track body weight over time.
- **Avoid: depending on a server account to be useful.** wger is built around a server and API. Pulse must stay fully local. Screenshots are image-only, so wger's visual layout is **not verified**.

## 4. Linear (density, typography, calm UI)
An issue tracker known for dense, calm UI.
Source: [How we redesigned the Linear UI](https://linear.app/now/how-we-redesigned-the-linear-ui)
- **Borrow: generate themes in LCH from 3 inputs: base, accent, contrast.** Linear replaced 98 variables with these 3. LCH keeps equal lightness looking equally bright across hues. Elevation (background, panel, dialog, modal) comes from the same colour math. A contrast slider gives a high-contrast mode almost for free.
- **Borrow: Inter for body text and Inter Display for headings.** Align icons, labels and buttons strictly on both axes. Linear's stated goal was to "reduce visual noise… increase the hierarchy and density". Its specific font sizes are **not verified**.
- **Avoid: heavy accent colour in chrome.** Linear uses its blue sparingly. In Pulse, reserve colour for data such as heatmaps and charts, not for navigation.

## 5. Things 3
A premium Apple task manager, a benchmark for calm, typographic UI.
Source: [Things features](https://culturedcode.com/things/features/)
- **Borrow: a "Today" screen with calendar events grouped at the top, and a separate "This Evening" section.** This maps directly to the Pulse home screen: calendar events, then habits and tasks.
- **Borrow: a draggable "Magic Plus" button.** Tap it to add an item, or drag it to insert at an exact position or to create a heading. Also borrow headings that group items, and progress pies on projects.
- **Borrow: natural-language date entry** ("Tom" for tomorrow) inside a small "When" popover (Today, This Evening, Someday, a date).
- **Avoid: iOS-only gesture idioms with no visible affordance.** On Android, keep a standard FAB tap as the primary action and treat dragging as an extra. Logbook details are **not verified**.

## 6. Habitica (gamified)
A FOSS gamified task app with Habits, Dailies and To-Dos.
Source: [Habitica FAQ strings, HabitRPG/habitica](https://github.com/HabitRPG/habitica/blob/develop/website/common/locales/en/faq.json)
- **Borrow: colour encodes each item's health.** Per the FAQ, all tasks start yellow (neutral), turn blue when better and red when worse. Neglected Dailies and To-Dos drift red. In Pulse, use a subtle tint on habit rows to flag habits that are slipping.
- **Borrow: three clear item types with different rules.** Habits use +/− for repeatable or unscheduled actions. Dailies follow a schedule. To-Dos are one-off. This is a good mental model for the habit and task split in Pulse.
- **Avoid: punishment mechanics** (losing HP for missed items) and RPG clutter. Both clash with a calm, privacy-first tone.

## 7. Apple Health (dashboards, summaries)
Source: [Use the Health app (Apple Support 104997)](https://support.apple.com/104997)
- **Borrow: a user-chosen pinned list at the top of Summary.** Apple's description: "shows how you're doing in each health category that day". Tapping a card drills into its detail.
- **Borrow: a "Highlights" feed below the pinned list** that describes change over time, with "Show All Highlights" at the end. In Pulse, write highlights as plain sentences such as "You slept 40 min more this week".
- **Avoid: hiding raw data behind several levels of drill-down.** Keep one tap from a card to its full history. The Trends section layout and the chart time ranges (D/W/M/6M/Y) are **not verified** from Apple's page.

## 8. Obsidian (links, backlinks)
Sources: [Internal links](https://obsidian.md/help/links), [Backlinks plugin](https://obsidian.md/help/plugins/backlinks)
- **Borrow: wikilink syntax.** `[[Note]]`, `[[Note#Heading]]`, `[[Note#^block]]` and `[[Note|alias]]`. Typing `[[` opens autocomplete; `[[#` lists headings in the current note.
- **Borrow: backlinks in two collapsible groups.** "Linked mentions" are real links. "Unlinked mentions" are plain-text occurrences of the note's title. Show both at the bottom of each Pulse note, with a context toggle.
- **Borrow: rewrite links automatically when a note is renamed** (Obsidian's default, with an option to prompt instead).
- **Avoid: block-ID links (`#^id`).** Obsidian notes they don't work elsewhere, which breaks portability of plain markdown.

---

## Heatmap reference (GitHub contribution graph)

**Primary source:** Primer design tokens, file [`src/tokens/component/contribution.json5`](https://github.com/primer/primitives/blob/main/src/tokens/component/contribution.json5). Hex values are resolved in the built CSS: [dark.css](https://unpkg.com/@primer/primitives@11.10.1/dist/css/functional/themes/dark.css) and [light.css](https://unpkg.com/@primer/primitives@11.10.1/dist/css/functional/themes/light.css), `@primer/primitives@11.10.1`. The same values were cross-checked against github.com's live theme CSS (fetched 2026-12-14; these hashed URLs will change): `github.githubassets.com/assets/dark-c5bda6dd9e5905d5.css` and `light-cd3e72af5b5a0f65.css`.

Token `contribution.default.bgColor.N` is the CSS variable `--contribution-default-bgColor-N`.

| Level | Dark | Light |
|---|---|---|
| 0 (empty) | `#151b23` | `#eff2f5` |
| 1 | `#033a16` | `#aceebb` |
| 2 | `#196c2e` | `#4ac26b` |
| 3 | `#2ea043` | `#2da44e` |
| 4 | `#56d364` | `#116329` |
| border (`--contribution-default-borderColor-0`, all levels) | `#0104090d` (5% alpha) | `#1f23280d` (5% alpha) |

How the levels map: light uses base green 1/3/4/6. Dark overrides level 1 to green.8, level 2 to green.6 and level 4 to green.2, so the scale gets lighter as it gets more intense. Level 3 has no dark override; it uses each theme's own `green.4`. Other themes exist: `dark-dimmed` (empty cell uses neutral.5), high-contrast variants, and seasonal palettes `winter` and `halloween`.

**Cell geometry** (verified from live github.com on 2026-12-14):
- Each cell is a `<td class="ContributionCalendar-day">` with `width: 10px`. Day rows are `<tr style="height: 10px">`. The table has `border-spacing: 3px`, so the pitch is 13px.
- From `profile-*.css`: `border-radius: 2px; border: .5px solid var(--contribution-default-borderColor-0)`.
- When days are selected, the other cells drop to `opacity: .5` (`.ContributionCalendar.days-selected`).

**For Pulse:** keep the 5 levels, the 10dp cell with 3dp gap and 2dp radius, and the 5% border so empty cells read as a grid on OLED black.
