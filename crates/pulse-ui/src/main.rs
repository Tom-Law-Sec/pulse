mod calendar_ui;
mod chat;
mod components;
mod education_ui;
mod finance_ui;
mod habits_ui;
mod health_ui;
mod hub_ui;
mod ipc;
mod muscles;
mod nav;
mod news_ui;
mod notes_ui;
mod programme_ui;
mod settings_ui;
mod styleguide;
mod today_ui;
mod viz;
mod workouts_ui;
mod wren;

use components::{Button, IconButton, ListRow};
use habits_ui::Ctx;
use icondata::Icon as IconData;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_icons::Icon;
use nav::{Nav, Screen, use_nav};
use pulse_types::Counter;
use serde_json::json;

/// M0 spikes (a)+(e): plugin invoke from Leptos, then hand the URI to Rust.
async fn pick_and_probe() -> Result<String, String> {
    let picked: Option<String> = ipc::call(
        "plugin:dialog|open",
        &json!({"options": {"multiple": false}}),
    )
    .await?;
    let Some(uri) = picked else {
        return Ok("Nothing picked".into());
    };
    let tables: Vec<String> = ipc::call("spike_probe_sqlite", &json!({ "uri": uri })).await?;
    Ok(format!(
        "{uri}\n→ {} tables: {}",
        tables.len(),
        tables.join(", ")
    ))
}

async fn secrets_selftest() -> Result<String, String> {
    ipc::call0("spike_secrets_selftest").await
}

const SECTIONS: [(Screen, &str, IconData); 10] = [
    (Screen::Today, "Today", icondata::LuHouse),
    (Screen::Chat, "Wren", icondata::LuMessageCircle),
    (Screen::Habits, "Habits", icondata::LuCircleCheck),
    (Screen::Health, "Health", icondata::LuHeartPulse),
    (Screen::Workouts, "Workouts", icondata::LuDumbbell),
    (Screen::Finance, "Finance", icondata::LuWallet),
    (Screen::Notes, "Notes", icondata::LuNotebookPen),
    (Screen::Calendar, "Calendar", icondata::LuCalendar),
    (Screen::Education, "Education", icondata::LuGraduationCap),
    (Screen::Settings, "Settings", icondata::LuSettings),
];

/// Swipe distance (px) that opens or closes the sidebar, and how near the left edge an
/// opening swipe must start. Android's own back gesture owns the outermost strip.
const SWIPE_PX: i32 = 60;
const EDGE_PX: i32 = 48;

/// Counts shown beside drawer rows: habits done today of due, events today.
fn drawer_counts(ctx: Ctx) -> LocalResource<(Option<String>, Option<String>)> {
    LocalResource::new(move || {
        ctx.refresh.track();
        async move {
            let habits =
                ipc::call::<_, pulse_types::Overview>("habits_overview", &json!({ "days": 1 }))
                    .await
                    .ok()
                    .map(|o| {
                        let due: Vec<_> = o.habits.iter().filter(|h| h.is_task()).collect();
                        format!("{}/{}", due.iter().filter(|h| h.done).count(), due.len())
                    })
                    .filter(|s| s != "0/0");
            let d = chrono::Local::now().date_naive();
            let events = ipc::call::<_, Vec<pulse_types::EventItem>>(
                "calendar_events",
                &json!({ "from": d.to_string(), "to": d.to_string(), "tz": calendar_ui::device_tz() }),
            )
                .await
                .ok()
                .filter(|v| !v.is_empty())
                .map(|v| format!("{} today", v.len()));
            (habits, events)
        }
    })
}

