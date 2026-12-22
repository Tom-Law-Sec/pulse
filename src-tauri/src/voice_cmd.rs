//! Talking to Wren and hearing Wren. Recording and playback are native (`WrenVoice.kt`): the CSP
//! gives the page no microphone stream or audio. Here: when a recording ends, what becomes of it,
//! and what is said next. Sound is only ever in memory and goes only to the paired hub.

use crate::wren_cmd::hub;
use base64::{Engine, prelude::BASE64_STANDARD};
use pulse_core::hub_client::{HubClient, HubError};
use pulse_core::speech::{Ear, Stop, pieces, spoken, wav};
use pulse_types::VoiceEvent;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager};
use tokio::sync::{Notify, mpsc, oneshot};

/// Characters said in one go. The first piece is short, so Wren starts within about 2 s.
const FIRST: usize = 120;
const PIECE: usize = 400;
/// Without an answer from the hub by then, the phone listens by itself.
const REACH: Duration = Duration::from_millis(2500);

/// The Kotlin side: `WrenVoice`.
pub fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("wren-voice")
        .setup(|app, _api| {
            app.manage(Voice::default());
            #[cfg(target_os = "android")]
            {
                let h = _api.register_android_plugin("dev.pulse.tracker", "WrenVoice")?;
                app.manage(WrenVoice(h));
            }
            Ok(())
        })
        .build()
}

#[cfg(target_os = "android")]
pub struct WrenVoice(tauri::plugin::PluginHandle<tauri::Wry>);

async fn native<T: DeserializeOwned>(
    _app: &AppHandle,
    _cmd: &str,
    _args: impl Serialize,
) -> Result<T, String> {
    #[cfg(target_os = "android")]
    {
        use tauri::plugin::mobile::PluginInvokeError::InvokeRejected;
        let p = _app
            .try_state::<WrenVoice>()
            .ok_or("Android glue not loaded.")?;
        let r = p.0.run_mobile_plugin_async(_cmd, _args).await;
        r.map_err(|e| match e {
            InvokeRejected(r) => r.message.unwrap_or_else(|| "Voice failed.".into()),
            e => e.to_string(),
        })
    }
    #[cfg(not(target_os = "android"))]
    Err("Voice works in the Android app only.".into())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What is going on, so a newer wish can end it.
struct Now {
    listening: bool,
    cancel: oneshot::Sender<()>,
    /// The owner is done talking.
    finish: Arc<Notify>,
}

/// One thing at a time: either listening or speaking.
#[derive(Default)]
struct Voice {
    now: Mutex<Option<Now>>,
    /// Held until the native side has stopped too.
    busy: tokio::sync::Mutex<()>,
    sink: Arc<Mutex<Option<mpsc::UnboundedSender<Heard>>>>,
    /// Tauri keeps every channel it gave to Kotlin, so there is only one.
    sound: OnceLock<Channel>,
}

/// From Kotlin: 16 kHz mono sound, or the recogniser's loudness.
#[derive(Deserialize)]
struct Heard {
    pcm: Option<String>,
    level: Option<f32>,
}

impl Heard {
    fn samples(&self) -> Vec<i16> {
        let b = self.pcm.as_ref().map(|p| BASE64_STANDARD.decode(p));
        let b = b.and_then(Result::ok).unwrap_or_default();
        b.as_chunks()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b))
            .collect()
    }
}

/// Why Kotlin stopped listening by itself, or the recogniser's words.
#[derive(Deserialize)]
struct Ended {
    why: Option<String>,
    text: Option<String>,
}

impl Voice {
    /// Ends what is going on. Lock `busy` next, to wait until it has.
    fn begin(&self, listening: bool) -> (oneshot::Receiver<()>, Arc<Notify>) {
        let (cancel, cancelled) = oneshot::channel();
        let finish = Arc::new(Notify::new());
        let now = Now {
            listening,
            cancel,
            finish: finish.clone(),
        };
        if let Some(old) = lock(&self.now).replace(now) {
            let _ = old.cancel.send(());
        }
        (cancelled, finish)
    }

    fn end(&self, listening: bool) {
        if let Some(n) = lock(&self.now).take_if(|n| n.listening == listening) {
            let _ = n.cancel.send(());
        }
    }

