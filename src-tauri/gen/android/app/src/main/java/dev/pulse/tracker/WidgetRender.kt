package dev.pulse.tracker

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.View
import android.widget.RemoteViews
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import kotlin.math.roundToInt
import org.json.JSONArray
import org.json.JSONObject

/** A colour in both system modes; a widget with a fixed theme has the same one twice. */
data class Tone(val day: Int, val night: Int)

/** Colours from `crates/pulse-ui/tokens.css`, or the phone's wallpaper colours (Android 12+). */
class Palette(ctx: Context, theme: String, accentName: String) {
  val bg: Tone
  val raised: Tone
  val text: Tone
  val muted: Tone
  val accent: Tone
  val error: Tone

  init {
    fun pick(light: Int, dark: Int): Tone = when (theme) {
      "light" -> Tone(light, light)
      "dark" -> Tone(dark, dark)
      else -> Tone(light, dark)
    }
    fun hex(s: String) = Color.parseColor(s)
    fun two(light: String, dark: String) = pick(hex(light), hex(dark))
    if (theme == "you" && Build.VERSION.SDK_INT >= 31) {
      fun sys(light: Int, dark: Int) = Tone(ctx.getColor(light), ctx.getColor(dark))
      bg = sys(android.R.color.system_neutral1_50, android.R.color.system_neutral1_900)
      raised = sys(android.R.color.system_neutral2_100, android.R.color.system_neutral1_800)
      text = sys(android.R.color.system_neutral1_900, android.R.color.system_neutral1_50)
      muted = sys(android.R.color.system_neutral2_700, android.R.color.system_neutral2_200)
      accent = sys(android.R.color.system_accent1_600, android.R.color.system_accent1_200)
    } else {
      bg = two("#FFFFFF", "#19191B")
      raised = two("#E9E9EB", "#2C2C2F")
      text = two("#171717", "#EDEDED")
      muted = two("#525252", "#A1A1A6")
      accent = when (accentName) {
        "green" -> two("#15803D", "#4CC38A")
        "blue" -> two("#0969DA", "#5C9DFF")
        "violet" -> two("#6D4AB8", "#B9A2F5")
        "graphite" -> two("#171717", "#EDEDED")
        else -> two("#9A4F16", "#E8954A")
      }
    }
    error = two("#B91C1C", "#EC5F63")
  }
}

