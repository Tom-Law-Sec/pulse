//! In-app navigation stack tied to the Android back gesture.
//! Wry's activity calls `WebView.goBack()` while the WebView can go back. We keep one history
//! entry per open level (pushed screen or sheet), always pushed from a user action: Chromium
//! skips entries added without a user gesture, so nothing is re-pushed inside `popstate`.
//! System back pops one entry and `popstate` closes the top level; closing in-app rewinds
//! history with `go(-n)`. With nothing open there are no entries, so back leaves the app.

use leptos::prelude::*;
use wasm_bindgen::JsValue;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Today,
    /// Chat with Wren.
    Chat,
    /// Developer: Wren sprites by state, for approval.
    WrenSprites,
    Habits,
    Health,
    Finance,
    Notes,
    Settings,
    Developer,
    StyleGuide,
    HabitDetail(String),
    /// `None` = new habit.
    HabitEdit(Option<String>),
    /// Note editor/viewer: (`None` = new note, entity to link the new note to).
    Note(Option<String>, Option<(pulse_types::EntityKind, String)>),
    /// Transaction editor (`None` = new).
    TxEdit(Option<String>),
    /// Mapping + preview for the CSV picked last.
    CsvImport,
    FinanceRules,
    /// Add food to a day and meal slot.
    FoodAdd(chrono::NaiveDate, pulse_types::MealSlot),
    /// Workouts hub: programs, history, library, import.
    Workouts,
    ProgramPaste,
    /// Optional paired chat attachment id and display name. No file contents in history.
    ProgrammeImport(Option<(String, String)>),
    Program(String),
    /// Session logger / finished workout.
    Workout(String),
    /// Exercise library; `Some(workout)` = pick one to add to that workout.
    Exercises(Option<String>),
    Exercise(String),
    GbImport,
    Calendar,
    Education,
    /// Event editor: (`None` = new event, day to start on).
    EventEdit(Option<String>, Option<chrono::NaiveDate>),
    CaldavSettings,
    SyncLog,
    /// Wren hub: pairing, sync status, conflict log.
    Hub,
    Licences,
}

impl Screen {
    /// Sections listed in the sidebar.
    pub fn is_root(&self) -> bool {
        matches!(
            self,
            Screen::Today
                | Screen::Chat
                | Screen::Habits
                | Screen::Health
                | Screen::Workouts
                | Screen::Finance
                | Screen::Notes
                | Screen::Calendar
                | Screen::Settings
        )
    }
}

#[derive(Clone, Copy)]
pub struct Nav {
    stack: RwSignal<Vec<Screen>>,
    overlays: StoredValue<Vec<RwSignal<bool>>>,
    /// History entries we pushed and haven't consumed.
    entries: StoredValue<usize>,
    /// `popstate` events caused by our own `go(-n)`, to ignore.
    skip: StoredValue<usize>,
}

fn history() -> Option<web_sys::History> {
    window().history().ok()
}

impl Nav {
    pub fn install() -> Nav {
        let nav = Nav {
            stack: RwSignal::new(vec![Screen::Today]),
            overlays: StoredValue::new(Vec::new()),
            entries: StoredValue::new(0),
            skip: StoredValue::new(0),
        };
        let handle = window_event_listener(leptos::ev::popstate, move |_| nav.on_pop());
        on_cleanup(move || handle.remove());
        provide_context(nav);
        nav
    }

    pub fn current(&self) -> Screen {
        self.stack
            .with(|s| s.last().cloned().unwrap_or(Screen::Today))
    }

    /// A section's own top screen (the sidebar button shows instead of Back).
    pub fn at_section_root(&self) -> bool {
        self.stack
            .with(|s| s.len() <= 2 && s.last().is_some_and(Screen::is_root))
    }

    /// The sidebar section the current screen belongs to: the one opened from Today.
    pub fn section(&self) -> Screen {
        self.stack
            .with(|s| s.get(1).filter(|x| x.is_root()).cloned())
            .unwrap_or(Screen::Today)
    }

    pub fn push(&self, s: Screen) {
        self.stack.update(|st| st.push(s));
        self.sync();
    }

    /// Replace the top screen (e.g. after saving a new habit, show its detail).
    pub fn replace(&self, s: Screen) {
        self.stack.update(|st| {
            st.pop();
            st.push(s);
        });
    }

    /// Sidebar: Today is home; other sections sit one level above it.
    pub fn tab(&self, s: Screen) {
        self.close_overlays();
        let st = if s == Screen::Today {
            vec![Screen::Today]
        } else {
            vec![Screen::Today, s]
        };
        self.stack.set(st);
        self.sync();
    }

    /// In-app back arrow / after an action: close the top level now, then rewind history.
    pub fn back(&self) {
        self.pop_one();
        self.sync();
    }

    pub fn register_overlay(&self, open: RwSignal<bool>) {
        self.overlays.update_value(|o| {
            if !o.contains(&open) {
                o.push(open)
            }
        });
        self.sync();
    }

    pub fn unregister_overlay(&self, open: RwSignal<bool>) {
        self.overlays.update_value(|o| o.retain(|x| *x != open));
        self.sync();
    }

    fn close_overlays(&self) {
        for o in self
            .overlays
            .try_update_value(std::mem::take)
            .unwrap_or_default()
        {
            o.set(false);
        }
    }

    fn depth(&self) -> usize {
        self.stack.with_untracked(|s| s.len().saturating_sub(1))
            + self.overlays.with_value(|o| o.len())
    }

    /// Close the top open sheet (skipping ones already closed), else pop a screen.
    fn pop_one(&self) {
        while let Some(o) = self.overlays.try_update_value(|o| o.pop()).flatten() {
            if o.get_untracked() {
                o.set(false);
                return;
            }
        }
        if self.stack.with_untracked(|s| s.len() > 1) {
            self.stack.update(|s| {
                s.pop();
            });
        }
    }

    fn on_pop(&self) {
        if self.skip.get_value() > 0 {
            self.skip.update_value(|n| *n -= 1);
            return;
        }
        self.entries.update_value(|n| *n = n.saturating_sub(1));
        self.pop_one();
        self.sync();
    }

    /// Make our history entries match the open depth.
    fn sync(&self) {
        let (want, have) = (self.depth(), self.entries.get_value());
        let Some(h) = history() else { return };
        if want > have {
            for _ in have..want {
                if h.push_state_with_url(&JsValue::NULL, "", None).is_err() {
                    return;
                }
                self.entries.update_value(|n| *n += 1);
            }
        } else if want < have {
            self.entries.set_value(want);
            self.skip.update_value(|n| *n += 1);
            let _ = h.go_with_delta(-((have - want) as i32));
        }
    }
}

pub fn use_nav() -> Nav {
    expect_context::<Nav>()
}
