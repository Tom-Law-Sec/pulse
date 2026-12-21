package dev.pulse.tracker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ApprovePolicyTest {
  private fun may(sdk: Int = 34, kind: String? = "plan", hub: Boolean = true, lock: Boolean = true, text: Boolean = true) =
    ApprovePolicy.mayApprove(sdk, kind, hub, lock, text)

  @Test fun offeredOnlyWhenEverythingHolds() {
    assertTrue(may())
    assertTrue(may(kind = "hermes_approval"))
  }

  @Test fun eachConditionAloneRefuses() {
    assertFalse(may(sdk = 30))
    assertFalse(may(hub = false)) // too long: the hub said so
    assertFalse(may(lock = false))
    assertFalse(may(text = false)) // the text shown is not the hub's digest
    assertFalse(may(kind = "hermes_clarify")) // a question gets Reply only
    assertFalse(may(kind = null))
  }

  @Test fun digestIsSha256OfTheShownText() {
    val text = "high risk · home-server\nrestart"
    assertEquals("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", ApprovePolicy.sha256(""))
    assertTrue(ApprovePolicy.textMatches(text, ApprovePolicy.sha256(text)))
    assertFalse(ApprovePolicy.textMatches(text + " ", ApprovePolicy.sha256(text)))
    assertFalse(ApprovePolicy.textMatches(text, null))
    assertFalse(ApprovePolicy.textMatches(null, ApprovePolicy.sha256(text)))
  }

  @Test fun askingKindsHaveDeny() {
    assertTrue(ApprovePolicy.asks("plan"))
    assertFalse(ApprovePolicy.asks("hermes_clarify"))
  }
}
