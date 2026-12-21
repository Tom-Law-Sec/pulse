package dev.pulse.tracker

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import java.io.File

/**
 * Gadgetbridge's auto-export folder (D48). The user picks it once; Pulse keeps read access and
 * copies the `Gadgetbridge` database out when it changes. Pulse never writes there.
 */
object GbLink {
  private const val EXPORT_NAME = "Gadgetbridge"
  /** Years of minute samples stay well under this; anything bigger isn't read. */
  private const val MAX_BYTES = 2L shl 30
  private val PACKAGES = listOf("nodomain.freeyourgadget.gadgetbridge", "nodomain.freeyourgadget.gadgetbridge.nightly")

  private fun prefs(ctx: Context) = ctx.applicationContext.getSharedPreferences("gadgetbridge", Context.MODE_PRIVATE)

  fun tree(ctx: Context): Uri? = prefs(ctx).getString("tree", null)?.let(Uri::parse)

  fun save(ctx: Context, tree: Uri) {
    ctx.contentResolver.takePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION)
    // Drop an older grant, so only one folder stays readable.
    tree(ctx)?.takeIf { it != tree }?.let {
      runCatching { ctx.contentResolver.releasePersistableUriPermission(it, Intent.FLAG_GRANT_READ_URI_PERMISSION) }
    }
    prefs(ctx).edit().putString("tree", tree.toString()).apply()
  }

  fun unlink(ctx: Context) {
    tree(ctx)?.let { runCatching { ctx.contentResolver.releasePersistableUriPermission(it, Intent.FLAG_GRANT_READ_URI_PERMISSION) } }
    prefs(ctx).edit().remove("tree").apply()
  }

  /** Folder's display name, for the settings card. */
  fun name(ctx: Context, tree: Uri): String = runCatching {
    val doc = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
    ctx.contentResolver.query(doc, arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null)?.use {
      if (it.moveToFirst()) it.getString(0) else null
    }
  }.getOrNull() ?: "Gadgetbridge export"

  /**
   * The export file in the folder: (uri, "size:modified"), or null if it isn't there. Gadgetbridge
   * names it `Gadgetbridge`, or `Gadgetbridge.db` / a dated name when the user picks the file;
   * the newest such file wins.
   */
  private fun find(ctx: Context, tree: Uri): Pair<Uri, String>? {
    val kids = DocumentsContract.buildChildDocumentsUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
    val cols = arrayOf(
      DocumentsContract.Document.COLUMN_DOCUMENT_ID,
      DocumentsContract.Document.COLUMN_DISPLAY_NAME,
      DocumentsContract.Document.COLUMN_SIZE,
      DocumentsContract.Document.COLUMN_LAST_MODIFIED,
    )
    var best: Triple<String, Long, Long>? = null
    ctx.contentResolver.query(kids, cols, null, null, null)?.use { c ->
      while (c.moveToNext()) {
        val name = c.getString(1) ?: continue
        val ok = name.startsWith(EXPORT_NAME, ignoreCase = true) &&
          (name.length == EXPORT_NAME.length || name.endsWith(".db", true) || name.endsWith(".zip", true))
        if (ok && (best == null || c.getLong(3) > best!!.third)) best = Triple(c.getString(0), c.getLong(2), c.getLong(3))
      }
    }
    return best?.let { (id, size, mod) -> DocumentsContract.buildDocumentUriUsingTree(tree, id) to "$size:$mod" }
  }

  /**
   * Copies the export to [dest] when its size or time differs from [lastSig].
   * Returns "unlinked", "missing", "same:<sig>" or "copied:<sig>". Errors carry no paths or data.
   */
  fun fetch(ctx: Context, dest: String, lastSig: String?): String {
    val tree = tree(ctx) ?: return "unlinked"
    val (doc, sig) = find(ctx, tree) ?: return "missing"
    if (sig == lastSig) return "same:$sig"
    if (sig.substringBefore(':').toLongOrNull()?.let { it > MAX_BYTES } == true) return "too_big"
    val out = File(dest)
    out.parentFile?.mkdirs()
    ctx.contentResolver.openInputStream(doc)?.use { i -> out.outputStream().use { o -> i.copyTo(o, 1 shl 16) } }
      ?: return "missing"
    return "copied:$sig"
  }

  /**
   * Asks Gadgetbridge to write a fresh export. Accepted only if its Intent API is on; harmless
   * otherwise. Explicit package, so no other app receives it.
   */
  fun requestExport(ctx: Context) {
    for (p in PACKAGES) {
      ctx.sendBroadcast(Intent("nodomain.freeyourgadget.gadgetbridge.command.TRIGGER_DATABASE_EXPORT").setPackage(p))
    }
  }
}