#[component]
fn Sidebar(open: RwSignal<bool>) -> impl IntoView {
    let nav = use_nav();
    let ctx = habits_ui::use_ctx();
    let chat = chat::use_chat();
    let hub = hub_ui::use_hub();
    components::back_closes(open);
    let closed = move || (!open.get()).then_some("");
    let counts = drawer_counts(ctx);
    let status = move || match hub.0.get() {
        Some(h) if h.paired && h.last_error.is_none() => ("Online via hub".to_string(), true),
        Some(h) if h.paired => (
            format!("Sync delayed · last synced {}", hub_ui::last_synced(&h)),
            false,
        ),
        _ => ("Not connected".to_string(), false),
    };
    let foot = move || {
        let v = concat!("Pulse ", env!("CARGO_PKG_VERSION"));
        match hub.0.get().filter(|h| h.paired).and_then(|h| h.last_ok_at) {
            Some(t) => format!("Synced {} · {v}", calendar_ui::when_local(&t)),
            None => v.to_string(),
        }
    };
    let item = move |s: &Screen, label: &'static str, icon: IconData| {
        let (s1, s2, s3, s4) = (s.clone(), s.clone(), s.clone(), s.clone());
        let count = move || {
            let c = counts.get()?;
            match s4 {
                Screen::Habits => c.0,
                Screen::Calendar => c.1,
                _ => None,
            }
        };
        view! {
            <button class="drawer-item"
                class:active=move || nav.section() == s1
                aria-current=move || (nav.section() == s2).then_some("page")
                on:click=move |_| {
                    open.set(false);
                    if s3 == Screen::Education {
                        education_ui::open_notebook(nav, ctx);
                    } else {
                        nav.tab(s3.clone());
                    }
                }
            ><Icon icon=icon/><span>{label}</span>{move || count().map(|c| view! { <span class="mono">{c}</span> })}</button>
        }
    };
    view! {
        <div class="drawer-scrim" class:open=move || open.get() on:click=move |_| open.set(false)></div>
        <nav class="drawer" class:open=move || open.get() aria-label="Sections" inert=closed aria-hidden=move || (!open.get()).then_some("true")>
            <div class="drawer-head">
                <wren::Wren state=hub_ui::wren_mood(chat.state) size=40/>
                <div class="row-text">
                    <span class="name">"Wren"</span>
                    <span class="status" class:online=move || status().1>{move || status().0}</span>
                </div>
            </div>
            {SECTIONS.iter().filter(|t| t.0 != Screen::Settings).map(|(s, label, icon)| item(s, label, *icon)).collect_view()}
            <div class="drawer-foot">
                {item(&Screen::Settings, "Settings", icondata::LuSettings)}
                <span class="mono">{foot}</span>
            </div>
        </nav>
    }
}

/// The four everyday sections one thumb tap away; More opens the sidebar for the rest.
/// Shown on those sections' own screens only, not on editors, the logger or chat.
#[component]
fn BottomBar(drawer: RwSignal<bool>) -> impl IntoView {
    const TABS: [(Screen, &str); 4] = [
        (Screen::Today, "Today"),
        (Screen::Habits, "Habits"),
        (Screen::Workouts, "Train"),
        (Screen::Finance, "Money"),
    ];
    let nav = use_nav();
    let shown = move || nav.at_section_root() && nav.current() != Screen::Chat;
    view! {
        <Show when=shown>
            <nav class="bottom-bar" aria-label="Main">
                {TABS.iter().map(|(s, label)| {
                    let icon = SECTIONS.iter().find(|t| t.0 == *s).map_or(icondata::LuHouse, |t| t.2);
                    let (s1, s2, s3) = (s.clone(), s.clone(), s.clone());
                    view! {
                        <button type="button" class:active=move || nav.section() == s1
                            aria-current=move || (nav.section() == s2).then_some("page")
                            on:click=move |_| nav.tab(s3.clone())
                        ><Icon icon=icon/><span>{*label}</span></button>
                    }
                }).collect_view()}
                <button type="button" class:active=move || !TABS.iter().any(|t| t.0 == nav.section())
                    on:click=move |_| drawer.set(true)
                ><Icon icon=icondata::LuEllipsis/><span>"More"</span></button>
            </nav>
        </Show>
    }
}

/// Edge swipe right opens the sidebar; swipe left closes it.
fn install_swipe(open: RwSignal<bool>) {
    let start = StoredValue::new(None::<(i32, i32)>);
    let t0 = window_event_listener(leptos::ev::touchstart, move |e| {
        let p = e.touches().get(0).map(|t| (t.client_x(), t.client_y()));
        start.set_value(p.filter(|(x, _)| open.get_untracked() || *x < EDGE_PX));
    });
    let t1 = window_event_listener(leptos::ev::touchend, move |e| {
        let (Some((x0, y0)), Some(t)) = (start.get_value(), e.changed_touches().get(0)) else {
            return;
        };
        let (dx, dy) = (t.client_x() - x0, t.client_y() - y0);
        if dy.abs() > SWIPE_PX {
            return;
        }
        if !open.get_untracked() && dx > SWIPE_PX {
            open.set(true);
        } else if open.get_untracked() && dx < -SWIPE_PX {
            open.set(false);
        }
    });
    on_cleanup(move || {
        t0.remove();
        t1.remove();
    });
}

