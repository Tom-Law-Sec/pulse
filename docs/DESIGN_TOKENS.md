# Pulse design tokens

Implemented as CSS custom properties in `crates/pulse-ui/tokens.css`, and shown live in the app under Settings → Developer → Style guide. Dark is the default; light is opt-in through `data-theme="light"` on `<html>`. The direction comes from `UI_RESEARCH.md`: Linear/Things-style calm density, a GitHub heatmap, and one accent colour.

## Colour

| Token | Dark | Light | Use |
|---|---|---|---|
| `--bg` | `#0d1117` | `#ffffff` | app background |
| `--surface-1` | `#151b23` | `#f6f8fa` | cards, tab bar |
| `--surface-2` | `#1d2530` | `#eef1f4` | inputs, raised rows, sheets |
| `--surface-3` | `#262f3b` | `#e3e8ed` | pressed or selected state |
| `--border` / `--border-strong` | `#2a313c` / `#3d4450` | `#d1d9e0` / `#b7c0c9` | 1px hairlines / focus outline |
| `--text` | `#e6edf3` | `#1f2328` | primary text |
| `--text-muted` | `#9198a1` | `#59636e` | secondary text |
| `--accent` | `#5c9dff` | `#0969da` | the one accent: primary actions, selection, focus |
| `--success` / `--warn` / `--error` | `#3fb950` / `#d29922` / `#f85149` | `#1a7f37` / `#9a6700` / `#d1242f` | semantic only, never decoration |
| `--*-soft` | colour at 16–18% | same | tinted backgrounds for chips and banners |

**Measured contrast (WCAG 2.x), text on `--bg` / on `--surface-2`:**
- Dark: text 16.0 / 13.1, muted 6.5 / 5.3, accent 7.0 / 5.7, success 7.5 / 6.1, warn 7.5 / 6.1, error 5.7 / 4.6. Text on the accent background: 7.0.
- Light: text 15.8 / 13.9, muted 6.1 / 5.4, accent 5.2 / 4.6, error 5.2 / 4.6, success 5.1 / **4.48**, warn 4.9 / **4.29**. Text on the accent background: 5.2.
- **Rule:** in the light theme, success and warn on `--surface-2` are for icons or large/bold text (≥ 3:1) only. Body text in those colours goes on `--bg` or `--surface-1`.

**Heatmap** (GitHub contribution graph, Primer primitives 11.10.1, verified in UI_RESEARCH.md):

| Level | Dark | Light |
|---|---|---|
| 0 | `#151b23` | `#eff2f5` |
| 1 | `#033a16` | `#aceebb` |
| 2 | `#196c2e` | `#4ac26b` |
| 3 | `#2ea043` | `#2da44e` |
| 4 | `#56d364` | `#116329` |
| cell border | `#0104090d` | `#1f23280d` |

- **Per-habit scale:** level *k* (1–4) is `color-mix(in oklab, <habit colour> {30, 55, 78, 100}%, var(--heat-0))`. The mixing happens in CSS, so it works in both themes.
- **Nothing due that day:** a transparent cell with a dashed `--border` outline, so it reads differently from "due but not done" (filled `--heat-0`).

## Typography
One system font stack (Roboto on Android). No webfonts, so nothing to download.

| Token | Size / line height | Use |
|---|---|---|
| `xs` | 12 / 16 | captions, heatmap labels, legends |
| `sm` | 14 / 20 | secondary text, list metadata, tab labels |
| `md` | 16 / 24 | body, inputs, buttons |
| `lg` | 20 / 28 | section and card titles |
| `xl` | 28 / 34 | screen titles |

- Weights: 400 regular, 500 medium, 650 bold.
- Numbers use `font-variant-numeric: tabular-nums` in stats and amounts.
- Sizes are in px but scale with Android font size, because WebView text zoom follows the system setting. Check this in M6.

## Spacing, radii, sizing
- Spacing on a 4-pt base: `--sp-1..7` = 4, 8, 12, 16, 24, 32, 48. Screen gutter 16; gap between cards 12.
- Radii: `sm` 6 (chips, inputs), `md` 10 (buttons, rows), `lg` 16 (cards, sheets), `full` (pills, toggles), `cell` 2 (heatmap).
- Touch targets are ≥ 48 px (`--touch`). Visual elements may be smaller as long as their hit area isn't.

## Elevation and blur
- Dark mode shows depth with lighter surfaces (`surface-1` → `surface-3`), not shadows.
- Translucency plus `backdrop-filter: blur(16px)` is used **only** on the tab bar, top bar and bottom sheets. It is never used on scrolling content, which keeps scrolling cheap on the S23.
- Sheets get `--shadow-sheet` and a `--scrim` behind them.

## Motion
- `fast` 120 ms (press, toggle), `base` 200 ms (sheet, tooltip), `slow` 320 ms (screen transitions, exercise-demo crossfade).
- Easing: `cubic-bezier(0.2, 0, 0, 1)` (decelerate).
- `prefers-reduced-motion` sets all durations to 0.

## Icons
- **Lucide** (ISC licence) through the `icondata` crate's `lucide` feature. The SVG path data is compiled into the WASM, so there are no runtime requests and no icon font.
- Stroke icons, 20 px in rows, 24 px in the tab bar, stroke `currentColor`.
- Attribution goes on the licences screen (M6).
