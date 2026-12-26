package dev.pulse.tracker

import android.app.Activity
import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.content.Intent
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Bundle
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.Button
import android.widget.CheckBox
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.RadioButton
import android.widget.RadioGroup
import android.widget.ScrollView
import android.widget.SeekBar
import android.widget.TextView
import android.widget.Toast
import org.json.JSONObject

/**
 * Where widget taps that open the app land. Not exported, so only Pulse's own widgets can ask
 * for a screen (or start a planned workout); nothing is read from MainActivity's intent.
 */
class WidgetGoActivity : Activity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    // pulse-widget://go/<widget>/<route>
    val route = intent.data?.pathSegments?.getOrNull(1)
    val app = applicationContext
    if (route == null || !route.startsWith("start:")) {
      open(route ?: "today")
      return
    }
    val parts = route.split(':') // start:<program day>:<date the widget showed>
    Thread {
      val r = try {
        Widgets.action(app, "workout", parts[1], parts[2], true)
      } catch (e: Exception) {
        JSONObject().put("why", "Couldn't start that. Open Pulse.")
      }
      runOnUiThread {
        val id = if (r.optBoolean("ok") && !r.isNull("id")) r.getString("id") else null
        if (id == null && r.has("why")) Toast.makeText(app, r.getString("why"), Toast.LENGTH_LONG).show()
        open(if (id != null) "workout:$id" else "workouts")
      }
      Widgets.update(app)
    }.start()
  }

  private fun open(route: String) {
    WrenNotify.pendingOpen = "nav:$route"
    packageManager.getLaunchIntentForPackage(packageName)?.let(::startActivity)
    finish()
  }
}

/**
 * Without a widget id: the list of placed widgets and buttons to add more (Settings → Widgets).
 * With one (from the launcher or the list): that widget's settings, with a live preview.
 */
class WidgetConfigActivity : Activity() {
  private var id = AppWidgetManager.INVALID_APPWIDGET_ID
  private var cfg = WidgetConfig()
  private lateinit var family: WidgetFamily
  private lateinit var preview: FrameLayout

