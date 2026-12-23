package dev.pulse.tracker

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.app.RemoteInput
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.workDataOf
import org.json.JSONObject
import java.util.concurrent.TimeUnit

/** Done / Not yet / Snooze / Reply from a Wren notification, and restart after boot. */
class WrenReceiver : BroadcastReceiver() {
  override fun onReceive(ctx: Context, intent: Intent) {
    val action = intent.action ?: return
    if (action == Intent.ACTION_BOOT_COMPLETED || action == Intent.ACTION_MY_PACKAGE_REPLACED) {
      WrenWork.schedule(ctx)
      WrenService.start(ctx)
      return
    }
    if (action.startsWith(WrenCard.ACT)) {
      WrenCard.onAction(ctx, intent, goAsync()) // Approve / Deny / Reply on an approval card
      return
    }
    val what = action.removePrefix("dev.pulse.tracker.WREN_")
    val m = WrenMsg(
      intent.getLongExtra("id", 0), intent.getStringExtra("kind") ?: "checkin",
      intent.getStringExtra("title") ?: "", intent.getStringExtra("body") ?: "",
      conversationId = intent.getStringExtra("conversation"),
    )
    val reply = if (what == "reply") RemoteInput.getResultsFromIntent(intent)?.getCharSequence(WrenNotify.KEY_REPLY)?.toString() else null
    if (what == "reply" && reply.isNullOrBlank()) return
    val pending = goAsync()
    Thread {
      try {
        val token = WrenNotify.token(ctx)
        val r = if (token == null) JSONObject().put("err", "auth")
          else JSONObject(WrenBridge.answer(WrenNotify.dataDir(ctx), token, m.id, what, reply))
        when {
          // shortcut: a failed answer is not queued; the buttons stay so it can be retried.
          !r.optBoolean("ok") -> {
            val err = r.optString("err")
            val why = when (err) {
              "unsure" -> "(Wren's hub didn't answer. It may have arrived: check in Pulse.)"
              "auth" -> "(Pulse is no longer paired with the hub. Open Pulse.)"
              "pin" -> "(The hub's certificate changed. Nothing was sent. Open Pulse.)"
              "offline" -> "(Couldn't reach Wren's hub. Try again.)"
              else -> "(The hub could not take that. Open Pulse.)"
            }
            val sent = if (err == "unsure") "Maybe sent" else "Not sent"
            WrenNotify.post(ctx, m, if (reply == null) why else "$sent: $reply\n$why", retry = true)
          }
          what == "reply" -> WrenNotify.post(ctx, m, reply)
          what == "snooze" -> {
            WrenNotify.cancel(ctx, m.id)
            WorkManager.getInstance(ctx).enqueue(
              OneTimeWorkRequestBuilder<WrenRepostWorker>()
                .setInitialDelay(1, TimeUnit.HOURS)
                .setInputData(workDataOf("id" to m.id, "kind" to m.kind, "title" to m.title, "body" to m.body,
                  "conversation" to m.conversationId))
                .build()
            )
          }
          else -> WrenNotify.cancel(ctx, m.id)
        }
      } finally {
        pending.finish()
      }
    }.start()
  }
}
