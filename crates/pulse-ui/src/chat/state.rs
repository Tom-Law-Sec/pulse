//! What the chat knows: the open conversation and its log, the list of conversations, and the
//! live feed that keeps them current. The other files only show it. Shared by every package.
//! shortcut: history lives in memory only (refetched from the hub on app start); cache it in
//! SQLite if the log grows past a few thousand entries.

use crate::calendar_ui::device_tz;
use crate::habits_ui::Ctx;
use crate::hub_ui::Hub;
use crate::ipc;
use crate::wren::WrenState;
use chrono::Local;
use leptos::prelude::*;
use leptos::task::spawn_local;
use pulse_types::{
    ActionCard, ApprovalCard, ChatEntry, ChatEvent, ChatLive, Conversation, ConversationNew,
    ConversationPatch, MAIN, RegenerateRequest, SendRequest, WrenMood,
};
use serde_json::json;

/// Entries per page: the hub's most. A full page means there may be more.
const PAGE: usize = 500;

/// A message of the demo Wren (unpaired).
#[derive(Clone)]
pub struct Msg {
    pub from_wren: bool,
    pub text: String,
    pub card: Option<ActionCard>,
}

/// Chat state, shared by Today's "Ask Wren" and the chat screen.
#[derive(Clone, Copy)]
pub struct Chat {
    pub msgs: RwSignal<Vec<Msg>>,
    pub state: RwSignal<WrenState>,
    pub replies: RwSignal<Vec<String>>,
    pub busy: RwSignal<bool>,
    stream: StoredValue<Option<ipc::Stream>, LocalStorage>,
    /// The text being written, so voice and "edit" can fill it in.
    pub draft: RwSignal<String>,
    /// The user is writing: Wren listens.
    pub typing: RwSignal<bool>,
    /// The open conversation's id. Change it with [`Chat::open`].
    pub current: RwSignal<String>,
    /// The open conversation's entries, in id order (paired only).
    pub log: RwSignal<Vec<ChatEntry>>,
    /// Older entries can be loaded with [`Chat::older`].
    pub more: RwSignal<bool>,
    /// Every conversation: pinned first, then the latest active. Empty until the hub answered.
    pub conversations: RwSignal<Vec<Conversation>>,
    /// Cards in other conversations that wait for the owner.
    pub asks: RwSignal<Vec<ChatEntry>>,
    /// Highest entry id seen; never moves back (replays bring older open entries).
    cursor: StoredValue<i64>,
    /// Lowest id of the loaded pages. Not the lowest id in `log`: older open entries come alone.
    oldest: StoredValue<i64>,
    loading_older: StoredValue<bool>,
    /// Why the live chat is down, if it is.
    pub feed_err: RwSignal<Option<String>>,
    /// The generation whose feed runs.
    feeding: StoredValue<Option<u64>>,
    /// Set when the owner sends or comes back: a feed waiting to retry does so now.
    kick: StoredValue<bool>,
    /// Bumped on unpairing and on opening another conversation: whatever is in flight for the
    /// old one is dropped.
    generation: StoredValue<u64>,
    hub: Hub,
    ctx: Ctx,
}

pub fn use_chat() -> Chat {
    expect_context::<Chat>()
}

fn mood_state(m: WrenMood) -> WrenState {
    match m {
        WrenMood::Thinking => WrenState::Thinking,
        WrenMood::Reading => WrenState::Reading,
        WrenMood::Searching => WrenState::Searching,
        WrenMood::Remembering => WrenState::Remembering,
        WrenMood::Talking => WrenState::Talking,
        WrenMood::Happy => WrenState::Happy,
        WrenMood::Asking => WrenState::Asking,
    }
}

/// An answer came back in a state the owner's choice can't produce: someone answered first.
pub fn answered_elsewhere(choice: &str, state: &str) -> bool {
    let mine: &[&str] = match choice {
        "approve" => &["approved", "running", "done", "failed"],
        "deny" => &["denied"],
        _ => &["detail"],
    };
    state != "pending" && !mine.contains(&state)
}

