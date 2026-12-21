package dev.pulse.tracker

import org.junit.Assert.*
import org.junit.Test

class HealthReaderTest {
  @Test fun onlyExplicitProvidersAreAllowed() {
    assertEquals("com.sec.android.app.shealth",healthProvider("samsung"))
    assertEquals("com.garmin.android.apps.connectmobile",healthProvider("garmin"))
    assertNull(healthProvider(""))
    assertNull(healthProvider("all"))
    assertNull(healthProvider("com.example.app"))
  }
}
