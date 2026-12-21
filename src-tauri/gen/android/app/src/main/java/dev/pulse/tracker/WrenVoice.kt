package dev.pulse.tracker

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.MediaDataSource
import android.media.MediaPlayer
import android.media.MediaRecorder
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import android.util.Base64
import android.view.WindowManager
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import app.tauri.PermissionState
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.util.Locale

@InvokeArg
class HearArgs {
  var handsFree: Boolean = false
  lateinit var sound: Channel
}

@InvokeArg
class PlayArgs {
  var audio: String = ""
}

@InvokeArg
class SayArgs {
  var text: String = ""
}

@InvokeArg
class PauseArgs {
  var paused: Boolean = false
}

/**
 * Wren's ears and voice. Rust (`voice_cmd.rs`) decides what to record and play; this class does it
 * and guards the rules that must hold whatever Rust or the page ask for:
 * - the microphone is only on while Pulse is on screen, and goes off at once when it leaves;
 * - it is never on while something is being said, nor right after (it must not hear itself);
 * - a call, another app's audio or unplugged headphones end everything.
 * Audio stays in memory. All state is touched on the main thread only, except [mic].
 */
@TauriPlugin(permissions = [Permission(strings = [Manifest.permission.RECORD_AUDIO], alias = "microphone")])
class WrenVoice(private val activity: Activity) : Plugin(activity) {
  private val main = Handler(Looper.getMainLooper())
  private val audio = activity.getSystemService(Context.AUDIO_SERVICE) as AudioManager

  /** The `record` or `recognise` call that is being served; null as soon as it is stopped. */
  private var hearing: Invoke? = null
  /** The system's permission question is showing; it pauses the activity. */
  private var asking = false
  @Volatile private var mic: AudioRecord? = null
  private var recognizer: SpeechRecognizer? = null

  /** The `play` or `say` call that is being served. */
  private var saying: Invoke? = null
  private var player: MediaPlayer? = null
  private var prepared = false
  private var paused = false
  private var tts: TextToSpeech? = null
  /** What the offline voice is saying, to say it again after a pause. */
  private var ttsText: String? = null
  private var ttsReady = false
  private var ttsId = 0
  private var quietSince = 0L

  private var focus: Any? = null
  private var handsFree = false