/// Adds or replaces an entry by id, kept in id order. The cursor only moves forward.
fn merge(log: &mut Vec<ChatEntry>, cursor: &mut i64, e: ChatEntry) {
    *cursor = (*cursor).max(e.id);
    match log.binary_search_by_key(&e.id, |x| x.id) {
        Ok(i) => log[i] = e,
        Err(i) => log.insert(i, e),
    }
}

/// What an entry says about Wren's state, if anything.
fn settled(e: &ChatEntry) -> Option<WrenState> {
    let asks = e
        .card
        .as_ref()
        .is_some_and(|c| c.state == "pending" && c.kind.starts_with("hermes_"));
    match e.role.as_str() {
        "wren" if e.done => Some(WrenState::Idle),
        "card" if asks => Some(WrenState::Asking),
        "error" => Some(WrenState::Error),
        _ => None,
    }
}

/// Applies one live item of the open conversation. False for a change to an entry not seen yet:
/// fetch the log then.
pub fn apply(log: &mut Vec<ChatEntry>, cursor: &mut i64, ev: ChatLive) -> bool {
    let mut on = |id: i64, f: &mut dyn FnMut(&mut ChatEntry)| {
        let hit = log.iter_mut().find(|x| x.id == id);
        hit.map(f).is_some()
    };
    match ev {
        ChatLive::Entry(e) => {
            merge(log, cursor, e);
            true
        }
        ChatLive::Delta { id, text, .. } => on(id, &mut |x| x.text.push_str(&text)),
        ChatLive::Tool { entry_id, tool, .. } => on(entry_id, &mut |x| match x
            .tools
            .iter_mut()
            .find(|t| t.call_id == tool.call_id)
        {
            Some(t) => *t = tool.clone(),
            None => x.tools.push(tool.clone()),
        }),
        ChatLive::Removed { ids, .. } => {
            log.retain(|x| !ids.contains(&x.id));
            true
        }
        ChatLive::Conversation { .. } => true,
    }
}

/// Keeps `asks` right when an entry of another conversation arrives.
fn note_ask(asks: &mut Vec<ChatEntry>, e: ChatEntry) {
    asks.retain(|x| x.id != e.id);
    if e.card.as_ref().is_some_and(|c| c.state == "pending") {
        asks.push(e);
    }
}

/// Adds or replaces a conversation, in the hub's order.
fn put(list: &mut Vec<Conversation>, c: Conversation) {
    list.retain(|x| x.id != c.id);
    list.push(c);
    list.sort_by(|a, b| {
        let key = |c: &Conversation| {
            let last = c.last_entry_at.as_ref().unwrap_or(&c.created_at).clone();
            (c.pinned_at.clone(), last)
        };
        key(b).cmp(&key(a)) // None sorts lowest, so pinned ones lead
    });
}

// shortcut: refetches from the oldest stale entry with one page (500); page on if a phone ever
// stays offline across more than 500 newer entries.
/// After a break, entries that closed meanwhile are not replayed (the hub replays only those
/// still open). The lowest local id at or below `before` that is open here but missing from
/// `page`: fetch the log from just before it.
pub fn stale_from(log: &[ChatEntry], before: i64, page: &[ChatEntry]) -> Option<i64> {
    let open = |e: &ChatEntry| match &e.card {
        Some(c) => matches!(c.state.as_str(), "pending" | "approved" | "running"),
        None => e.role == "wren" && !e.done,
    };
    log.iter()
        .filter(|e| e.id <= before && open(e) && !page.iter().any(|p| p.id == e.id))
        .map(|e| e.id)
        .min()
}

/// An answer's reply (or the card someone answered first) replaces that card.
pub fn replace_card(log: &mut [ChatEntry], c: ApprovalCard) {
    for e in log.iter_mut() {
        if e.card.as_ref().is_some_and(|x| x.id == c.id) {
            e.card = Some(c.clone());
        }
    }
}

/// Wren's run is paused on one of its own prompts until the owner answers.
pub fn waiting(log: &[ChatEntry]) -> bool {
    log.iter().filter_map(|e| e.card.as_ref()).any(|c| {
        c.state == "pending" && matches!(c.kind.as_str(), "hermes_approval" | "hermes_clarify")
    })
}

