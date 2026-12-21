package dev.pulse.tracker

import org.junit.Assert.*
import org.junit.Test

class WatchHeartTest {
  @Test fun heartRatePackets() {
    assertEquals(150, WatchHeart.decode(byteArrayOf(0,-106)))
    assertEquals(130, WatchHeart.decode(byteArrayOf(1,-126,0)))
    assertNull(WatchHeart.decode(byteArrayOf(1,80)))
    assertNull(WatchHeart.decode(byteArrayOf(4,85)))
    assertNull(WatchHeart.decode(byteArrayOf(0,0)))
  }
}
