//! Talking to Wren and hearing Wren, through `voice_listen` and `voice_say`. Package P4.
//! The phone records and plays (`voice_cmd.rs`, `WrenVoice.kt`); this file only asks and shows.

use super::cards::{ApprovalBox, from_plugin};
use super::messages::body::Markdown;
use super::state::{Chat, use_chat};
use crate::components::*;
use crate::habits_ui::Ctx;
use crate::ipc;
use crate::wren::{Wren, WrenState};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_icons::Icon;
use pulse_types::{ChatEntry, SendRequest, VoiceEvent};
use serde_json::json;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::LazyLock;

/// What the microphone or speaker is used for. The number tells one use from the next, so a
/// finished one doesn't end its successor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Use {
    Nothing,
    Dictating(u32),
    Reading(u32),
    HandsFree(u32),
}

/// Shared by the button, the messages and the overlay, which only meet in `chat/mod.rs`.
static USE: LazyLock<ArcRwSignal<Use>> = LazyLock::new(|| ArcRwSignal::new(Use::Nothing));

pub(super) fn activity() -> Option<WrenState> {
    match USE.get() {
        Use::Dictating(_) => Some(WrenState::Listening),
        Use::Reading(_) => Some(WrenState::Talking),
        _ => None,
    }
}

fn new_id() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

/// Frees the microphone or speaker, unless something newer has it.
fn done_with(mine: Use) {
    if USE.get_untracked() == mine {
        USE.set(Use::Nothing);
    }
}

async fn sleep_ms(ms: i32) {
    let p = js_sys::Promise::new(&mut |done, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&done, ms);
    });
    let _ = wasm_bindgen_futures::JsFuture::from(p).await;
}

/// Tells the phone something; there is nothing to do about a failure (it had already stopped).
fn tell(cmd: &'static str) {
    spawn_local(async move {
        let _ = ipc::call0::<()>(cmd).await;
    });
}

/// Listens once. `None`: cancelled, or (hands-free) minutes of silence.
async fn listen(
    hands_free: bool,
    on_event: impl Fn(&VoiceEvent) + 'static,
) -> Result<Option<String>, String> {
    let got = Rc::new(RefCell::new((None, false)));
    let g = got.clone();
    let args = json!({ "hands_free": hands_free });
    let stream = ipc::stream("voice_listen", &args, move |e: VoiceEvent| {
        on_event(&e);
        match e {
            VoiceEvent::Text { text } => g.borrow_mut().0 = Some(text),
            VoiceEvent::Done => g.borrow_mut().1 = true,
            _ => {}
        }
    })
    .await?;
    // The last events may come just after the command's own reply.
    for _ in 0..100 {
        if got.borrow().1 {
            break;
        }
        sleep_ms(20).await;
    }
    drop(stream);
    Ok(got.borrow_mut().0.take())
}

/// What the owner sees of a recording.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ear {
    /// The microphone isn't on yet.
    Starting,
    On,
    Transcribing,
}

/// The unmistakable sign that the microphone is on, with how loud it hears.
#[component]
fn Recording(ear: RwSignal<Ear>, level: RwSignal<f32>) -> impl IntoView {
    view! {
        <p class="rec" class:on=move || ear.get() == Ear::On role="status">
            <span class="rec-dot" aria-hidden="true"></span>
            {move || match ear.get() {
                Ear::Starting => "Starting the microphone…",
                Ear::On => "Microphone on",
                Ear::Transcribing => "Turning speech into text…",
            }}
        </p>
        <div class="rec-level" aria-hidden="true">
            <div style:transform=move || format!("scaleX({:.2})", if ear.get() == Ear::On { level.get() } else { 0.0 })></div>
        </div>
    }
}

/// Updates the two signals of [`Recording`]; they may be gone by then.
fn show_ear(ear: RwSignal<Ear>, level: RwSignal<f32>) -> impl Fn(&VoiceEvent) + 'static {
    move |e| match e {
        VoiceEvent::Level { value } => {
            if ear.try_get_untracked() == Some(Ear::Starting) {
                ear.try_set(Ear::On);
            }
            level.try_set(*value);
        }
        VoiceEvent::Transcribing => {
            ear.try_set(Ear::Transcribing);
        }
        _ => {}
    }
}

/// Dictated words go after what is already written.
fn append(draft: &mut String, words: &str) {
    if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
        draft.push(' ');
    }
    draft.push_str(words.trim());
}

