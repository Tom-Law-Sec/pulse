package dev.pulse.tracker

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.delay

internal object HealthWork {
  const val ACCESS = "android.permission.health.READ_HEALTH_DATA_IN_BACKGROUND"
  private const val NAME = "pulse-health-connect"

  fun supported(ctx: Context): Boolean {
    if (Build.VERSION.SDK_INT < 34) return false
    return try {
      ctx.packageManager.getPermissionInfo(ACCESS, 0)
      true
    } catch (_: PackageManager.NameNotFoundException) { false }
  }

  fun state(ctx: Context): String {
    val prefs = ctx.getSharedPreferences("health-source", Context.MODE_PRIVATE)
    if (!supported(ctx)) return "unsupported"
    return healthSchedule(prefs.getString("source", "").orEmpty(),
      prefs.getBoolean("enabled", false),
      ctx.checkSelfPermission(ACCESS) == PackageManager.PERMISSION_GRANTED)
  }

  fun reconcile(ctx: Context) {
    if (state(ctx) != "on") return
    val job = PeriodicWorkRequestBuilder<HealthWorker>(15, TimeUnit.MINUTES).build()
    WorkManager.getInstance(ctx).enqueueUniquePeriodicWork(NAME, ExistingPeriodicWorkPolicy.KEEP, job)
  }

  fun stop(ctx: Context) {
    ctx.getSharedPreferences("health-source", Context.MODE_PRIVATE)
      .edit().remove("enabled").remove("checked").apply()
    WorkManager.getInstance(ctx).cancelUniqueWork(NAME)
  }
}

internal fun healthSchedule(source: String, enabled: Boolean, granted: Boolean): String = when {
  healthProvider(source) == null || !enabled -> "off"
  !granted -> "permission"
  else -> "on"
}

/** Independent of the activity, WebView and whether the hub is paired or reachable. */
class HealthWorker(ctx: Context, params: WorkerParameters) : CoroutineWorker(ctx, params) {
  override suspend fun doWork(): Result = withContext(Dispatchers.IO) {
    val ctx = applicationContext
    if (Build.VERSION.SDK_INT < 34 || HealthWork.state(ctx) != "on") return@withContext Result.success()
    // The first periodic job starts at enrolment. Give the app time to leave
    // the foreground before deciding whether its normal minute poll covers it.
    if (WrenNotify.foreground) delay(10000)
    if (WrenNotify.foreground || HealthWork.state(ctx) != "on") {
      return@withContext Result.success()
    }
    try {
      val reader = HealthReader(ctx)
      if (reader.backgroundRead()) {
        Widgets.update(ctx)
        Result.success()
      } else Result.retry()
    } catch (e: CancellationException) {
      throw e
    } catch (_: SecurityException) {
      Result.success()
    } catch (_: Exception) {
      Result.retry()
    }
  }
}
