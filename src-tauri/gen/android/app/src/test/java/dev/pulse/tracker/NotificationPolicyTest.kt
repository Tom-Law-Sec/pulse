package dev.pulse.tracker

import android.app.PendingIntent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NotificationPolicyTest {
  @Test fun oldWorkExpiresOnPairingReset() {
    assertTrue(NotificationPolicy.accepts(0, 0))
    assertTrue(NotificationPolicy.accepts(17, 17))
    assertFalse(NotificationPolicy.accepts(0, 1))
    assertFalse(NotificationPolicy.accepts(17, 18))
  }

  @Test fun notificationActionsWaitForAnUnlockAndFailClosed() {
    var waits = 0
    assertTrue(NotificationPolicy.awaitUnlock({ false }) { waits++ })
    assertEquals(0, waits)
    assertTrue(NotificationPolicy.awaitUnlock({ waits < 2 }) { waits++ })
    assertEquals(2, waits)
    waits = 0
    assertFalse(NotificationPolicy.awaitUnlock({ true }) { waits++ })
    assertEquals(10, waits)
  }

  @Test fun onlyDirectRepliesAllowSystemInput() {
    val update = PendingIntent.FLAG_UPDATE_CURRENT
    for (sdk in listOf(24, 30, 31, 37)) {
      assertEquals(update or PendingIntent.FLAG_IMMUTABLE, NotificationPolicy.actionFlags(sdk, false))
      val expected = if (sdk >= 31) update or PendingIntent.FLAG_MUTABLE else update
      assertEquals(expected, NotificationPolicy.actionFlags(sdk, true))
    }
  }
}