  private fun onScreen() =
    (activity as LifecycleOwner).lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)

  // ---- listening ----

  /** Sends 40 ms pieces of 16 kHz mono sound (`pcm`, base64) until it is stopped; returns `why`. */
  @Command
  fun record(invoke: Invoke) = hear(invoke)

  /** Android's own speech recognition, on this phone only: `text`, or `why` it was stopped. */
  @Command
  fun recognise(invoke: Invoke) {
    if (Build.VERSION.SDK_INT < 31 || !SpeechRecognizer.isOnDeviceRecognitionAvailable(activity)) {
      invoke.reject("Your server can't be reached, and this phone can't turn speech into text by itself. Dictation needs the server.")
      return
    }
    hear(invoke)
  }

  private fun hear(invoke: Invoke) {
    endMic("stopped")
    hearing = invoke
    when (getPermissionState("microphone")) {
      PermissionState.GRANTED -> start(invoke)
      PermissionState.DENIED -> {
        AlertDialog.Builder(activity)
          .setTitle("The microphone is off for Pulse")
          .setMessage("To talk to Wren, open Pulse's settings, then Permissions, then Microphone, and allow it while using the app.")
          .setPositiveButton("Open settings") { _, _ ->
            val uri = Uri.parse("package:${activity.packageName}")
            activity.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, uri))
          }
          .setNegativeButton("Not now", null)
          .show()
        refuse(invoke, "The microphone is off for Pulse. You can allow it in Android's settings.")
      }
      else -> AlertDialog.Builder(activity)
        .setTitle("Talk to Wren?")
        .setMessage("Pulse needs the microphone for this. It is on only while you talk to Wren, with a red sign on the screen, and never in the background. Your own server turns the recording into text; it isn't kept.")
        .setPositiveButton("Continue") { _, _ ->
          if (hearing === invoke) {
            asking = true
            requestPermissionForAlias("microphone", invoke, "microphoneAnswered")
          }
        }
        .setNegativeButton("Not now") { _, _ -> refuse(invoke, NO_MIC) }
        .setOnCancelListener { refuse(invoke, NO_MIC) }
        .show()
    }
  }

  @PermissionCallback
  private fun microphoneAnswered(invoke: Invoke) {
    if (getPermissionState("microphone") != PermissionState.GRANTED) {
      asking = false
      refuse(invoke, NO_MIC)
    } else if (onScreen()) {
      asking = false
      start(invoke)
    } // else onResume, which follows
  }

  override fun onResume(activity: AppCompatActivity) {
    if (asking && getPermissionState("microphone") == PermissionState.GRANTED) {
      asking = false
      // The activity only counts as resumed after this callback.
      hearing?.let { main.post { start(it) } }
    }
  }

  private fun refuse(invoke: Invoke, why: String) {
    if (hearing === invoke) {
      hearing = null
      invoke.reject(why)
    }
  }

  private fun start(invoke: Invoke) {
    if (hearing !== invoke || mic != null || recognizer != null) return // stopped, or already on
    if (!onScreen()) return endMic("left")
    endSound(false)
    // The room still echoes what was just said.
    val wait = quietSince + ECHO_MS - SystemClock.elapsedRealtime()
    if (wait > 0) {
      main.postDelayed({ start(invoke) }, wait)
      return
    }
    val args = invoke.parseArgs(HearArgs::class.java)
    if (invoke.command == "recognise") return recogniseNow(invoke, args.sound)
    if (args.handsFree) {
      handsFree = true
      activity.window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }
    if (!takeFocus()) return refuse(invoke, BUSY)
    try {
      startMic(args.sound)
    } catch (_: Exception) {
      refuse(invoke, "The microphone couldn't be started. Another app may be using it.")
    }
  }

  @SuppressLint("MissingPermission") // checked in hear()
  private fun startMic(sound: Channel) {
    val mono = AudioFormat.CHANNEL_IN_MONO
    val pcm = AudioFormat.ENCODING_PCM_16BIT
    val buffer = maxOf(AudioRecord.getMinBufferSize(RATE, mono, pcm), RATE) // half a second
    val rec = AudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, RATE, mono, pcm, buffer)
    try {
      rec.startRecording()
      check(rec.recordingState == AudioRecord.RECORDSTATE_RECORDING)
    } catch (e: Exception) {
      rec.release()
      throw e
    }
    mic = rec
    Thread {
      val piece = ByteArray(RATE * 2 / 25)
      while (mic === rec) {
        val n = rec.read(piece, 0, piece.size)
        if (n < 0) {
          main.post { if (mic === rec) endMic("failed") }
          break
        }
        if (n > 0 && mic === rec) {
          sound.send(JSObject().put("pcm", Base64.encodeToString(piece, 0, n, Base64.NO_WRAP)))
        }
      }
      rec.release()
    }.start()
  }

  /** Ends listening, whatever state it is in. The microphone is off when this returns. */
  private fun endMic(why: String) {
    val rec = mic
    mic = null
    try {
      rec?.stop() // its thread then releases it
    } catch (_: IllegalStateException) {
    }
    recognizer?.destroy()
    recognizer = null
    val h = hearing
    hearing = null
    h?.resolve(JSObject().put("why", why))
  }

  @Command
  fun stopHearing(invoke: Invoke) {
    endMic("stopped")
    if (!handsFree) dropFocus()
    invoke.resolve()
  }

  /** No more speech is coming: the recogniser may answer now. */
  @Command
  fun finishRecognise(invoke: Invoke) {
    recognizer?.stopListening()
    invoke.resolve()
  }

  /** Takes no audio focus: the recogniser's own would end ours, and with it the dictation. */
  private fun recogniseNow(invoke: Invoke, sound: Channel) {
    if (Build.VERSION.SDK_INT < 31) return
    val r = SpeechRecognizer.createOnDeviceSpeechRecognizer(activity)
    recognizer = r
    r.setRecognitionListener(object : RecognitionListener {
      override fun onRmsChanged(db: Float) {
        sound.send(JSObject().put("level", (db.toDouble() + 2) / 12))
      }

      override fun onResults(results: Bundle) {
        if (hearing !== invoke) return
        val text = results.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()
        hearing = null
        invoke.resolve(JSObject().put("text", text ?: ""))
        endMic("stopped")
      }

      override fun onError(error: Int) {
        if (hearing !== invoke) return
        refuse(
          invoke,
          when (error) {
            SpeechRecognizer.ERROR_NO_MATCH, SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> "No words were heard."
            SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED, SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE ->
              "Your server can't be reached, and this phone has no offline speech pack for your language. Dictation needs the server."
            else -> "Your server can't be reached, and this phone couldn't turn the speech into text."
          },
        )
        endMic("stopped")
      }

      override fun onReadyForSpeech(params: Bundle?) {}
      override fun onBeginningOfSpeech() {}
      override fun onBufferReceived(buffer: ByteArray?) {}
      override fun onEndOfSpeech() {}
      override fun onPartialResults(partial: Bundle?) {}
      override fun onEvent(type: Int, params: Bundle?) {}
    })
    r.startListening(
      Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
        .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
        .putExtra(RecognizerIntent.EXTRA_LANGUAGE, Locale.getDefault().toLanguageTag())
        .putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, true)
    )
  }

  // ---- speaking ----

  /** Plays one piece of audio; `done` is false if it was cut off. */
  @Command
  fun play(invoke: Invoke) {
    if (!startSound(invoke)) return
    val p = MediaPlayer()
    player = p
    p.setOnPreparedListener {
      if (player === p) {
        prepared = true
        if (!paused) p.start()
      }
    }
    p.setOnCompletionListener { if (player === p) endSound(true) }
    p.setOnErrorListener { _, _, _ ->
      if (player === p) failSound(NO_PLAY)
      true
    }
    try {
      p.setAudioAttributes(SPEECH)
      p.setDataSource(InMemory(Base64.decode(invoke.parseArgs(PlayArgs::class.java).audio, Base64.DEFAULT)))
      p.prepareAsync()
    } catch (_: Exception) {
      failSound(NO_PLAY)
    }
  }

  /** Says text with a voice that is on this phone; `done` as for [play]. */
  @Command
  fun say(invoke: Invoke) {
    if (!startSound(invoke)) return
    ttsText = invoke.parseArgs(SayArgs::class.java).text
    if (tts != null) return sayNow() // if it isn't ready yet, its start says the text
    tts = TextToSpeech(activity.applicationContext) { status ->
      main.post {
        if (status == TextToSpeech.SUCCESS && offlineVoice()) {
          ttsReady = true
          sayNow()
        } else {
          tts?.shutdown()
          tts = null
          if (ttsText != null) failSound("Your server can't be reached, and this phone has no offline voice.")
        }
      }
    }
  }

  private fun offlineVoice(): Boolean {
    val t = tts ?: return false
    val here = runCatching { t.voices }.getOrNull().orEmpty().filter {
      !it.isNetworkConnectionRequired && TextToSpeech.Engine.KEY_FEATURE_NOT_INSTALLED !in it.features
    }
    val voice = listOf(Locale.getDefault(), Locale.UK).firstNotNullOfOrNull { l ->
      here.filter { it.locale.language == l.language }
        .maxByOrNull { (if (it.locale.country == l.country) 1000 else 0) + it.quality }
    } ?: return false
    t.setAudioAttributes(SPEECH)
    t.setOnUtteranceProgressListener(object : UtteranceProgressListener() {
      override fun onStart(id: String) {}
      override fun onDone(id: String) = after(id) { endSound(true) }

      @Deprecated("Deprecated in Java")
      override fun onError(id: String) = after(id) { failSound(NO_PLAY) }

      private fun after(id: String, f: () -> Unit) {
        main.post { if (ttsText != null && !paused && id == ttsId.toString()) f() }
      }
    })
    return t.setVoice(voice) == TextToSpeech.SUCCESS
  }

  private fun sayNow() {
    if (paused || !ttsReady || ttsText == null) return
    ttsId++
    if (tts?.speak(ttsText, TextToSpeech.QUEUE_FLUSH, null, ttsId.toString()) != TextToSpeech.SUCCESS) failSound(NO_PLAY)
  }

  private fun startSound(invoke: Invoke): Boolean {
    endMic("stopped")
    endSound(false)
    if (!onScreen()) {
      invoke.resolve(JSObject().put("done", false))
      return false
    }
    if (!paused && !takeFocus()) {
      invoke.reject(BUSY)
      return false
    }
    saying = invoke
    return true
  }

  private fun endSound(done: Boolean) {
    silence()?.resolve(JSObject().put("done", done))
  }

  private fun failSound(why: String) {
    silence()?.reject(why)
  }

  private fun silence(): Invoke? {
    val s = saying ?: return null
    saying = null
    quietSince = SystemClock.elapsedRealtime()
    player?.release()
    player = null
    prepared = false
    if (ttsText != null) tts?.stop()
    ttsText = null
    return s
  }

  /** Holds or goes on, also when the next piece hasn't come yet. Others may play meanwhile. */
  @Command
  fun pause(invoke: Invoke) {
    val on = invoke.parseArgs(PauseArgs::class.java).paused
    if (!on && !takeFocus()) {
      invoke.reject(BUSY)
      return
    }
    paused = on
    if (prepared) player?.run { if (on) pause() else start() }
    // Android's voice can't pause: it says the piece again.
    if (on && ttsText != null) tts?.stop() else sayNow()
    if (on) dropFocus()
    invoke.resolve()
  }

  /** Nothing more to say. */
  @Command
  fun hush(invoke: Invoke) {
    endSound(false)
    paused = false
    if (!handsFree) dropFocus()
    invoke.resolve()
  }

  // ---- what ends it ----

  /** Hands-free is over. */
  @Command
  fun release(invoke: Invoke) {
    endAll("stopped")
    invoke.resolve()
  }

  private fun endAll(why: String) {
    endMic(why)
    endSound(false)
    paused = false
    handsFree = false
    activity.window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    dropFocus()
  }

  /** Another screen, another app or the lock screen. */
  override fun onPause(activity: AppCompatActivity) {
    if (!asking) endAll("left")
  }

  override fun onDestroy(activity: AppCompatActivity) {
    endAll("left")
    tts?.shutdown()
    tts = null
  }

  private val onFocus = AudioManager.OnAudioFocusChangeListener { change ->
    // A short "duck" (a notification) is let through.
    if (change == AudioManager.AUDIOFOCUS_LOSS || change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) endAll("interrupted")
  }

  private val unplugged = object : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = endAll("interrupted")
  }

  /** Pauses other apps' audio. False during a call. */
  @Suppress("DEPRECATION")
  private fun takeFocus(): Boolean {
    if (focus != null) return true
    val gain = AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE
    val held: Any
    val got = if (Build.VERSION.SDK_INT >= 26) {
      val r = AudioFocusRequest.Builder(gain).setAudioAttributes(SPEECH).setOnAudioFocusChangeListener(onFocus, main).build()
      held = r
      audio.requestAudioFocus(r)
    } else {
      held = onFocus
      audio.requestAudioFocus(onFocus, AudioManager.STREAM_MUSIC, gain)
    }
    if (got != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) return false
    focus = held
    val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
    ContextCompat.registerReceiver(activity, unplugged, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
    return true
  }

  @Suppress("DEPRECATION")
  private fun dropFocus() {
    val held = focus ?: return
    focus = null
    activity.unregisterReceiver(unplugged)
    if (Build.VERSION.SDK_INT >= 26) audio.abandonAudioFocusRequest(held as AudioFocusRequest) else audio.abandonAudioFocus(onFocus)
  }

  private class InMemory(private val bytes: ByteArray) : MediaDataSource() {
    override fun getSize() = bytes.size.toLong()

    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
      if (position >= bytes.size) return -1
      val at = position.toInt()
      val n = minOf(size, bytes.size - at)
      bytes.copyInto(buffer, offset, at, at + n)
      return n
    }

    override fun close() {}
  }

  private companion object {
    const val RATE = 16_000
    const val ECHO_MS = 400L
    const val NO_MIC = "Voice input needs the microphone."
    const val NO_PLAY = "The answer couldn't be read aloud."
    const val BUSY = "Something else is using the sound, such as a call. Try again after it."
    val SPEECH: AudioAttributes = AudioAttributes.Builder()
      .setUsage(AudioAttributes.USAGE_MEDIA)
      .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
      .build()
  }
}