async fn sleep_ms(ms: i32) {
    let p = js_sys::Promise::new(&mut |done, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&done, ms);
    });
    let _ = wasm_bindgen_futures::JsFuture::from(p).await;
}

impl Chat {
    /// Needs the hub status (to pick the real Wren or the demo) and the toast line.
    pub fn install(hub: Hub, ctx: Ctx) -> Chat {
        let c = Chat {
            msgs: RwSignal::new(Vec::new()),
            state: RwSignal::new(WrenState::Idle),
            replies: RwSignal::new(Vec::new()),
            busy: RwSignal::new(false),
            stream: StoredValue::new_local(None),
            draft: RwSignal::new(String::new()),
            typing: RwSignal::new(false),
            current: RwSignal::new(MAIN.to_string()),
            log: RwSignal::new(Vec::new()),
            more: RwSignal::new(false),
            conversations: RwSignal::new(Vec::new()),
            asks: RwSignal::new(Vec::new()),
            cursor: StoredValue::new(0),
            oldest: StoredValue::new(0),
            loading_older: StoredValue::new(false),
            feed_err: RwSignal::new(None),
            feeding: StoredValue::new(None),
            kick: StoredValue::new(false),
            generation: StoredValue::new(0),
            hub,
            ctx,
        };
        provide_context(c);
        // Back on screen or back online: don't sit out the rest of a backoff.
        let back = move |_| c.back();
        window_event_listener_untyped("online", back);
        window_event_listener_untyped("visibilitychange", move |e| {
            let hidden = js_sys::Reflect::get(&document(), &"hidden".into());
            if !hidden.is_ok_and(|h| h.is_truthy()) {
                back(e)
            }
        });
        // Once paired, keep the live chat open while the app is open.
        // Unpaired: forget the hub's chat (a new pairing may be another hub).
        Effect::new(move |_| {
            if c.paired() {
                c.connect();
            } else {
                c.forget(MAIN);
                c.asks.set(Vec::new());
                c.conversations.set(Vec::new());
            }
        });
        c
    }

    /// Retry a paused feed now, and fetch what came in meanwhile.
    fn back(self) {
        if !self.paired_now() {
            return;
        }
        self.kick.set_value(true);
        let g = self.generation.get_value();
        spawn_local(async move {
            let _ = self.catch_up(g).await;
        });
    }

    /// Waits `ms`, or less when `kick` is set.
    async fn nap(self, ms: i32) {
        let mut left = ms;
        while left > 0 && !self.kick.get_value() {
            sleep_ms(250).await;
            left -= 250;
        }
        self.kick.set_value(false);
    }

    /// Paired with the hub: the real Wren answers.
    pub fn paired(self) -> bool {
        self.hub.0.with(|h| h.as_ref().is_some_and(|h| h.paired))
    }

    fn paired_now(self) -> bool {
        self.hub
            .0
            .with_untracked(|h| h.as_ref().is_some_and(|h| h.paired))
    }

    /// Drops what is loaded and what is in flight; `conversation` is the open one from now on.
    fn forget(self, conversation: &str) {
        self.generation.update_value(|g| *g += 1);
        if self.log.with_untracked(|l| !l.is_empty()) {
            self.log.set(Vec::new());
        }
        if self.current.with_untracked(|c| c != conversation) {
            self.current.set(conversation.to_string());
        }
        self.more.set(false);
        self.asks
            .update(|a| a.retain(|e| e.conversation_id != conversation));
        self.cursor.set_value(0);
        self.oldest.set_value(0);
    }

    /// Whether work started in `generation` still counts.
    fn is_current(self, generation: u64) -> bool {
        self.generation.get_value() == generation && self.paired_now()
    }

