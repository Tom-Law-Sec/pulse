package dev.pulse.tracker

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.addCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

/**
 * D50: the user's Vela Notebook inside Pulse, like the Vela mobile app wraps Open WebUI.
 * Its own native WebView, apart from Pulse's: no bridge to Pulse or its data, and it stays on
 * the notebook's origin (sign-in included); any other link opens in the browser.
 */
class NotebookActivity : ComponentActivity() {
  private var web: WebView? = null
  private var blocked: AlertDialog? = null
  private var closedAt = 0L
  private var pending: ValueCallback<Array<Uri>>? = null
  private val pick = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { r ->
    pending?.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(r.resultCode, r.data))
    pending = null
  }

  @SuppressLint("SetJavaScriptEnabled")
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge(SystemBarStyle.dark(Color.TRANSPARENT), SystemBarStyle.dark(Color.TRANSPARENT))
    super.onCreate(savedInstanceState)
    val start = Uri.parse(intent.getStringExtra(EXTRA_URL) ?: "")
    if (start.scheme != "https" || start.userInfo != null || start.host.isNullOrEmpty()) {
      finish()
      return
    }
    val w = WebView(this)
    web = w
    with(w.settings) {
      javaScriptEnabled = true
      domStorageEnabled = true
      allowFileAccess = false
      allowContentAccess = false
      mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_NEVER_ALLOW
      if (Build.VERSION.SDK_INT >= 26) safeBrowsingEnabled = false // no URL lookups to Google
    }
    w.webViewClient = object : WebViewClient() {
      override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest): Boolean {
        val scheme = req.url.scheme
        if ((scheme != "https" && scheme != "http") || req.url.userInfo != null || req.url.host.isNullOrEmpty()) return true
        if (sameOrigin(req.url, start)) return false
        if (!req.isForMainFrame) return true
        // A tap goes to the browser; a redirect (sign-in) says what was blocked, not a stuck page.
        if (req.hasGesture() && !req.isRedirect && scheme == "https") openOutside(req.url) else tellBlocked(req.url)
        return true
      }
    }
    // shortcut: no DownloadListener, so page downloads (exports) do nothing; add one when the user needs exports on the phone.
    // Adding sources: the page's file picker.
    w.webChromeClient = object : WebChromeClient() {
      override fun onShowFileChooser(view: WebView, cb: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
        pending?.onReceiveValue(null)
        pending = cb
        return try {
          pick.launch(params.createIntent())
          true
        } catch (_: Exception) {
          pending = null
          false
        }
      }
    }
    val root = android.widget.LinearLayout(this).apply {
      orientation = android.widget.LinearLayout.VERTICAL
      setBackgroundColor(Color.rgb(20,20,21))
    }
    val toolbar = android.widget.LinearLayout(this)
    fun control(label:String, action:()->Unit) = android.widget.Button(this).apply {
      text=label
      isAllCaps=false
      setBackgroundColor(Color.TRANSPARENT)
      setTextColor(Color.WHITE)
      setOnClickListener { action() }
    }
    toolbar.addView(control("‹  Pulse") { finish() })
    toolbar.addView(android.widget.TextView(this).apply {
      text="Notebook"
      gravity=android.view.Gravity.CENTER
      setTextColor(Color.WHITE)
    },android.widget.LinearLayout.LayoutParams(0,-1,1f))
    toolbar.addView(control("Reload") { w.reload() })
    root.addView(toolbar)
    root.addView(w,android.widget.LinearLayout.LayoutParams(-1,0,1f))
    setContentView(root)
    ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
      val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
      val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
      v.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, ime.bottom))
      insets
    }
    onBackPressedDispatcher.addCallback(this) { if (w.canGoBack()) w.goBack() else finish() }
    w.loadUrl(start.toString())
  }

  private fun openOutside(url: Uri) {
    try {
      startActivity(Intent(Intent.ACTION_VIEW, url).addCategory(Intent.CATEGORY_BROWSABLE))
    } catch (_: Exception) {
    }
  }

  private fun tellBlocked(url: Uri) {
    if (isFinishing || blocked?.isShowing == true) return
    // A page that keeps trying must not trap the owner in dialogs.
    if (closedAt != 0L && SystemClock.elapsedRealtime() - closedAt < 30_000) return
    val dialog = AlertDialog.Builder(this)
      .setTitle("Page blocked")
      .setMessage("The notebook tried to go to ${url.scheme}://${url.host}. Only the notebook's own address opens here.")
      .setNegativeButton("Close", null)
      .setOnDismissListener { closedAt = SystemClock.elapsedRealtime() }
    // Not for http: the address would go out unencrypted.
    if (url.scheme == "https") dialog.setPositiveButton("Open in browser") { _, _ -> openOutside(url) }
    blocked = dialog.show()
  }

  override fun onDestroy() {
    blocked?.dismiss()
    web?.destroy()
    super.onDestroy()
  }

  companion object {
    const val EXTRA_URL = "url"

    fun sameOrigin(a: Uri, b: Uri) = a.scheme == b.scheme && a.host == b.host && a.port == b.port
  }
}
