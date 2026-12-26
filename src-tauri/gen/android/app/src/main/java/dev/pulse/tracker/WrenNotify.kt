package dev.pulse.tracker

import android.annotation.SuppressLint
import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.service.notification.StatusBarNotification
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.Person
import androidx.core.app.RemoteInput
import androidx.core.content.ContextCompat
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import dev.pulse.secrets.SecretStore
import org.json.JSONObject

/** One message from Wren, as the hub sends it. */
data class WrenMsg(
  val id: Long, val kind: String, val title: String, val body: String,
  // Only on an approval card (hub 2026-12-19 and later); absent from older hubs.
  val approvalId: String? = null, val approvalKind: String? = null, val conversationId: String? = null,
  val cardText: String? = null, val digest: String? = null, val approvable: Boolean = false,
) {
  companion object {
    private fun JSONObject.str(k: String) = if (isNull(k)) null else getString(k)

    fun from(o: JSONObject) = WrenMsg(
      o.getLong("id"), o.getString("kind"), o.getString("title"), o.optString("body"),
      o.str("approval_id"), o.str("approval_kind"), o.str("conversation_id"),
      o.str("card_text"), o.str("digest"), o.optBoolean("approvable"),
    )
  }
}

/** Channels, conversation-style posting, and the delivered-up-to cursor (D42). */
object WrenNotify {
  const val CH_CONNECTION = "wren_connection"
  const val CH_CHECKINS = "wren_checkins"
  const val CH_REMINDERS = "wren_reminders"
  /** For what concerns the conversation open on screen: in the shade, no banner or sound. */
  const val CH_OPEN = "wren_open"
  /** Far above any message id (message notifications use the hub's id). */
  const val ONGOING_ID = Int.MAX_VALUE
  const val KEY_REPLY = "wren_reply"
  /** Launch-intent extra naming the screen to open ("chat"). */
  const val EXTRA_OPEN = "pulse_open"

  /** The conversation open on screen (set by the UI), and whether the app is in front. */
  @Volatile var onScreen: String? = null
  @Volatile var foreground = false

  fun channelFor(m: WrenMsg, loud: String): String =
    if (foreground && onScreen != null && onScreen == (m.conversationId ?: "main")) CH_OPEN else loud

  /** The screen a tapped notification asked for, until the UI takes it. */
  @Volatile var pendingOpen: String? = null

  fun takeIntent(i: Intent?) {
    if (i == null) return
    val s = i.getStringExtra(EXTRA_OPEN) ?: return
    i.removeExtra(EXTRA_OPEN)
    // MainActivity is exported: another app may only open the chat, never a "nav:" widget route.
    if (s == "chat" || s.startsWith("chat:")) pendingOpen = s
  }
  private const val SHORTCUT = "wren"

  fun dataDir(ctx: Context): String = ctx.applicationContext.dataDir.absolutePath

  /** The hub token from the Keystore, or null if unpaired or unreadable. Never logged. */
  fun token(ctx: Context): String? = try {
    SecretStore.get(ctx.applicationContext, "hub.token")
  } catch (e: Exception) {
    null
  }

  fun paired(ctx: Context): Boolean = token(ctx) != null && WrenBridge.paired(dataDir(ctx))

  fun channels(ctx: Context) {
    if (Build.VERSION.SDK_INT < 26) return
    val nm = ctx.getSystemService(NotificationManager::class.java)
    nm.createNotificationChannels(listOf(
      NotificationChannel(CH_CONNECTION, "Wren connection", NotificationManager.IMPORTANCE_MIN).apply {
        description = "Keeps Pulse connected to Wren's hub. You can minimise or hide it."
        setShowBadge(false)
      },
      NotificationChannel(CH_CHECKINS, "Check-ins", NotificationManager.IMPORTANCE_DEFAULT).apply {
        description = "Wren asking how things are going"
      },
      NotificationChannel(CH_REMINDERS, "Reminders", NotificationManager.IMPORTANCE_HIGH).apply {
        description = "Wren reminding you of something"
      },
      NotificationChannel(CH_OPEN, "In the chat you have open", NotificationManager.IMPORTANCE_LOW).apply {
        description = "Wren's messages for the conversation on your screen: no banner, no sound"
      },
    ))
  }