    /// Sends `text`; `sent` runs once it is accepted (the composer clears then, so a busy hub
    /// keeps the typed text).
    pub fn send(self, text: String, sent: impl FnOnce() + 'static) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.paired_now() {
            self.send_request(SendRequest::new(&self.current.get_untracked(), &text), sent);
            return;
        }
        if self.busy.get_untracked() {
            return;
        }
        sent();
        self.busy.set(true);
        self.replies.set(Vec::new());
        self.msgs.update(|m| {
            m.push(Msg {
                from_wren: false,
                text: text.clone(),
                card: None,
            });
            m.push(Msg {
                from_wren: true,
                text: String::new(),
                card: None,
            });
        });
        let args =
            json!({ "message": text, "today": Local::now().date_naive(), "tz": device_tz() });
        spawn_local(async move {
            let r = ipc::stream("wren_chat", &args, move |e: ChatEvent| self.on_event(e)).await;
            match r {
                Ok(s) => self.stream.set_value(Some(s)),
                Err(e) => self.on_event(ChatEvent::Error { message: e }),
            }
        });
    }

    /// Sends a whole request (files, model, tools) to the real Wren; `sent` as in [`Chat::send`].
    pub fn send_request(self, request: SendRequest, sent: impl FnOnce() + 'static) {
        spawn_local(async move {
            let control = request.text.split_whitespace().next() == Some("/access");
            let r = ipc::call::<_, i64>("wren_send", &json!({ "request": request })).await;
            self.kick.set_value(true); // a feed in backoff catches up now
            match r {
                Ok(_) => {
                    sent();
                    if !control {
                        self.state.set(WrenState::Thinking);
                    }
                }
                Err(e) => self.ctx.error(e),
            }
        });
    }

    /// Answers a card. The reply (or the card as someone else answered it) replaces it.
    /// `answering` is set by the caller and cleared here.
    pub fn answer(
        self,
        id: String,
        choice: &'static str,
        text: Option<String>,
        answering: RwSignal<bool>,
    ) {
        spawn_local(async move {
            let args = json!({ "id": id, "choice": choice, "text": text });
            match ipc::call::<_, ApprovalCard>("wren_answer", &args).await {
                Ok(c) => {
                    if answered_elsewhere(choice, &c.state) {
                        self.ctx.error(format!("Already answered: {}", c.state));
                    }
                    if c.state != "pending" {
                        self.asks
                            .update(|l| l.retain(|e| e.card.as_ref().is_none_or(|x| x.id != c.id)));
                    }
                    self.log.update(|l| replace_card(l, c));
                }
                Err(e) => self.ctx.error(e),
            }
            answering.try_set(false); // the box may be gone (its card changed)
        });
    }

    /// Loads the page before the oldest loaded entry; `more` says whether there is another.
    pub fn older(self) {
        if !self.more.get_untracked() || self.loading_older.get_value() {
            return;
        }
        self.loading_older.set_value(true);
        let (g, oldest) = (self.generation.get_value(), self.oldest.get_value());
        let args =
            json!({ "conversation": self.current.get_untracked(), "after": 0, "before": oldest });
        spawn_local(async move {
            let page = ipc::call::<_, Vec<ChatEntry>>("wren_log", &args).await;
            self.loading_older.set_value(false);
            let Ok(page) = page else {
                return; // offline: `connect` asks again
            };
            if !self.is_current(g) {
                // The conversation opened meanwhile may have been refused its own page.
                self.more.notify();
                return;
            }
            // A hub that ignores `before` gives nothing older: stop there.
            let first = page.first().map_or(oldest, |e| e.id).min(oldest);
            self.oldest.set_value(first);
            self.log.update(|l| {
                for e in page.iter().filter(|e| e.id < oldest) {
                    // One that is here already may have had live changes since this page was read.
                    if let Err(i) = l.binary_search_by_key(&e.id, |x| x.id) {
                        l.insert(i, e.clone());
                    }
                }
            });
            self.more.set(page.len() >= PAGE && first < oldest);
        });
    }

    /// Fetches every entry after the cursor (page by page), older ones still open, and older
    /// ones that closed while the feed was down. The first load is the newest page.
    async fn catch_up(self, g: u64) -> Result<(), String> {
        let conversation = self.current.get_untracked();
        let log = |after: i64| json!({ "conversation": conversation, "after": after });
        let mut first = true;
        loop {
            let before = self.cursor.get_value();
            let mut page: Vec<ChatEntry> = ipc::call("wren_log", &log(before)).await?;
            let fresh = before == 0;
            let full = page.len() >= PAGE;
            if std::mem::take(&mut first)
                && let Some(id) = self.log.with_untracked(|l| stale_from(l, before, &page))
            {
                page.extend(ipc::call::<_, Vec<ChatEntry>>("wren_log", &log(id - 1)).await?);
            }
            // Unpaired, paired anew or another conversation opened while waiting.
            if !self.is_current(g) {
                return Ok(());
            }
            if fresh && let Some(e) = page.first() {
                self.oldest.set_value(e.id);
                self.more.set(full);
            }
            // A reply that finished while the feed was down must settle the state too; only the
            // newest entry counts, an older one is not news if a new turn has begun since.
            if let Some(s) = page.last().and_then(settled) {
                self.state.set(s);
            }
            self.log.update(|l| {
                let mut cur = self.cursor.get_value();
                for e in page {
                    merge(l, &mut cur, e);
                }
                self.cursor.set_value(cur);
            });
            if self.cursor.get_value() == before {
                return Ok(());
            }
        }
    }

    /// The live chat: the log after the cursor, then the stream; both again after a break, with
    /// backoff. Stops when unpaired or when another conversation is opened, which starts its own.
    fn connect(self) {
        let g = self.generation.get_value();
        if self.feeding.get_value() == Some(g) {
            return;
        }
        self.feeding.set_value(Some(g));
        spawn_local(async move {
            let mut wait = 1000;
            while self.is_current(g) {
                // The backoff resets only once the stream has carried something.
                let flowed = std::rc::Rc::new(std::cell::Cell::new(false));
                let r = match self.catch_up(g).await {
                    Ok(()) if !self.is_current(g) => break,
                    Ok(()) => {
                        self.feed_err.set(None);
                        self.more.notify(); // an older page may have failed while offline
                        spawn_local(self.refresh(g));
                        let after = json!({
                            "conversation": self.current.get_untracked(),
                            "after": self.cursor.get_value(),
                        });
                        let received = flowed.clone();
                        ipc::stream("wren_stream", &after, move |ev: ChatLive| {
                            received.set(true);
                            self.on_live(g, ev)
                        })
                        .await
                        .map(|_| ())
                    }
                    Err(e) => Err(e),
                };
                if flowed.get() {
                    wait = 1000;
                }
                match r {
                    Ok(()) => break, // a newer stream took over
                    Err(_) if !self.is_current(g) => break,
                    Err(e) => self.feed_err.set(Some(e)),
                }
                // Deleted elsewhere while this phone was away? Then `refresh` leaves it.
                self.refresh(g).await;
                self.nap(wait).await;
                wait = (wait * 2).min(15_000);
            }
            if self.feeding.get_value() == Some(g) {
                self.feeding.set_value(None);
            }
        });
    }

    /// Fetches the list of conversations. Hubs without it answer with an error: no list then.
    async fn refresh(self, g: u64) {
        let Ok(list) = ipc::call0::<Vec<Conversation>>("wren_conversations").await else {
            return;
        };
        if !self.is_current(g) {
            return;
        }
        let down = self.feed_err.with_untracked(Option::is_some);
        let gone = !list
            .iter()
            .any(|c| self.current.with_untracked(|x| *x == c.id));
        self.conversations.set(list);
        if down && !gone {
            self.feed_err.set(None);
        }
        if down && gone {
            self.open(MAIN);
        }
    }

    fn on_live(self, g: u64, ev: ChatLive) {
        if !self.is_current(g) {
            return;
        }
        let of = match &ev {
            ChatLive::Entry(e) => &e.conversation_id,
            ChatLive::Delta {
                conversation_id, ..
            }
            | ChatLive::Tool {
                conversation_id, ..
            }
            | ChatLive::Removed {
                conversation_id, ..
            } => conversation_id,
            ChatLive::Conversation { conversation } => &conversation.id,
        };
        let here = self.current.with_untracked(|c| c == of);
        if let ChatLive::Removed {
            conversation_id,
            ids,
        } = &ev
        {
            self.asks.update(|a| {
                a.retain(|e| {
                    e.conversation_id != *conversation_id
                        || (!ids.is_empty() && !ids.contains(&e.id))
                })
            });
        }
        match &ev {
            ChatLive::Entry(e) => {
                let (id, at) = (&e.conversation_id, &e.created_at);
                self.conversations.update(|l| {
                    let c = l.iter().find(|c| c.id == *id).cloned();
                    if let Some(mut c) = c.filter(|c| c.last_entry_at.as_ref() < Some(at)) {
                        c.last_entry_at = Some(at.clone());
                        put(l, c);
                    }
                });
                if !here {
                    self.asks.update(|a| note_ask(a, e.clone()));
                }
            }
            ChatLive::Conversation { conversation } => {
                self.conversations.update(|l| put(l, conversation.clone()));
                return;
            }
            ChatLive::Removed {
                conversation_id,
                ids,
            } if ids.is_empty() => {
                self.conversations
                    .update(|l| l.retain(|c| c.id != *conversation_id));
                if here {
                    self.open(MAIN);
                }
                return;
            }
            _ => {}
        }
        if !here {
            return;
        }
        match &ev {
            ChatLive::Entry(e) => {
                if let Some(s) = settled(e) {
                    self.state.set(s)
                }
            }
            ChatLive::Delta { .. } => self.state.set(WrenState::Talking),
            ChatLive::Tool { tool, .. } if tool.state == "running" => {
                self.state.set(WrenState::tool(&tool.name))
            }
            _ => {}
        }
        let mut known = true;
        self.log.update(|l| {
            let mut cur = self.cursor.get_value();
            known = apply(l, &mut cur, ev);
            self.cursor.set_value(cur);
        });
        if !known {
            spawn_local(async move {
                let _ = self.catch_up(g).await;
            });
        }
    }

    /// Opens a conversation: loads its newest page and moves the live feed to it.
    pub fn open(self, conversation: &str) {
        if self.current.with_untracked(|c| c == conversation) {
            return;
        }
        if !self.paired_now() {
            // Opened by a notification before the app has read the pairing: `connect` starts here.
            if self.hub.0.with_untracked(Option::is_none) {
                self.current.set(conversation.to_string());
            }
            return;
        }
        self.log.with_untracked(|log| {
            self.asks.update(|a| {
                for e in log.iter().filter(|e| e.card.is_some()) {
                    note_ask(a, e.clone());
                }
            })
        });
        self.forget(conversation);
        self.state.set(WrenState::Idle);
        self.connect();
    }

    fn last(self, f: impl FnOnce(&mut Msg)) {
        self.msgs.update(|m| {
            if let Some(x) = m.last_mut() {
                f(x)
            }
        });
    }

    fn on_event(self, e: ChatEvent) {
        match e {
            ChatEvent::Mood { mood } => self.state.set(mood_state(mood)),
            ChatEvent::Delta { text } => self.last(|m| m.text.push_str(&text)),
            ChatEvent::Card { card } => self.last(|m| m.card = Some(card)),
            ChatEvent::Replies { options } => self.replies.set(options),
            ChatEvent::Done => {
                self.busy.set(false);
                // Asking stays until the user answers; otherwise settle back to idle.
                if self.state.get_untracked() != WrenState::Asking {
                    self.state.set(WrenState::Idle);
                }
            }
            ChatEvent::Error { message } => {
                self.busy.set(false);
                self.state.set(WrenState::Error);
                self.last(|m| m.text = format!("Something went wrong: {message}"));
            }
        }
    }
}

