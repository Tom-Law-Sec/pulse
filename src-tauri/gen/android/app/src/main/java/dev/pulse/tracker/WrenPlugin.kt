package dev.pulse.tracker

import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.LifecycleOwner
import kotlinx.coroutines.launch
import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.webkit.WebView
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.activity.result.ActivityResult
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class WatchArgs { var action: String = "status" }

@InvokeArg
class GbFetchArgs {
  var dest: String = ""
  var sig: String? = null
}

@InvokeArg
class ScreenArgs {
  var conversation: String? = null
}

@InvokeArg
class UrlArgs {
  var url: String = ""
}

/** Rust (`wren_service`) starts and stops Wren's service here, after pairing and unpairing. */
@TauriPlugin
class WrenPlugin(private val activity: Activity) : Plugin(activity) {
  private val heart = WatchHeart(activity)
  private var reader:HealthReader? = null

  @Command
  fun healthConnect(invoke:Invoke) {
    if(Build.VERSION.SDK_INT < 34) {
      invoke.resolve(JSObject().put("status","unsupported"))
      return
    }
    val action=invoke.parseArgs(WatchArgs::class.java).action
    (activity as LifecycleOwner).lifecycleScope.launch {
      val hc=reader ?: HealthReader(activity).also { reader=it }
      hc.run(action,invoke)
    }
  }

  @Command
  fun watchHeart(invoke: Invoke) {
    val action = invoke.parseArgs(WatchArgs::class.java).action
    activity.runOnUiThread {
      val state = heart.update(action)
      invoke.resolve(JSObject().put("state",state).put("bpm",heart.bpm).put("steps",heart.steps).put("transfer",heart.transfer))
    }
  }

  override fun load(webView: WebView) {
    WrenNotify.foreground = true // loaded with the screen; the first onResume may have passed
    WrenNotify.takeIntent(activity.intent) // cold start from a notification
    WrenNotify.channels(activity)
    WrenWork.schedule(activity)
    WrenService.start(activity) // restarts it if the app was swiped away
  }

  override fun onResume() {
    HealthWork.reconcile(activity)
    WrenNotify.foreground = true
    WrenService.wake()
  }
  override fun onPause() { WrenNotify.foreground = false }

  /** The conversation the chat shows (null: not the chat), so its own notifications stay quiet. */
  @Command
  fun onScreen(invoke: Invoke) {
    WrenNotify.onScreen = invoke.parseArgs(ScreenArgs::class.java).conversation
    invoke.resolve()
  }

  override fun onNewIntent(intent: Intent) {
    WrenNotify.takeIntent(intent) // the app was already open (singleTask)
  }

  /** The screen a tapped notification asked for, once; the UI asks on start and on resume. */
  @Command
  fun takeOpen(invoke: Invoke) {
    val s = WrenNotify.pendingOpen
    WrenNotify.pendingOpen = null
    invoke.resolve(JSObject().put("screen", s))
  }

  @Command
  fun start(invoke: Invoke) {
    if (Build.VERSION.SDK_INT >= 33 &&
      ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
    ) {
      ActivityCompat.requestPermissions(activity, arrayOf(Manifest.permission.POST_NOTIFICATIONS), 7101)
    }
    WrenWork.schedule(activity)
    WrenService.start(activity)
    invoke.resolve()
  }

  /** The hub answered the app again: the message stream needn't sit out its wait. */
  @Command
  fun wake(invoke: Invoke) {
    WrenService.wake()
    invoke.resolve()
  }

  @Command
  fun stop(invoke: Invoke) {
    WrenWork.cancel(activity)
    WrenService.stop(activity)
    WrenNotify.reset(activity)
    invoke.resolve()
  }

  /** Gadgetbridge (D48): the user picks its auto-export folder once. */
  @Command
  fun gbPick(invoke: Invoke) {
    startActivityForResult(invoke, Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), "gbPicked")
  }

  @ActivityCallback
  private fun gbPicked(invoke: Invoke, result: ActivityResult) {
    val tree = result.data?.data
    if (result.resultCode != Activity.RESULT_OK || tree == null) {
      invoke.resolve(JSObject().put("linked", GbLink.tree(activity) != null))
      return
    }
    try {
      GbLink.save(activity, tree)
      invoke.resolve(JSObject().put("linked", true).put("folder", GbLink.name(activity, tree)))
    } catch (e: SecurityException) {
      invoke.reject("Android didn't let Pulse keep access to that folder. Pick a folder you created.")
    }
  }

  @Command
  fun gbStatus(invoke: Invoke) {
    val tree = GbLink.tree(activity)
    invoke.resolve(JSObject().put("linked", tree != null).put("folder", tree?.let { GbLink.name(activity, it) }))
  }

  @Command
  fun gbUnlink(invoke: Invoke) {
    GbLink.unlink(activity)
    invoke.resolve()
  }

  /** Copies the export to `dest` if it changed; off the main thread (exports can be large). */
  @Command
  fun gbFetch(invoke: Invoke) {
    val a = invoke.parseArgs(GbFetchArgs::class.java)
    Thread {
      try {
        invoke.resolve(JSObject().put("state", GbLink.fetch(activity, a.dest, a.sig)))
      } catch (e: Exception) {
        invoke.reject("Couldn't read the Gadgetbridge export (${e.javaClass.simpleName}).")
      }
    }.start()
  }

  @Command
  fun gbRequestExport(invoke: Invoke) {
    GbLink.requestExport(activity)
    invoke.resolve()
  }

  @Command
  fun openWidgets(invoke: Invoke) {
    activity.startActivity(Intent(activity, WidgetConfigActivity::class.java))
    invoke.resolve()
  }

  /** Opens the user's Vela Notebook inside Pulse, in its own WebView screen (D50). */
  @Command
  fun openNotebook(invoke: Invoke) {
    val url = invoke.parseArgs(UrlArgs::class.java).url
    activity.startActivity(Intent(activity, NotebookActivity::class.java).putExtra(NotebookActivity.EXTRA_URL, url))
    invoke.resolve()
  }

  /** Opens a web address from the chat in the user's browser. Rust has checked it; so does this. */
  @Command
  fun openUrl(invoke: Invoke) {
    val uri = Uri.parse(invoke.parseArgs(UrlArgs::class.java).url)
    // http stays allowed (home-network addresses); `https://name@host` is how links pretend to be
    // another site, so an address with credentials is refused.
    val scheme = uri.scheme?.lowercase()
    if ((scheme != "https" && scheme != "http") || uri.host.isNullOrEmpty() || uri.userInfo != null) {
      invoke.reject("Pulse only opens ordinary web addresses.")
      return
    }
    try {
      activity.startActivity(Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE))
      invoke.resolve()
    } catch (e: ActivityNotFoundException) {
      invoke.reject("There is no browser to open this link with.")
    }
  }

  /** One UI otherwise pauses the connection in the background. Opens the system prompt. */
  @SuppressLint("BatteryLife")
  @Command
  fun battery(invoke: Invoke) {
    val pm = activity.getSystemService(PowerManager::class.java)
    if (!pm.isIgnoringBatteryOptimizations(activity.packageName)) {
      activity.startActivity(
        Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${activity.packageName}"))
      )
    }
    invoke.resolve()
  }
}
