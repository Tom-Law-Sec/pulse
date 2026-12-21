//! Base components. Styling lives in components.css; tokens in tokens.css.

use icondata::Icon as IconData;
use leptos::prelude::*;
use leptos_icons::Icon;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Variant {
    #[default]
    Primary,
    Secondary,
    Ghost,
    Danger,
}

impl Variant {
    fn class(self) -> &'static str {
        match self {
            Variant::Primary => "btn btn-primary",
            Variant::Secondary => "btn btn-secondary",
            Variant::Ghost => "btn btn-ghost",
            Variant::Danger => "btn btn-danger",
        }
    }
}

#[component]
pub fn Button(
    #[prop(optional)] variant: Variant,
    #[prop(optional)] icon: Option<IconData>,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] busy: Option<Signal<bool>>,
    #[prop(optional, into)] on_click: Option<Callback<()>>,
    /// 32 px tall, for buttons inside rows.
    #[prop(optional)]
    small: bool,
    children: Children,
) -> impl IntoView {
    let busy = busy.unwrap_or_else(|| Signal::from(false));
    view! {
        <button
            type="button"
            class=variant.class()
            class:small=small
            disabled=move || disabled.get() || busy.get()
            aria-busy=move || busy.get().then_some("true")
            on:click=move |_| if let Some(cb) = on_click { cb.run(()) }
        >
            {move || busy.get().then(|| view! { <span class="spin"><Icon icon=icondata::LuLoaderCircle/></span> })}
            {icon.map(|i| view! { <Icon icon=i/> })}
            <span>{children()}</span>
        </button>
    }
}

/// Icon-only button: always 48×48 hit area, always labelled for TalkBack.
#[component]
pub fn IconButton(
    icon: IconData,
    label: &'static str,
    #[prop(optional)] disabled: bool,
    #[prop(optional, into)] on_click: Option<Callback<()>>,
) -> impl IntoView {
    view! {
        <button type="button" class="icon-btn" aria-label=label title=label disabled=disabled on:click=move |_| if let Some(cb) = on_click { cb.run(()) }>
            <Icon icon=icon/>
        </button>
    }
}

#[component]
pub fn TextField(
    #[prop(into)] label: String,
    value: RwSignal<String>,
    #[prop(optional)] placeholder: &'static str,
    #[prop(optional)] hint: Option<&'static str>,
    #[prop(optional, into)] error: Signal<Option<String>>,
    #[prop(default = "text")] input_type: &'static str,
    #[prop(default = "text")] inputmode: &'static str,
) -> impl IntoView {
    let id = format!("f-{}", label.to_lowercase().replace(' ', "-"));
    view! {
        <div class="field" class:invalid=move || error.get().is_some()>
            <label for=id.clone()>{label.clone()}</label>
            <input
                id=id
                type=input_type
                inputmode=inputmode
                placeholder=placeholder
                prop:value=move || value.get()
                on:input=move |ev| value.set(event_target_value(&ev))
                // keep the focused field above the keyboard
                on:focus=|ev| {
                    let el: web_sys::HtmlElement = event_target(&ev);
                    let opts = web_sys::ScrollIntoViewOptions::new();
                    opts.set_block(web_sys::ScrollLogicalPosition::Center);
                    el.scroll_into_view_with_scroll_into_view_options(&opts);
                }
                aria-invalid=move || error.get().is_some().then_some("true")
            />
            {move || match error.get() {
                Some(e) => view! { <p class="field-msg error-text">{e}</p> }.into_any(),
                None => hint.map(|h| view! { <p class="field-msg">{h}</p> }).into_any(),
            }}
        </div>
    }
}

#[component]
pub fn Card(
    #[prop(optional)] title: Option<&'static str>,
    #[prop(optional, into)] on_click: Option<Callback<()>>,
    children: Children,
) -> impl IntoView {
    let tappable = on_click.is_some();
    view! {
        <section class="card" class:tappable=tappable on:click=move |_| if let Some(cb) = on_click { cb.run(()) }>
            {title.map(|t| view! { <h3 class="card-title">{t}</h3> })}
            {children()}
        </section>
    }
}

#[component]
pub fn ListRow(
    title: String,
    #[prop(optional)] subtitle: Option<String>,
    #[prop(optional)] icon: Option<IconData>,
    #[prop(optional)] trailing: Option<String>,
    #[prop(optional)] chevron: bool,
    #[prop(optional, into)] on_click: Option<Callback<()>>,
) -> impl IntoView {
    view! {
        <button class="row" on:click=move |_| if let Some(cb) = on_click { cb.run(()) }>
            {icon.map(|i| view! { <span class="row-icon"><Icon icon=i/></span> })}
            <span class="row-text">
                <span class="row-title">{title}</span>
                {subtitle.map(|s| view! { <span class="row-sub">{s}</span> })}
            </span>
            {trailing.map(|t| view! { <span class="row-trailing">{t}</span> })}
            {chevron.then(|| view! { <span class="row-chev"><Icon icon=icondata::LuChevronRight/></span> })}
        </button>
    }
}

