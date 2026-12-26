package dev.pulse.tracker

import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import org.json.JSONObject

/**
 * Keeps the message stream to Wren's hub open (D42). The stream itself is Rust's
 * ([WrenBridge.listen]); this only keeps the process alive and posts what arrives.
 * Type remoteMessaging: no daily time limit (unlike dataSync on Android 15) and it may start at boot.
 */
class WrenService : Service() {
  @Volatile private var running = false
  private var worker: Thread? = null
  private val nap = Object()
  private var woken = false
  @Volatile private var said = "Connecting…"
  private var net: ConnectivityManager.NetworkCallback? = null

  companion object {
    @Volatile private var live: WrenService? = null

    /** Try the hub now instead of at the end of a wait (the app came back, or the network did). */
    fun wake() = live?.wakeUp()

    fun start(ctx: Context) {
      if (!WrenNotify.paired(ctx)) return
      try {
        ContextCompat.startForegroundService(ctx, Intent(ctx, WrenService::class.java))
      } catch (e: IllegalStateException) {
        // Not allowed from the background (Android 12+); WorkManager covers until the app opens.
      }
    }

    fun stop(ctx: Context) {
      WrenBridge.stop()
      ctx.stopService(Intent(ctx, WrenService::class.java))
    }
  }

  override fun onBind(intent: Intent?): IBinder? = null

  private fun wakeUp() = synchronized(nap) { woken = true; nap.notifyAll() }

  private fun ongoing(text: String): Notification {
    WrenNotify.channels(this)
    val open = packageManager.getLaunchIntentForPackage(packageName)?.let {
      PendingIntent.getActivity(this, 0, it, PendingIntent.FLAG_IMMUTABLE)
    }
    return NotificationCompat.Builder(this, WrenNotify.CH_CONNECTION)
      .setSmallIcon(R.drawable.ic_wren)
      .setContentTitle("Wren")
      .setContentText(text)
      .setContentIntent(open)
      .setOngoing(true)
      .setSilent(true)
      .setPriority(NotificationCompat.PRIORITY_MIN)
      .build()
  }

  private fun status(text: String) {
    said = text
    try {
      NotificationManagerCompat.from(this).notify(WrenNotify.ONGOING_ID, ongoing(text))
    } catch (e: SecurityException) {
      // notifications not allowed: the service still runs, there is just nothing to show
    }
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val type = if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING else 0
    ServiceCompat.startForeground(this, WrenNotify.ONGOING_ID, ongoing(said), type) // the app starts it again on every launch
    if (running) return START_STICKY
    running = true
    live = this
    try {
      val cb = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = wakeUp()
      }
      getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(cb)
      net = cb
    } catch (e: Exception) {
      // no network state: the wait just runs out
    }
    worker = Thread({ loop() }, "wren-stream").apply { isDaemon = true; start() }
    return START_STICKY
  }

  private fun loop() {
    var backoff = 5_000L
    WrenCard.refresh(this)
    val dir = WrenNotify.dataDir(this)
    while (running) {
      val generation = WrenNotify.generation(this)
      val token = WrenNotify.token(this)
      if (token == null || !WrenBridge.paired(dir)) break
      val r = JSONObject(WrenBridge.listen(dir, token, WrenNotify.lastId(this)))
      if (!running) { // stopped while the stream was opening: leave neither it nor a status behind
        WrenBridge.stop()
        break
      }
      if (r.optBoolean("ok")) {
        status("Connected")
        backoff = 5_000L
        if (r.optBoolean("open")) continue // the stream is up; wait for messages next
        WrenNotify.deliver(this, listOf(WrenMsg.from(r.getJSONObject("msg"))), generation)
        WrenCard.refresh(this, generation)
        continue
      }
      when (r.optString("err")) {
        "auth" -> break // revoked or unpaired: stop until paired again
        "stopped" -> continue // `running` decides
        "pin" -> status("Hub certificate changed. Pair again in Pulse.")
        else -> status("Offline · retrying")
      }
      try {
        synchronized(nap) {
          if (!woken) nap.wait(backoff)
          woken = false
        }
      } catch (e: InterruptedException) {
        break
      }
      // shortcut: retries every 30 s however long the hub is away; slow it down if battery use shows.
      backoff = (backoff * 2).coerceAtMost(30_000L)
    }
    running = false
    stopSelf()
  }

  override fun onDestroy() {
    running = false
    live = null
    net?.let { try { getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(it) } catch (e: Exception) {} }
    WrenBridge.stop()
    worker?.interrupt()
    super.onDestroy()
  }
}
