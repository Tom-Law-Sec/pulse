# Add-on: Health "Today" with activities and scheduled workouts

Source: the user's add-on to the Pulse brief (2026-12-14). **It overrides the main brief wherever they conflict.**
Build it in M4 (Workouts) and wire it into the Today dashboard in M5. M3 lays the groundwork: the Health tab opens on a
day view (date strip + calories/macros card), with slots kept for activities and scheduled workouts.

## 1. Health home screen
The Health tab opens on a day view (swipe or date strip to change day). It shows:
- Calories and macros for the day vs targets (rings or bars), linking into the meal log.
- Activities: Gadgetbridge-imported activities (walk, run, cycle…, with duration, steps, HR, kcal where present),
  manual activities, and completed workout sessions. One card each: icon, type, time, duration, key stats.
- Scheduled workouts from programs, as cards with status `Scheduled → In progress → Done / Skipped`.
- A daily summary line, e.g. "1 workout · 8,400 steps · 1,950 / 2,400 kcal eaten".

## 2. Scheduling workouts from programs
- On saving a parsed program: assign program days to weekdays (Day A = Mon, Day B = Wed), or "rotate in order on
  training days". Start date, optional end date.
- Sessions are **derived** from the schedule, not pre-created. A row is stored only when a session is started, moved
  or skipped. Move, skip, or add a one-off session on any day.
- Tables: `workout_schedule` (program, day mapping, start/end) and `scheduled_sessions` (overrides, with `status`).
  Document both in `DATA_MODEL.md`.

## 3. Tap a scheduled workout → log it
- Opens the session pre-filled from the program, plus "last time: 80 kg × 5".
- Per set: reps and weight (fast steppers, numeric keypad, copy previous set), tick done. Add/remove sets and
  exercises; mark warm-ups.
- On finish: "How did it feel?" **1–10** plus an optional note. This replaces 1–5 everywhere
  (`workout_feel.score` 1–10, UI, insights, tests). Optional per-exercise feel/RPE stays.
- Finished: the card becomes a completed activity with duration, total volume, PRs and feel score.
- A Gadgetbridge activity overlapping the same window: **offer** to merge (HR and kcal attach to the logged session).
  Never merge silently.

## 4. Tests and acceptance
- Unit tests: schedule generation (weekday mapping, rotation, moved and skipped sessions, DST and week boundaries);
  overlap detection for merging; feel score validation (1–10).
- Emulator acceptance, with screenshots in the milestone report:
  1. Paste a program and assign it to weekdays.
  2. Open today in Health and see the scheduled session.
  3. Tap it, log reps and weight, rate feel 1–10, finish.
  4. See it as a completed activity next to calories and an imported Gadgetbridge activity.
  5. Restart the app and confirm everything persisted.
