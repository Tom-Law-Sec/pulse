package dev.pulse.tracker

import android.app.PendingIntent

/** Generation zero also covers existing work queued before generation tracking shipped. */
internal object NotificationPolicy {
  const val GENERATION = "wren_generation"

  fun accepts(created: Long, current: Long) = created == current

  /** A broadcast can arrive just before Android finishes unlocking. Only call off the UI thread. */
  fun awaitUnlock(isLocked: () -> Boolean, waitForUnlock: () -> Unit = { Thread.sleep(100) }): Boolean {
    repeat(10) {
      if (!isLocked()) return true
      waitForUnlock()
    }
    return !isLocked()
  }

  /** RemoteInput fills the intent at send time. Android 7–11 use mutable by default. */
  fun actionFlags(sdk: Int, reply: Boolean): Int = PendingIntent.FLAG_UPDATE_CURRENT or when {
    !reply -> PendingIntent.FLAG_IMMUTABLE
    sdk >= 31 -> PendingIntent.FLAG_MUTABLE
    else -> 0
  }
}