/// Speak instead of typing (the words go into `Chat::draft`, to be read over and sent), and the
/// way into hands-free.
#[component]
pub fn MicButton() -> impl IntoView {
    let chat = use_chat();
    let ctx = expect_context::<Ctx>();
    let now = USE.clone();
    let dictating = Memo::new(move |_| matches!(now.get(), Use::Dictating(_)));
    let ear = RwSignal::new(Ear::Starting);
    let level = RwSignal::new(0.0);
    let start = move || {
        if matches!(USE.get_untracked(), Use::Dictating(_) | Use::HandsFree(_)) {
            return;
        }
        let mine = Use::Dictating(new_id());
        USE.set(mine);
        ear.set(Ear::Starting);
        level.set(0.0);
        spawn_local(async move {
            let r = listen(false, show_ear(ear, level)).await;
            // Cancelled, or replaced by something else: the words are not wanted.
            if USE.get_untracked() != mine {
                return;
            }
            USE.set(Use::Nothing);
            match r {
                Ok(Some(words)) => {
                    chat.draft.update(|d| append(d, &words));
                }
                Ok(None) => {}
                Err(e) => ctx.error(e),
            }
        });
    };
    let cancel = move || {
        if matches!(USE.get_untracked(), Use::Dictating(_)) {
            USE.set(Use::Nothing);
            tell("voice_cancel");
        }
    };
    on_cleanup(cancel);
    view! {
        <Show when=move || chat.paired()>
            <IconButton icon=icondata::LuMic label="Dictate" on_click=Callback::new(move |_| start())/>
            <IconButton icon=icondata::LuAudioLines label="Talk hands-free"
                on_click=Callback::new(move |_| USE.set(Use::HandsFree(new_id())))/>
        </Show>
        <Show when=move || dictating.get()>
            <div class="dictation" role="group" aria-label="Dictation">
                <IconButton icon=icondata::LuX label="Cancel dictation" on_click=Callback::new(move |_| cancel())/>
                <div class="grow"><Recording ear=ear level=level/></div>
                <Show when=move || ear.get() == Ear::On>
                    <IconButton icon=icondata::LuCheck label="Finish dictation" on_click=Callback::new(move |_| tell("voice_finish"))/>
                </Show>
            </div>
        </Show>
    }
}

/// Reads one finished reply aloud: play, pause and stop. Starting one ends any other.
#[component]
pub fn ReadAloud(text: String) -> impl IntoView {
    let ctx = expect_context::<Ctx>();
    let text = StoredValue::new(text);
    let mine = Use::Reading(new_id());
    let now = USE.clone();
    let on = Memo::new(move |_| now.get() == mine);
    let paused = RwSignal::new(false);
    let play = move || {
        // Not over the owner's own words.
        if matches!(USE.get_untracked(), Use::Dictating(_) | Use::HandsFree(_)) {
            return;
        }
        USE.set(mine);
        paused.set(false);
        let args = json!({ "text": text.get_value() });
        spawn_local(async move {
            if let Err(e) = ipc::call::<_, bool>("voice_say", &args).await {
                ctx.error(e);
            }
            done_with(mine);
        });
    };
    let pause = move |hold: bool| {
        spawn_local(async move {
            match ipc::call::<_, ()>("voice_hush", &json!({ "pause": hold })).await {
                Ok(()) => {
                    paused.try_set(hold);
                }
                Err(e) => ctx.error(e),
            }
        });
    };
    let stop = move || {
        if USE.get_untracked() == mine {
            USE.set(Use::Nothing);
            tell("voice_hush");
        }
    };
    on_cleanup(stop);
    let button =
        |icon, label, f: Callback<()>| view! { <IconButton icon=icon label=label on_click=f/> };
    view! {
        <div class="read-aloud" class:on=on>
            {move || match (on.get(), paused.get()) {
                (false, _) => button(icondata::LuVolume2, "Read aloud", Callback::new(move |_| play())),
                (true, false) => button(icondata::LuPause, "Pause reading", Callback::new(move |_| pause(true))),
                (true, true) => button(icondata::LuPlay, "Go on reading", Callback::new(move |_| pause(false))),
            }}
            {move || on.get().then(|| button(icondata::LuSquare, "Stop reading", Callback::new(move |_| stop())))}
        </div>
    }
}

/// Where the hands-free conversation is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Listening,
    Waiting,
    Speaking,
}

