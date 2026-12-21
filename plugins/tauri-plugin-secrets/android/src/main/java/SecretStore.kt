package dev.pulse.secrets

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Secrets encrypted with an AES-256-GCM key that never leaves the Android Keystore.
 * Ciphertext (IV + data) lives in app-private SharedPreferences. Values are never logged.
 * Shared by the plugin (for Rust) and by the app's Wren service, which runs without the UI.
 */
object SecretStore {
  private const val ALIAS = "pulse_secrets_v1"

  private fun prefs(ctx: Context) = ctx.getSharedPreferences("pulse_secrets", Context.MODE_PRIVATE)

  @Synchronized
  private fun key(): SecretKey {
    val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    (ks.getKey(ALIAS, null) as? SecretKey)?.let { return it }
    val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
    gen.init(
      KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        .setKeySize(256)
        .build()
    )
    return gen.generateKey()
  }

  fun set(ctx: Context, name: String, value: String) {
    val c = Cipher.getInstance("AES/GCM/NoPadding")
    c.init(Cipher.ENCRYPT_MODE, key())
    c.updateAAD(name.toByteArray(Charsets.UTF_8)) // binds ciphertext to its key name
    val blob = c.iv + c.doFinal(value.toByteArray(Charsets.UTF_8))
    prefs(ctx).edit().putString(name, Base64.encodeToString(blob, Base64.NO_WRAP)).commit()
  }

  /** Null if unset. Throws if the Keystore key is gone (e.g. data restored on another device). */
  fun get(ctx: Context, name: String): String? {
    val stored = prefs(ctx).getString(name, null) ?: return null
    val blob = Base64.decode(stored, Base64.NO_WRAP)
    val c = Cipher.getInstance("AES/GCM/NoPadding")
    c.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, blob, 0, 12))
    c.updateAAD(name.toByteArray(Charsets.UTF_8))
    return String(c.doFinal(blob, 12, blob.size - 12), Charsets.UTF_8)
  }

  fun delete(ctx: Context, name: String) {
    prefs(ctx).edit().remove(name).commit()
  }
}
