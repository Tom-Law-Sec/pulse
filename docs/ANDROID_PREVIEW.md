# Pulse 0.1.2 Android preview

Install the signed ARM64 APK on Android. Existing Pulse users should update in place. Bluetooth features require Android 12 or later. This preview is intended for testing.

## Watch and activity

In **Workouts → Garmin tactix 7**, choose **Connect watch**. Allow Nearby devices and tap again if prompted. Select the watch you recognise. If it is not already paired, open Pair Phone on the watch. Keep Pulse open. The connection is foreground only.

Direct sync is experimental. It uses plain Garmin Multi-Link for live heart rate, cumulative steps and recent activity and metrics FIT files. The activity directory is checked roughly once a minute while connected. Pulse looks back 24 hours, requests up to 12 recent files per check and accepts single-session files up to 4 MiB each. Firmware that requires another transfer protocol may not work. There is no full historical heart-rate backfill, GPS track or multi-sport import in this build.

Check the step and heart-rate readings against the watch. After a run, cardio session or strength workout, save it on the watch and allow at least two minutes. Look in History for duration, calories and heart rate. Check that the session appears once. For strength work compare recognised exercises, weight and reps. Muscle highlights are estimates from the local exercise library. Unknown lifts are omitted. The phone retains existing bridge imports rather than replacing them.

Keep your current pairing until you verify direct sync. **Use heart-rate broadcast** is a separate heart-rate-only option. **Choose FIT or Gadgetbridge file** accepts a Garmin activity FIT file directly, or an export from Gadgetbridge. A linked export folder is optional. Files are parsed locally. Paired Pulse hubs receive the normal synced data.

## Other changes

- Health separates workout calories from food intake. Steps, heart rate and VO₂ max show dashes when unavailable. VO₂ max requires a supported Garmin Max MET record.
- Use Show movement during a logged workout. Squats, bench presses, curls and Romanian deadlifts have built-in illustrations for selected variants. Other exercises can use the optional photo pack in Settings.
- Calendar lets you choose a day from the week strip and tap an hour to create an event. Calendar sync still uses CalDAV.
- With a paired agent, Workouts can start a planning conversation and Finance can request categorisation of uncategorised spending. Review the changes in Pulse. The request asks the assistant to skip income and unclear items. This is a model instruction, not a transaction-level restriction.
- Education opens the notebook address saved on this device. Use the Pulse button to exit. To get started, host a notebook service such as [Open Notebook](https://github.com/lfnovo/open-notebook) and connect to its web interface over HTTPS. Confirm it works in a phone browser, then enter that address in Education. Never paste passwords or access tokens into the address.
- The animated robin and updated launcher icon are included.

## Test status

Emulator and simulated packet tests cannot establish compatibility with a physical watch. If something fails, report the status displayed and the type of activity. Do not share Bluetooth logs, private exports, financial records or credentials.