/// What to do next while Wren answers the message `owner`.
#[derive(Debug, PartialEq)]
enum Next {
    /// Read this entry out.
    Say(i64, String),
    /// A card needs the owner's finger: its id, and whether it is a question to answer.
    Ask(String, bool),
    Wait,
    /// The answer is complete and has been said.
    Over,
}

fn pending(e: &ChatEntry) -> bool {
    e.card.as_ref().is_some_and(|c| c.state == "pending")
}

/// `said` holds the entries and `asked` the cards that were already read out.
fn next(log: &[ChatEntry], owner: i64, said: &HashSet<i64>, asked: &HashSet<String>) -> Next {
    let mut over = false;
    for e in log.iter().filter(|e| e.id > owner) {
        match (e.role.as_str(), &e.card) {
            ("wren" | "error", _) => {
                if e.done && !e.text.trim().is_empty() && !said.contains(&e.id) {
                    return Next::Say(e.id, e.text.clone());
                }
                over = e.done;
            }
            (_, Some(c)) => {
                if pending(e) && !asked.contains(&c.id) {
                    return Next::Ask(c.id.clone(), c.kind == "hermes_clarify");
                }
                // Wren's run waits for these, and goes on after them. A plan doesn't hold it up.
                if c.kind.starts_with("hermes_") {
                    over = false;
                }
            }
            _ => {}
        }
    }
    if over { Next::Over } else { Next::Wait }
}

/// The signals of the overlay.
#[derive(Clone, Copy)]
struct Talk {
    phase: RwSignal<Phase>,
    ear: RwSignal<Ear>,
    level: RwSignal<f32>,
    /// The owner's last words, and Wren's.
    heard: RwSignal<String>,
    answer: RwSignal<String>,
    /// The owner tapped: stop speaking or waiting, and listen.
    skip: RwSignal<bool>,
}

/// A turn that takes longer ends the mode; the answer still arrives in the chat.
const PATIENCE_MS: i32 = 10 * 60 * 1000;
const POLL_MS: i32 = 250;

impl Talk {
    /// The conversation, until the owner ends it. `Err`: why it ended by itself.
    async fn run(self, chat: Chat, mine: Use) -> Result<(), String> {
        let alive = move || USE.get_untracked() == mine;
        while alive() {
            self.phase.set(Phase::Listening);
            self.ear.set(Ear::Starting);
            self.level.set(0.0);
            let Some(words) = listen(true, show_ear(self.ear, self.level)).await? else {
                return match alive() {
                    true => Err("Nobody spoke for a few minutes, so hands-free ended.".into()),
                    false => Ok(()),
                };
            };
            if !alive() {
                return Ok(());
            }
            self.heard.set(words.clone());
            self.answer.set(String::new());
            self.skip.set(false);
            self.phase.set(Phase::Waiting);
            let conversation = chat.current.get_untracked();
            let request = json!({ "request": SendRequest::new(&conversation, &words) });
            let owner: i64 = ipc::call("wren_send", &request).await?;
            self.answer(chat, &conversation, owner, alive).await?;
        }
        Ok(())
    }

    async fn answer(
        self,
        chat: Chat,
        conversation: &str,
        owner: i64,
        alive: impl Fn() -> bool,
    ) -> Result<(), String> {
        let (mut said, mut asked) = (HashSet::new(), HashSet::new());
        let mut waited = 0;
        while alive() {
            if chat.current.with_untracked(|c| c != conversation) {
                return Err("Another conversation was opened, so hands-free ended.".into());
            }
            let todo = chat
                .log
                .with_untracked(|log| next(log, owner, &said, &asked));
            let text = match todo {
                Next::Over => return Ok(()),
                Next::Wait if self.skip.get_untracked() => return Ok(()),
                Next::Wait if waited >= PATIENCE_MS => {
                    return Err(
                        "Wren is taking long, so hands-free ended. The answer will be in the chat."
                            .into(),
                    );
                }
                Next::Wait => {
                    self.phase.set(Phase::Waiting);
                    sleep_ms(POLL_MS).await;
                    waited += POLL_MS;
                    continue;
                }
                Next::Say(id, text) => {
                    said.insert(id);
                    self.answer.set(text.clone());
                    text
                }
                // Never answered by voice: only the buttons on the card do that.
                Next::Ask(id, question) => {
                    asked.insert(id);
                    match question {
                        true => "Wren has a question for you. It is on the screen.",
                        false => "Something is waiting for your approval. Please look at the screen, and approve or deny it there.",
                    }
                    .to_string()
                }
            };
            self.phase.set(Phase::Speaking);
            let whole: bool = ipc::call("voice_say", &json!({ "text": text })).await?;
            if !whole && alive() && !self.skip.get_untracked() {
                return Err("Something else needed the sound, so hands-free ended.".into());
            }
        }
        Ok(())
    }

