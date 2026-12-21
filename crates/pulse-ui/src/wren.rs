//! Wren, the user's assistant: one animated sprite per state.
//! The GIFs are copied unchanged from the server (`/opt/vela-mobile/duo-web/`). States
//! without a sprite of their own are stand-ins: an existing sprite plus a Lucide badge,
//! so no new art is drawn. With "Remove animations" (prefers-reduced-motion) the first
//! frame is shown as a still PNG.

use icondata::Icon as IconData;
use leptos::prelude::*;
use leptos_icons::Icon;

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
    /// Tool call or search.
    Searching,
    /// Wren asks the user something.
    Asking,
    Alert,
    Offline,
    Error,
}

pub struct Look {
    pub sprite: &'static str,
    pub badge: Option<(IconData, &'static str)>,
    /// Desaturated still (error).
    pub grey: bool,
    /// Borrowed sprite, waiting for the user's OK.
    pub stand_in: bool,
    pub label: &'static str,
}

impl WrenState {
    pub const ALL: [WrenState; 12] = [
        WrenState::Idle,
        WrenState::Offline,
        WrenState::Thinking,
        WrenState::Talking,
        WrenState::Happy,
        WrenState::Reading,
        WrenState::Remembering,
        WrenState::Searching,
        WrenState::Listening,
        WrenState::Asking,
        WrenState::Alert,
        WrenState::Error,
    ];

    pub fn look(self) -> Look {
        let own = |sprite, label| Look {
            sprite,
            badge: None,
            grey: false,
            stand_in: false,
            label,
        };
        let stand_in = |sprite, badge, label| Look {
            sprite,
            badge: Some(badge),
            grey: false,
            stand_in: true,
            label,
        };
        match self {
            WrenState::Idle => own("idle", "Idle"),
            WrenState::Offline => own("sleeping", "Offline"),
            WrenState::Thinking => own("thinking", "Thinking"),
            WrenState::Talking => own("speaking", "Talking"),
            WrenState::Happy => own("done", "Happy / task done"),
            WrenState::Reading => own("reading", "Reading data"),
            WrenState::Remembering => own("remembering", "Memory lookup"),
            WrenState::Searching => own("searching", "Tool call / searching"),
            WrenState::Listening => stand_in("idle", (icondata::LuEar, "accent"), "Listening"),
            WrenState::Asking => stand_in("idle", (icondata::LuCircleHelp, "accent"), "Asking"),
            WrenState::Alert => stand_in("idle", (icondata::LuBellRing, "warn"), "Alert"),
            WrenState::Error => Look {
                grey: true,
                ..stand_in("idle", (icondata::LuTriangleAlert, "error"), "Error")
            },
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
        <span class="wren" class:grey=move || look.get().look().grey style:width=px.clone() style:height=px
            role=label.then_some("img")
            aria-label=move || label.then(|| format!("Wren: {}", look.get().look().label))
            aria-hidden=(!label).then_some("true")>
            {move || {
                let l = look.get().look();
                // Error is a still in every case.
                let anim = if l.grey { "png" } else { "gif" };
                view! {
                    <picture>
                        <source media="(prefers-reduced-motion: reduce)" srcset=format!("wren/wren-{}.png", l.sprite)/>
                        <img src=format!("wren/wren-{}.{anim}", l.sprite) alt="" draggable="false"/>
                    </picture>
                    {l.badge.map(|(icon, tone)| view! {
                        <span class=format!("wren-badge {tone}")><Icon icon=icon/></span>
                    })}
                }
            }}
        </span>
    }
}

/// Settings → Developer: every state with its sprite, for approval.
#[component]
pub fn WrenGrid() -> impl IntoView {
    view! {
        <p class="muted">"Wren sprites by state. Stand-ins borrow a sprite and add a badge; nothing new is drawn."</p>
        <div class="wren-grid">
            {WrenState::ALL.map(|s| {
                let l = s.look();
                view! {
                    <figure class="wren-cell" class:stand-in=l.stand_in>
                        <Wren state=s size=96/>
                        <figcaption>
                            <b>{l.label}</b>
                            <span class="t-xs muted">{format!("wren-{}.gif", l.sprite)}</span>
                            {l.stand_in.then(|| view! { <span class="t-xs stand-in-tag">"stand-in"</span> })}
                        </figcaption>
                    </figure>
                }
            })}
        </div>
    }
}