  private fun prefs(ctx: Context) = ctx.applicationContext.getSharedPreferences("wren", Context.MODE_PRIVATE)
  fun lastId(ctx: Context): Long = prefs(ctx).getLong("last_id", 0)
  fun generation(ctx: Context): Long = prefs(ctx).getLong(NotificationPolicy.GENERATION, 0)
  fun current(ctx: Context, created: Long) = NotificationPolicy.accepts(created, generation(ctx))

  /** Unpair, restore to a different hub, or wipe. Old work must never post to a new pairing. */
  @Synchronized
  fun reset(ctx: Context) {
    prefs(ctx).edit().remove("last_id").putLong(NotificationPolicy.GENERATION, generation(ctx) + 1).apply()
    if (pendingOpen?.startsWith("chat") == true) pendingOpen = null
    val nm = ctx.getSystemService(NotificationManager::class.java)
    for (n in nm.activeNotifications) {
      if (n.notification.group == GROUP) nm.cancel(n.tag, n.id)
    }
  }

  /** Posts messages not shown before. Service and WorkManager both call this; ids never repeat. */
  @Synchronized
  fun deliver(ctx: Context, msgs: List<WrenMsg>, generation: Long) {
    if (!current(ctx, generation)) return
    var last = lastId(ctx)
    for (m in msgs.sortedBy { it.id }) {
      if (m.id <= last) continue
      post(ctx, m, null, generation)
      last = m.id
    }
    prefs(ctx).edit().putLong("last_id", last).apply()
  }

  private fun wren(ctx: Context) = Person.Builder()
    .setName("Wren")
    .setKey("wren")
    .setIcon(IconCompat.createWithResource(ctx, R.drawable.wren_avatar))
    .build()

  private fun shortcut(ctx: Context) {
    val open = ctx.packageManager.getLaunchIntentForPackage(ctx.packageName)?.setAction(Intent.ACTION_VIEW)
      ?: return
    ShortcutManagerCompat.pushDynamicShortcut(ctx, ShortcutInfoCompat.Builder(ctx, SHORTCUT)
      .setShortLabel("Wren")
      .setLongLived(true)
      .setPerson(wren(ctx))
      .setIcon(IconCompat.createWithResource(ctx, R.drawable.wren_avatar))
      .setIntent(open.putExtra(EXTRA_OPEN, "chat"))
      .build())
  }

  private fun action(ctx: Context, m: WrenMsg, what: String, n: Int, mutable: Boolean = false): PendingIntent {
    val i = Intent(ctx, WrenReceiver::class.java).setAction("dev.pulse.tracker.WREN_$what")
      .putExtra("id", m.id).putExtra("kind", m.kind).putExtra("title", m.title).putExtra("body", m.body)
      .putExtra("conversation", m.conversationId)
      .putExtra(NotificationPolicy.GENERATION, generation(ctx))
      .setData(android.net.Uri.Builder().scheme("pulse-wren").authority("action")
        .appendPath(generation(ctx).toString()).appendPath(m.id.toString()).build())
    val flags = NotificationPolicy.actionFlags(Build.VERSION.SDK_INT, mutable)
    return PendingIntent.getBroadcast(ctx, (m.id * 10 + n).toInt(), i, flags)
  }

