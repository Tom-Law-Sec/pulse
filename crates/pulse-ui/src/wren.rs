//! Wren is an articulated folded-paper crane. Motion follows real chat and voice events.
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
            <svg viewBox="0 0 100 100" class=move || format!("crane {:?}",look.get())>
                <g class="bird">
                    <g class="wing-back"><path fill="#4a3322" d="M50,60L76,10L70,66Z"/></g>
                    <g class="neck"><path fill="#b67138" d="M11,19L19,15L30,62Z"/><path fill="#7a4f2c" d="M19,15L49,60L30,62Z"/><path fill="#7a4f2c" d="M30,62L49,60L51,88Z"/>
                        <g class="head"><path fill="#e8954a" d="M11,19L19,15L3,37Z"/></g>
                    </g>
                    <g class="tail"><path fill="#b67138" d="M68,60L97,14L56,60Z"/><path fill="#7a4f2c" d="M97,14L68,60L51,88Z"/></g>
                    <g class="wing-front"><path fill="#f2b277" d="M31,60L46,4L52,70Z"/><path fill="#e8954a" d="M46,4L70,60L52,70Z"/></g>
                    <g class="body"><path fill="#b67138" d="M31,60L52,70L51,88Z"/><path fill="#7a4f2c" d="M52,70L70,60L51,88Z"/></g>
                </g>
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