#[component]
pub fn Chip(
    label: String,
    #[prop(optional, into)] selected: Signal<bool>,
    #[prop(optional, into)] on_click: Option<Callback<()>>,
) -> impl IntoView {
    view! {
        <button class="chip" class:selected=move || selected.get() aria-pressed=move || selected.get().to_string()
            on:click=move |_| if let Some(cb) = on_click { cb.run(()) }>
            {label}
        </button>
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warn,
    Error,
}

/// Inline status banner (e.g. "Offline · last synced 2h ago").
#[component]
pub fn Banner(tone: Tone, children: Children) -> impl IntoView {
    let (class, icon) = match tone {
        Tone::Info => ("banner info", icondata::LuWifiOff),
        Tone::Success => ("banner success", icondata::LuCircleCheck),
        Tone::Warn => ("banner warn", icondata::LuTriangleAlert),
        Tone::Error => ("banner error", icondata::LuTriangleAlert),
    };
    view! { <div class=class role="status"><Icon icon=icon/><span>{children()}</span></div> }
}

#[component]
pub fn EmptyState(
    icon: IconData,
    title: &'static str,
    body: &'static str,
    #[prop(optional)] action: Option<(&'static str, Callback<()>)>,
) -> impl IntoView {
    view! {
        <div class="state">
            <span class="state-icon"><Icon icon=icon/></span>
            <h2>{title}</h2>
            <p>{body}</p>
            {action.map(|(label, cb)| view! { <Button on_click=cb>{label}</Button> })}
        </div>
    }
}

/// Errors say what happened and offer a next action.
#[component]
pub fn ErrorState(
    message: String,
    #[prop(optional, into)] on_retry: Option<Callback<()>>,
) -> impl IntoView {
    view! {
        <div class="state" role="alert">
            <span class="state-icon error-text"><Icon icon=icondata::LuTriangleAlert/></span>
            <h2>"Something went wrong"</h2>
            <p>{message}</p>
            {on_retry.map(|cb| view! { <Button variant=Variant::Secondary icon=icondata::LuRefreshCw on_click=cb>"Try again"</Button> })}
        </div>
    }
}

/// Skeleton rows while data loads (no spinner walls).
#[component]
pub fn Loading(#[prop(default = 3)] rows: usize) -> impl IntoView {
    view! {
        <div class="skeleton" aria-busy="true" aria-label="Loading">
            {(0..rows).map(|_| view! { <div class="sk-row"></div> }).collect_view()}
        </div>
    }
}

#[component]
pub fn Toggle(label: &'static str, value: RwSignal<bool>) -> impl IntoView {
    view! {
        <label class="toggle">
            <span>{label}</span>
            <input type="checkbox" role="switch" prop:checked=move || value.get()
                on:change=move |ev| value.set(event_target_checked(&ev))/>
            <span class="toggle-track" aria-hidden="true"></span>
        </label>
    }
}

/// Register an overlay with the back stack so the Android back gesture closes it first.
pub fn back_closes(open: RwSignal<bool>) {
    if let Some(nav) = use_context::<crate::nav::Nav>() {
        Effect::new(move |prev: Option<bool>| {
            let o = open.get();
            if o && prev != Some(true) {
                nav.register_overlay(open);
            } else if !o && prev == Some(true) {
                nav.unregister_overlay(open);
            }
            o
        });
        on_cleanup(move || {
            if open.get_untracked() {
                nav.unregister_overlay(open);
            }
        });
    }
}

/// Bottom sheet with scrim; tap the scrim or Close to dismiss.
#[component]
pub fn Sheet(
    open: RwSignal<bool>,
    #[prop(into)] title: Signal<String>,
    children: ChildrenFn,
) -> impl IntoView {
    back_closes(open);
    view! {
        <Show when=move || open.get()>
            <div class="scrim" on:click=move |_| open.set(false)></div>
            <div class="sheet" role="dialog" aria-modal="true" aria-label=move || title.get()>
                <div class="sheet-handle" aria-hidden="true"></div>
                <header class="sheet-head">
                    <h2>{title}</h2>
                    <IconButton icon=icondata::LuX label="Close" on_click=Callback::new(move |_| open.set(false))/>
                </header>
                {children()}
            </div>
        </Show>
    }
}
