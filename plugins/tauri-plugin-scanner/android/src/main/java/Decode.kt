package dev.pulse.scanner

import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.NotFoundException
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ResultMetadataType
import com.google.zxing.common.HybridBinarizer
import java.net.URI
import java.net.URISyntaxException

/** Food barcodes (what Open Food Facts looks up), or QR codes (hub pairing). */
private fun hints(qr: Boolean) = mapOf(
  DecodeHintType.POSSIBLE_FORMATS to
    if (qr) listOf(BarcodeFormat.QR_CODE)
    else listOf(BarcodeFormat.EAN_13, BarcodeFormat.EAN_8, BarcodeFormat.UPC_A, BarcodeFormat.UPC_E),
  DecodeHintType.TRY_HARDER to true,
  // `pulse-hub pair` prints its QR in a terminal; a dark theme shows it light-on-dark.
  DecodeHintType.ALSO_INVERTED to qr,
)

/** Read the GS1 product key only. Never follow the link or pass on lot, serial or tracking data. */
private fun foodGtin(result: com.google.zxing.Result): String? {
  val text = result.text ?: return null
  val code = when (result.barcodeFormat) {
    BarcodeFormat.QR_CODE -> {
      val uri = try { URI(text) } catch (_: URISyntaxException) { return null }
      if (!uri.scheme.equals("https", true) || uri.host == null || uri.rawUserInfo != null) return null
      val path = uri.rawPath.split('/')
      val key = path.indexOf("01")
      if (key < 1 || key != path.lastIndexOf("01")) return null
      path.getOrNull(key + 1) ?: return null
    }
    BarcodeFormat.DATA_MATRIX -> {
      // ZXing exposes the first-position FNC1 as ASCII GS. Require its GS1 symbology as well.
      val id = result.resultMetadata?.get(ResultMetadataType.SYMBOLOGY_IDENTIFIER)
      if ((id != "]d2" && id != "]d5") || !text.startsWith("\u001d01") || text.length < 17) return null
      text.substring(3, 17)
    }
    else -> return null
  }
  if (code.length != 14 || code.any { it !in '0'..'9' } || code.all { it == '0' }) return null
  val sum = code.indices.sumOf { (code[it] - '0') * if (it % 2 == 0) 3 else 1 }
  return code.takeIf { sum % 10 == 0 }
}

/** Decodes one greyscale (Y plane) frame. Tries it rotated too, so the phone's angle doesn't matter. */
class Decoder(qr: Boolean = false) {
  private val reader = MultiFormatReader().apply { setHints(hints(qr)) }
  // Keep the pairing reader isolated. Linear barcodes win even beside a marketing QR.
  private val food2d = if (qr) null else MultiFormatReader().apply {
    setHints(mapOf(DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE, BarcodeFormat.DATA_MATRIX)))
  }

  fun decode(y: ByteArray, rowStride: Int, width: Int, height: Int): String? =
    tryOnce(reader, y, rowStride, width, height)?.text
      ?: tryOnce(reader, rotate(y, rowStride, width, height), height, height, width)?.text
      // The 2D detectors handle rotation themselves, so only binarize the original frame.
      ?: food2d?.let { tryOnce(it, y, rowStride, width, height)?.let(::foodGtin) }

  private fun tryOnce(reader: MultiFormatReader, y: ByteArray, stride: Int, w: Int, h: Int) = try {
    val src = PlanarYUVLuminanceSource(y, stride, h, 0, 0, w, h, false)
    reader.decodeWithState(BinaryBitmap(HybridBinarizer(src)))
  } catch (e: NotFoundException) {
    null
  } finally {
    reader.reset()
  }

  /** 90° clockwise. */
  private fun rotate(y: ByteArray, stride: Int, w: Int, h: Int): ByteArray {
    val out = ByteArray(w * h)
    for (row in 0 until h) for (col in 0 until w) out[col * h + (h - 1 - row)] = y[row * stride + col]
    return out
  }
}
