package dev.pulse.secrets

import android.app.Activity
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class KeyArgs {
  lateinit var key: String
}

@InvokeArg
class SetArgs {
  lateinit var key: String
  lateinit var value: String
}

/** Rust's door to [SecretStore]. */
@TauriPlugin
class SecretsPlugin(private val activity: Activity) : Plugin(activity) {
  @Command
  fun set(invoke: Invoke) {
    try {
      val a = invoke.parseArgs(SetArgs::class.java)
      SecretStore.set(activity, a.key, a.value)
      invoke.resolve()
    } catch (e: Exception) {
      invoke.reject("secret store failed: ${e.javaClass.simpleName}")
    }
  }

  @Command
  fun get(invoke: Invoke) {
    try {
      val a = invoke.parseArgs(KeyArgs::class.java)
      val ret = JSObject()
      ret.put("value", SecretStore.get(activity, a.key))
      invoke.resolve(ret)
    } catch (e: Exception) {
      // e.g. restored from a backup on another device: the Keystore key is gone
      invoke.reject("secret read failed: ${e.javaClass.simpleName}")
    }
  }

  @Command
  fun delete(invoke: Invoke) {
    val a = invoke.parseArgs(KeyArgs::class.java)
    SecretStore.delete(activity, a.key)
    invoke.resolve()
  }
}
