//! Wren's messages for the Android service and WorkManager (D42).
//!
//! Kotlin keeps the process alive and posts notifications; every byte to the hub still goes
//! through pulse-core's pinned client here ("HTTP only from Rust"). These functions don't need
//! Tauri, because the service can run without the app's UI: after a reboot, or once the app is
//! swiped away. Kotlin passes the data folder and the Keystore token; answers come back as JSON.

use crate::hub_cmd::{FP, URL};
use pulse_core::hub_client::{HubClient, HubError, MessageStream, peek_setting};
use pulse_types::WrenAnswer;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use tokio::sync::Notify;

/// The open stream, reused across `listen` calls so the connection stays up between messages.
static STREAM: Mutex<Option<MessageStream>> = Mutex::new(None);
static STOP: LazyLock<Notify> = LazyLock::new(Notify::new);

fn client(dir: &str, token: &str) -> Result<HubClient, HubError> {
    let db = Path::new(dir).join("pulse.db");
    let (Some(url), Some(fp)) = (peek_setting(&db, URL), peek_setting(&db, FP)) else {
        return Err(HubError::Auth); // not paired: the service stops, as for a revoked token
    };
    HubClient::new(&url, &fp, Some(token.to_string()))
}

fn err(e: HubError) -> Value {
    let kind = match e {
        HubError::Auth => "auth",
        HubError::Pin => "pin",
        HubError::Offline | HubError::Down => "offline",
        HubError::Slow => "unsure", // it went out; the answer didn't come back
        HubError::Http(_) | HubError::Invalid(_) | HubError::Said(..) | HubError::Conflict(_) => {
            "hub"
        }
    };
    json!({ "ok": false, "err": kind })
}

/// True when this data folder names a paired hub (the token is checked by Kotlin).
pub fn paired(dir: &str) -> bool {
    let db = Path::new(dir).join("pulse.db");
    peek_setting(&db, URL).is_some() && peek_setting(&db, FP).is_some()
}

/// Opens the stream if there is none and says so at once with `{"ok":true,"open":true}`: only
/// then is the phone known to be connected. Otherwise blocks until Wren's next message:
/// `{"ok":true,"msg":{…}}`, or
/// `{"ok":false,"err":"auth|pin|offline|hub|stopped"}` after which Kotlin backs off (or stops,
/// for auth).
pub fn listen(dir: &str, token: &str, after: i64) -> String {
    tauri::async_runtime::block_on(async {
        let open = STREAM.lock().map(|mut s| s.take()).unwrap_or(None);
        let mut s = match open {
            Some(s) => s,
            None => match client(dir, token) {
                Ok(c) => match c.stream(after).await {
                    Ok(s) => {
                        if let Ok(mut slot) = STREAM.lock() {
                            *slot = Some(s);
                        }
                        return json!({ "ok": true, "open": true });
                    }
                    Err(e) => return err(e),
                },
                Err(e) => return err(e),
            },
        };
        let out = tokio::select! {
            r = s.next() => match r {
                Ok(m) => {
                    if let Ok(mut slot) = STREAM.lock() {
                        *slot = Some(s); // keep the connection for the next call
                    }
                    json!({ "ok": true, "msg": m })
                }
                Err(e) => err(e),
            },
            _ = STOP.notified() => json!({ "ok": false, "err": "stopped" }),
        };
        out
    })
    .to_string()
}

/// Ends a blocked `listen` and drops the connection (the service is stopping).
pub fn stop() {
    STOP.notify_one(); // stores a permit if `listen` is between calls; a stale one only costs a retry
    if let Ok(mut s) = STREAM.lock() {
        *s = None;
    }
}

/// Catch-up for WorkManager: `{"ok":true,"msgs":[…]}`.
pub fn fetch(dir: &str, token: &str, after: i64) -> String {
    tauri::async_runtime::block_on(async {
        match client(dir, token) {
            Ok(c) => match c.messages(after).await {
                Ok(v) => json!({ "ok": true, "msgs": v }),
                Err(e) => err(e),
            },
            Err(e) => err(e),
        }
    })
    .to_string()
}

/// What a notification shows after it tried to answer a card: `ok` (with the new state),
/// `answered` (someone got there first: the card's state), `refused` (the hub's own words:
/// emergency stop, card changed, too long), or a transport error. Nothing is retried or queued.
fn card_outcome(r: Result<pulse_types::ApprovalCard, HubError>) -> Value {
    match r {
        Ok(c) => json!({ "ok": true, "state": c.state }),
        Err(HubError::Conflict(c)) => {
            json!({ "ok": false, "err": "answered", "state": c.state, "answer": c.answer_text })
        }
        Err(HubError::Said(_, why)) => json!({ "ok": false, "err": "refused", "why": why }),
        Err(e) => err(e),
    }
}