/// For the composer, the messages and the conversation list: packages P2 to P4 call these.
impl Chat {
    /// Starts a conversation and opens it.
    pub fn create(self, new: ConversationNew) {
        spawn_local(async move {
            let args = json!({ "conversation": new });
            match ipc::call::<_, Conversation>("wren_conversation_create", &args).await {
                Ok(c) => {
                    let id = c.id.clone();
                    self.conversations.update(|l| put(l, c));
                    self.open(&id);
                }
                Err(e) => self.ctx.error(e),
            }
        });
    }

    /// Renames or pins a conversation, or picks its model.
    pub fn patch(self, id: String, patch: ConversationPatch) {
        spawn_local(async move {
            let args = json!({ "id": id, "patch": patch });
            match ipc::call::<_, Conversation>("wren_conversation_update", &args).await {
                Ok(c) => self.conversations.update(|l| put(l, c)),
                Err(e) => self.ctx.error(e),
            }
        });
    }

    /// Deletes a conversation; the live feed then says so and leaves it.
    pub fn delete(self, id: String) {
        spawn_local(async move {
            if let Err(e) =
                ipc::call::<_, ()>("wren_conversation_delete", &json!({ "id": id })).await
            {
                self.ctx.error(e);
            }
        });
    }

    /// Stops the reply being written in the open conversation.
    pub fn stop(self) {
        let args = json!({ "conversation": self.current.get_untracked() });
        spawn_local(async move {
            if let Err(e) = ipc::call::<_, bool>("wren_stop", &args).await {
                self.ctx.error(e);
            }
        });
    }