/** Builds one widget from the Rust snapshot. No figure here is computed beyond layout. */
class WidgetRender(
  private val ctx: Context,
  private val id: Int,
  private val family: WidgetFamily,
  private val cfg: WidgetConfig,
  options: Bundle,
  private val preview: Boolean = false,
) {
  private val pal = Palette(ctx, cfg.theme, cfg.accent)
  private val density = ctx.resources.displayMetrics.density
  private val scale = ctx.resources.configuration.fontScale.coerceAtLeast(1f)
  private val width = options.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH, 0).takeIf { it > 0 } ?: 160
  private val height = options.getInt(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT, 0).takeIf { it > 0 }
    ?: if (family == WidgetFamily.CAPTURE || family == WidgetFamily.WREN) 60 else 160
  private val narrow = width < 220
  private val tall = height >= 250
  private val rowDp = (if (cfg.compact) 36f else 40f) * scale
  private val root = RemoteViews(ctx.packageName, R.layout.w_root)

  /** Height still free under what has been added, in dp. */
  private var left = height - 16f
  private var today = LocalDate.now().toString()

  private fun rv(layout: Int) = RemoteViews(ctx.packageName, layout)

  private fun add(v: RemoteViews, dp: Float) {
    root.addView(R.id.w_body, v)
    left -= dp
  }

  private fun fits(dp: Float) = left >= dp

  private fun rows() = (left / rowDp).toInt().coerceAtLeast(0)

  private fun RemoteViews.tint(view: Int, method: String, t: Tone) {
    if (t.day != t.night && Build.VERSION.SDK_INT >= 31) {
      setColorInt(view, method, t.day, t.night)
    } else {
      val night = ctx.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
      setInt(view, method, if (night) t.night else t.day)
    }
  }

  private fun RemoteViews.text(view: Int, s: CharSequence, t: Tone = pal.text) {
    setTextViewText(view, s)
    tint(view, "setTextColor", t)
  }

  private fun RemoteViews.icon(view: Int, res: Int, t: Tone, label: String? = null) {
    setImageViewResource(view, res)
    tint(view, "setColorFilter", t)
    setViewVisibility(view, View.VISIBLE)
    if (label != null) setContentDescription(view, label)
  }

  private fun RemoteViews.bitmap(view: Int, b: Bitmap, t: Tone) {
    setImageViewBitmap(view, b)
    tint(view, "setColorFilter", t)
  }

  // ---- taps ----

  /** Opens the app at `route`, through the non-exported trampoline. */
  private fun go(route: String): PendingIntent? = if (preview) null else PendingIntent.getActivity(
    ctx, 0,
    Intent(ctx, WidgetGoActivity::class.java)
      .setData(Uri.Builder().scheme("pulse-widget").authority("go").appendPath("$id").appendPath(route).build())
      .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
  )

  private fun tick(op: String, item: String, done: Boolean): PendingIntent? = if (preview) null else PendingIntent.getBroadcast(
    ctx, 0,
    Intent(ctx, WidgetEvents::class.java).setData(
      Uri.Builder().scheme("pulse-widget").authority("tap").appendPath("$id").appendPath(op)
        .appendPath(item).appendPath(today).appendPath("$done").build()
    ),
    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
  )

  // ---- pieces ----

  private fun header(title: String, meta: String = "", vararg actions: Triple<Int, String, String>) {
    val h = rv(R.layout.w_header)
    h.text(R.id.w_title, title)
    h.text(R.id.w_meta, meta, pal.muted)
    listOf(R.id.w_action, R.id.w_action2).zip(actions).forEach { (view, a) ->
      h.icon(view, a.first, pal.accent, a.second)
      go(a.third)?.let { h.setOnClickPendingIntent(view, it) }
    }
    add(h, 32f * scale)
  }

  private fun row(
    icon: Int, label: String, trail: String = "", iconTone: Tone = pal.muted, textTone: Tone = pal.text,
    iconLabel: String? = null, onIcon: PendingIntent? = null, onRow: PendingIntent? = null, week: JSONArray? = null,
  ) {
    val v = rv(if (cfg.compact) R.layout.w_row_tight else R.layout.w_row)
    v.icon(R.id.w_icon, icon, iconTone, iconLabel ?: label)
    v.text(R.id.w_text, label, textTone)
    v.text(R.id.w_trail, trail, pal.muted)
    if (week != null && !narrow) {
      v.setViewVisibility(R.id.w_week, View.VISIBLE)
      v.bitmap(R.id.w_week, weekStrip(week), pal.accent)
    }
    if (onIcon != null) v.setOnClickPendingIntent(R.id.w_icon, onIcon)
    if (onRow != null) v.setOnClickPendingIntent(R.id.w_item, onRow)
    add(v, rowDp)
  }

  private fun note(s: String, tone: Tone = pal.muted) {
    val v = rv(R.layout.w_text)
    v.text(R.id.w_text, s, tone)
    add(v, 22f * scale)
  }

  private fun big(value: String, sub: String, tone: Tone = pal.text) {
    val v = rv(R.layout.w_big)
    v.text(R.id.w_big, value, tone)
    v.text(R.id.w_sub, sub, pal.muted)
    add(v, 46f * scale)
  }

  private fun bar(label: String, trail: String, fraction: Double, tone: Tone = pal.accent) {
    val v = rv(R.layout.w_bar)
    v.text(R.id.w_text, label)
    v.text(R.id.w_trail, trail, pal.muted)
    v.bitmap(R.id.w_track, barBitmap(1.0), pal.raised)
    v.bitmap(R.id.w_fill, barBitmap(fraction), tone)
    v.setContentDescription(R.id.w_fill, "$label $trail")
    add(v, 26f * scale)
  }

  private data class Ring(val value: String, val label: String, val fraction: Double)

  /** Rings share the space that is left, so they are added last or before fixed rows. */
  private fun rings(list: List<Ring>, keep: Float = 0f) {
    val strip = rv(R.layout.w_rings)
    for (r in list) {
      // A tall widget keeps each label under its ring rather than at the bottom edge.
      val c = rv(if (tall) R.layout.w_ring_tall else R.layout.w_ring)
      c.bitmap(R.id.w_track, ringBitmap(1.0), pal.raised)
      c.bitmap(R.id.w_fill, ringBitmap(r.fraction), pal.accent)
      c.text(R.id.w_text, r.value)
      c.text(R.id.w_sub, r.label, pal.muted)
      c.setContentDescription(R.id.w_fill, "${r.label} ${r.value}")
      strip.addView(R.id.w_cells, c)
    }
    root.addView(R.id.w_body, strip)
    left = keep
  }

  private fun chart(base: Bitmap, over: Bitmap, label: String) {
    val v = rv(R.layout.w_chart)
    v.bitmap(R.id.w_track, base, pal.raised)
    v.bitmap(R.id.w_fill, over, pal.accent)
    v.setContentDescription(R.id.w_fill, label)
    root.addView(R.id.w_body, v)
    left = 0f
  }

  /** Seven named days over seven squares. `levels` as in weekStrip. */
  private fun days(names: List<String>, levels: JSONArray, label: String) {
    val v = rv(R.layout.w_days)
    listOf(R.id.w_d0, R.id.w_d1, R.id.w_d2, R.id.w_d3, R.id.w_d4, R.id.w_d5, R.id.w_d6)
      .forEachIndexed { i, view -> v.text(view, names[i], pal.muted) }
    v.bitmap(R.id.w_track, weekStrip(JSONArray(List(7) { -1 }), 6), pal.raised)
    v.bitmap(R.id.w_fill, weekStrip(levels, 6), pal.accent)
    v.setContentDescription(R.id.w_fill, label)
    add(v, daysDp())
  }

  private fun daysDp() = 20f * scale + (width - 24) / 7f

  private fun space() = root.addView(R.id.w_body, rv(R.layout.w_space))

  private fun buttons(list: List<Triple<Int, String, String>>, face: Boolean = false) {
    val strip = rv(R.layout.w_buttons)
    if (face) {
      val f = rv(R.layout.w_face)
      go("chat")?.let { f.setOnClickPendingIntent(R.id.w_item, it) }
      strip.addView(R.id.w_cells, f)
    }
    for ((icon, label, route) in list) {
      val b = rv(R.layout.w_button)
      b.tint(R.id.w_back, "setColorFilter", pal.raised)
      b.icon(R.id.w_icon, icon, pal.accent, label)
      b.text(R.id.w_text, label)
      if (height < 90 || (width - 24) / list.size < 56) b.setViewVisibility(R.id.w_text, View.GONE)
      go(route)?.let { b.setOnClickPendingIntent(R.id.w_item, it) }
      strip.addView(R.id.w_cells, b)
    }
    add(strip, 44f)
  }

  // ---- bitmaps: white shapes, coloured by the launcher so day and night both work ----

  private fun paint(alpha: Int = 255) = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.argb(alpha, 255, 255, 255) }

  private fun barBitmap(fraction: Double): Bitmap {
    val b = Bitmap.createBitmap(300, 8, Bitmap.Config.ARGB_8888)
    val w = (300 * fraction.coerceIn(0.0, 1.0)).toFloat()
    if (w > 0) Canvas(b).drawRoundRect(RectF(0f, 0f, w.coerceAtLeast(8f), 8f), 4f, 4f, paint())
    return b
  }

  private fun ringBitmap(fraction: Double): Bitmap {
    val size = (72 * density).toInt().coerceAtMost(220)
    val b = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
    val p = paint().apply {
      style = Paint.Style.STROKE
      strokeWidth = size * 0.1f
      strokeCap = Paint.Cap.ROUND
    }
    val inset = p.strokeWidth
    val sweep = (360 * fraction.coerceIn(0.0, 1.0)).toFloat()
    if (sweep > 0) Canvas(b).drawArc(RectF(inset, inset, size - inset, size - inset), -90f, sweep, false, p)
    return b
  }

  /** Seven days, oldest first: stronger means more done; faint outline means nothing due. */
  private fun weekStrip(week: JSONArray, px: Int = 1): Bitmap {
    val b = Bitmap.createBitmap(7 * 16 * px, 16 * px, Bitmap.Config.ARGB_8888)
    val c = Canvas(b)
    c.scale(px.toFloat(), px.toFloat())
    for (i in 0 until week.length().coerceAtMost(7)) {
      val level = week.getInt(i)
      val alpha = when (level) { -1 -> 30; 0 -> 60; 1 -> 110; 2 -> 160; 3 -> 205; else -> 255 }
      c.drawRoundRect(RectF(i * 16f + 1, 1f, i * 16f + 14, 15f), 3f, 3f, paint(alpha))
    }
    return b
  }

  /** Columns for `values`; `flag` picks the track (all columns, full height) or the values. */
  private fun columns(values: List<Double>, track: Boolean): Bitmap {
    val w = 280
    val h = 80
    val b = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
    val c = Canvas(b)
    val max = values.maxOrNull()?.takeIf { it > 0 } ?: 1.0
    val step = w.toFloat() / values.size.coerceAtLeast(1)
    values.forEachIndexed { i, v ->
      val top = if (track) h - 3f else h - (v / max * h).toFloat()
      if (track || v > 0) c.drawRoundRect(RectF(i * step + 2, top.coerceAtMost(h - 3f), (i + 1) * step - 2, h.toFloat()), 3f, 3f, paint())
    }
    return b
  }

  // ---- the families ----

  fun build(data: JSONObject?, err: String?): RemoteViews {
    root.tint(R.id.w_bg, "setColorFilter", pal.bg)
    root.setInt(R.id.w_bg, "setImageAlpha", (cfg.opacity * 255) / 100)
    root.removeAllViews(R.id.w_body)
    if (data == null) {
      header("Pulse ${family.title}")
      note(if (err == "new") "Open Pulse once to start." else "Couldn't read your data. Tap to open Pulse.", pal.text)
      go("today")?.let { root.setOnClickPendingIntent(android.R.id.background, it) }
      return root
    }
    today = data.getString("today")
    val home = when (family) {
      WidgetFamily.TODAY -> today(data)
      WidgetFamily.HABITS -> habits(data)
      WidgetFamily.FITNESS -> fitness(data)
      WidgetFamily.NUTRITION -> nutrition(data)
      WidgetFamily.FINANCE -> finance(data)
      WidgetFamily.AGENDA -> agenda(data)
      WidgetFamily.HEATMAP -> heatmap()
      WidgetFamily.CAPTURE -> capture()
      WidgetFamily.WREN -> wren(data)
    }
    go(home)?.let { root.setOnClickPendingIntent(android.R.id.background, it) }
    return root
  }

  private fun JSONArray.objects() = (0 until length()).map(::getJSONObject)

  private fun chosenHabits(d: JSONObject): List<JSONObject> {
    val all = d.getJSONArray("habits").objects()
    // Deleted or restored-away choices fall back to showing everything.
    val picked = all.filter { it.getString("id") in cfg.habits }
    return picked.ifEmpty { all }
  }

  private fun dayName(iso: String): String = when (iso) {
    today -> "Today"
    LocalDate.parse(today).plusDays(1).toString() -> "Tomorrow"
    else -> LocalDate.parse(iso).format(DateTimeFormatter.ofPattern("EEE d MMM"))
  }

  private fun todoRow(t: JSONObject, trail: String = "") {
    val done = t.optBoolean("done")
    val title = t.getString("title")
    row(
      if (done) R.drawable.w_done else R.drawable.w_circle, title, trail,
      iconTone = if (done) pal.accent else pal.muted, textTone = if (done) pal.muted else pal.text,
      iconLabel = if (done) "Mark not done: $title" else "Mark done: $title",
      onIcon = tick("todo", t.getString("id"), !done),
    )
  }

  private fun habitRow(h: JSONObject, week: Boolean) {
    val done = h.getBoolean("done")
    val name = h.getString("name")
    val toggle = h.getBoolean("toggle")
    val avoid = h.getBoolean("avoid")
    val unit = h.getString("streak_unit").take(1).lowercase()
    val streak = "${h.getInt("streak")}$unit"
    val amount = h.optDouble("target", 0.0)
    val trail = if (!toggle && !avoid && amount > 0 && !done) "${num(h.getDouble("value"))}/${num(amount)}" else streak
    row(
      when {
        avoid && !done -> R.drawable.w_ban
        done -> R.drawable.w_done
        toggle -> R.drawable.w_circle
        else -> R.drawable.w_plus
      },
      name, trail,
      iconTone = if (avoid && !done) pal.error else if (done) pal.accent else pal.muted,
      iconLabel = when {
        toggle && done -> "Mark not done: $name"
        toggle -> "Mark done: $name"
        else -> "Open $name"
      },
      onIcon = if (toggle) tick("habit", h.getString("id"), !done) else go("habit:${h.getString("id")}"),
      onRow = go("habit:${h.getString("id")}"),
      week = if (week) h.getJSONArray("week") else null,
    )
  }

  private fun num(v: Double) = if (v == v.roundToInt().toDouble()) "${v.roundToInt()}" else "%.1f".format(v)

  private fun today(d: JSONObject): String {
    val due = d.getJSONArray("habits").objects().filter { it.getBoolean("task") }
    val todos = d.getJSONArray("todos").objects()
    val total = due.size + todos.size
    val done = due.count { it.getBoolean("done") } + todos.count { it.getBoolean("done") }
    header("Today", if (total > 0) "$done of $total" else "")
    val events = d.getJSONArray("events").objects().filter { it.getString("day") == today }
    val sessions = d.getJSONArray("sessions").objects()
    val on = cfg.sections
    val openTodos = if ("tasks" in on) todos.filter { !it.getBoolean("done") } else emptyList()
    val openHabits = if ("habits" in on) due.filter { !it.getBoolean("done") } else emptyList()
    // Each section gets a fair share of the rows; the last ones take what is left.
    // Raise the cap while every section's next row still fits, keeping room for the insight.
    val sizes = listOf(
      if ("events" in on) events.size else 0, openTodos.size, openHabits.size,
      if ("workout" in on) minOf(sessions.size, 1) else 0,
    )
    val room = ((left - if ("insights" in on && tall) 40f * scale else 0f) / rowDp).toInt()
    // When not everything fits, keep a line free to say how many are left out.
    val more = if (sizes.sum() * rowDp > left) 22f * scale else 0f
    var cap = 1
    while (cap < sizes.max() && sizes.sumOf { minOf(it, cap + 1) } <= room) cap++
    var shown = 0
    if ("events" in on) events.take(cap).forEach {
      if (fits(rowDp + more)) {
        row(R.drawable.w_calendar, it.getString("title"), it.getString("start").ifEmpty { "all day" }, onRow = go("calendar"))
        shown++
      }
    }
    openTodos.take(cap).forEach { if (fits(rowDp + more)) { todoRow(it); shown++ } }
    openHabits.take(cap).forEach { if (fits(rowDp + more)) { habitRow(it, tall); shown++ } }
    if ("workout" in on) sessions.firstOrNull()?.let {
      if (fits(rowDp + more)) {
        sessionRow(it, d)
        shown++
      }
    }
    val hidden = events.size.takeIf { "events" in on }.orZero() + openTodos.size + openHabits.size +
      (if ("workout" in on) minOf(sessions.size, 1) else 0) - shown
    if ("insights" in on && tall) {
      insight(d)?.let { if (fits(40f * scale)) note(it) }
    }
    if (hidden > 0 && fits(22f * scale)) note("+$hidden more")
    if (tall && hidden <= 0) tomorrow(d)
    if (shown == 0 && hidden <= 0) note(if (total > 0 && done == total) "All done for today." else "Nothing planned today.")
    return "today"
  }

  private fun Int?.orZero() = this ?: 0

  /** Spare height on a tall Today widget shows what is coming tomorrow. */
  private fun tomorrow(d: JSONObject) {
    val day = LocalDate.parse(today).plusDays(1).toString()
    val events = if ("events" in cfg.sections) d.getJSONArray("events").objects().filter { it.getString("day") == day } else emptyList()
    val todos = if ("tasks" in cfg.sections) d.getJSONArray("upcoming").objects().filter { it.getString("due") == day } else emptyList()
    if (events.isEmpty() && todos.isEmpty() || !fits(22f * scale + rowDp)) return
    note("Tomorrow")
    events.forEach { if (fits(rowDp)) row(R.drawable.w_calendar, it.getString("title"), it.getString("start").ifEmpty { "all day" }, onRow = go("calendar")) }
    todos.forEach { if (fits(rowDp)) todoRow(it) }
  }

  private fun insight(d: JSONObject): String? =
    d.getJSONArray("insights").objects().firstOrNull()?.getString(if (cfg.privacy) "private" else "text")

  private fun sessionRow(s: JSONObject, d: JSONObject) {
    val done = s.getBoolean("done")
    val active = d.optJSONObject("active_workout")
    val workout = if (s.isNull("workout_id")) null else s.getString("workout_id")
    val running = workout != null && active != null && active.getString("id") == workout
    val name = s.getString("name")
    row(
      if (done) R.drawable.w_done else R.drawable.w_play, name,
      when { done -> "done"; running -> "resume"; else -> "start" },
      iconTone = pal.accent,
      iconLabel = if (done) "$name done" else "Start $name",
      onRow = go(if (workout != null) "workout:$workout" else "start:${s.getString("day_id")}:$today"),
      onIcon = go(if (workout != null) "workout:$workout" else "start:${s.getString("day_id")}:$today"),
    )
  }

  private fun habits(d: JSONObject): String {
    val list = chosenHabits(d)
    if (list.isEmpty()) {
      header("Habits")
      note("No habits yet. Add one in Pulse.")
      return "habits"
    }
    val due = list.filter { it.getBoolean("task") }
    header("Habits", "${due.count { it.getBoolean("done") }} of ${due.size}${if (narrow) "" else " today"}")
    if (list.size == 1 && !tall) {
      val h = list[0]
      habitRow(h, false)
      val n = h.getInt("streak")
      val unit = h.getString("streak_unit").lowercase().let { if (n == 1) it.removeSuffix("s") else it }
      if (fits(46f * scale)) big("$n $unit", "current streak")
      if (fits(20f)) chart(weekStrip(JSONArray(List(7) { -1 }), 6), weekStrip(h.getJSONArray("week"), 6), "Last 7 days")
      return "habit:${h.getString("id")}"
    }
    if (tall && fits(rowDp * list.size.coerceAtMost(3) + 22f * scale + daysDp())) {
      val room = ((left - 22f * scale - daysDp()) / rowDp).toInt()
      list.take(room).forEach { habitRow(it, true) }
      note("All habits, last 7 days")
      val end = LocalDate.parse(today)
      val names = (6 downTo 0).map { end.minusDays(it.toLong()).dayOfWeek.name.take(1) }
      days(names, d.getJSONArray("week"), "All habits, last 7 days")
    } else {
      val n = if (list.size > rows()) rows() - 1 else rows()
      list.take(n.coerceAtLeast(1)).forEach { habitRow(it, true) }
      if (list.size > n && fits(20f)) note("+${list.size - n.coerceAtLeast(1)} more")
    }
    return "habits"
  }

  /** The five steps of the app's heatmap (`--heat-0..4`), Ember or Green. */
  private fun heatTones(): List<Tone> {
    if (cfg.theme == "you" && Build.VERSION.SDK_INT >= 31) {
      fun a(t: Tone, alpha: Int) = Tone((t.day and 0xFFFFFF) or (alpha shl 24), (t.night and 0xFFFFFF) or (alpha shl 24))
      return listOf(pal.raised, a(pal.accent, 80), a(pal.accent, 135), a(pal.accent, 190), pal.accent)
    }
    val green = cfg.accent == "green"
    val light = if (green) listOf("#ECECEE", "#ACEEBB", "#4AC26B", "#2DA44E", "#116329")
    else listOf("#ECECEE", "#F3D9BF", "#EAB07A", "#D57F35", "#A8571A")
    val dark = if (green) listOf("#232325", "#0E4429", "#006D32", "#26A641", "#39D353")
    else listOf("#232325", "#4A3322", "#7A4F2C", "#B67138", "#E8954A")
    return (0..4).map { i ->
      val l = Color.parseColor(light[i])
      val d = Color.parseColor(dark[i])
      when (cfg.theme) {
        "light" -> Tone(l, l)
        "dark" -> Tone(d, d)
        else -> Tone(l, d)
      }
    }
  }

  /**
   * Contribution grid: a column per week, Monday at the top, newest week on the right.
   * One white bitmap per level (and a faint one for days with nothing due), tinted by the
   * launcher so it follows day and night.
   */
  /** `last` is the date of the final level. */
  private fun grid(levels: List<Int>, weeks: Int, cell: Int, label: String, last: LocalDate, markLast: Boolean, stacked: Boolean = false) {
    val used = minOf(weeks, (levels.size + 6) / 7)
    val first = levels.size - ((levels.size - 1) % 7 + 1) - (used - 1) * 7
    val step = cell.toFloat()
    val top = cell // one row for month names
    val layers = List(6) { Bitmap.createBitmap(used * cell, top + 7 * cell, Bitmap.Config.ARGB_8888) }
    val months = Bitmap.createBitmap(used * cell, top + 7 * cell, Bitmap.Config.ARGB_8888)
    val monthCanvas = Canvas(months)
    val ink = paint().apply { textSize = cell * 0.85f }
    var named = -1
    val canvases = layers.map(::Canvas)
    for (i in first until levels.size) {
      val k = i - first
      val x = (k / 7) * step
      val y = top + (k % 7) * step
      val date = last.minusDays((levels.size - 1 - i).toLong())
      // Name a month over its first column, leaving room for the text.
      if (k % 7 == 0 && date.monthValue != named && date.plusDays(7).monthValue == date.monthValue && x + cell * 2 <= used * cell) {
        named = date.monthValue
        monthCanvas.drawText(date.format(DateTimeFormatter.ofPattern("MMM")), x, cell * 0.8f, ink)
      }
      val level = levels[i]
      val box = RectF(x + step * 0.08f, y + step * 0.08f, x + step * 0.92f, y + step * 0.92f)
      canvases[level + 1].drawRoundRect(box, step * 0.2f, step * 0.2f, paint(if (level < 0) 110 else 255))
      if (markLast && i == levels.size - 1) {
        val ring = paint().apply { style = Paint.Style.STROKE; strokeWidth = step * 0.12f }
        canvases[5].drawRoundRect(box, step * 0.2f, step * 0.2f, ring)
      }
    }
    // Stacked bands take only their own height, so they sit together.
    val v = rv(if (stacked) R.layout.w_heat_band else R.layout.w_heat)
    v.bitmap(R.id.w_months, months, pal.muted)
    val tones = heatTones()
    listOf(R.id.w_none, R.id.w_l0, R.id.w_l1, R.id.w_l2, R.id.w_l3, R.id.w_l4).forEachIndexed { i, view ->
      v.bitmap(view, layers[i], if (i == 0) tones[0] else tones[i - 1])
    }
    v.setContentDescription(R.id.w_l4, label)
    root.addView(R.id.w_body, v)
  }

  private fun heatmap(): String {
    header(if (narrow) "Heatmap" else "Habit heatmap")
    val spec = JSONObject().put("habits", JSONArray(cfg.habits)).put("workouts", cfg.workouts)
    val r = JSONObject(WrenBridge.widgetHeat(WrenNotify.dataDir(ctx), today, spec.toString()))
    if (!r.optBoolean("ok")) {
      note("Couldn't read your data.")
      return "habits"
    }
    val h = r.getJSONObject("data")
    val a = h.getJSONArray("levels")
    val levels = List(a.length()) { a.getInt(it) }
    if (h.getInt("habits") == 0 && levels.all { it < 0 }) {
      note("No habits yet. Add one in Pulse.")
      return "habits"
    }
    fun pct(k: String) = if (h.isNull(k)) "–" else "${h.getInt(k)}%"
    val summary = if (narrow) "7d ${pct("week")} · 30d ${pct("month")}"
    else "Last 7 days ${pct("week")} · Last 30 days ${pct("month")}"
    note(summary, pal.text)
    // A tall widget stacks two halves of the year so the squares stay readable.
    val bands = if (tall) 2 else 1
    val w = (width - 24).coerceAtLeast(40)
    val each = (left / bands - 8f - 12f).coerceAtLeast(35f)
    val cellDp = (each / 7f).coerceAtMost(20f)
    val weeks = (w / cellDp).toInt().coerceIn(1, 53 / bands)
    val cell = (cellDp * density).roundToInt().coerceIn(8, 24) // six layers per band: keep under the launcher's bitmap budget
    val label = "Habit heatmap, $weeks weeks per row. $summary"
    if (bands == 2 && levels.size > weeks * 7) {
      // The newer band is the last `weeks` columns; the older one ends the week before it.
      val cut = levels.size - ((levels.size - 1) % 7 + 1) - (weeks - 1) * 7
      grid(levels.subList(0, cut), weeks, cell, label, LocalDate.parse(today).minusDays((levels.size - cut).toLong()), false, true)
    }
    grid(levels, weeks, cell, label, LocalDate.parse(today), true, bands == 2)
    left = 0f
    return "habits"
  }

  private fun fitness(d: JSONObject): String {
    val week = d.getJSONObject("workouts")
    val done = week.getInt("done")
    val planned = week.getInt("planned")
    header("Fitness", if (planned > 0) "$done/$planned week" else "$done this week")
    val sessions = d.getJSONArray("sessions").objects()
    val active = d.optJSONObject("active_workout")
    val planActive = active != null && sessions.any { it.optString("workout_id") == active.getString("id") }
    if (active != null && !planActive) {
      row(
        R.drawable.w_play, active.getString("title"), "resume", iconTone = pal.accent,
        onRow = go("workout:${active.getString("id")}"), onIcon = go("workout:${active.getString("id")}"),
      )
    }
    if (sessions.isEmpty() && active == null) row(R.drawable.w_dumbbell, "No workout today", onRow = go("workouts"))
    sessions.take(if (tall) 3 else 1).forEach { if (fits(rowDp)) sessionRow(it, d) }

    val metrics = d.getJSONArray("metrics")
    val values = HashMap<String, Double>()
    if (!d.isNull("steps")) values["steps"] = d.getDouble("steps")
    for (i in 0 until metrics.length()) values[metrics.getJSONArray(i).getString(0)] = metrics.getJSONArray(i).getDouble(1)
    val chosen = WidgetConfig.METRICS.filter { it.first in cfg.metrics }
    val known = chosen.mapNotNull { (key, label) -> values[key]?.let { label to num(it) } }
    if (known.isEmpty()) {
      if (chosen.isNotEmpty() && fits(22f * scale)) note("No activity data for today.")
    } else if (fits(46f * scale)) {
      big(known[0].second, known[0].first.lowercase())
      known.drop(1).forEach { if (fits(rowDp) && tall) row(R.drawable.w_circle, it.first, it.second) }
    }
    if (fits(daysDp())) {
      val did = week.getJSONArray("days")
      days(
        listOf("M", "T", "W", "T", "F", "S", "S"),
        JSONArray(List(7) { if (did.getBoolean(it)) 4 else -1 }),
        "$done workouts this week, Monday to Sunday",
      )
    }
    return "workouts"
  }

  private fun nutrition(d: JSONObject): String {
    val n = d.getJSONObject("nutrition")
    val t = n.getJSONObject("target")
    val kcal = n.getDouble("kcal")
    val atLeast = if (n.getInt("kcal_missing") > 0) "≥" else ""
    val target = if (t.isNull("kcal")) null else t.getDouble("kcal")
    header(
      "Nutrition", "",
      Triple(R.drawable.w_plus, "Add a meal", "food"), Triple(R.drawable.w_scan, "Scan a barcode", "scan"),
    )
    if (target != null) {
      val rest = target - kcal
      // Meals without energy figures mean more was eaten, so less than this is left.
      val atMost = if (atLeast.isEmpty()) "" else "≤"
      if (rest >= 0) big("$atMost${num(Math.rint(rest))}", "kcal left of ${num(target)}")
      else big("$atLeast${num(Math.rint(-rest))}", "kcal over ${num(target)}", pal.error)
    } else {
      big("$atLeast${num(Math.rint(kcal))} kcal", "eaten today, no target set")
    }
    val macros = listOf("protein" to "Protein", "carbs" to "Carbs", "fat" to "Fat").map { (k, label) ->
      val value = n.getDouble(k)
      val goal = if (t.isNull(k)) null else t.getDouble(k)
      val text = "${num(Math.rint(value))}${if (goal != null) "/${num(goal)}" else ""} g"
      Triple(label, text, if (goal != null && goal > 0) value / goal else 0.0)
    }
    if (cfg.rings && fits(70f)) {
      rings(macros.map { Ring(it.second, it.first, it.third) })
    } else {
      macros.forEach { if (fits(26f * scale)) bar(it.first, it.second, it.third) }
      if (!fits(26f * scale) && macros.isNotEmpty() && left < 0) note("Resize for macros")
    }
    return "health"
  }

  private fun finance(d: JSONObject): String {
    val f = d.optJSONObject("finance")
    header("Finance", "", Triple(R.drawable.w_plus, "Add a transaction", "tx"))
    if (f == null) {
      note("Choose a currency in Pulse to start.")
      return "finance"
    }
    fun money(k: String): String? = if (f.isNull(k)) null else if (cfg.privacy) "••••" else f.getString(k)
    big(money("spent")!!, "spent this month")
    money("budget_left")?.let {
      val used = f.getDouble("budget_used")
      if (fits(26f * scale)) {
        bar(if (cfg.privacy) "Budgets" else "${if (narrow) "" else "Budgets "}${(used * 100).roundToInt()}% used", if (cfg.privacy) it else if (narrow) "" else "$it left", if (cfg.privacy) 0.0 else used, if (used > 1 && !cfg.privacy) pal.error else pal.accent)
      }
    }
    if (tall) {
      money("net_worth")?.let { row(R.drawable.w_wallet, "Net worth", it) }
      money("invested")?.let { row(R.drawable.w_wallet, "Invested", it) }
      if (!f.isNull("net_worth")) note("From your finance app, ${dayName(f.getString("as_of"))}")
      money("income")?.let { row(R.drawable.w_plus, "Money in this month", it) }
    }
    if (cfg.privacy) {
      if (fits(22f * scale)) note("Amounts hidden. Long-press to change.")
    } else if (fits(40f)) {
      val trend = f.getJSONArray("trend")
      val v = List(trend.length()) { trend.getDouble(it) }
      if (fits(62f)) note("Spending, last 14 days")
      chart(columns(v, true), columns(v, false), "Daily spending, last 14 days")
    }
    return "finance"
  }

  private fun agenda(d: JSONObject): String {
    header(
      if (cfg.days == 1) "Today" else "Next ${cfg.days} days", "",
      Triple(R.drawable.w_task, "Add a task", "todo"), Triple(R.drawable.w_event, "Add an event", "event"),
    )
    val end = LocalDate.parse(today).plusDays(cfg.days - 1L).toString()
    // Day, then events by time, then tasks due that day.
    data class Item(val day: String, val order: String, val draw: () -> Unit)
    val items = mutableListOf<Item>()
    d.getJSONArray("events").objects().filter { it.getString("day") <= end }.forEach { e ->
      val time = e.getString("start")
      items += Item(e.getString("day"), "1$time") {
        row(R.drawable.w_calendar, e.getString("title"), time.ifEmpty { "all day" }, onRow = go("calendar"))
      }
    }
    d.getJSONArray("todos").objects().filter { !it.getBoolean("done") }.forEach { t ->
      val overdue = !t.isNull("due") && t.getString("due") < today
      items += Item(today, "2") { todoRow(t, if (overdue) "overdue" else "") }
    }
    d.getJSONArray("upcoming").objects().filter { it.getString("due") <= end }.forEach { t ->
      items += Item(t.getString("due"), "2") { todoRow(t) }
    }
    items.sortWith(compareBy({ it.day }, { it.order }))
    if (items.isEmpty()) {
      note("Nothing coming up.")
      return "calendar"
    }
    var shown = 0
    var group = ""
    for (item in items) {
      val heading = if (item.day != group) 22f * scale else 0f
      // Keep a line for "+N more" unless this is the last item.
      val spare = if (shown < items.size - 1) 20f * scale else 0f
      if (!fits(heading + rowDp + spare) && shown > 0) break
      if (heading > 0) note(dayName(item.day))
      group = item.day
      item.draw()
      shown++
    }
    if (items.size > shown && fits(20f)) note("+${items.size - shown} more")
    return "calendar"
  }

  private fun shortcutButtons(): List<Triple<Int, String, String>> = listOf(
    Triple(R.drawable.w_note, "Note", "note"), Triple(R.drawable.w_task, "Task", "todo"),
    Triple(R.drawable.w_wallet, "Expense", "tx"), Triple(R.drawable.w_meal, "Meal", "food"),
  ).filter { it.third in cfg.shortcuts }

  private fun capture(): String {
    var list = shortcutButtons()
    if (list.isEmpty()) list = listOf(Triple(R.drawable.w_note, "Note", "note"))
    if (height >= 90) header("Capture")
    space()
    // A 2x1 widget has room for two comfortable targets.
    if (narrow && list.size > 2 && height >= 110) {
      list.chunked(2).forEach(::buttons)
    } else {
      buttons(if (width < 150) list.take(2) else list)
    }
    space()
    return "today"
  }

  private fun wren(d: JSONObject): String {
    val paired = WrenNotify.paired(ctx)
    if (height >= 90) header("Wren")
    if (height >= 110 && "insights" in cfg.sections) {
      insight(d)?.let { note(it, pal.text) }
    }
    space()
    buttons(
      if (paired) listOf(
        Triple(R.drawable.w_chat, "New chat", "chat_new"), Triple(R.drawable.w_mic, "Voice", "voice"),
      ) else listOf(Triple(R.drawable.w_chat, "Open Wren", "chat")),
      face = width >= 150,
    )
    space()
    return "chat"
  }
}
