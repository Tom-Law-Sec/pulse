package dev.pulse.tracker

import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.RemoteInput
import org.json.JSONObject
import java.security.MessageDigest

/** No Android types, so a plain JVM test can run it. */
object ApprovePolicy {
  fun asks(kind: String?) = kind == "plan" || kind == "hermes_approval"

  /**
   * Approve is offered only when all hold: Android 12+ (so the unlock requirement works), a
   * command card (a question gets Reply only), the hub says the whole card fits, a screen lock
   * exists, and the text shown hashes to the digest the hub gave.
   */
  fun mayApprove(sdk: Int, kind: String?, hubApprovable: Boolean, lockSet: Boolean, textMatches: Boolean) =
    sdk >= 31 && asks(kind) && hubApprovable && lockSet && textMatches

  fun sha256(s: String): String =
    MessageDigest.getInstance("SHA-256").digest(s.toByteArray(Charsets.UTF_8)).joinToString("") { "%02x".format(it) }

  /** The notification was built from exactly the text the hub's digest is for. */
  fun textMatches(cardText: String?, digest: String?) = cardText != null && digest != null && sha256(cardText) == digest
}

/**
 * Approve / Deny / Reply on an approval notification. The answer goes to the hub's own approval
 * route (same checks as the app) with the digest of the text shown; one attempt, never queued.
 */
object WrenCard {
  const val ACT = "dev.pulse.tracker.CARD_"
  private const val SCHEME = "pulse-card"
  private const val NID = 0 // one notification per card: the tag is the card

  private fun tag(id: String) = "card:$id"

  /** Unique per card and action, so no two PendingIntents are the same object. */
  private fun uri(id: String, what: String, digest: String? = null): Uri =
    Uri.Builder().scheme(SCHEME).authority("card").appendPath(id).appendPath(what)
      .apply { if (digest != null) appendPath(digest) }.build()