  /** Shows [m] as a message from Wren; [reply] adds your answer below it, [retry] keeps the buttons. */
  @Synchronized
  fun post(ctx: Context, m: WrenMsg, reply: String?, generation: Long, retry: Boolean = false) {
    if (!current(ctx, generation)) return
    if (Build.VERSION.SDK_INT >= 33 &&
      ContextCompat.checkSelfPermission(ctx, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
    ) return
    channels(ctx)
    if (m.approvalId != null && reply == null) return WrenCard.post(ctx, m) // a card: WrenCard.kt
    shortcut(ctx)
    val now = System.currentTimeMillis()
    val text = if (m.body.isBlank()) m.title else "${m.title}\n${m.body}"
    val style = NotificationCompat.MessagingStyle(Person.Builder().setName("You").build())
      .addMessage(text, now, wren(ctx))
    if (reply != null) style.addMessage(reply, now, null as Person?)
    // An approval opens the chat at its card; a distinct request code keeps each extra.
    val approval = m.kind == "approval"
    val open = ctx.packageManager.getLaunchIntentForPackage(ctx.packageName)?.let {
      val destination = m.conversationId ?: "main"
      it.setData(android.net.Uri.Builder().scheme("pulse-wren").authority("message").appendPath(m.id.toString()).build())
      PendingIntent.getActivity(ctx, m.id.toInt(), it.putExtra(EXTRA_OPEN, "chat:$destination"),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }
    val input = RemoteInput.Builder(KEY_REPLY).setLabel("Reply to Wren").build()
    val b = NotificationCompat.Builder(ctx, channelFor(m, if (m.kind == "reminder" || approval) CH_REMINDERS else CH_CHECKINS))
      .setSmallIcon(R.drawable.ic_wren)
      .setVisibility(NotificationCompat.VISIBILITY_SECRET)
      .setGroup(GROUP)
      .setStyle(style)
      .setShortcutId(SHORTCUT)
      .setCategory(if (m.kind == "reminder") NotificationCompat.CATEGORY_REMINDER else NotificationCompat.CATEGORY_MESSAGE)
      .setContentIntent(open)
      .setAutoCancel(true)
      .setOnlyAlertOnce(reply != null)
    // An approval is answered only on its card in the chat: no buttons here, Reply included.
    if ((reply == null || retry) && !approval) {
      // Android shows at most three buttons: a check-in asks "did you?", a reminder can wait.
      fun button(label: String, what: String, number: Int) =
        NotificationCompat.Action.Builder(0, label, action(ctx, m, what, number))
          .setAuthenticationRequired(true).build()
      b.addAction(button("Done", "done", 1))
      if (m.kind == "reminder") b.addAction(button("Snooze 1h", "snooze", 3))
      else b.addAction(button("Not yet", "not_yet", 2))
      b.addAction(NotificationCompat.Action.Builder(0, "Reply", action(ctx, m, "reply", 4, mutable = true))
          .addRemoteInput(input).setAllowGeneratedReplies(false).setAuthenticationRequired(true).build())
    }
    NotificationManagerCompat.from(ctx).notify(m.id.toInt(), b.build())
    refreshGroup(ctx, latest = open)
  }

  const val GROUP = "wren.inbox"
  private const val SUMMARY = -59

  /**
   * Keeps the group summary in step. Cancels are queued, so callers name what they just cancelled
   * ([gone]); [latest] is the tap of a message just posted, which may not be listed yet.
   */
  @SuppressLint("MissingPermission")
  fun refreshGroup(ctx: Context, latest: PendingIntent? = null, gone: (StatusBarNotification) -> Boolean = { false }) {
    val nm = ctx.getSystemService(NotificationManager::class.java)
    val active = nm.activeNotifications.filterNot(gone)
    val children = active.filter { it.notification.group == GROUP && it.id != SUMMARY }
    // Cancelling a summary also cancels its children, so it stays while any child is left.
    if (children.isEmpty()) {
      nm.cancel(SUMMARY)
      return
    }
    if (children.size < 2 && active.none { it.id == SUMMARY }) return
    // A tap opens the newest message's conversation; status lines are not messages.
    val tap = latest
      ?: children.filter { it.notification.category != NotificationCompat.CATEGORY_STATUS }
        .maxByOrNull { it.postTime }?.notification?.contentIntent
      ?: ctx.packageManager.getLaunchIntentForPackage(ctx.packageName)?.let {
        PendingIntent.getActivity(ctx, SUMMARY, it.putExtra(EXTRA_OPEN, "chat"),
          PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
      }
      ?: return
    nm.notify(SUMMARY, NotificationCompat.Builder(ctx, CH_CHECKINS)
      .setSmallIcon(R.drawable.ic_wren).setContentTitle("Wren")
      .setContentText("Open conversations").setGroup(GROUP).setGroupSummary(true)
      .setGroupAlertBehavior(NotificationCompat.GROUP_ALERT_CHILDREN)
      .setContentIntent(tap).setAutoCancel(true).setOnlyAlertOnce(true).build())
  }

  @Synchronized
  fun cancel(ctx: Context, id: Long, generation: Long) {
    if (!current(ctx, generation)) return
    NotificationManagerCompat.from(ctx).cancel(id.toInt())
    refreshGroup(ctx) { it.tag == null && it.id == id.toInt() }
  }
}
