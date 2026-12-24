package dev.pulse.tracker

import android.content.Intent
import android.graphics.Color
import android.os.Bundle
import android.view.View
import androidx.activity.SystemBarStyle
import androidx.activity.result.contract.ActivityResultContracts
import kotlinx.coroutines.CompletableDeferred
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  private var healthPrompt: CompletableDeferred<Unit>? = null
  private val healthAccess = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
    healthPrompt?.complete(Unit)
    healthPrompt = null
  }

  // Read the system's actual grants after the dialog closes, including partial grants.
  suspend fun requestHealthAccess(names: Array<String>) {
    check(healthPrompt == null)
    val result = CompletableDeferred<Unit>()
    healthPrompt = result
    try {
      healthAccess.launch(names)
      result.await()
    } finally {
      if (healthPrompt === result) healthPrompt = null
    }
  }

  override fun onStop() {
    Widgets.update(this) // whatever changed in the app shows on the home screen
    WatchHeart.release(this)
    super.onStop()
  }
  override fun onDestroy() {
    WatchHeart.release(this)
    super.onDestroy()
  }
  override fun onCreate(savedInstanceState: Bundle?) {
    // Dark-first app: always light status/nav icons, whatever the system theme.
    // Bar icons follow the system theme, like the window behind them (@color/pulse_bg).
    enableEdgeToEdge(
      SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT),
      SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT),
    )
    super.onCreate(savedInstanceState)
    WrenNotify.takeIntent(intent) // a tap that started the app
    // Android WebView reports env(safe-area-inset-*) as 0, so inset the WebView natively instead.
    ViewCompat.setOnApplyWindowInsetsListener(findViewById<View>(android.R.id.content)) { v, insets ->
      val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
      // Edge-to-edge disables adjustResize, so shrink the WebView for the keyboard too (keeps fixed bars visible).
      val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
      v.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, ime.bottom))
      insets
    }
  }

  // A tap on a card notification after the system killed the app: the intent can arrive before the
  // plugin is loaded, and the plugin's own onNewIntent then never sees it.
  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    WrenNotify.takeIntent(intent)
  }
}