    /// Asks for the last answer again; with `text`, the owner's last message is edited first.
    pub fn regenerate(self, text: Option<String>) {
        let request = RegenerateRequest {
            conversation_id: self.current.get_untracked(),
            text,
            model: None,
            provider: None,
            effort: None,
        };
        spawn_local(async move {
            match ipc::call::<_, i64>("wren_regenerate", &json!({ "request": request })).await {
                Ok(_) => self.state.set(WrenState::Thinking),
                Err(e) => self.ctx.error(e),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{card, entry};
    use super::*;

    #[test]
    fn a_reply_found_by_catch_up_settles_the_state() {
        let mut wren = entry(5, "wren", "Done.", None);
        assert_eq!(settled(&wren), Some(WrenState::Idle));
        wren.done = false;
        assert_eq!(settled(&wren), None); // still being written
        assert_eq!(settled(&entry(4, "owner", "hi", None)), None);
        assert_eq!(
            settled(&entry(6, "error", "no", None)),
            Some(WrenState::Error)
        );
    }
    use pulse_types::ToolCall;

    #[test]
    fn merge_keeps_max_cursor_and_replaces_by_id() {
        let mut log = Vec::new();
        let mut cur = 0;
        for id in [1, 2, 5] {
            assert!(apply(
                &mut log,
                &mut cur,
                ChatLive::Entry(entry(id, "owner", "x", None))
            ));
        }
        assert_eq!(cur, 5);
        // A replayed older open entry: replaced in place, cursor stays.
        assert!(apply(
            &mut log,
            &mut cur,
            ChatLive::Entry(entry(2, "card", "c", Some(card("plan", "approved", &[]))))
        ));
        // An unseen older one goes in id order.
        assert!(apply(
            &mut log,
            &mut cur,
            ChatLive::Entry(entry(3, "wren", "", None))
        ));
        assert_eq!(cur, 5);
        assert_eq!(log.iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2, 3, 5]);
        assert_eq!(log[1].card.as_ref().unwrap().state, "approved");
        // Deltas append; an unknown id asks for the log.
        assert!(apply(
            &mut log,
            &mut cur,
            ChatLive::Delta {
                id: 3,
                text: "hi".into(),
                conversation_id: "main".into()
            }
        ));
        assert!(apply(
            &mut log,
            &mut cur,
            ChatLive::Delta {
                id: 3,
                text: "!".into(),
                conversation_id: "main".into()
            }
        ));
        assert_eq!(log[2].text, "hi!");
        assert!(!apply(
            &mut log,
            &mut cur,
            ChatLive::Delta {
                id: 9,
                text: "?".into(),
                conversation_id: "main".into()
            }
        ));

        // An answer's card replaces the card wherever it is shown.
        replace_card(&mut log, card("plan", "denied", &[]));
        assert_eq!(log[1].card.as_ref().unwrap().state, "denied");
    }

    #[test]
    fn reconnect_refetches_entries_that_closed_meanwhile() {
        let mut wren = entry(4, "wren", "half", None);
        wren.done = false;
        let log = vec![
            entry(2, "card", "", Some(card("plan", "pending", &[]))),
            entry(3, "card", "", Some(card("plan", "denied", &[]))),
            wren.clone(),
        ];
        // Nothing came back for 2 or 4 (both closed on the hub): refetch from 2.
        assert_eq!(
            stale_from(&log, 4, &[entry(5, "owner", "x", None)]),
            Some(2)
        );
        // The hub replayed card 2 (still open); only the reply is stale.
        let replayed = [entry(2, "card", "", Some(card("plan", "pending", &[])))];
        assert_eq!(stale_from(&log, 4, &replayed), Some(4));
        // Everything open came back: nothing to fetch.
        assert_eq!(stale_from(&log, 4, &[replayed[0].clone(), wren]), None);
    }

    #[test]
    fn answer_from_elsewhere_is_noticed() {
        assert!(!answered_elsewhere("approve", "running"));
        assert!(!answered_elsewhere("approve", "done"));
        assert!(!answered_elsewhere("deny", "denied"));
        assert!(!answered_elsewhere("detail", "detail"));
        assert!(!answered_elsewhere("approve", "pending")); // Hermes failed: answer again
        assert!(answered_elsewhere("approve", "denied"));
        assert!(answered_elsewhere("deny", "running"));
        assert!(answered_elsewhere("detail", "expired"));
    }

    #[test]
    fn waiting_only_for_pending_hermes_prompts() {
        let mut log = vec![entry(1, "card", "", Some(card("plan", "pending", &[])))];
        assert!(!waiting(&log));
        log.push(entry(
            2,
            "card",
            "",
            Some(card("hermes_clarify", "pending", &[])),
        ));
        assert!(waiting(&log));
        log[1].card.as_mut().unwrap().state = "detail".into();
        assert!(!waiting(&log));
        log.push(entry(
            3,
            "card",
            "",
            Some(card("hermes_approval", "pending", &["ls"])),
        ));
        assert!(waiting(&log));
    }

    #[test]
    fn tools_and_removals_change_their_entry() {
        let mut log = vec![entry(1, "owner", "x", None), entry(2, "wren", "", None)];
        let mut cur = 2;
        let tool = |entry_id, state: &str| ChatLive::Tool {
            conversation_id: MAIN.into(),
            entry_id,
            tool: ToolCall {
                call_id: "t".into(),
                name: "web".into(),
                preview: String::new(),
                state: state.into(),
                started_at: "t".into(),
                ended_at: None,
                result: None,
            },
        };
        assert!(apply(&mut log, &mut cur, tool(2, "running")));
        assert!(apply(&mut log, &mut cur, tool(2, "done")));
        assert!(!apply(&mut log, &mut cur, tool(9, "running")));
        assert_eq!(log[1].tools.len(), 1);
        assert_eq!(log[1].tools[0].state, "done");
        let gone = ChatLive::Removed {
            conversation_id: MAIN.into(),
            ids: vec![2],
        };
        assert!(apply(&mut log, &mut cur, gone));
        assert_eq!((log.len(), cur), (1, 2));
    }

    #[test]
    fn cards_elsewhere_are_kept_until_answered() {
        let mut asks = Vec::new();
        note_ask(&mut asks, entry(4, "wren", "hi", None));
        note_ask(
            &mut asks,
            entry(5, "card", "", Some(card("plan", "pending", &[]))),
        );
        assert_eq!(asks.len(), 1);
        note_ask(
            &mut asks,
            entry(5, "card", "", Some(card("plan", "denied", &[]))),
        );
        assert!(asks.is_empty());
    }

    #[test]
    fn conversations_keep_the_hubs_order() {
        let c = |id: &str, pinned: Option<&str>, last: Option<&str>| Conversation {
            id: id.into(),
            title: String::new(),
            kind: "chat".into(),
            model: None,
            provider: None,
            effort: None,
            pinned_at: pinned.map(Into::into),
            last_entry_at: last.map(Into::into),
            created_at: "2".into(),
        };
        let mut l = Vec::new();
        for x in [
            c("old", None, Some("1")),
            c("new", None, None),
            c("pin", Some("0"), Some("0")),
            c("old", None, Some("3")),
        ] {
            put(&mut l, x);
        }
        let ids: Vec<_> = l.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["pin", "old", "new"]);
    }
}