#[component]
fn Developer() -> impl IntoView {
    let nav = use_nav();
    let (spike, set_spike) = signal(String::new());
    let show =
        move |r: Result<String, String>| set_spike.set(r.unwrap_or_else(|e| format!("Error: {e}")));
    let (count, set_count) = signal(None::<Result<Counter, String>>);
    let run = move |cmd: &'static str| {
        spawn_local(async move { set_count.set(Some(ipc::call0::<Counter>(cmd).await)) })
    };
    run("get_counter");

    view! {
        <div class="list">
            <ListRow title="Style guide".into() subtitle="Tokens and components".into() chevron=true
                on_click=Callback::new(move |_| nav.push(Screen::StyleGuide))/>
            <ListRow title="Wren animations".into() subtitle="Preview every animation".into() chevron=true
                on_click=Callback::new(move |_| nav.push(Screen::WrenSprites))/>
        </div>
        <p>{move || match count.get() {
            None => "Loading…".to_string(),
            Some(Ok(c)) => format!("Stored value: {}", c.value),
            Some(Err(e)) => format!("Error: {e}"),
        }}</p>
        <div class="row-wrap">
            <Button variant=components::Variant::Secondary on_click=Callback::new(move |_| run("bump_counter"))>"Bump (persists in SQLite)"</Button>
            <Button variant=components::Variant::Secondary on_click=Callback::new(move |_| spawn_local(async move { show(pick_and_probe().await) }))>"Pick SQLite file"</Button>
            <Button variant=components::Variant::Secondary on_click=Callback::new(move |_| spawn_local(async move { show(secrets_selftest().await) }))>"Keystore self-test"</Button>
        </div>
        <Button variant=components::Variant::Secondary on_click=Callback::new(move |_| {
            spawn_local(async move { show(ipc::call0::<String>("dev_off_probe").await) })
        })>"Probe Open Food Facts (debug)"</Button>
        <pre class="spike">{spike}</pre>
    }
}

/// A tapped approval notification asks for the chat; checked on start and every 2 s (cheap,
/// and catches a tap while the app is already open).
/// The same channel carries `nav:<route>` from a home screen widget tap.
fn open_route(ctx: Ctx, nav: Nav, chat: chat::Chat, route: &str) {
    if has_draft() {
        ctx.error("Finish or clear what you're typing, then tap the widget again.".into());
        return;
    }
    let (name, id) = route.split_once(':').unwrap_or((route, ""));
    let id = id.to_string();
    let today = chrono::Local::now().date_naive();
    // A child screen opens over its section, so the back arrow lands there. System Back leaves
    // the app: Chromium skips history entries pushed without a tap inside the page.
    let under = |root: Screen, child: Screen| {
        nav.tab(root);
        nav.push(child);
    };
    match name {
        "today" => nav.tab(Screen::Today),
        "todo" => {
            nav.tab(Screen::Today);
            set_timeout(
                || {
                    use wasm_bindgen::JsCast;
                    if let Ok(Some(e)) = document().query_selector(".todo-add input")
                        && let Ok(e) = e.dyn_into::<web_sys::HtmlElement>()
                    {
                        let _ = e.focus();
                    }
                },
                std::time::Duration::from_millis(600),
            );
        }
        "habits" => nav.tab(Screen::Habits),
        "habit" => under(Screen::Habits, Screen::HabitDetail(id)),
        "health" => nav.tab(Screen::Health),
        "food" | "scan" => {
            if name == "scan" {
                health_ui::scan_on_open();
            }
            let slot = health_ui::slot_for_now();
            under(Screen::Health, Screen::FoodAdd(today, slot));
        }
        "workouts" => nav.tab(Screen::Workouts),
        "workout" => under(Screen::Workouts, Screen::Workout(id)),
        "finance" => nav.tab(Screen::Finance),
        "tx" => under(Screen::Finance, Screen::TxEdit(None)),
        "notes" => nav.tab(Screen::Notes),
        "note" => under(Screen::Notes, Screen::Note(None, None)),
        "calendar" => nav.tab(Screen::Calendar),
        "event" => under(Screen::Calendar, Screen::EventEdit(None, Some(today))),
        "chat" => nav.tab(Screen::Chat),
        "chat_new" | "voice" => {
            nav.tab(Screen::Chat);
            if chat.paired() {
                if name == "voice" {
                    chat::voice::hands_free();
                } else {
                    chat.create(pulse_types::ConversationNew::default());
                }
            }
        }
        _ => {}
    }
}

