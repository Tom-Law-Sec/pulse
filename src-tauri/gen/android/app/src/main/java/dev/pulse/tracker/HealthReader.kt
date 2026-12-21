package dev.pulse.tracker

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.health.connect.*
import android.health.connect.datatypes.*
import android.health.connect.datatypes.Record
import android.health.connect.datatypes.ExerciseSessionType.*
import android.os.Bundle
import android.os.OutcomeReceiver
import androidx.annotation.RequiresApi
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import java.time.Instant
import java.time.ZoneId
import kotlinx.coroutines.*
import org.json.JSONArray
import org.json.JSONObject
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

class HealthPrivacyActivity : Activity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    setContentView(android.widget.TextView(this).apply {
      setPadding(56,180,56,48)
      textSize=18f
      text="Pulse · Health Connect\n\nPulse reads steps, heart rate, exercise sessions and active calories from your selected provider while open or with optional background access. It stores daily values and workout summaries locally. If you have paired a hub, imported data syncs there and is available to Wren. Pulse does not write to Health Connect.\n\nTo stop, choose Disconnect in Workouts → Watch & imports, or revoke access in Android Health Connect. Disconnecting leaves previous imports in place."
    })
  }
}

internal fun healthProvider(source:String):String? = when(source) {
  "samsung" -> "com.sec.android.app.shealth"
  "garmin" -> "com.garmin.android.apps.connectmobile"
  else -> null
}

@RequiresApi(34)
internal class HealthReader(private val activity:Context) {
  private val prefs=activity.getSharedPreferences("health-source", Activity.MODE_PRIVATE)
  private val permissions=listOf("STEPS","HEART_RATE","ACTIVE_CALORIES_BURNED","EXERCISE")
    .map { "android.permission.health.READ_"+it }
  private val manager=activity.getSystemService(HealthConnectManager::class.java)
  private var running=false

  suspend fun run(action:String, invoke:Invoke) {
    var source=prefs.getString("source","").orEmpty()
    val reply=JSObject()
    fun finish(status:String) {
      reply.put("background", HealthWork.state(activity))
      reply.put("checked",prefs.getLong("checked",0))
      invoke.resolve(reply.put("source",source).put("status",status))
    }
    if (action=="off") {
      HealthWork.stop(activity)
      prefs.edit().remove("source").apply()
      source=""
      return finish("off")
    }
    if(manager==null) return finish("unsupported")
    try {
      val granted=permissions.filter { activity.checkSelfPermission(it)==PackageManager.PERMISSION_GRANTED }
      reply.put("grants",granted.size)
      if(action=="settings") activity.startActivity(Intent("android.health.connect.action.HEALTH_HOME_SETTINGS"))
      if(healthProvider(action)!=null) {
        if(source != action) HealthWork.stop(activity)
        source=action
        prefs.edit().putString("source",source).apply()
        if(granted.size < permissions.size) {
          (activity as MainActivity).requestHealthAccess((permissions-granted.toSet()).toTypedArray())
          val count=permissions.count { activity.checkSelfPermission(it)==PackageManager.PERMISSION_GRANTED }
          reply.put("grants",count)
          return finish(if (count>0) "linked" else "permission")
        }
      }
      val pkg=healthProvider(source) ?: return finish("off")
      if(action=="pause") HealthWork.stop(activity)
      if(granted.isEmpty()) return finish("permission")
      if(action=="enable" && HealthWork.supported(activity)) {
        prefs.edit().putBoolean("enabled",true).apply()
        if(HealthWork.state(activity)=="permission") {
          (activity as MainActivity).requestHealthAccess(arrayOf(HealthWork.ACCESS))
        }
        HealthWork.reconcile(activity)
      }
      if(action=="status") HealthWork.reconcile(activity)
      if(action!="sync" && action!="auto") return finish("linked")
      if(running) return finish("busy")
      if(!WrenNotify.foreground) return finish("background")
      running=true
      try {
        withTimeout(20000) { collect(pkg,granted,reply) }
        if(prefs.getString("source","")!=source) return finish("off")
        finish("ready")
      } finally { running=false }
    } catch (_: SecurityException) { finish("permission") }
      catch (_: Exception) { finish("error") }
  }

  suspend fun backgroundRead():Boolean {
    val source=prefs.getString("source","").orEmpty()
    val pkg=healthProvider(source) ?: return true
    val granted=permissions.filter { activity.checkSelfPermission(it)==PackageManager.PERMISSION_GRANTED }
    if(granted.isEmpty() || HealthWork.state(activity)!="on") return true
    val summary=JSONObject().put("source",source)
    withTimeoutOrNull(30000) { collect(pkg,granted,summary) } ?: return false
    currentCoroutineContext().ensureActive()
    if(prefs.getString("source","")!=source || HealthWork.state(activity)!="on") return true
    if(!WrenBridge.importHealth(WrenNotify.dataDir(activity),summary.toString(),
        WrenNotify.token(activity).orEmpty())) return false
    if(prefs.getString("source","")==source && HealthWork.state(activity)=="on")
      prefs.edit().putLong("checked",System.currentTimeMillis()).apply()
    return true
  }