/// Approve / Deny / Reply on an approval card from its notification. `choice` is approve, deny
/// or detail; `digest` is the hub's digest of the text the notification showed.
pub fn answer_card(
    dir: &str,
    token: &str,
    card: &str,
    choice: &str,
    text: Option<String>,
    digest: &str,
) -> String {
    tauri::async_runtime::block_on(async {
        match client(dir, token) {
            Ok(c) => card_outcome(
                c.answer_card(card, choice, text.as_deref(), Some(digest))
                    .await,
            ),
            Err(e) => err(e),
        }
    })
    .to_string()
}

/// The card's state now, to close the notification of one that was answered or expired.
pub fn card_state(dir: &str, token: &str, card: &str) -> String {
    tauri::async_runtime::block_on(async {
        match client(dir, token) {
            Ok(c) => match c.approval_card(card).await {
                Ok(c) => json!({ "ok": true, "state": c.state }),
                // Gone: nothing to answer any more.
                Err(HubError::Said(404, _)) => json!({ "ok": true, "state": "gone" }),
                Err(e) => err(e),
            },
            Err(e) => err(e),
        }
    })
    .to_string()
}

/// Android WorkManager may start without a Tauri screen. Never create a
/// replacement database or race a restore or another hub sync.
fn import_health(dir: &str, payload: &str, token: &str) -> bool {
    let Ok(_slot) = crate::hub_cmd::SYNC_SLOT.try_lock() else {
        return false;
    };
    let path = Path::new(dir).join("pulse.db");
    if !path.is_file() {
        return false;
    }
    let Ok(snapshot) = serde_json::from_str::<crate::health_connect::Snapshot>(payload) else {
        return false;
    };
    let Ok(mut db) = pulse_core::Db::open(&path) else {
        return false;
    };
    if snapshot.commit(&mut db).is_err() {
        return false;
    }
    // Local import succeeds even offline. The normal sync cursors retain pending rows.
    if !token.is_empty()
        && let Ok(c) = client(dir, token)
    {
        let db = Mutex::new(db);
        if pulse_core::hub_client::hub_pending(&db).unwrap_or(false) {
            tauri::async_runtime::block_on(async {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(45),
                    pulse_core::hub_client::hub_sync(&db, &c),
                )
                .await;
            });
        }
    }
    true
}