fn open_from_notifications(ctx: Ctx, nav: Nav) {
    let chat = chat::use_chat();
    let check = move || {
        spawn_local(async move {
            // "chat", or "chat:<conversation>" from an approval card's notification.
            let pending = ipc::call0::<Option<String>>("wren_open_pending").await;
            if let Ok(Some(route)) = &pending
                && let Some(route) = route.strip_prefix("nav:")
            {
                open_route(ctx, nav, chat, route);
                return;
            }
            if let Ok(Some(s)) = pending
                && (s == "chat" || s.starts_with("chat:"))
            {
                nav.tab(Screen::Chat);
                if let Some(c) = s.strip_prefix("chat:").filter(|c| !c.is_empty()) {
                    chat.open(c);
                    return;
                }
                // The notification is about a card; if it waits in another chat, open that one.
                let here = chat.current.get_untracked();
                let there = chat
                    .asks
                    .with_untracked(|a| a.first().map(|e| e.conversation_id.clone()));
                if let Some(c) = there.filter(|c| *c != here) {
                    let own = chat.log.with_untracked(|l| {
                        l.iter()
                            .any(|e| e.card.as_ref().is_some_and(|c| c.state == "pending"))
                    });
                    if !own {
                        chat.open(&c);
                    }
                }
            }
        })
    };
    check();
    window_event_listener_untyped("visibilitychange", move |_| check());
    if let Ok(h) = set_interval_with_handle(check, std::time::Duration::from_secs(2)) {
        on_cleanup(move || h.clear());
    }
}

/// Refreshes what is on screen when the app comes back or the date changes. Only on a section's
/// root screen with no sheet open and no half-typed text in focus: a refresh rebuilds forms, and
/// other screens load afresh when opened anyway.
fn refresh_on_return(ctx: Ctx, nav: Nav) {
    let today = || chrono::Local::now().date_naive();
    let visible =
        || js_sys::Reflect::get(&document(), &"hidden".into()).is_ok_and(|h| !h.is_truthy());
    let day = StoredValue::new(today());
    let stale = StoredValue::new(false);
    let run = move || {
        if stale.get_value() && !has_draft() && untrack(|| nav.at_section_root()) {
            stale.set_value(false);
            ctx.refresh.update(|n| *n += 1);
        }
    };
    window_event_listener_untyped("visibilitychange", move |_| {
        if visible() {
            stale.set_value(true);
            run();
        }
    });
    // No event fires at midnight with the app open, and a skipped refresh is retried here.
    let check = move || {
        if visible() {
            if day.get_value() != today() {
                day.set_value(today());
                stale.set_value(true);
            }
            run();
        }
    };
    if let Ok(h) = set_interval_with_handle(check, std::time::Duration::from_secs(60)) {
        on_cleanup(move || h.clear());
    }
}

/// An open sheet, or typed text in the focused field (focus alone outlives the keyboard).
fn has_draft() -> bool {
    if document().query_selector(".sheet").ok().flatten().is_some() {
        return true;
    }
    document().active_element().is_some_and(|e| {
        let prop = |name: &str| {
            js_sys::Reflect::get(&e, &name.into())
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default()
        };
        match e.tag_name().as_str() {
            "TEXTAREA" => !prop("value").is_empty(),
            "INPUT" => prop("type") != "checkbox" && !prop("value").is_empty(),
            _ => false,
        }
    })
}