    /// The big button: send what was said, or stop Wren and listen.
    fn tap(self) {
        match self.phase.get_untracked() {
            Phase::Listening => tell("voice_finish"),
            Phase::Waiting => self.skip.set(true),
            Phase::Speaking => {
                self.skip.set(true);
                tell("voice_hush");
            }
        }
    }
}

/// Starts hands-free, as its button does (a widget's voice button).
pub fn hands_free() {
    USE.set(Use::HandsFree(new_id()));
}

/// The hands-free overlay: it listens, sends, reads the answer out and listens again.
#[component]
pub fn VoiceMode() -> impl IntoView {
    let chat = use_chat();
    let ctx = expect_context::<Ctx>();
    let t = Talk {
        phase: RwSignal::new(Phase::Listening),
        ear: RwSignal::new(Ear::Starting),
        level: RwSignal::new(0.0),
        heard: RwSignal::new(String::new()),
        answer: RwSignal::new(String::new()),
        skip: RwSignal::new(false),
    };
    let open = RwSignal::new(false);
    back_closes(open);
    let end = move || {
        if matches!(USE.get_untracked(), Use::HandsFree(_)) {
            USE.set(Use::Nothing);
        }
        // Both: no more speech, and the microphone, the screen and the sound are let go.
        tell("voice_hush");
        tell("voice_cancel");
    };
    let now = USE.clone();
    Effect::new(move |_| {
        let mine = now.get();
        if !matches!(mine, Use::HandsFree(_)) {
            open.set(false);
            return;
        }
        open.set(true);
        t.heard.set(String::new());
        t.answer.set(String::new());
        spawn_local(async move {
            let r = t.run(chat, mine).await;
            if USE.get_untracked() == mine {
                end();
                if let Err(e) = r {
                    ctx.error(e);
                }
            }
        });
    });
    // Closed with the back gesture.
    Effect::new(move |was: Option<bool>| {
        let is = open.get();
        if was == Some(true) && !is && matches!(USE.get_untracked(), Use::HandsFree(_)) {
            end();
        }
        is
    });
    // Another app or the lock screen. While the microphone starts, the system's permission
    // question may be what hides the page; the phone refuses to record off screen anyway.
    let hidden = window_event_listener_untyped("visibilitychange", move |_| {
        let starting =
            t.phase.get_untracked() == Phase::Listening && t.ear.get_untracked() == Ear::Starting;
        let hidden = js_sys::Reflect::get(&document(), &"hidden".into());
        if open.get_untracked() && !starting && hidden.is_ok_and(|h| h.is_truthy()) {
            end();
        }
    });
    on_cleanup(move || {
        hidden.remove();
        if matches!(USE.get_untracked(), Use::HandsFree(_)) {
            end();
        }
    });

    let mood = Signal::derive(move || match t.phase.get() {
        Phase::Listening => WrenState::Listening,
        Phase::Waiting => match chat.state.get() {
            WrenState::Idle | WrenState::Talking => WrenState::Thinking,
            state => state,
        },
        Phase::Speaking => WrenState::Talking,
    });
    // The newest card that waits; a memo, so a streaming answer doesn't redraw it.
    let card = Memo::new(move |_| {
        chat.log
            .with(|l| l.iter().rev().find(|e| pending(e)).cloned())
    });
    let on = move || t.phase.get() == Phase::Listening;
    view! {
        <Show when=move || open.get()>
            <div class="hands-free" role="dialog" aria-modal="true" aria-label="Talking with Wren">
                <div class="hands-free-top">
                    <Wren state=mood size=120 label=true/>
                    <Show when=on fallback=move || view! {
                        <p class="rec" role="status">
                            {move || match t.phase.get() {
                                Phase::Speaking => "Wren is speaking. Microphone off",
                                _ => "Waiting for Wren. Microphone off",
                            }}
                        </p>
                    }>
                        <Recording ear=t.ear level=t.level/>
                    </Show>
                </div>
                <div class="hands-free-said">
                    {move || Some(t.heard.get()).filter(|s| !s.is_empty()).map(|s| view! { <p class="muted">{format!("You: {s}")}</p> })}
                    {move || card.get().and_then(|e| e.card.clone().map(|c| (e.text, c))).map(|(text, c)| {
                        let text = Some(text).filter(|t| !t.is_empty() && *t != c.summary);
                        let (about, why) = if from_plugin(&c) { (text, None) } else { (None, text) };
                        view! {
                            {why.map(|w| view! { <p class="card-why">{w}</p> })}
                            <ApprovalBox card=c about=about/>
                        }
                    })}
                    // Rendered like the chat does, not as Markdown source.
                    {move || Some(t.answer.get()).filter(|s| !s.is_empty()).map(|s| view! {
                        <div class="hands-free-answer"><Markdown text=s done=true drawn=Callback::new(|_| ())/></div>
                    })}
                </div>
                <div class="hands-free-actions">
                    <Button on_click=Callback::new(move |_| t.tap())>
                        {move || match t.phase.get() {
                            Phase::Listening => "Send now",
                            Phase::Waiting => "Don't wait, listen",
                            Phase::Speaking => "Interrupt",
                        }}
                    </Button>
                    <Button variant=Variant::Secondary on_click=Callback::new(move |_| end())>
                        <Icon icon=icondata::LuX/>"End"
                    </Button>
                </div>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{card, entry};
    use super::*;

    fn set<T: Clone + Eq + std::hash::Hash>(v: &[T]) -> HashSet<T> {
        v.iter().cloned().collect()
    }

    #[test]
    fn dictation_goes_after_the_draft() {
        for (draft, want) in [("", "hi"), ("Buy", "Buy hi"), ("Buy ", "Buy hi")] {
            let mut d = draft.to_string();
            append(&mut d, " hi ");
            assert_eq!(d, want);
        }
    }

    #[test]
    fn an_answer_is_said_once_and_then_it_is_over() {
        let none = HashSet::new();
        let mut log = vec![
            entry(1, "wren", "older", None),
            entry(2, "owner", "q", None),
        ];
        assert_eq!(next(&log, 2, &set(&[]), &none), Next::Wait);
        log.push(entry(3, "wren", "half", None));
        log[2].done = false;
        assert_eq!(next(&log, 2, &set(&[]), &none), Next::Wait);
        log[2].done = true;
        assert_eq!(next(&log, 2, &set(&[]), &none), Next::Say(3, "half".into()));
        assert_eq!(next(&log, 2, &set(&[3]), &none), Next::Over);
        // A failed turn is said too.
        log.push(entry(4, "error", "It broke", None));
        assert_eq!(
            next(&log, 2, &set(&[3]), &none),
            Next::Say(4, "It broke".into())
        );
        // Only a picture: nothing to say, but an answer.
        let log = [entry(3, "wren", "", None)];
        assert_eq!(next(&log, 2, &set(&[]), &none), Next::Over);
    }

    #[test]
    fn a_card_is_announced_once_and_holds_the_turn() {
        let ask = |state| {
            entry(
                4,
                "card",
                "why",
                Some(card("hermes_approval", state, &["ls"])),
            )
        };
        let mut log = vec![entry(3, "wren", "Let me look.", None), ask("pending")];
        let said = set(&[3]);
        let asked = set(&["a1".to_string()]);
        assert_eq!(
            next(&log, 2, &said, &HashSet::new()),
            Next::Ask("a1".into(), false)
        );
        assert_eq!(next(&log, 2, &said, &asked), Next::Wait);
        // Approved: the rest of the answer is still to come.
        log[1] = ask("done");
        assert_eq!(next(&log, 2, &said, &asked), Next::Wait);
        log.push(entry(5, "wren", "Done.", None));
        assert_eq!(next(&log, 2, &said, &asked), Next::Say(5, "Done.".into()));
        assert_eq!(next(&log, 2, &set(&[3, 5]), &asked), Next::Over);
        // A plan is announced but doesn't hold up the conversation.
        let plan = entry(4, "card", "", Some(card("plan", "pending", &["ls"])));
        let log = [entry(3, "wren", "See the plan.", None), plan];
        assert_eq!(
            next(&log, 2, &said, &HashSet::new()),
            Next::Ask("a1".into(), false)
        );
        assert_eq!(next(&log, 2, &said, &asked), Next::Over);
        // A card from before this message isn't announced again.
        assert_eq!(next(&log, 4, &said, &HashSet::new()), Next::Wait);
    }
}
