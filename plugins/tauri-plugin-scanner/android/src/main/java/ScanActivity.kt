package dev.pulse.scanner

import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.os.Bundle
import android.view.Gravity
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.Button
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.core.content.ContextCompat
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/** Full-screen camera. Finishes with the first barcode read, or cancelled on Close/back. */
class ScanActivity : ComponentActivity() {
  companion object {
    const val CODE = "code"
    const val QR = "qr"
  }

  private val worker = Executors.newSingleThreadExecutor()
  private val done = AtomicBoolean(false)

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val qr = intent.getBooleanExtra(QR, false)
    val preview = PreviewView(this)
    val hint = TextView(this).apply {
      text = if (qr) "Point the camera at the pairing QR code" else "Point the camera at a barcode"
      setTextColor(Color.WHITE)
      textSize = 18f
      // Readable over any scene.
      setBackgroundColor(0xB3000000.toInt())
      val pad = (12 * resources.displayMetrics.density).toInt()
      setPadding(pad, pad / 2, pad, pad / 2)
    }
    val close = Button(this).apply {
      text = "Close"
      contentDescription = "Close the scanner"
      setOnClickListener { finish() }
    }
    val dp = resources.displayMetrics.density
    setContentView(FrameLayout(this).apply {
      addView(preview, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
      addView(hint, FrameLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT, Gravity.TOP or Gravity.CENTER_HORIZONTAL)
        .apply { topMargin = (64 * dp).toInt() })
      addView(close, FrameLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT, Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL)
        .apply { bottomMargin = (48 * dp).toInt() })
    })

    val future = ProcessCameraProvider.getInstance(this)
    future.addListener({
      val provider = future.get()
      val usePreview = Preview.Builder().build().also { it.surfaceProvider = preview.surfaceProvider }
      val decoder = Decoder(qr)
      val analysis = ImageAnalysis.Builder()
        .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
        .build()
      analysis.setAnalyzer(worker) { img ->
        img.use {
          val plane = it.planes[0]
          val buf = plane.buffer
          val y = ByteArray(buf.remaining()).also { b -> buf.get(b) }
          val code = decoder.decode(y, plane.rowStride, it.width, it.height)
          if (code != null && done.compareAndSet(false, true)) {
            runOnUiThread {
              setResult(Activity.RESULT_OK, Intent().putExtra(CODE, code))
              finish()
            }
          }
        }
      }
      try {
        provider.unbindAll()
        provider.bindToLifecycle(this, CameraSelector.DEFAULT_BACK_CAMERA, usePreview, analysis)
      } catch (e: Exception) {
        hint.text = "No camera available. Close this and type or paste the code instead."
      }
    }, ContextCompat.getMainExecutor(this))
  }

  override fun onDestroy() {
    super.onDestroy()
    worker.shutdown()
  }
}