#[component]
fn App() -> impl IntoView {
    let nav = Nav::install();
    let ctx = Ctx::install();
    let hub = hub_ui::Hub::install(ctx);
    chat::Chat::install(hub, ctx);
    open_from_notifications(ctx, nav);
    refresh_on_return(ctx, nav);
    workouts_ui::gb_auto_install(ctx);
    let drawer = RwSignal::new(false);
    install_swipe(drawer);
    let screen = Memo::new(move |_| nav.current());
    // Sync the calendar once on app open (no-op without an account).
    calendar_ui::sync_now(ctx, None);
    let title = move || match screen.get() {
        Screen::Today => {
            ctx.refresh.track();
            chrono::Local::now().format("%A %-d %B").to_string()
        }
        Screen::Settings => "Settings".to_string(),
        Screen::Developer => "Developer".to_string(),
        Screen::WrenSprites => "Wren animations".to_string(),
        Screen::StyleGuide => "Style guide".to_string(),
        Screen::HabitEdit(None) => "New habit".to_string(),
        Screen::HabitEdit(Some(_)) => "Edit habit".to_string(),
        Screen::HabitDetail(_) | Screen::Note(..) => ctx.title.get().unwrap_or_default(),
        Screen::TxEdit(None) => "New transaction".to_string(),
        Screen::TxEdit(Some(_)) => "Transaction".to_string(),
        Screen::CsvImport => "Import CSV".to_string(),
        Screen::FinanceRules => "Categorisation rules".to_string(),
        Screen::FoodAdd(..) => "Add food".to_string(),
        Screen::Workouts => "Workouts".to_string(),
        Screen::ProgramPaste => "Paste a program".to_string(),
        Screen::ProgrammeImport(_) => "Import programme".to_string(),
        Screen::Exercises(None) => "Exercise library".to_string(),
        Screen::Exercises(Some(_)) => "Add exercise".to_string(),
        Screen::GbImport => "Watch & imports".to_string(),
        Screen::Calendar => "Calendar".to_string(),
        Screen::Education => "Notebook settings".to_string(),
        Screen::EventEdit(..) => ctx.title.get().unwrap_or_default(),
        Screen::CaldavSettings => "Nextcloud calendar".to_string(),
        Screen::SyncLog => "Sync log".to_string(),
        Screen::Hub => "Wren hub".to_string(),
        Screen::Licences => "Licences".to_string(),
        Screen::Program(_) | Screen::Workout(_) | Screen::Exercise(_) => {
            ctx.title.get().unwrap_or_default()
        }
        s => SECTIONS
            .iter()
            .find(|t| t.0 == s)
            .map_or("Pulse", |t| t.1)
            .to_string(),
    };
    // Each screen opens at the top (the document is the scroller, shared by all screens).
    Effect::new(move |_| {
        screen.track();
        window().scroll_to_with_x_and_y(0.0, 0.0);
    });
    // Plain messages go away by themselves; ones with Undo stay a little longer.
    Effect::new(move |_| {
        if let Some(t) = ctx.toast.get() {
            let msg = t.msg.clone();
            let ms = if t.undo.is_some() { 8000 } else { 4000 };
            set_timeout(
                move || {
                    if ctx
                        .toast
                        .with_untracked(|c| c.as_ref().is_some_and(|c| c.msg == msg))
                    {
                        ctx.toast.set(None);
                    }
                },
                std::time::Duration::from_millis(ms),
            );
        }
    });
    view! {
        <header class="topbar">
            {move || if nav.at_section_root() {
                view! { <IconButton icon=icondata::LuMenu label="Open sections" on_click=Callback::new(move |_| drawer.set(true))/> }
            } else {
                view! { <IconButton icon=icondata::LuChevronLeft label="Back" on_click=Callback::new(move |_| nav.back())/> }
            }}
            <h1>{title}</h1>
            {move || match screen.get() {
                Screen::Today => {
                    let hub = hub_ui::use_hub();
                    Some(view! { <span class="mono faint topbar-meta">{move || hub.0.get()
                        .filter(|h| h.paired)
                        .map(|h| if h.last_error.is_some() { "Sync delayed".to_string() } else {
                            h.last_ok_at.map_or("Synced".to_string(), |t| format!("Synced {}", calendar_ui::when_local(&t)))
                        })}</span> }.into_any())
                }
                Screen::Calendar => Some(view! { <IconButton icon=icondata::LuPlus label="New event" on_click=Callback::new(move |_| nav.push(Screen::EventEdit(None, None)))/> }.into_any()),
                Screen::Habits => Some(view! { <IconButton icon=icondata::LuPlus label="New habit" on_click=Callback::new(move |_| nav.push(Screen::HabitEdit(None)))/> }.into_any()),
                Screen::Finance => Some(view! {
                    <div class="topbar-actions">
                        <IconButton icon=icondata::LuFileUp label="Import bank CSV" on_click=Callback::new(move |_| finance_ui::start_import(ctx, nav))/>
                        <IconButton icon=icondata::LuPlus label="New transaction" on_click=Callback::new(move |_| nav.push(Screen::TxEdit(None)))/>
                    </div>
                }.into_any()),
                Screen::Notes => Some(view! {
                    <div class="topbar-actions">
                        <IconButton icon=icondata::LuDownload label="Export all notes" on_click=Callback::new(move |_| notes_ui::export(ctx, None))/>
                        <IconButton icon=icondata::LuPlus label="New note" on_click=Callback::new(move |_| nav.push(Screen::Note(None, None)))/>
                    </div>
                }.into_any()),
                _ => None,
            }}
        </header>
        <main class="content">
            {move || match screen.get() {
                Screen::Today => view! { <today_ui::TodayScreen/> }.into_any(),
                Screen::Chat => view! { <chat::ChatScreen/> }.into_any(),
                Screen::WrenSprites => view! { <wren::WrenGrid/> }.into_any(),
                Screen::Habits => view! { <habits_ui::HabitsScreen/> }.into_any(),
                Screen::Health => view! { <health_ui::HealthScreen/> }.into_any(),
                Screen::Finance => view! { <finance_ui::FinanceScreen/> }.into_any(),
                Screen::Notes => view! { <notes_ui::NotesScreen/> }.into_any(),
                Screen::Settings => view! { <settings_ui::SettingsScreen/> }.into_any(),
                Screen::Licences => view! { <settings_ui::LicencesScreen/> }.into_any(),
                Screen::Developer => view! { <Developer/> }.into_any(),
                Screen::StyleGuide => view! { <styleguide::StyleGuide/> }.into_any(),
                Screen::HabitDetail(id) => view! { <habits_ui::HabitDetailScreen id=id/> }.into_any(),
                Screen::HabitEdit(id) => view! { <habits_ui::HabitEditScreen id=id/> }.into_any(),
                Screen::Note(id, link) => view! { <notes_ui::NoteScreen id=id link_to=link/> }.into_any(),
                Screen::TxEdit(id) => view! { <finance_ui::TxEditScreen id=id/> }.into_any(),
                Screen::CsvImport => view! { <finance_ui::CsvImportScreen/> }.into_any(),
                Screen::FinanceRules => view! { <finance_ui::FinanceRulesScreen/> }.into_any(),
                Screen::FoodAdd(date, slot) => view! { <health_ui::FoodAddScreen date=date meal_slot=slot/> }.into_any(),
                Screen::Workouts => view! { <workouts_ui::WorkoutsScreen/> }.into_any(),
                Screen::ProgramPaste => view! { <workouts_ui::ProgramPasteScreen/> }.into_any(),
                Screen::ProgrammeImport(source) => view! { <programme_ui::ProgrammeImportScreen source=source/> }.into_any(),
                Screen::Program(id) => view! { <workouts_ui::ProgramScreen id=id/> }.into_any(),
                Screen::Workout(id) => view! { <workouts_ui::WorkoutScreen id=id/> }.into_any(),
                Screen::Exercises(w) => view! { <workouts_ui::ExercisesScreen pick_for=w/> }.into_any(),
                Screen::Exercise(id) => view! { <workouts_ui::ExerciseScreen id=id/> }.into_any(),
                Screen::GbImport => view! { <workouts_ui::GbImportScreen/> }.into_any(),
                Screen::Calendar => view! { <calendar_ui::CalendarScreen/> }.into_any(),
                Screen::Education => view! { <education_ui::EducationScreen/> }.into_any(),
                Screen::EventEdit(id, date) => view! { <calendar_ui::EventEditScreen id=id date=date/> }.into_any(),
                Screen::CaldavSettings => view! { <calendar_ui::CaldavSettingsScreen/> }.into_any(),
                Screen::SyncLog => view! { <calendar_ui::SyncLogScreen/> }.into_any(),
                Screen::Hub => view! { <hub_ui::HubScreen/> }.into_any(),
            }}
        </main>
        {move || ctx.toast.get().map(|t| view! {
            <div class="toast" role="status">
                <span>{t.msg}</span>
                {t.undo.map(|u| view! { <Button variant=components::Variant::Ghost on_click=u>"Undo"</Button> })}
                <IconButton icon=icondata::LuX label="Dismiss" on_click=Callback::new(move |_| ctx.toast.set(None))/>
            </div>
        })}
        <BottomBar drawer=drawer/>
        <Sidebar open=drawer/>
    }
}

fn main() {
    console_error_panic_hook::set_once();
    settings_ui::apply_theme();
    mount_to_body(App);
}
