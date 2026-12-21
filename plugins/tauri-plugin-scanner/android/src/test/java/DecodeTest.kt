package dev.pulse.scanner

import com.google.zxing.BarcodeFormat
import com.google.zxing.MultiFormatWriter
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class DecodeTest {
  /** Renders a barcode into a greyscale frame like the camera's Y plane (with row padding). */
  private fun frame(code: String, format: BarcodeFormat, w: Int, h: Int, stride: Int): ByteArray {
    val m = MultiFormatWriter().encode(code, format, w - 40, h / 2)
    val y = ByteArray(stride * h) { 0xFF.toByte() }
    for (r in 0 until m.height) for (c in 0 until m.width) {
      if (m.get(c, r)) y[(r + h / 4) * stride + c + 20] = 0
    }
    return y
  }

  @Test fun readsEan13() {
    val y = frame("4006381333931", BarcodeFormat.EAN_13, 640, 480, 704)
    assertEquals("4006381333931", Decoder().decode(y, 704, 640, 480))
  }

  @Test fun readsEan8Rotated() {
    // Barcode drawn on its side: the decoder's rotated pass must find it.
    val upright = frame("96385074", BarcodeFormat.EAN_8, 480, 640, 480)
    val sideways = ByteArray(640 * 480)
    for (r in 0 until 640) for (c in 0 until 480) sideways[c * 640 + (639 - r)] = upright[r * 480 + c]
    assertEquals("96385074", Decoder().decode(sideways, 640, 640, 480))
  }

  @Test fun blankFrameIsNull() {
    assertNull(Decoder().decode(ByteArray(320 * 240) { 0x7F }, 320, 320, 240))
  }

  @Test fun qrModeReadsPairingCodeOnly() {
    val uri = "pulse-hub:1?u=https://100.64.0.10:8870/&f=" + "ab".repeat(32) + "&c=K7Q2M9XW3T"
    val qr = frame(uri, BarcodeFormat.QR_CODE, 640, 640, 640)
    assertEquals(uri, Decoder(qr = true).decode(qr, 640, 640, 640))
    assertNull(Decoder().decode(qr, 640, 640, 640))
    val ean = frame("4006381333931", BarcodeFormat.EAN_13, 640, 480, 704)
    assertNull(Decoder(qr = true).decode(ean, 704, 640, 480))
  }

  @Test fun qrModeReadsInvertedCode() {
    val uri = "pulse-hub:1?u=https://100.64.0.10:8870/&f=" + "cd".repeat(32) + "&c=A1B2C3D4E5"
    val inverted = frame(uri, BarcodeFormat.QR_CODE, 640, 640, 640).map { (255 - (it.toInt() and 0xff)).toByte() }.toByteArray()
    assertEquals(uri, Decoder(qr = true).decode(inverted, 640, 640, 640))
  }
}