    /// Where Kotlin sends sound, and the end to read it from.
    fn listen(&self) -> (Channel, mpsc::UnboundedReceiver<Heard>) {
        let (tx, rx) = mpsc::unbounded_channel();
        *lock(&self.sink) = Some(tx);
        let ch = self.sound.get_or_init(|| {
            let sink = self.sink.clone();
            Channel::new(move |b| {
                if let InvokeResponseBody::Json(s) = b
                    && let Ok(h) = serde_json::from_str(&s)
                    && let Some(tx) = &*lock(&sink)
                {
                    let _ = tx.send(h);
                }
                Ok(())
            })
        });
        (ch.clone(), rx)
    }
}

/// Listens until `voice_finish`, `voice_cancel` or, with `hands_free`, a pause. Then `Text`, if
/// there were words, and `Done`. With `hands_free`, `Done` alone means minutes of silence, and
/// the screen stays on until `voice_cancel`.
#[tauri::command(rename_all = "snake_case")]
pub async fn voice_listen(
    app: AppHandle,
    hands_free: bool,
    on_event: Channel<VoiceEvent>,
) -> Result<(), String> {
    let v = app.state::<Voice>();
    let (cancelled, finish) = v.begin(true);
    let _busy = v.busy.lock().await;
    let heard = tokio::select! {
        biased;
        _ = cancelled => Ok(None),
        r = hear(&app, &v, hands_free, &finish, &on_event) => r,
    };
    let _ = native::<()>(&app, "stopHearing", ()).await;
    if let Some(text) = heard? {
        let _ = on_event.send(VoiceEvent::Text { text });
    }
    let _ = on_event.send(VoiceEvent::Done);
    Ok(())
}

async fn hear(
    app: &AppHandle,
    v: &Voice,
    hands_free: bool,
    finish: &Notify,
    on_event: &Channel<VoiceEvent>,
) -> Result<Option<String>, String> {
    let client = hub(app)?;
    match tokio::time::timeout(REACH, client.health()).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) if !e.unreachable() => return Err(e.to_string()),
        _ if hands_free => {
            return Err("Hands-free needs your server, and it can't be reached.".into());
        }
        _ => return recognise(app, v, finish, on_event).await.map(Some),
    }
    let mut ear = Ear::new(hands_free);
    loop {
        if record(app, v, hands_free, &mut ear, finish, on_event).await? == Stop::Idle {
            return Ok(None);
        }
        let _ = on_event.send(VoiceEvent::Transcribing);
        let text = client.voice_stt("audio/wav", wav(&ear.take())).await;
        let text = text.map_err(|e| match e {
            e if e.unreachable() => {
                "Your server stopped answering, so that recording is lost. Try again.".into()
            }
            e => e.to_string(),
        })?;
        if text.contains(char::is_alphanumeric) {
            return Ok(Some(text));
        }
        // Hands-free, a noise: listen on, with the silence still counting.
        if !hands_free {
            return Err("No words were heard.".into());
        }
    }
}

/// Records into `ear` until it has heard enough or the owner is done.
async fn record(
    app: &AppHandle,
    v: &Voice,
    hands_free: bool,
    ear: &mut Ear,
    finish: &Notify,
    on_event: &Channel<VoiceEvent>,
) -> Result<Stop, String> {
    let (sound, mut rx) = v.listen();
    let args = json!({ "handsFree": hands_free, "sound": sound });
    let mut ended = std::pin::pin!(native::<Ended>(app, "record", args));
    let mut n = 0;
    let stop = loop {
        tokio::select! {
            biased;
            _ = finish.notified() => break Stop::Turn,
            Some(h) = rx.recv() => {
                if let Some(stop) = ear.push(&h.samples()) {
                    break stop;
                }
                n += 1;
                if n % 2 == 1 {
                    let _ = on_event.send(VoiceEvent::Level { value: ear.level() });
                }
            }
            end = &mut ended => match end?.why.as_deref() {
                // A call came in: what was dictated so far still counts.
                Some("interrupted") if !hands_free => break Stop::Turn,
                Some("interrupted") => {
                    return Err("Something else needed the sound, so Wren stopped listening.".into());
                }
                Some("left") => {
                    return Err("Pulse left the screen, so the microphone went off.".into());
                }
                _ => return Err("The microphone stopped working.".into()),
            },
        }
    };
    native::<()>(app, "stopHearing", ()).await?;
    if stop == Stop::Turn {
        while let Ok(h) = rx.try_recv() {
            ear.push(&h.samples());
        }
    }
    Ok(stop)
}