#[test]
fn background_health_import_without_a_screen_or_hub() {
    let folder = std::env::temp_dir().join(format!(
        "pulse-health-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    std::fs::create_dir(&folder).unwrap();
    let dir = folder.to_str().unwrap();
    let payload = r#"{"source":"samsung","days":[{"date":"2026-12-21","steps":1289}]}"#;
    let path = folder.join("pulse.db");
    assert!(!import_health(dir, payload, ""));
    assert!(!path.exists());
    drop(pulse_core::Db::open(&path).unwrap());
    assert!(!import_health(dir, "{}", ""));
    assert!(import_health(dir, payload, ""));
    assert!(import_health(dir, payload, ""));
    let day = "2026-12-21".parse().unwrap();
    assert_eq!(
        pulse_core::Db::open(&path)
            .unwrap()
            .health_day(day)
            .unwrap()
            .steps,
        Some(1289)
    );
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(folder).unwrap();
}

/// Done / Not yet / Snooze / reply from a notification.
pub fn answer(dir: &str, token: &str, id: i64, action: &str, text: Option<String>) -> String {
    let a = WrenAnswer {
        action: action.into(),
        text,
    };
    tauri::async_runtime::block_on(async {
        match client(dir, token) {
            Ok(c) => match c.answer(id, &a).await {
                Ok(()) => json!({ "ok": true }),
                Err(e) => err(e),
            },
            Err(e) => err(e),
        }
    })
    .to_string()
}

#[cfg(target_os = "android")]
mod jni_glue {
    use jni::JNIEnv;
    use jni::objects::{JClass, JString};
    use jni::sys::{jboolean, jlong, jstring};

    fn s(env: &mut JNIEnv, v: &JString) -> String {
        env.get_string(v).map(Into::into).unwrap_or_default()
    }

    fn out(env: &mut JNIEnv, v: String) -> jstring {
        env.new_string(v)
            .map(|j| j.into_raw())
            .unwrap_or(std::ptr::null_mut())
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_pulse_tracker_WrenBridge_importHealth(
        mut env: JNIEnv,
        _: JClass,
        dir: JString,
        payload: JString,
        token: JString,
    ) -> jboolean {
        let (d, p, t) = (
            s(&mut env, &dir),
            s(&mut env, &payload),
            s(&mut env, &token),
        );
        std::panic::catch_unwind(|| super::import_health(&d, &p, &t)).unwrap_or(false) as jboolean
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_pulse_tracker_WrenBridge_paired(
        mut env: JNIEnv,
        _: JClass,
        dir: JString,
    ) -> jboolean {
        let d = s(&mut env, &dir);
        super::paired(&d) as jboolean
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_pulse_tracker_WrenBridge_listen(
        mut env: JNIEnv,
        _: JClass,
        dir: JString,
        token: JString,
        after: jlong,
    ) -> jstring {
        let (d, t) = (s(&mut env, &dir), s(&mut env, &token));
        let r = super::listen(&d, &t, after);
        out(&mut env, r)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_pulse_tracker_WrenBridge_stop(_: JNIEnv, _: JClass) {
        super::stop();
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_pulse_tracker_WrenBridge_fetch(
        mut env: JNIEnv,
        _: JClass,
        dir: JString,
        token: JString,
        after: jlong,
    ) -> jstring {
        let (d, t) = (s(&mut env, &dir), s(&mut env, &token));
        let r = super::fetch(&d, &t, after);
        out(&mut env, r)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_pulse_tracker_WrenBridge_answerCard(
        mut env: JNIEnv,
        _: JClass,
        dir: JString,
        token: JString,
        card: JString,
        choice: JString,
        text: JString,
        digest: JString,
    ) -> jstring {
        let (d, t, c) = (s(&mut env, &dir), s(&mut env, &token), s(&mut env, &card));
        let (ch, dg) = (s(&mut env, &choice), s(&mut env, &digest));
        let text = (!text.is_null()).then(|| s(&mut env, &text));
        let r = super::answer_card(&d, &t, &c, &ch, text, &dg);
        out(&mut env, r)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_pulse_tracker_WrenBridge_cardState(
        mut env: JNIEnv,
        _: JClass,
        dir: JString,
        token: JString,
        card: JString,
    ) -> jstring {
        let (d, t, c) = (s(&mut env, &dir), s(&mut env, &token), s(&mut env, &card));
        let r = super::card_state(&d, &t, &c);
        out(&mut env, r)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_pulse_tracker_WrenBridge_answer(
        mut env: JNIEnv,
        _: JClass,
        dir: JString,
        token: JString,
        id: jlong,
        action: JString,
        text: JString,
    ) -> jstring {
        let (d, t, a) = (s(&mut env, &dir), s(&mut env, &token), s(&mut env, &action));
        let text = (!text.is_null()).then(|| s(&mut env, &text));
        let r = super::answer(&d, &t, id, &a, text);
        out(&mut env, r)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn unpaired_folder_is_refused_without_any_request() {
        let d = std::env::temp_dir().join(format!("pulse-bridge-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let dir = d.to_str().unwrap();
        assert!(!super::paired(dir));
        let r: serde_json::Value = serde_json::from_str(&super::fetch(dir, "t", 0)).unwrap();
        assert_eq!(r, serde_json::json!({ "ok": false, "err": "auth" }));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn card_answers_map_to_what_the_notification_says() {
        use super::{HubError, card_outcome};
        let card = |state: &str| pulse_types::ApprovalCard {
            id: "c".into(),
            kind: "plan".into(),
            host: None,
            summary: String::new(),
            steps: vec![],
            shell_steps: vec![],
            risk: None,
            undo: None,
            state: state.into(),
            answer_text: None,
            result: None,
            auto: false,
        };
        let r = |e| card_outcome(Err(e));
        assert_eq!(card_outcome(Ok(card("running")))["state"], "running");
        assert_eq!(
            r(HubError::Conflict(Box::new(card("denied"))))["err"],
            "answered"
        );
        let said = r(HubError::Said(423, "Emergency stop is on".into()));
        assert_eq!(
            (said["err"].as_str(), said["why"].as_str()),
            (Some("refused"), Some("Emergency stop is on"))
        );
        assert_eq!(r(HubError::Offline)["err"], "offline");
        // Never "nothing was sent" about a request that may have arrived.
        assert_eq!(r(HubError::Slow)["err"], "unsure");
    }
}
