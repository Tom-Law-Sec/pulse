//! Wren is an articulated SVG robin. Motion follows real chat and voice events.
use leptos::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WrenState {
    Idle,
    /// The user is typing to Wren.
    Listening,
    Thinking,
    /// Reply streaming in.
    Talking,
    /// Task done, celebrating.
    Happy,
    /// Reading the user's data.
    Reading,
    /// Memory lookup.
    Remembering,
    Saving,
    /// Tool call or search.
    Searching,
    /// Wren asks the user something.
    Asking,
    Alert,
    Offline,
    Error,
}

impl WrenState {
    pub const ALL: [WrenState; 13] = [
        WrenState::Idle,
        WrenState::Offline,
        WrenState::Thinking,
        WrenState::Talking,
        WrenState::Happy,
        WrenState::Reading,
        WrenState::Remembering,
        WrenState::Saving,
        WrenState::Searching,
        WrenState::Listening,
        WrenState::Asking,
        WrenState::Alert,
        WrenState::Error,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Ready",
            Self::Listening => "Listening",
            Self::Thinking => "Thinking",
            Self::Talking => "Responding",
            Self::Happy => "Done",
            Self::Reading => "Reading",
            Self::Remembering => "Recalling",
            Self::Saving => "Saving to memory",
            Self::Searching => "Using tools",
            Self::Asking => "Waiting for you",
            Self::Alert => "Alert",
            Self::Offline => "Offline",
            Self::Error => "Interrupted",
        }
    }

    pub fn tool(name: &str) -> Self {
        let n = name.to_ascii_lowercase();
        if n.contains("memory_store") || n.contains("memory_save") {
            Self::Saving
        } else if n.contains("memory") {
            Self::Remembering
        } else if ["query", "read", "list", "get_", "fetch"]
            .iter()
            .any(|k| n.contains(k))
        {
            Self::Reading
        } else {
            Self::Searching
        }
    }
}

/// The sprite. `size` in CSS px. Decorative unless `label` is set, since screens say the
/// state in words too.
#[component]
pub fn Wren(
    #[prop(into)] state: Signal<WrenState>,
    #[prop(default = 96)] size: u32,
    #[prop(optional)] label: bool,
) -> impl IntoView {
    let look = Memo::new(move |_| state.get());
    let px = format!("{size}px");
    view! {
        <span class="wren" style:width=px.clone() style:height=px
            role=label.then_some("img") aria-label=move || label.then(|| format!("Wren: {}",look.get().label()))
            aria-hidden=(!label).then_some("true")>
            <svg viewBox="0 0 100 100" class=move || format!("robin {:?}",look.get())>
                <ellipse cx="49" cy="89" rx="31" ry="3" fill="currentColor" opacity=".12"/>
                <path d="M43 75l-2 13h-6m23-12 2 12h6" stroke="#c58e61" stroke-width="3" fill="none" stroke-linecap="round"/>
                <g class="bird">
                    <path class="tail" d="M34 59Q16 56 3 43Q4 62 29 71L5 61Q7 71 33 75" fill="#84533e"/>
                    <path d="M26 41Q39 17 65 32Q89 51 77 70Q64 90 35 79Q18 72 26 41" fill="#e9c3a0"/>
                    <path d="M29 51Q41 55 74 42Q90 62 69 75Q46 83 29 65" fill="#fff1d9"/>
                    <path d="M42 35Q82 22 80 54Q76 73 58 67Q46 62 42 35" fill="#ee752e"/>
                    <g class="head">
                        <path d="M30 43Q27 24 44 17L38 11Q46 10 51 15L49 8Q55 9 60 15Q83 15 83 39L78 51Q57 64 30 43" fill="#925a3e"/>
                        <path d="M45 42Q47 21 68 23Q87 26 81 49Q77 59 59 59Q42 55 45 42" fill="#ff9139"/>
                        <path d="M49 34Q57 20 74 27Q58 25 49 34" fill="#ffd495"/>
                        <g class="eye"><circle cx="65" cy="36" r="7" fill="#321e21"/><circle cx="67" cy="33" r="2.4" fill="white"/></g>
                        <path d="M58 37q7 6 14 0" fill="none" stroke="#321e21" stroke-width="2.4" stroke-linecap="round"/>
                        <ellipse cx="56" cy="46" rx="6" ry="3" fill="#eb5a30"/>
                        <path d="M78 40l13 3-13 2" fill="#3c2521"/><path class="bill" d="M78 44l12-1-11 5" fill="#593325"/>
                    </g>
                    <g class="wing"><path d="M47 48Q24 38 14 66Q37 78 51 60Q55 54 47 48" fill="#784637"/>
                    <path d="M20 61Q32 37 48 50Q55 62 28 65L36 58Z" fill="#ae704a"/>
                    <path d="M27 56Q38 44 45 51Q37 50 27 56" fill="#d89a6a"/></g>
                </g>
                <g class="spark" fill="var(--accent)"><path d="M86 5l3 8 7 3-7 3-3 8-3-8-7-3 7-3Z"/><circle cx="72" cy="7" r="2"/></g>
            </svg>
        </span>
    }
}

#[component]
pub fn WrenGrid() -> impl IntoView {
    view! { <div class="wren-grid">{WrenState::ALL.map(|s| view! {
        <figure class="wren-cell"><Wren state=s size=76/><figcaption>{s.label()}</figcaption></figure>
    })}</div> }
}

#[test]
fn memory_actions_are_distinct() {
    assert_eq!(WrenState::tool("memory_store"), WrenState::Saving);
    assert_eq!(WrenState::tool("memory_search"), WrenState::Remembering);
    assert_eq!(WrenState::tool("pulse.query"), WrenState::Reading);
}