  private val dp get() = resources.displayMetrics.density
  private fun px(v: Int) = (v * dp).toInt()
  private val ink = Color.parseColor("#EDEDED")
  private val muted = Color.parseColor("#A1A1A6")
  private val ember = Color.parseColor("#E8954A")

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    window.decorView.setBackgroundColor(Color.parseColor("#141415"))
    id = intent.getIntExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, AppWidgetManager.INVALID_APPWIDGET_ID)
    if (savedInstanceState != null) id = savedInstanceState.getInt("id", id)
    if (id == AppWidgetManager.INVALID_APPWIDGET_ID) return
    // Only ids that belong to Pulse's own widgets: this activity is exported for the launcher.
    val found = WidgetFamily.of(this, id)
    if (found == null) {
      finish()
      return
    }
    family = found
    setResult(RESULT_CANCELED, result())
    cfg = WidgetConfig.parse(savedInstanceState?.getString("cfg") ?: WidgetStore.get(this, id).json())
    edit()
  }

  override fun onResume() {
    super.onResume()
    if (id == AppWidgetManager.INVALID_APPWIDGET_ID) list()
  }

  override fun onSaveInstanceState(out: Bundle) {
    super.onSaveInstanceState(out)
    out.putInt("id", id)
    out.putString("cfg", cfg.json())
  }

  private fun result() = Intent().putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, id)

  private fun column() = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    setPadding(px(20), px(16), px(20), px(32))
  }

  private fun show(body: LinearLayout) {
    val scroll = ScrollView(this).apply {
      fitsSystemWindows = true
      addView(body)
    }
    setContentView(scroll)
  }

  private fun label(s: String, size: Float = 15f, color: Int = ink) = TextView(this).apply {
    text = s
    textSize = size
    setTextColor(color)
    setPadding(0, px(if (size > 16) 4 else 14), 0, px(4))
  }

  private fun button(s: String, click: () -> Unit) = Button(this).apply {
    text = s
    isAllCaps = false
    setTextColor(ink)
    background = GradientDrawable().apply {
      setColor(Color.parseColor("#232325"))
      cornerRadius = 10 * dp
    }
    setOnClickListener { click() }
    layoutParams = LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = px(8) }
  }

  // ---- list ----

  private fun list() {
    val mgr = AppWidgetManager.getInstance(this)
    val body = column()
    body.addView(label("Widgets", 22f))
    var placed = 0
    for (f in WidgetFamily.entries) {
      f.ids(this).forEachIndexed { i, w ->
        if (placed++ == 0) body.addView(label("On your home screen", 13f, muted))
        val name = if (f.ids(this).size > 1) "${f.title} ${i + 1}" else f.title
        body.addView(button("Customise $name") {
          startActivity(Intent(this, WidgetConfigActivity::class.java).putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, w))
        })
      }
    }
    body.addView(label("Add a widget", 13f, muted))
    val pin = Build.VERSION.SDK_INT >= 26 && mgr.isRequestPinAppWidgetSupported
    if (pin) {
      for (f in WidgetFamily.entries) {
        body.addView(button("Add ${f.title}") {
          if (Build.VERSION.SDK_INT >= 26) mgr.requestPinAppWidget(ComponentName(this, f.provider), null, null)
        })
      }
    } else {
      body.addView(label("Long-press an empty part of your home screen, choose Widgets, then Pulse.", 14f, muted))
    }
    show(body)
  }

  // ---- one widget ----

  private fun change(c: WidgetConfig) {
    cfg = c
    draw()
  }

  private fun choices(body: LinearLayout, title: String, options: List<Pair<String, String>>, current: String, set: (String) -> Unit) {
    body.addView(label(title, 13f, muted))
    val group = RadioGroup(this).apply { orientation = RadioGroup.VERTICAL }
    for ((key, name) in options) {
      group.addView(RadioButton(this).apply {
        text = name
        setTextColor(ink)
        buttonTintList = android.content.res.ColorStateList.valueOf(ember)
        this.id = View.generateViewId()
        isChecked = key == current
        setOnClickListener { set(key) }
      })
    }
    body.addView(group)
  }

  private fun check(body: LinearLayout, name: String, on: Boolean, set: (Boolean) -> Unit) {
    body.addView(CheckBox(this).apply {
      text = name
      setTextColor(ink)
      buttonTintList = android.content.res.ColorStateList.valueOf(ember)
      isChecked = on
      setOnCheckedChangeListener { _, v -> set(v) }
    })
  }

  private fun <T> List<T>.with(item: T, on: Boolean) = if (on) (this - item) + item else this - item

  private fun edit() {
    val body = column()
    body.addView(label("${family.title} widget", 22f))
    preview = FrameLayout(this)
    body.addView(preview)
    val you = if (Build.VERSION.SDK_INT >= 31) listOf("you" to "Material You") else emptyList()
    choices(body, "Theme", listOf("system" to "Follow phone", "dark" to "Dark", "light" to "Light") + you, cfg.theme) { change(cfg.copy(theme = it)) }
    val accents = listOf("ember" to "Ember", "green" to "Green") +
      // The heatmap has the app's two scales only.
      if (family == WidgetFamily.HEATMAP) emptyList() else listOf("blue" to "Blue", "violet" to "Violet", "graphite" to "Graphite")
    choices(body, if (family == WidgetFamily.HEATMAP) "Heatmap colour" else "Accent", accents, cfg.accent) { change(cfg.copy(accent = it)) }
    body.addView(label("Background opacity", 13f, muted))
    body.addView(SeekBar(this).apply {
      max = 100
      progress = cfg.opacity
      contentDescription = "Background opacity"
      setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
        override fun onProgressChanged(s: SeekBar?, v: Int, user: Boolean) { if (user) change(cfg.copy(opacity = v)) }
        override fun onStartTrackingTouch(s: SeekBar?) {}
        override fun onStopTrackingTouch(s: SeekBar?) {}
      })
    })
    choices(body, "Density", listOf("false" to "Comfortable", "true" to "Compact"), "${cfg.compact}") { change(cfg.copy(compact = it.toBoolean())) }
    if (family in listOf(WidgetFamily.FINANCE, WidgetFamily.TODAY, WidgetFamily.WREN)) {
      check(body, "Hide money amounts", cfg.privacy) { change(cfg.copy(privacy = it)) }
    }
    when (family) {
      WidgetFamily.TODAY -> {
        body.addView(label("Sections", 13f, muted))
        for (s in WidgetConfig.SECTIONS) {
          check(body, s.replaceFirstChar(Char::uppercase), s in cfg.sections) { change(cfg.copy(sections = cfg.sections.with(s, it))) }
        }
      }
      WidgetFamily.WREN -> check(body, "Show today's insight", "insights" in cfg.sections) { change(cfg.copy(sections = cfg.sections.with("insights", it))) }
      WidgetFamily.HABITS -> habits(body)
      WidgetFamily.HEATMAP -> {
        habits(body)
        check(body, "Count finished workouts", cfg.workouts) { change(cfg.copy(workouts = it)) }
      }
      WidgetFamily.FITNESS -> {
        body.addView(label("Activity figures", 13f, muted))
        for ((k, name) in WidgetConfig.METRICS) {
          check(body, name, k in cfg.metrics) { change(cfg.copy(metrics = cfg.metrics.with(k, it))) }
        }
      }
      WidgetFamily.NUTRITION -> choices(body, "Macro progress", listOf("true" to "Rings", "false" to "Bars"), "${cfg.rings}") { change(cfg.copy(rings = it.toBoolean())) }
      WidgetFamily.AGENDA -> choices(body, "Show", listOf("1" to "Today", "3" to "3 days", "7" to "7 days", "14" to "14 days"), "${cfg.days}") { change(cfg.copy(days = it.toInt())) }
      WidgetFamily.CAPTURE -> {
        body.addView(label("Shortcuts", 13f, muted))
        for ((k, name) in WidgetConfig.SHORTCUTS) {
          check(body, name, k in cfg.shortcuts) { change(cfg.copy(shortcuts = cfg.shortcuts.with(k, it))) }
        }
      }
      WidgetFamily.FINANCE -> {}
    }
    body.addView(label("Refreshes after you use Pulse or the widget, at midnight, and about every 30 minutes.", 12f, muted))
    body.addView(button("Save widget") {
      WidgetStore.put(this, id, cfg)
      Widgets.update(this, intArrayOf(id))
      setResult(RESULT_OK, result())
      finish()
    })
    show(body)
    draw()
  }

  private fun habits(body: LinearLayout) {
    body.addView(label("Habits (none ticked shows all)", 13f, muted))
    val list = Widgets.snapshot(this, 1).first?.optJSONArray("habits")
    if (list == null || list.length() == 0) {
      body.addView(label("No habits yet.", 14f, muted))
      return
    }
    for (i in 0 until list.length()) {
      val h = list.getJSONObject(i)
      val key = h.getString("id")
      check(body, h.getString("name"), key in cfg.habits) { change(cfg.copy(habits = cfg.habits.with(key, it))) }
    }
  }

  private fun draw() {
    val options = AppWidgetManager.getInstance(this).getAppWidgetOptions(id)
    val w = options.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH).takeIf { it > 0 } ?: 320
    val h = options.getInt(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT).takeIf { it > 0 } ?: 160
    val size = Bundle(options).apply {
      putInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH, w)
      putInt(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT, h)
    }
    val (data, err) = Widgets.snapshot(this, cfg.days)
    // Omit actions entirely. A touch shield alone does not cover keyboard or accessibility input.
    val views = WidgetRender(this, id, family, cfg, size, preview = true).build(data, err)
    preview.removeAllViews()
    val v = views.apply(applicationContext, preview)
    // The preview is a picture: taps on it must not write anything.
    val shield = View(this).apply { isClickable = true; contentDescription = "Widget preview" }
    preview.addView(v, FrameLayout.LayoutParams(px(w), px(h), Gravity.CENTER_HORIZONTAL))
    preview.addView(shield, FrameLayout.LayoutParams(px(w), px(h), Gravity.CENTER_HORIZONTAL))
  }
}