/// Without the hub: Android's recogniser, on this phone only.
async fn recognise(
    app: &AppHandle,
    v: &Voice,
    finish: &Notify,
    on_event: &Channel<VoiceEvent>,
) -> Result<String, String> {
    let (sound, mut rx) = v.listen();
    let args = json!({ "sound": sound });
    let mut words = std::pin::pin!(native::<Ended>(app, "recognise", args));
    loop {
        tokio::select! {
            biased;
            end = &mut words => {
                let text = end?.text.filter(|t| !t.trim().is_empty());
                return text.ok_or_else(|| "No words were heard.".into());
            }
            _ = finish.notified() => {
                let _ = on_event.send(VoiceEvent::Transcribing);
                native::<()>(app, "finishRecognise", ()).await?;
            }
            Some(h) = rx.recv() => {
                let value = h.level.unwrap_or_default().clamp(0.0, 1.0);
                let _ = on_event.send(VoiceEvent::Level { value });
            }
        }
    }
}

/// Ends the recording and turns it into text (it arrives as `VoiceEvent::Text`).
#[tauri::command(rename_all = "snake_case")]
pub async fn voice_finish(app: AppHandle) -> Result<(), String> {
    if let Some(n) = lock(&app.state::<Voice>().now).as_ref()
        && n.listening
    {
        n.finish.notify_one();
    }
    Ok(())
}

/// Throws the recording away and ends hands-free: all sound stops, the screen may go off again.
#[tauri::command(rename_all = "snake_case")]
pub async fn voice_cancel(app: AppHandle) -> Result<(), String> {
    app.state::<Voice>().end(true);
    native(&app, "release", ()).await
}

/// Reads `text` aloud. True when all of it was said; false if `voice_hush`, a call or leaving
/// the screen cut it off.
#[tauri::command(rename_all = "snake_case")]
pub async fn voice_say(app: AppHandle, text: String) -> Result<bool, String> {
    let parts = pieces(&spoken(&text), FIRST, PIECE);
    if parts.is_empty() {
        return Ok(true); // a picture or a code block alone
    }
    let client = hub(&app)?;
    let v = app.state::<Voice>();
    let (cancelled, _) = v.begin(false);
    let _busy = v.busy.lock().await;
    let said = tokio::select! {
        biased;
        _ = cancelled => Err(Cut::Off),
        r = say(&app, &client, &parts) => r,
    };
    let _ = native::<()>(&app, "hush", ()).await;
    match said {
        Ok(()) => Ok(true),
        Err(Cut::Off) => Ok(false),
        Err(Cut::Failed(e)) => Err(e),
    }
}

enum Cut {
    Off,
    Failed(String),
}

/// `play` (audio) or `say` (text, the phone's own voice), until it has been heard.
async fn play(app: &AppHandle, cmd: &str, args: serde_json::Value) -> Result<(), Cut> {
    #[derive(Deserialize)]
    struct Played {
        done: bool,
    }
    match native::<Played>(app, cmd, args).await {
        Ok(p) if p.done => Ok(()),
        Ok(_) => Err(Cut::Off),
        Err(e) => Err(Cut::Failed(e)),
    }
}

/// Says the pieces one after another, fetching the next while one plays.
async fn say(app: &AppHandle, client: &HubClient, parts: &[String]) -> Result<(), Cut> {
    let mut audio = client.voice_tts(&parts[0]).await;
    for i in 0..parts.len() {
        let sound = match audio {
            Ok((_, b)) => BASE64_STANDARD.encode(b),
            // No hub, or no voice there: the phone's own voice says the rest.
            Err(HubError::Offline | HubError::Down | HubError::Slow | HubError::Said(500.., _)) => {
                for part in &parts[i..] {
                    play(app, "say", json!({ "text": part })).await?;
                }
                return Ok(());
            }
            Err(e) => return Err(Cut::Failed(e.to_string())),
        };
        let sound = play(app, "play", json!({ "audio": sound }));
        let Some(next) = parts.get(i + 1) else {
            return sound.await;
        };
        // Cut off while the next piece is on its way: that request ends too.
        ((), audio) = tokio::try_join!(sound, async { Ok(client.voice_tts(next).await) })?;
    }
    Ok(())
}

/// Stops reading aloud; with `pause`, only holds it (true) or goes on (false).
#[tauri::command(rename_all = "snake_case")]
pub async fn voice_hush(app: AppHandle, pause: Option<bool>) -> Result<(), String> {
    if let Some(paused) = pause {
        return native(&app, "pause", json!({ "paused": paused })).await;
    }
    app.state::<Voice>().end(false);
    Ok(())
}
