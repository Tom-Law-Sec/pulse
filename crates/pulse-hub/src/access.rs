//! One owner policy for all chats. Only authenticated chat ingress handles
//! mode changes. The model-facing socket is limited to reporting the policy.
use crate::{Hub, Store};
use serde_json::{Value, json};
const KEY: &str = "wren.access.v1";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Ask,
    Review,
    Automatic,
    Full,
}

impl Mode {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "ask" => Some(Self::Ask),
            "review" => Some(Self::Review),
            "automatic" => Some(Self::Automatic),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Review => "review",
            Self::Automatic => "automatic",
            Self::Full => "full",
        }
    }
    pub fn automatic(self) -> bool {
        matches!(self, Self::Automatic | Self::Full)
    }
    pub fn explanation(self) -> &'static str {
        match self {
            Self::Ask => "Ask • Confirm each server plan and Pulse change.",
            Self::Review => "Review • Inspect Pulse data and preview changes. No server plans run.",
            Self::Automatic => {
                "Automatic • Run routine checks and reviewed repairs. Ask about other changes."
            }
            Self::Full => {
                "Full access • Run supported operations and read permitted files without a reading timer. Anything else waits for your tap. Protected operations and secrets stay refused."
            }
        }
    }
}
/// With no mode set, `Ask` leaves ordinary tracker edits alone (see `explicit_ask`): say so.
fn describe(mode: Mode, explicit_ask: bool) -> &'static str {
    match mode {
        Mode::Ask if !explicit_ask => {
            "Ask • Confirm each server plan. Ordinary changes to Pulse data go through without asking; /access ask confirms those too."
        }
        _ => mode.explanation(),
    }
}
impl Hub {
    fn configured_mode(&self, s: &Store) -> Mode {
        match s.kv(KEY) {
            Ok(Some(v)) => Mode::parse(&v).unwrap_or(Mode::Review),
            Ok(None) if self.auto_approve => Mode::Automatic,
            Ok(None) => Mode::Ask,
            Err(_) => Mode::Review,
        }
    }
    pub fn access_mode(&self) -> Mode {
        self.store
            .lock()
            .map(|s| self.configured_mode(&s))
            .unwrap_or(Mode::Review)
    }
    // Older hubs without automatic operations have always allowed ordinary
    // tracker edits. Preserve that default until the owner sets an explicit mode.
    pub(crate) fn explicit_ask(&self) -> bool {
        self.store
            .lock()
            .ok()
            .and_then(|s| s.kv(KEY).ok().flatten())
            .as_deref()
            == Some("ask")
    }
    pub fn access_status(&self) -> Value {
        let mode = self.access_mode();
        json!({"mode":mode.name(),"description":describe(mode, self.explicit_ask()),"scope":"all Wren chats","emergency_stop":self.stop_flag.exists(),"server_automation_enabled":self.auto_approve})
    }
    pub(crate) fn access_command(
        &self,
        who: &str,
        text: &str,
        conversation: &str,
    ) -> Result<i64, String> {
        let mut s = self
            .store
            .lock()
            .map_err(|_| "Permission store unavailable")?;
        let current = self.configured_mode(&s);
        let cmd = text.split_whitespace().collect::<Vec<_>>();
        let explicit = s.kv(KEY).ok().flatten().as_deref() == Some("ask");
        let mut mode = current;
        let mut change = false;
        let message = match cmd.as_slice() {
            ["/access"] => format!(
                "{}\nApplies to all Wren chats until changed.\n\n/access ask · Confirm actions\n/access review · Preview only\n/access automatic · Routine actions\n/access full · Supported operations and extended file access\n\nOnly the owner can change access. A change does not cancel work already running.",
                describe(current, explicit)
            ),
            ["/access", v] if Mode::parse(v).is_some() => {
                mode = Mode::parse(v).unwrap();
                if mode.automatic() && !self.auto_approve {
                    return Err("Automatic server access is disabled by the administrator.".into());
                }
                if mode == Mode::Full && self.stop_flag.exists() {
                    return Err("Emergency stop is on.".into());
                }
                if mode == Mode::Full
                    && current != Mode::Full
                    && s.open_turns().map_err(|e| e.to_string())? > 0
                {
                    return Err(
                        "Wait for queued or active turns to finish before enabling Full access."
                            .into(),
                    );
                }
                change = true;
                format!(
                    "{}\nApplies to all Wren chats until changed. Use /access to see the choices.",
                    mode.explanation()
                )
            }
            _ => {
                return Err(
                    "Use /access ask, /access review, /access automatic or /access full.".into(),
                );
            }
        };
        let tx = s.conn.transaction().map_err(|e| e.to_string())?;
        let msg = if self.stop_flag.exists() {
            format!("{message}\nEmergency stop is on.")
        } else {
            message
        };
        let now = crate::now();
        if change {
            tx.execute("INSERT INTO hub_kv(key,value,updated_at) VALUES(?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",rusqlite::params![KEY,mode.name(),now]).map_err(|e|e.to_string())?;
            tx.execute(
                "INSERT INTO hub_kv(key,value,updated_at) VALUES(?1,?2,?3)",
                rusqlite::params![
                    format!("wren.access.audit.{}", uuid::Uuid::now_v7()),
                    json!({"from":current.name(),"to":mode.name(),"source":who}).to_string(),
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        self.log_command(&s, conversation, text, &msg)
    }

    /// Logs a command the hub handled itself: the owner's line and the answer. Returns the former.
    pub(crate) fn log_command(
        &self,
        s: &Store,
        conversation: &str,
        text: &str,
        reply: &str,
    ) -> Result<i64, String> {
        let id = s
            .log_add_in(conversation, "owner", text, None, None, true)
            .map_err(|e| e.to_string())?;
        let reply = s
            .log_add_in(conversation, "system", reply, None, None, true)
            .map_err(|e| e.to_string())?;
        if let Some(chat) = self.chat.get() {
            for entry in [id, reply] {
                crate::chat::rebroadcast(s, &chat.live, entry).map_err(|e| e.to_string())?;
            }
        }
        Ok(id)
    }
}
