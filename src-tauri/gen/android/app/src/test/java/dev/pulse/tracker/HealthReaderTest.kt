package dev.pulse.tracker

import org.junit.Assert.*
import org.junit.Test

class HealthReaderTest {
  @Test fun backgroundRequiresBothOptInAndAndroidPermission() {
    assertEquals("off",healthSchedule("garmin",false,true))
    assertEquals("off",healthSchedule("",true,true))
    assertEquals("permission",healthSchedule("samsung",true,false))
    assertEquals("on",healthSchedule("samsung",true,true))
    assertEquals("on",healthSchedule("garmin",true,true))
  }

  @Test fun onlyExplicitProvidersAreAllowed() {
    assertEquals("com.sec.android.app.shealth",healthProvider("samsung"))
    assertEquals("com.garmin.android.apps.connectmobile",healthProvider("garmin"))
    assertNull(healthProvider(""))
    assertNull(healthProvider("all"))
    assertNull(healthProvider("com.example.app"))
  }
}