  private fun open(ctx: Context, id: String, conversation: String): PendingIntent? {
    val u = uri(id, "open")
    return ctx.packageManager.getLaunchIntentForPackage(ctx.packageName)?.let {
      it.setData(u).putExtra(WrenNotify.EXTRA_OPEN, "chat:$conversation")
      PendingIntent.getActivity(ctx, u.hashCode(), it, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }
  }

  private fun act(ctx: Context, id: String, what: String, digest: String, mutable: Boolean = false): PendingIntent {
    val u = uri(id, what, digest)
    val i = Intent(ctx, WrenReceiver::class.java).setAction(ACT + what).setData(u) // explicit
    // Only RemoteInput needs a mutable one (before Android 12 every one is mutable).
    val flags = PendingIntent.FLAG_UPDATE_CURRENT or when {
      !mutable -> PendingIntent.FLAG_IMMUTABLE
      Build.VERSION.SDK_INT >= 31 -> PendingIntent.FLAG_MUTABLE
      else -> 0
    }
    return PendingIntent.getBroadcast(ctx, u.hashCode(), i, flags)
  }

  private fun lockSet(ctx: Context) = ctx.getSystemService(KeyguardManager::class.java).isDeviceSecure

  private fun notify(ctx: Context, id: String, n: Notification) {
    try {
      NotificationManagerCompat.from(ctx).notify(tag(id), NID, n)
      WrenNotify.refreshGroup(ctx, latest = n.contentIntent.takeIf { n.category != Notification.CATEGORY_STATUS })
    } catch (e: SecurityException) {
      // notifications not allowed
    }
  }

  /** The card's notification: the whole text, buttons only where the rules allow them. */
  fun post(ctx: Context, m: WrenMsg) {
    val id = m.approvalId ?: return
    val text = m.cardText ?: m.body.ifBlank { m.title }
    val matches = ApprovePolicy.textMatches(m.cardText, m.digest)
    val digest = m.digest.orEmpty()
    val tap = open(ctx, id, m.conversationId ?: "main")
    val channel = WrenNotify.channelFor(m, WrenNotify.CH_REMINDERS)
    val neutral = NotificationCompat.Builder(ctx, channel)
      .setGroup(WrenNotify.GROUP)
      .setSmallIcon(R.drawable.ic_wren)
      .setContentTitle("Wren needs your OK")
      .setContentText("Unlock the phone to read it")
      .setContentIntent(tap)
      .build()
    val b = NotificationCompat.Builder(ctx, channel)
      .setGroup(WrenNotify.GROUP)
      .setSmallIcon(R.drawable.ic_wren)
      .setContentTitle(m.title)
      .setContentText(text.lineSequence().first())
      .setStyle(NotificationCompat.BigTextStyle().bigText(text))
      .setCategory(NotificationCompat.CATEGORY_MESSAGE)
      .setVisibility(NotificationCompat.VISIBILITY_PRIVATE) // the command is not shown on the lock screen
      .setPublicVersion(neutral)
      .setContentIntent(tap)
      .setAutoCancel(true)
      .setOnlyAlertOnce(true)
    if (matches) {
      if (ApprovePolicy.mayApprove(Build.VERSION.SDK_INT, m.approvalKind, m.approvable, lockSet(ctx), true)) {
        b.addAction(NotificationCompat.Action.Builder(0, "Approve", act(ctx, id, "approve", digest))
          .setAuthenticationRequired(true).build())
      }
      if (ApprovePolicy.asks(m.approvalKind)) b.addAction(0, "Deny", act(ctx, id, "deny", digest))
      b.addAction(NotificationCompat.Action.Builder(0, "Reply", act(ctx, id, "reply", digest, mutable = true))
        .addRemoteInput(RemoteInput.Builder(WrenNotify.KEY_REPLY).setLabel("Reply to Wren").build())
        .setAllowGeneratedReplies(false).build())
    }
    notify(ctx, id, b.build())
  }

  /** What the card's notification becomes after a tap. No buttons, so no second tap; it times out. */
  private fun status(ctx: Context, id: String, text: String) {
    notify(ctx, id, NotificationCompat.Builder(ctx, WrenNotify.CH_REMINDERS)
      .setGroup(WrenNotify.GROUP)
      .setSmallIcon(R.drawable.ic_wren)
      .setContentTitle("Wren")
      .setVisibility(NotificationCompat.VISIBILITY_SECRET)
      .setContentText(text)
      .setStyle(NotificationCompat.BigTextStyle().bigText(text))
      .setCategory(NotificationCompat.CATEGORY_STATUS)
      .setContentIntent(open(ctx, id, "main"))
      .setAutoCancel(true)
      .setOnlyAlertOnce(true)
      .setTimeoutAfter(5 * 60_000L)
      .build())
  }

  private fun stateText(state: String, answer: String): String = when (state) {
    "approved", "running", "done" -> "Approved"
    "denied" -> "Denied"
    "detail" -> if (answer.isBlank()) "You replied" else "You replied: ${answer.take(100)}"
    "expired" -> "Expired unanswered"
    "failed" -> "Failed"
    else -> state
  }

  fun outcome(what: String, r: JSONObject): String = when {
    r.optBoolean("ok") -> when (what) {
      "approve" -> "Approved. Wren is running it; the result will be in the chat."
      "deny" -> "Denied."
      else -> "Reply sent."
    }
    else -> when (r.optString("err")) {
      "answered" -> "Already answered: ${stateText(r.optString("state"), r.optString("answer"))}."
      "refused" -> "Not done: ${r.optString("why").take(200)}"
      "offline" -> "No connection to the hub. Nothing was sent and nothing is saved. Open Pulse to answer."
      "unsure" -> "The hub didn't answer. It may have gone through: check in Pulse."
      "auth" -> "Pulse is no longer paired with the hub. Open Pulse."
      "pin" -> "The hub's certificate changed. Nothing was sent. Open Pulse."
      else -> "The hub could not take that. Open Pulse."
    }
  }

  private fun unlocked(km: KeyguardManager): Boolean {
    // The keyguard state can lag the unlock that fired the intent by a moment; fail closed after 1 s.
    repeat(10) {
      if (!km.isDeviceLocked) return true
      Thread.sleep(100)
    }
    return !km.isDeviceLocked
  }

  /** Approve, Deny or Reply was tapped. */
  fun onAction(ctx: Context, intent: Intent, pending: BroadcastReceiver.PendingResult) {
    val seg = intent.data?.takeIf { it.scheme == SCHEME }?.pathSegments.orEmpty()
    val (id, what, digest) = Triple(seg.getOrNull(0), seg.getOrNull(1), seg.getOrNull(2))
    val choice = when (what) { "approve" -> "approve"; "deny" -> "deny"; "reply" -> "detail"; else -> null }
    val text = if (what == "reply") RemoteInput.getResultsFromIntent(intent)?.getCharSequence(WrenNotify.KEY_REPLY)?.toString() else null
    if (id == null || what == null || digest == null || choice == null || (what == "reply" && text.isNullOrBlank())) {
      pending.finish()
      return
    }
    val km = ctx.getSystemService(KeyguardManager::class.java)
    if (what == "approve" && (Build.VERSION.SDK_INT < 31 || !km.isDeviceSecure)) {
      status(ctx, id, "Set a screen lock to approve here. Nothing was sent.")
      pending.finish()
      return
    }
    status(ctx, id, "Sending…") // no buttons from here on, so it can't be tapped twice
    Thread {
      try {
        // SystemUI enforces the unlock on a tap, but a notification listener can fire the intent
        // itself: check here too. The intent can arrive a moment before the lock state shows
        // the unlock, so give it a few seconds.
        if (what == "approve" && !unlocked(km)) {
          status(ctx, id, "The phone was still locked, so nothing was sent. Open Pulse to approve.")
          return@Thread
        }
        val token = WrenNotify.token(ctx)
        val r = if (token == null) JSONObject().put("err", "auth")
        else JSONObject(WrenBridge.answerCard(WrenNotify.dataDir(ctx), token, id, choice, text, digest))
        status(ctx, id, outcome(what, r))
      } finally {
        pending.finish()
      }
    }.start()
  }

  /** On contact with the hub: close the notification of a card that was answered, expired or removed. */
  fun refresh(ctx: Context) {
    val token = WrenNotify.token(ctx) ?: return
    val nm = ctx.getSystemService(NotificationManager::class.java)
    val gone = mutableSetOf<String>()
    for (sbn in nm.activeNotifications) {
      val t = sbn.tag ?: continue
      if (sbn.id != NID || !t.startsWith("card:") || sbn.notification.category != Notification.CATEGORY_MESSAGE) continue
      val r = JSONObject(WrenBridge.cardState(WrenNotify.dataDir(ctx), token, t.removePrefix("card:")))
      if (!r.optBoolean("ok")) break // offline or unpaired: try at the next contact
      if (r.optString("state") != "pending") {
        nm.cancel(t, NID)
        gone += t
      }
    }
    if (gone.isNotEmpty()) WrenNotify.refreshGroup(ctx) { it.id == NID && it.tag in gone }
  }
}