  private suspend fun <T:Record> read(type:Class<T>,pkg:String,start:Instant,end:Instant):List<T> {
    val result=mutableListOf<T>()
    val filter=TimeInstantRangeFilter.Builder().setStartTime(start).setEndTime(end).build()
    var token=-1L
    do {
      val query=ReadRecordsRequestUsingFilters.Builder(type)
        .addDataOrigins(DataOrigin.Builder().setPackageName(pkg).build())
        .setTimeRangeFilter(filter).setPageSize(1000)
      if(token != -1L) query.setPageToken(token)
      val page=suspendCancellableCoroutine<ReadRecordsResponse<T>> { continuation ->
        manager!!.readRecords(query.build(),activity.mainExecutor,
          object : OutcomeReceiver<ReadRecordsResponse<T>,HealthConnectException> {
            override fun onResult(result:ReadRecordsResponse<T>) { continuation.resume(result) }
            override fun onError(error:HealthConnectException) { continuation.resumeWithException(error) }
          })
      }
      result.addAll(page.records.filter { it.metadata.dataOrigin.packageName==pkg })
      token=page.nextPageToken
      check(result.size<=30000)
    } while(token != -1L)
    return result
  }

  private suspend fun collect(pkg:String, granted:List<String>, reply:JSONObject) {
    val zone=ZoneId.systemDefault()
    val now=Instant.now()
    val today=now.atZone(zone).toLocalDate()
    val from=today.minusDays(1).atStartOfDay(zone).toInstant()
    fun local(t:Instant)=t.atZone(zone).toLocalDate()
    suspend fun <T:Record> records(type:Class<T>, index:Int) =
      if(permissions[index] in granted) read(type,pkg,from,now) else emptyList()
    val steps=records(StepsRecord::class.java,0)
    val hr=records(HeartRateRecord::class.java,1).flatMap { it.samples }
      .filter { it.beatsPerMinute in 1L..300L && it.time<=now }
    val energy=records(ActiveCaloriesBurnedRecord::class.java,2)
    val workouts=records(ExerciseSessionRecord::class.java,3)
    val dates=JSONArray()
    for(date in listOf(today.minusDays(1),today)) {
      val item=JSONObject().put("date",date.toString())
      steps.filter { local(it.startTime)==date }.takeIf { it.isNotEmpty() }?.let {
        item.put("steps",it.sumOf { r -> r.count })
      }
      hr.filter { local(it.time)==date }.maxByOrNull { it.time }?.let { item.put("bpm",it.beatsPerMinute) }
      energy.filter { local(it.startTime)==date }.takeIf { it.isNotEmpty() }?.let {
        item.put("active",it.sumOf { r -> r.energy.inCalories } / 1000.0)
      }
      if(item.length()>1) dates.put(item)
    }
    val sessions=JSONArray()
    for(w in workouts.filter { it.endTime<=now && it.startTime>=from }) {
      val kind=when(w.exerciseType) {
        EXERCISE_SESSION_TYPE_RUNNING,EXERCISE_SESSION_TYPE_RUNNING_TREADMILL -> "Run"
        EXERCISE_SESSION_TYPE_WALKING -> "Walk"
        EXERCISE_SESSION_TYPE_BIKING,EXERCISE_SESSION_TYPE_BIKING_STATIONARY -> "Ride"
        EXERCISE_SESSION_TYPE_STRENGTH_TRAINING,EXERCISE_SESSION_TYPE_WEIGHTLIFTING -> "Strength training"
        EXERCISE_SESSION_TYPE_HIGH_INTENSITY_INTERVAL_TRAINING,EXERCISE_SESSION_TYPE_CALISTHENICS -> "Cardio"
        else -> "Exercise"
      }
      val entry=JSONObject().put("date",local(w.startTime).toString()).put("kind",kind)
        .put("start",w.startTime.toEpochMilli()).put("end",w.endTime.toEpochMilli())
      val beats=hr.filter { it.time>=w.startTime && it.time<w.endTime }.map { it.beatsPerMinute }
      if(beats.isNotEmpty()) entry.put("avg",Math.round(beats.average())).put("peak",beats.max())
      energy.filter { it.startTime>=w.startTime && it.endTime<=w.endTime }.takeIf { it.isNotEmpty() }?.let {
        entry.put("kcal",it.sumOf { r -> r.energy.inCalories } / 1000.0)
      }
      sessions.put(entry)
    }
    reply.put("days",dates).put("sessions",sessions)
  }
}
