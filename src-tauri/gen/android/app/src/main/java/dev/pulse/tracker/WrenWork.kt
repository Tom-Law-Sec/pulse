package dev.pulse.tracker

import android.content.Context
import androidx.work.Constraints
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import org.json.JSONObject
import java.util.concurrent.TimeUnit

object WrenWork {
  private const val NAME = "wren-catch-up"

  /** Backup for the stream: fetch missed messages every 15 min (Android's minimum). */
  fun schedule(ctx: Context) {
    if (!WrenNotify.paired(ctx)) return
    val req = PeriodicWorkRequestBuilder<WrenCatchUpWorker>(15, TimeUnit.MINUTES)
      .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
      .build()
    WorkManager.getInstance(ctx).enqueueUniquePeriodicWork(NAME, ExistingPeriodicWorkPolicy.KEEP, req)
  }

  const val SNOOZED = "wren-snoozed"

  fun cancel(ctx: Context) {
    val work = WorkManager.getInstance(ctx)
    work.cancelUniqueWork(NAME)
    work.cancelAllWorkByTag(SNOOZED)
  }
}

class WrenCatchUpWorker(ctx: Context, p: WorkerParameters) : Worker(ctx, p) {
  override fun doWork(): Result {
    val generation = WrenNotify.generation(applicationContext)
    val token = WrenNotify.token(applicationContext) ?: return Result.success()
    val r = JSONObject(WrenBridge.fetch(WrenNotify.dataDir(applicationContext), token, WrenNotify.lastId(applicationContext)))
    if (!r.optBoolean("ok")) return if (r.optString("err") == "auth") Result.success() else Result.retry()
    val a = r.getJSONArray("msgs")
    WrenNotify.deliver(applicationContext, (0 until a.length()).map { WrenMsg.from(a.getJSONObject(it)) }, generation)
    WrenCard.refresh(applicationContext, generation)
    return Result.success()
  }
}

/** Shows a snoozed message again. */
class WrenRepostWorker(ctx: Context, p: WorkerParameters) : Worker(ctx, p) {
  override fun doWork(): Result {
    val d = inputData
    val generation = d.getLong(NotificationPolicy.GENERATION, 0)
    if (!WrenNotify.current(applicationContext, generation) || !WrenNotify.paired(applicationContext)) return Result.success()
    WrenNotify.post(
      applicationContext,
      WrenMsg(d.getLong("id", 0), d.getString("kind") ?: "checkin", d.getString("title") ?: "", d.getString("body") ?: "",
        conversationId = d.getString("conversation")),
      null, generation,
    )
    return Result.success()
  }
}
