# Home screen widgets

Nine widgets, for Android 7 and later. They read the database on the phone, so they work offline and with Pulse closed.

## Add one

- In Pulse: **Settings → Widgets → Add …**. Your launcher asks where to put it.
- From the home screen: long-press an empty space → **Widgets** → **Pulse** → drag one out.

Resize by long-pressing the widget and dragging its handles. Larger sizes show more.

## Customise one

Long-press the widget and choose its settings button, or use **Settings → Widgets → Customise …**. Android 11 and earlier: use the Pulse route. Each copy keeps its own choices, with a live preview.

Every widget has theme (follow phone, dark, light, Material You on Android 12+), accent, background opacity and density.

| Widget | Shows | Taps | Extra choices |
|---|---|---|---|
| Today | progress, events, tasks, habits, workout, one insight | tick tasks and habits, start workout | sections, hide amounts |
| Habits | streaks, today, last 7 days | tick a check habit | which habits |
| Habit heatmap | a year-style grid of habit days (and workouts), last 7 and 30 days consistency | opens Habits | which habits, count workouts, Ember or Green |
| Fitness | today's workout, steps and watch figures, week | start or resume | which figures |
| Nutrition | calories, protein, carbs, fat | add meal, scan barcode | rings or bars |
| Finance | month's spending, budgets, net worth, 14-day chart | add transaction | hide amounts (on by default) |
| Calendar and tasks | events and tasks by day | tick tasks, add task or event | 1, 3, 7 or 14 days |
| Quick capture | shortcuts | note, task, expense, meal | which shortcuts |
| Wren | today's insight | new chat, hands-free voice (paired phones) | insight, hide amounts |

## Good to know

- Habits that count an amount or have steps open Pulse instead of ticking. A habit to avoid never ticks from a widget.
- The heatmap shows as many weeks as fit; a tall widget stacks two rows of weeks. A finished workout counts as one thing done that day, and a day without one is not counted against you.
- A widget showing yesterday writes nothing when tapped; it redraws.
- Widgets redraw when you leave Pulse, after a widget tap or a background health import, at midnight, when a timed event ends and about every 30 minutes. Changes Wren makes on the server appear after Pulse next syncs.
- After a shortcut opens a screen, the arrow in Pulse goes to that section and the phone's Back returns to the home screen.
- Android 15 and later disables the widgets of an app you force stop, until you open it again.
- "Hide amounts" hides money on the home screen. It does not lock the app.
- Net worth and investments appear only if your finance app feeds them through the hub.
- Text uses the phone's own fonts; launchers cannot load the app's Geist font.

## How it is built

`crates/pulse-core/src/widgets.rs` makes one snapshot and applies taps through the same methods the app uses. `WidgetRender.kt` draws it with `RemoteViews`. A tap writes to the database, then WorkManager sends it to the hub when there is a network. Taps enter through components that are not exported.
