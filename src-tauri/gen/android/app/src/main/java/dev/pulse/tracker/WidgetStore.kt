package dev.pulse.tracker

import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

/** The nine widget families. */
enum class WidgetFamily(val title: String, val provider: Class<out PulseWidget>) {
  TODAY("Today", WidgetToday::class.java),
  HABITS("Habits", WidgetHabits::class.java),
  FITNESS("Fitness", WidgetFitness::class.java),
  NUTRITION("Nutrition", WidgetNutrition::class.java),
  FINANCE("Finance", WidgetFinance::class.java),
  AGENDA("Calendar and tasks", WidgetAgenda::class.java),
  HEATMAP("Habit heatmap", WidgetHeatmap::class.java),
  CAPTURE("Quick capture", WidgetCapture::class.java),
  WREN("Wren", WidgetWren::class.java);

  fun ids(ctx: Context): IntArray =
    AppWidgetManager.getInstance(ctx).getAppWidgetIds(ComponentName(ctx, provider))

  companion object {
    fun of(ctx: Context, id: Int): WidgetFamily? {
      val name = AppWidgetManager.getInstance(ctx).getAppWidgetInfo(id)?.provider?.className ?: return null
      return entries.firstOrNull { it.provider.name == name }
    }
  }
}

/** One widget's own choices. Unset keys fall back to the family's default. */
data class WidgetConfig(
  val theme: String = "system",
  val opacity: Int = 100,
  val accent: String = "ember",
  val compact: Boolean = false,
  val privacy: Boolean = true,
  val rings: Boolean = true,
  val workouts: Boolean = false,
  val days: Int = 7,
  val sections: List<String> = SECTIONS,
  val habits: List<String> = emptyList(),
  val metrics: List<String> = METRICS.map { it.first },
  val shortcuts: List<String> = SHORTCUTS.map { it.first },
) {
  fun json(): String = JSONObject()
    .put("theme", theme).put("opacity", opacity).put("accent", accent).put("compact", compact)
    .put("privacy", privacy).put("rings", rings).put("days", days).put("workouts", workouts)
    .put("sections", JSONArray(sections)).put("habits", JSONArray(habits))
    .put("metrics", JSONArray(metrics)).put("shortcuts", JSONArray(shortcuts))
    .toString()

  companion object {
    val SECTIONS = listOf("tasks", "events", "habits", "workout", "insights")
    val METRICS = listOf(
      "steps" to "Steps", "resting_hr" to "Resting heart rate", "sleep_score" to "Sleep score",
      "stress_avg" to "Stress",
    )
    val SHORTCUTS = listOf("note" to "Note", "todo" to "Task", "tx" to "Expense", "food" to "Meal")

    fun parse(s: String?): WidgetConfig {
      val o = try { JSONObject(s ?: "{}") } catch (_: org.json.JSONException) { JSONObject() }
      val d = WidgetConfig()
      fun list(k: String, fallback: List<String>) =
        o.optJSONArray(k)?.let { a -> (0 until a.length()).map(a::getString) } ?: fallback
      return WidgetConfig(
        o.optString("theme", d.theme), o.optInt("opacity", d.opacity).coerceIn(0, 100),
        o.optString("accent", d.accent), o.optBoolean("compact", d.compact),
        o.optBoolean("privacy", d.privacy),
        o.optBoolean("rings", d.rings), o.optBoolean("workouts", d.workouts), o.optInt("days", d.days).coerceIn(1, 14),
        list("sections", d.sections), list("habits", d.habits),
        list("metrics", d.metrics), list("shortcuts", d.shortcuts),
      )
    }
  }
}

object WidgetStore {
  private fun prefs(ctx: Context) =
    ctx.applicationContext.getSharedPreferences("pulse-widgets", Context.MODE_PRIVATE)

  fun get(ctx: Context, id: Int) = WidgetConfig.parse(prefs(ctx).getString("w$id", null))

  fun put(ctx: Context, id: Int, c: WidgetConfig) = prefs(ctx).edit().putString("w$id", c.json()).apply()

  fun remove(ctx: Context, ids: IntArray) {
    val e = prefs(ctx).edit()
    ids.forEach { e.remove("w$it") }
    e.apply()
  }

  /** A launcher restore hands out new ids: carry each widget's choices across. */
  fun move(ctx: Context, old: IntArray, new: IntArray) {
    val p = prefs(ctx)
    val saved = old.map { p.getString("w$it", null) }
    val e = p.edit()
    old.forEach { e.remove("w$it") }
    new.zip(saved).forEach { (id, s) -> if (s != null) e.putString("w$id", s) }
    e.apply()
  }

  /** What Wren is told: which widgets are placed and whether they hide amounts. */
  fun summary(ctx: Context): String = WidgetFamily.entries.flatMap { f ->
    f.ids(ctx).map { id ->
      val c = get(ctx, id)
      "${f.name.lowercase()}(theme=${c.theme},privacy=${c.privacy})"
    }
  }.joinToString(" ")
}
