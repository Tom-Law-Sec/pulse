package dev.pulse.scanner

import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.NotFoundException
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer

/** Food barcodes (what Open Food Facts looks up), or QR codes (hub pairing). */
private fun hints(qr: Boolean) = mapOf(
  DecodeHintType.POSSIBLE_FORMATS to
    if (qr) listOf(BarcodeFormat.QR_CODE)
    else listOf(BarcodeFormat.EAN_13, BarcodeFormat.EAN_8, BarcodeFormat.UPC_A, BarcodeFormat.UPC_E),
  DecodeHintType.TRY_HARDER to true,
  // `pulse-hub pair` prints its QR in a terminal; a dark theme shows it light-on-dark.
  DecodeHintType.ALSO_INVERTED to qr,
)

/** Decodes one greyscale (Y plane) frame. Tries it rotated too, so the phone's angle doesn't matter. */
class Decoder(qr: Boolean = false) {
  private val reader = MultiFormatReader().apply { setHints(hints(qr)) }

  fun decode(y: ByteArray, rowStride: Int, width: Int, height: Int): String? =
    tryOnce(y, rowStride, width, height) ?: tryOnce(rotate(y, rowStride, width, height), height, height, width)

  private fun tryOnce(y: ByteArray, stride: Int, w: Int, h: Int): String? = try {
    val src = PlanarYUVLuminanceSource(y, stride, h, 0, 0, w, h, false)
    reader.decodeWithState(BinaryBitmap(HybridBinarizer(src))).text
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
