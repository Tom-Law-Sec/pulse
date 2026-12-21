package dev.pulse.scanner

import android.Manifest
import android.app.Activity
import android.content.Intent
import androidx.activity.result.ActivityResult
import app.tauri.PermissionState
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class ScanArgs {
  /** `product` (EAN/UPC) or `qr`. */
  var mode: String = "product"
}

/** Opens [ScanActivity] and returns `{ code }`, or `{ code: null }` when the user closes it. */
@TauriPlugin(permissions = [Permission(strings = [Manifest.permission.CAMERA], alias = "camera")])
class ScannerPlugin(private val activity: Activity) : Plugin(activity) {
  @Command
  fun scan(invoke: Invoke) {
    if (getPermissionState("camera") == PermissionState.GRANTED) {
      open(invoke)
    } else {
      requestPermissionForAlias("camera", invoke, "cameraAnswered")
    }
  }

  @PermissionCallback
  private fun cameraAnswered(invoke: Invoke) {
    if (getPermissionState("camera") == PermissionState.GRANTED) {
      open(invoke)
    } else {
      invoke.reject("Camera permission was not given. You can type or paste the code instead.")
    }
  }

  private fun open(invoke: Invoke) {
    val qr = invoke.parseArgs(ScanArgs::class.java).mode == "qr"
    val intent = Intent(activity, ScanActivity::class.java).putExtra(ScanActivity.QR, qr)
    startActivityForResult(invoke, intent, "scanned")
  }

  @ActivityCallback
  private fun scanned(invoke: Invoke, result: ActivityResult) {
    val code = if (result.resultCode == Activity.RESULT_OK) result.data?.getStringExtra(ScanActivity.CODE) else null
    invoke.resolve(JSObject().put("code", code))
  }
}
