package dev.pulse.tracker

import android.app.AlarmManager
import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.widget.Toast
import androidx.work.Constraints
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.concurrent.Executors
import org.json.JSONObject

abstract class PulseWidget : AppWidgetProvider() {
  override fun onUpdate(ctx: Context, mgr: AppWidgetManager, ids: IntArray) {
    val done = goAsync()
    Widgets.update(ctx, ids) { done.finish() }
  }

  override fun onAppWidgetOptionsChanged(ctx: Context, mgr: AppWidgetManager, id: Int, o: Bundle) {
    val done = goAsync()
    Widgets.update(ctx, intArrayOf(id)) { done.finish() }
  }

  override fun onDeleted(ctx: Context, ids: IntArray) {
    WidgetStore.remove(ctx, ids)
    val done = goAsync()
    Widgets.update(ctx, IntArray(0)) { done.finish() } // tell Wren what is left
  }

  override fun onRestored(ctx: Context, old: IntArray, new: IntArray) = WidgetStore.move(ctx, old, new)
}

class WidgetToday : PulseWidget()
class WidgetHabits : PulseWidget()
class WidgetFitness : PulseWidget()
class WidgetNutrition : PulseWidget()
class WidgetFinance : PulseWidget()
class WidgetAgenda : PulseWidget()
class WidgetHeatmap : PulseWidget()
class WidgetCapture : PulseWidget()
class WidgetWren : PulseWidget()

/** Redraws. Nothing polls: the system's 30-minute tick, app changes, taps and one alarm. */
object Widgets {
  private val worker = Executors.newSingleThreadExecutor()
  private const val TICK = "dev.pulse.tracker.WIDGET_TICK"

  /** `ids` null means every placed widget. */
  fun update(ctx: Context, ids: IntArray? = null, then: () -> Unit = {}) {
    val app = ctx.applicationContext
    worker.execute {
      try {
        draw(app, ids)
      } catch (e: Exception) {
        android.util.Log.w("PulseWidgets", "redraw failed: ${e.javaClass.simpleName}")
      } finally {
        then()
      }
    }
  }

  fun any(ctx: Context) = WidgetFamily.entries.any { it.ids(ctx).isNotEmpty() }

  /** The snapshot every widget draws from, or the reason there is none. */
  fun snapshot(ctx: Context, days: Int): Pair<JSONObject?, String?> {
    val now = LocalDateTime.now()
    val r = JSONObject(
      WrenBridge.widgets(
        WrenNotify.dataDir(ctx), now.toLocalDate().toString(), ZoneId.systemDefault().id,
        now.format(DateTimeFormatter.ofPattern("HH:mm")), days,
      )
    )
    return if (r.optBoolean("ok")) r.getJSONObject("data") to null else null to r.optString("err")
  }

  private fun draw(ctx: Context, only: IntArray?) {
    if (!any(ctx)) {
      WrenBridge.widgetsPlaced(WrenNotify.dataDir(ctx), "")
      return
    }
    val all = WidgetFamily.entries.flatMap { f -> f.ids(ctx).map { it to f } }
    val wanted = if (only == null) all else all.filter { it.first in only }
    WrenBridge.widgetsPlaced(WrenNotify.dataDir(ctx), WidgetStore.summary(ctx))
    val (data, err) = snapshot(ctx, all.maxOf { WidgetStore.get(ctx, it.first).days })
    val mgr = AppWidgetManager.getInstance(ctx)
    for ((id, family) in wanted) {
      mgr.updateAppWidget(id, WidgetRender(ctx, id, family, WidgetStore.get(ctx, id), mgr.getAppWidgetOptions(id)).build(data, err))
    }
    alarm(ctx, data)
  }

  /** One inexact, non-waking alarm: midnight, or when today's next timed event ends. */
  private fun alarm(ctx: Context, data: JSONObject?) {
    val now = LocalDateTime.now()
    var next = LocalDate.now().plusDays(1).atStartOfDay().plusSeconds(5)
    val events = data?.optJSONArray("events")
    for (i in 0 until (events?.length() ?: 0)) {
      val e = events!!.getJSONObject(i)
      val end = e.optString("end")
      if (e.optString("day") == now.toLocalDate().toString() && end.length == 5) {
        val at = now.toLocalDate().atTime(end.substring(0, 2).toInt(), end.substring(3).toInt())
        if (at > now && at < next) next = at
      }
    }
    val pi = PendingIntent.getBroadcast(
      ctx, 0, Intent(ctx, WidgetEvents::class.java).setAction(TICK),
      PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )
    ctx.getSystemService(AlarmManager::class.java)
      .set(AlarmManager.RTC, next.atZone(ZoneId.systemDefault()).toInstant().toEpochMilli(), pi)
  }

  fun action(ctx: Context, op: String, id: String, date: String, done: Boolean): JSONObject {
    val a = JSONObject().put("op", op).put("id", id).put("date", date).put("done", done)
    val r = JSONObject(WrenBridge.widgetAction(WrenNotify.dataDir(ctx), a.toString(), LocalDate.now().toString()))
    if (r.optBoolean("ok")) syncLater(ctx)
    return r
  }

  private fun syncLater(ctx: Context) {
    if (!WrenNotify.paired(ctx)) return
    val req = OneTimeWorkRequestBuilder<WidgetSyncWorker>()
      .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
      .build()
    WorkManager.getInstance(ctx).enqueueUniqueWork("widget-sync", ExistingWorkPolicy.APPEND_OR_REPLACE, req)
  }
}

class WidgetSyncWorker(ctx: Context, p: WorkerParameters) : Worker(ctx, p) {
  override fun doWork(): Result {
    val token = WrenNotify.token(applicationContext) ?: return Result.success()
    val sent = WrenBridge.widgetSync(WrenNotify.dataDir(applicationContext), token)
    // Backoff doubles from 30 s; after ten goes the next app open sends it.
    return if (sent || runAttemptCount >= 10) Result.success() else Result.retry()
  }
}

/** Ticks on a widget (complete a habit or task), the refresh alarm, and clock changes. */
class WidgetEvents : BroadcastReceiver() {
  override fun onReceive(ctx: Context, intent: Intent) {
    val uri: Uri? = intent.data
    val done = goAsync()
    if (uri?.scheme != "pulse-widget") {
      if (Widgets.any(ctx)) Widgets.update(ctx) { done.finish() } else done.finish()
      return
    }
    val app = ctx.applicationContext
    Thread {
      // pulse-widget://tap/<widget>/<op>/<id>/<date>/<done>
      val p = uri.pathSegments
      val why = try {
        val r = Widgets.action(app, p[1], p[2], p[3], p[4].toBoolean())
        if (r.optBoolean("ok")) null else r.optString("why")
      } catch (e: Exception) {
        "Couldn't save that. Open Pulse."
      }
      if (why != null) {
        android.os.Handler(android.os.Looper.getMainLooper()).post { Toast.makeText(app, why, Toast.LENGTH_LONG).show() }
      }
      Widgets.update(app) { done.finish() }
    }.start()
  }
}
