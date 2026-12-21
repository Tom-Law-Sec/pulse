# Pulse 0.1.5 · Health Connect

Use this route if Samsung Health or Garmin Connect already receives your watch data. Keep the existing watch pairing. Pulse does not need your Samsung or Garmin password.

1. On Android 14 or newer, open Health Connect in Android Settings. Under app permissions, allow Samsung Health or Garmin Connect to **write** the measurements you want to share. Sync your watch in that app.
2. In Pulse open **Workouts → Watch & imports**. Select the app that wrote the records. Health Connect can show which app contributed each entry. Choose one provider.
3. Allow Pulse to read the measurements you want, then tap **Sync now**. If the permission dialog no longer appears, use **Health Connect settings** to manage access.
4. Check Health for steps, latest heart rate and daily active calories. Check Workouts for completed sessions. Compare one recent session with the provider app.

## Background sync

Open **Workouts → Watch & imports → Enable background sync**. Grant Pulse the additional permission to read Health Connect while the app is closed. If the prompt is unavailable, check **Health Connect → App permissions → Pulse → Additional access**. If the device does not support background reads, update Android and Health Connect. Changing sources or disconnecting resets background opt-in.

The app checks today and yesterday on startup and roughly every minute while open. When enabled, Android schedules a separate check about every 15 minutes while Pulse is in the background. Battery restrictions, Doze, force-stop and provider delays can postpone updates. Reopen Pulse after force-stopping it. This setting does not run direct Bluetooth in the background.

The last check time indicates a completed local read, including a read that found no new data. It does not confirm a watch sync or server delivery. If paired, the background task also attempts normal hub sync for pending data over the existing pinned connection. Offline imports remain on the device until sync succeeds. Turn off background sync to stop the scheduled task without disconnecting the provider.

## Data coverage
 The provider controls when it publishes data. A paired hub receives imported workout summaries and daily values through regular sync, where Wren can read them. No raw heart rate timeline, location, session notes or login details are imported. Disconnect stops new Health Connect imports and retains existing records. Revoke system access in Health Connect.

Pulse uses an exercise record for a workout. Some providers only supply daily metrics. The app does not infer a workout from a heart-rate spike. Daily active calories replace the workout-only figure when available. They are never added to it. Workout calorie estimates use active energy intervals contained within that workout. Two imported workouts with the same start timestamp are treated as the same session. Different start times can create duplicates. Existing sessions are not enriched when a second source adds details. Daily steps retain the highest total seen for the day.

For exercise names, weights, reps and the muscle map, prefer a detailed FIT file before importing a summary. Health Connect in this release does not read individual lifts or VO₂ max. Direct Bluetooth remains experimental. Apple Health is not an Android data source.
