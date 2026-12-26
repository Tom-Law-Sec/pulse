# Multi-week training programmes

Open **Workouts → Programmes → Import programme**. Select a JSON file and a local start date. Check the first and last dates, week selector, targets and exercise matches. Choose **Confirm and save** or **Cancel**. An update to the same instance shows **Confirm update**.

In Wren, attach the JSON to an owner message and ask to import it starting on a specific date. Wren calls `workouts.import_program(file_id, start_date)` with the attachment ID and an ISO date. Only the owner's confirmation saves the preview. Changing the attachment, date, matches or saved revision requires another preview. PDFs can be read separately with `chat.read_file`. The workout importer accepts structured JSON.

### If a file will not open

- For a JSON file in a paired chat, tap **Preview in Workouts** under the attachment. This downloads the bytes directly to the preview. It works for files you sent and files you received. Choose a start date and review the plan before saving.
- For a local file, **Choose file** uses the same reader as chat. **Use system picker** offers a second way to open the file. Check its byte count against the original. If the file is a downloaded page or a ZIP, download the original JSON or extract it first.
- Send PDFs in **Wren → + → Files** for page-by-page reading. A PDF does not define the IDs, dates and repeated weeks required to import a programme. Ask for the structured v1 file for Workouts.

## V1 example

This two-week programme runs the introductory week once, then repeats the second week. Start on a Saturday, for example 2027-01-02. The repository also includes a [synthetic 80-session example](../fixtures/workouts/sequence-v1.json).

```json
{
  "version": 1,
  "id": "weekend-training",
  "name": "Weekend training",
  "weekdays": [6, 7],
  "repeat_from_week": 2,
  "routines": [
    {"id": "warm", "items": [{"id": "walk", "name": "Walk", "duration_s": 180}]}
  ],
  "weeks": [
    {"week": 1, "sessions": [
      {"id": "lift-1", "name": "Baseline", "items": [
        {"routine": "warm"},
        {"id": "press", "name": "Bench press", "sets": 3, "reps": [6, 8], "rir": 2, "rest_s": 90},
        {"id": "carry", "name": "Suitcase carry", "duration_s": 30, "per_side": true}
      ]},
      {"id": "run-1", "name": "Distance check", "items": [
        {"id": "distance", "name": "Run", "duration_s": 1800, "effort": 4, "check": true, "notes": "Record km"}
      ]}
    ]},
    {"week": 2, "sessions": [
      {"id": "lift-2", "name": "Circuit", "items": [
        {"id": "check", "name": "Press-up check", "check": true, "rir": 2},
        {"id": "pair", "name": "Finisher", "rounds": 2, "optional": true, "between_moves_s": 15, "between_rounds_s": 60,
          "items": [
            {"id": "push", "name": "Press-ups", "reps": 8, "omit_rounds": [1]},
            {"id": "row", "name": "Dumbbell row", "reps": 10, "per_side": true}
          ]}
      ]},
      {"id": "run-2", "name": "Intervals", "items": [
        {"routine": "warm"},
        {"id": "effort", "name": "Run", "sets": 4, "duration_s": 120, "effort": 7,
         "recovery_s": 60, "include_final_recovery": true, "notes": "Walk for the recoveries"}
      ]}
    ]}
  ]
}
```

## Scheduling and identity

- Week numbers begin at 1. List ISO weekdays in training order, beginning with the start weekday. For Saturday through Tuesday use `[6, 7, 1, 2]`. Every week contains exactly one session per listed weekday.
- Omit `repeat_from_week` for a finite plan. An inclusive tail of 17 in a 20-week plan runs weeks 1–16 once. The first cycle covers 17–20. Week 21 uses week 17 in cycle 2. Week 25 uses week 17 in cycle 3. Rest days, skips, moves and daylight saving do not shift subsequent dates.
- Use stable IDs of up to 96 ASCII letters, numbers, dots, underscores or hyphens. The programme ID plus the start date identifies an instance. A different start creates another instance. Session IDs are unique across the file. Expanded item keys are unique within a session. Circuit items use `circuit-id/item-id`.
- A reimport can revise future targets. Already started workouts keep their original targets, order, sets and results. An update cannot repurpose a calendar slot that already has an override. The original date identifies a moved occurrence.

## Prescriptions

Routine references expand at the exact position where they appear. Empty, circular, missing and excessively nested references are rejected. Work supports 1–50 sets or circuit rounds, a rep count or inclusive pair, timed work in seconds, optional kg, RIR, effort, per-side instructions, rest, check status, optional work and notes. Omitted rounds are one-based. A circuit movement uses the remaining round count as its set count. Recoveries normally fall between efforts. Set `include_final_recovery` to include one after the last effort.

Mark individual sets as completed and use the item result for non-set measurements or notes. Comparable loads come from earlier completed work in that instance, with matching exercise variant, rep range or time, effort, RIR and side requirements. Unmatched exercises become custom entries on confirmation.

Use UTF-8 JSON up to 2 MiB. Version 0.1.18 also accepts UTF-16 with a byte order mark. Both the original and the decoded text must fit within the limit. The reader bounds expansion to 8 MiB, 32,768 steps, 512 unique exercise names and 200 items per session. A fixed calendar length is never required. Both the app and hub need schema v10 for sync.
