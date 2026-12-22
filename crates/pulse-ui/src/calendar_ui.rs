//! Calendar: day (Google-Calendar-style hour grid), agenda and month views, event editor, Nextcloud account and sync log.
//! All CalDAV traffic happens in Rust; this module only renders and sends edits.

use crate::components::*;
use crate::habits_ui::{Ctx, Toast, use_ctx};
use crate::ipc;
use crate::nav::{Screen, use_nav};
use chrono::{Datelike, Duration, Local, NaiveDate, Timelike};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_icons::Icon;
use pulse_types::*;
use serde_json::json;
use std::collections::BTreeMap;

/// The device's IANA zone ("Europe/London"); events are shown and created in it.
pub fn device_tz() -> String {
    let fmt = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new());
    js_sys::Reflect::get(&fmt.resolved_options(), &"timeZone".into())
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| "UTC".into())
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn toast(ctx: Ctx, msg: impl Into<String>) {
    ctx.toast.set(Some(Toast {
        msg: msg.into(),
        undo: None,
    }));
}

/// "14:05" today, "Mon 14 Dec, 14:05" otherwise.
pub fn when_local(iso: &str) -> String {
    let Ok(t) = iso.parse::<chrono::DateTime<chrono::Utc>>() else {
        return iso.to_string();
    };
    let t = t.with_timezone(&Local);
    if t.date_naive() == today() {
        t.format("%H:%M").to_string()
    } else {
        t.format("%a %-d %b, %H:%M").to_string()
    }
}

/// Sync in the background; refresh views when it ends. Never shows an error wall: the
/// banner and Sync log say what happened.
pub fn sync_now(ctx: Ctx, status: Option<RwSignal<Option<SyncStatus>>>) {
    spawn_local(async move {
        if let Ok(s) = ipc::call0::<SyncStatus>("calendar_sync").await
            && let Some(sig) = status
        {
            sig.set(Some(s));
        }
        ctx.refresh.update(|n| *n += 1);
    });
}

/// "Sync now" by hand: says why nothing happens when the password is missing.
fn sync_tapped(ctx: Ctx, status: RwSignal<Option<SyncStatus>>) {
    if status.get_untracked().is_some_and(|s| s.needs_password) {
        toast(ctx, "Calendar password needed. Tap Enter password above.");
    } else {
        toast(ctx, "Syncing…");
        sync_now(ctx, Some(status));
    }
}

pub(crate) fn events_resource(
    from: Memo<NaiveDate>,
    to: Memo<NaiveDate>,
) -> LocalResource<Result<Vec<EventItem>, String>> {
    let ctx = use_ctx();
    LocalResource::new(move || {
        ctx.refresh.track();
        let (f, t) = (from.get(), to.get());
        async move {
            ipc::call(
                "calendar_events",
                &json!({ "from": f.to_string(), "to": t.to_string(), "tz": device_tz() }),
            )
            .await
        }
    })
}

/// "Offline · last synced 14:05" / "3 changes waiting to sync" / last error.
#[component]
pub fn SyncBanner(status: RwSignal<Option<SyncStatus>>) -> impl IntoView {
    move || {
        let s = status.get()?;
        if !s.configured {
            return None;
        }
        let last = s
            .last_ok_at
            .as_deref()
            .map_or("never".to_string(), when_local);
        let waiting = match s.pending {
            0 => String::new(),
            1 => " · 1 change waiting".into(),
            n => format!(" · {n} changes waiting"),
        };
        let run = s.last.as_ref();
        Some(match run.map(|r| r.status.as_str()) {
            Some("offline") => view! { <Banner tone=Tone::Warn>{format!("Offline · last synced {last}{waiting}")}</Banner> }.into_any(),
            Some("error") => {
                let e = run.and_then(|r| r.error.clone()).unwrap_or_default();
                view! { <Banner tone=Tone::Error>{format!("Sync failed: {e} Last synced {last}{waiting}")}</Banner> }.into_any()
            }
            _ if s.pending > 0 => view! { <Banner tone=Tone::Info>{format!("Last synced {last}{waiting}")}</Banner> }.into_any(),
            _ => view! { <p class="muted t-sm">{format!("Last synced {last}")}</p> }.into_any(),
        })
    }
}

pub(crate) fn status_resource(status: RwSignal<Option<SyncStatus>>) {
    let ctx = use_ctx();
    Effect::new(move || {
        ctx.refresh.track();
        spawn_local(async move {
            if let Ok(s) = ipc::call0::<SyncStatus>("sync_status").await {
                status.set(Some(s));
            }
        });
    });
}

/// Start time for the time column, and the sub-line ("Until 16:45", "All day", "Continues").
fn time_parts(e: &EventItem, day: &str) -> (String, String) {
    if e.all_day {
        return ("–".into(), "All day".into());
    }
    let start = if e.first_day.as_str() < day {
        "–".to_string()
    } else {
        e.start_hm.clone()
    };
    let until = if e.last_day.as_str() > day {
        "Continues".to_string()
    } else {
        format!("Until {}", e.end_hm)
    };
    (start, until)
}

/// One event in a day list: same shape as Today's schedule rows.
fn event_row(e: EventItem, day: &str) -> impl IntoView + use<> {
    let nav = use_nav();
    let id = e.id.clone();
    let (time, until) = time_parts(&e, day);
    let mut sub = vec![until];
    if !e.location.is_empty() {
        sub.push(e.location.clone());
    }
    sub.push(e.calendar_name.clone());
    view! {
        <button type="button" class="row" on:click=move |_| nav.push(Screen::EventEdit(Some(id.clone()), None))>
            <span class="time">{time}</span>
            <span class="row-text">
                <span class="row-title">{if e.summary.is_empty() { "(No title)".to_string() } else { e.summary.clone() }}</span>
                <span class="row-sub">{sub.join(" · ")}</span>
            </span>
            {e.recurring.then(|| view! { <span class="row-trailing" title="Repeating"><Icon icon=icondata::LuRepeat/></span> })}
            {e.pending.then(|| view! { <span class="tag">"Not synced"</span> })}
        </button>
    }
}

/// Days in `from..=to` with their events (multi-day events show on each day).
fn by_day(
    events: Vec<EventItem>,
    from: NaiveDate,
    to: NaiveDate,
) -> BTreeMap<NaiveDate, Vec<EventItem>> {
    let mut m: BTreeMap<NaiveDate, Vec<EventItem>> = BTreeMap::new();
    for e in events {
        let (Ok(a), Ok(b)) = (
            e.first_day.parse::<NaiveDate>(),
            e.last_day.parse::<NaiveDate>(),
        ) else {
            continue;
        };
        let mut d = a.max(from);
        while d <= b.min(to) {
            m.entry(d).or_default().push(e.clone());
            d += Duration::days(1);
        }
    }
    for v in m.values_mut() {
        v.sort_by(|x, y| (!x.all_day, &x.start_utc).cmp(&(!y.all_day, &y.start_utc)));
    }
    m
}

// ---- day grid (Google Calendar style) ----

const HOUR_PX: f64 = 48.0;

fn minutes(hm: &str) -> Option<i32> {
    let (h, m) = hm.split_once(':')?;
    Some(h.parse::<i32>().ok()? * 60 + m.parse::<i32>().ok()?)
}

/// A timed event placed on one day's grid.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placed {
    pub event: EventItem,
    pub start: i32,
    pub end: i32,
    pub col: usize,
    pub cols: usize,
}

/// Timed events on `day` (minutes from midnight; multi-day events are cut at the day's edges).
/// Overlapping events share the width in columns, like Google Calendar; each group of events
/// that overlap one another gets its own column count.
pub(crate) fn day_layout(events: &[EventItem], day: &str) -> Vec<Placed> {
    let mut v: Vec<(EventItem, i32, i32)> = events
        .iter()
        .filter(|e| !e.all_day && e.first_day.as_str() <= day && e.last_day.as_str() >= day)
        .filter_map(|e| {
            let s = if e.first_day.as_str() < day {
                0
            } else {
                minutes(&e.start_hm)?
            };
            let end = if e.last_day.as_str() > day {
                1440
            } else {
                minutes(&e.end_hm)?
            };
            // Short or zero-length events still get a block you can tap.
            Some((e.clone(), s, end.max(s + 20).min(1440)))
        })
        .collect();
    v.sort_by_key(|x| (x.1, -x.2));
    let mut out = Vec::with_capacity(v.len());
    let mut i = 0;
    while i < v.len() {
        let (mut group_end, mut j) = (v[i].2, i + 1);
        while j < v.len() && v[j].1 < group_end {
            group_end = group_end.max(v[j].2);
            j += 1;
        }
        let mut col_end: Vec<i32> = Vec::new();
        let mut cols = Vec::new();
        for x in &v[i..j] {
            let c = match col_end.iter().position(|&e| e <= x.1) {
                Some(c) => c,
                None => {
                    col_end.push(0);
                    col_end.len() - 1
                }
            };
            col_end[c] = x.2;
            cols.push(c);
        }
        for (x, col) in v[i..j].iter().zip(cols) {
            out.push(Placed {
                event: x.0.clone(),
                start: x.1,
                end: x.2,
                col,
                cols: col_end.len(),
            });
        }
        i = j;
    }
    out
}

/// Only `#rrggbb` calendar colours are used; anything else falls back to the accent.
fn ev_colour(c: &Option<String>) -> String {
    match c.as_deref() {
        Some(s)
            if s.len() == 7
                && s.starts_with('#')
                && s[1..].chars().all(|c| c.is_ascii_hexdigit()) =>
        {
            s.to_string()
        }
        _ => "var(--accent)".to_string(),
    }
}

thread_local! {
    static CHOSEN_HOUR: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    static CAL_DAY: std::cell::Cell<Option<NaiveDate>> = const { std::cell::Cell::new(None) };
}

fn week_start(day: NaiveDate) -> NaiveDate {
    day - Duration::days(day.weekday().num_days_from_monday().into())
}

/// One day as an hour grid from `from_h` to `to_h`: all-day chips on top, event blocks, and a red
/// line at the current time on today.
pub(crate) fn day_grid(
    list: &[EventItem],
    day: NaiveDate,
    from_h: i32,
    to_h: i32,
) -> impl IntoView + use<> {
    let nav = use_nav();
    let key = day.to_string();
    let (lo, hi) = (from_h * 60, to_h * 60);
    let px = move |m: i32| format!("{}px", f64::from(m.clamp(lo, hi) - lo) * HOUR_PX / 60.0);
    let all_day: Vec<EventItem> = list
        .iter()
        .filter(|e| e.all_day && e.first_day <= key && e.last_day >= key)
        .cloned()
        .collect();
    let placed: Vec<Placed> = day_layout(list, &key)
        .into_iter()
        .filter(|p| p.end > lo && p.start < hi)
        .collect();
    let now = (day == today())
        .then(|| {
            let t = Local::now();
            (t.hour() * 60 + t.minute()) as i32
        })
        .filter(|m| (lo..=hi).contains(m));
    let open = move |id: String| nav.push(Screen::EventEdit(Some(id), None));
    view! {
        <div class="gday">
            {(!all_day.is_empty()).then(|| view! {
                <div class="gday-allday">
                    {all_day.into_iter().map(|e| {
                        let id = e.id.clone();
                        view! { <button type="button" class="gday-chip" style:--ev=ev_colour(&e.color) on:click=move |_| open(id.clone())>{title(&e)}</button> }
                    }).collect_view()}
                </div>
            })}
            <div class="gday-grid" style:height=format!("{}px", f64::from(to_h - from_h) * HOUR_PX)>
                {(from_h..to_h).map(|h| view! {
                    <button class="gday-hour" type="button" style:top=px(h * 60) style:height=format!("{HOUR_PX}px")
                        aria-label=format!("Add event at {h:02}:00") on:click=move |_| {
                            CHOSEN_HOUR.set(Some(h));
                            nav.push(Screen::EventEdit(None,Some(day)));
                        }><span class="mono">{format!("{h:02}:00")}</span></button>
                }).collect_view()}
                {placed.into_iter().map(|p| {
                    let id = p.event.id.clone();
                    let short = p.end - p.start < 45;
                    let mut sub = Vec::new();
                    if !p.event.all_day && p.event.first_day == key { sub.push(format!("{}–{}", p.event.start_hm, p.event.end_hm)); }
                    if !p.event.location.is_empty() { sub.push(p.event.location.clone()); }
                    view! {
                        <button type="button" class="gday-ev" class:short=short
                            style:top=px(p.start)
                            style:height=format!("calc({} - 2px)", px(p.end.min(hi) - p.start.max(lo) + lo))
                            style:--col=p.col.to_string() style:--cols=p.cols.to_string()
                            style:--ev=ev_colour(&p.event.color)
                            aria-label=format!("{} {}", title(&p.event), sub.join(" "))
                            on:click=move |_| open(id.clone())>
                            <span class="gday-title">{title(&p.event)}</span>
                            {(!short && !sub.is_empty()).then(|| view! { <span class="gday-sub">{sub.join(" · ")}</span> })}
                        </button>
                    }
                }).collect_view()}
                {now.map(|m| view! { <div class="gday-now" style:top=px(m)></div> })}
            </div>
        </div>
    }
}

fn title(e: &EventItem) -> String {
    if e.summary.is_empty() {
        "(No title)".to_string()
    } else {
        e.summary.clone()
    }
}

/// Hours to show for a compact day (Today card): 08–20 widened to fit the day's timed events.
pub(crate) fn compact_hours(list: &[EventItem], day: NaiveDate) -> (i32, i32) {
    let placed = day_layout(list, &day.to_string());
    let first = placed
        .iter()
        .map(|p| p.start / 60)
        .min()
        .unwrap_or(8)
        .min(8);
    let last = placed
        .iter()
        .map(|p| (p.end + 59) / 60)
        .max()
        .unwrap_or(20)
        .max(20);
    (first.max(0), last.min(24))
}

fn day_heading(d: NaiveDate) -> String {
    let t = today();
    match (d - t).num_days() {
        0 => format!("Today · {}", d.format("%a %-d %b")),
        1 => format!("Tomorrow · {}", d.format("%a %-d %b")),
        _ => d.format("%A %-d %B").to_string(),
    }
}

#[component]
pub fn CalendarScreen() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let status = RwSignal::new(None::<SyncStatus>);
    status_resource(status);
    let month_view = RwSignal::new(false);
    // Day view (hour grid) is the default, like Google Calendar.
    let day_view = RwSignal::new(true);
    let initial = CAL_DAY.get().unwrap_or_else(today);
    let day = RwSignal::new(initial);
    let month = RwSignal::new(initial.with_day(1).expect("day 1"));
    let selected = day;
    Effect::new(move || CAL_DAY.set(Some(day.get())));
    let grid_ref = NodeRef::<leptos::html::Div>::new();
    let from = Memo::new(move |_| {
        if day_view.get() {
            week_start(day.get())
        } else if month_view.get() {
            let m = month.get();
            m - Duration::days(i64::from(m.weekday().num_days_from_monday()))
        } else {
            today()
        }
    });
    let to = Memo::new(move |_| {
        if day_view.get() {
            week_start(day.get()) + Duration::days(6)
        } else if month_view.get() {
            from.get() + Duration::days(41)
        } else {
            today() + Duration::days(60)
        }
    });
    let events = events_resource(from, to);
    // Pull down at the top of the list to sync.
    let touch_y = StoredValue::new(None::<i32>);
    let on_start = move |ev: leptos::ev::TouchEvent| {
        let top = window().scroll_y().unwrap_or(0.0) <= 0.0;
        touch_y.set_value(ev.touches().get(0).filter(|_| top).map(|t| t.client_y()));
    };
    let on_end = move |ev: leptos::ev::TouchEvent| {
        if let (Some(y0), Some(t)) = (touch_y.get_value(), ev.changed_touches().get(0))
            && t.client_y() - y0 > 90
        {
            sync_tapped(ctx, status);
        }
        touch_y.set_value(None);
    };

    view! {
        <div class="stack-lg" on:touchstart=on_start on:touchend=on_end>
            {move || status.get().filter(|s| s.needs_password).map(|_| view! {
                <Card>
                    <EmptyState icon=icondata::LuLock title="Calendar password needed"
                        body="Pulse still has your Nextcloud server and username, but not the app password. This happens after a restore, after Delete all data or on a new phone. Enter it to sync again."
                        action=("Enter password", Callback::new(move |_| nav.push(Screen::CaldavSettings)))/>
                </Card>
            })}
            {move || status.get().filter(|s| !s.configured && !s.needs_password).map(|_| view! {
                <div class="list">
                    <div class="row">
                        <span class="row-text">
                            <span class="row-title">"Connect your calendar"</span>
                            <span class="row-sub">"Events you add here sync to Nextcloud once it's set up."</span>
                        </span>
                        <Button variant=Variant::Secondary small=true on_click=Callback::new(move |_| nav.push(Screen::CaldavSettings))>"Set up"</Button>
                    </div>
                </div>
            })}
            <SyncBanner status=status/>
            <div class="row-wrap">
                <Chip label="Day".into() selected=Signal::derive(move || day_view.get()) on_click=Callback::new(move |_| day_view.set(true))/>
                <Chip label="Agenda".into() selected=Signal::derive(move || !day_view.get() && !month_view.get()) on_click=Callback::new(move |_| { day_view.set(false); month_view.set(false) })/>
                <Chip label="Month".into() selected=Signal::derive(move || !day_view.get() && month_view.get()) on_click=Callback::new(move |_| { month.set(day.get_untracked().with_day(1).unwrap()); day_view.set(false); month_view.set(true) })/>
                <span class="grow"></span>
                <IconButton icon=icondata::LuRefreshCw label="Sync now" on_click=Callback::new(move |_| sync_tapped(ctx, status))/>
            </div>
            {move || {
                let Some(r) = events.get() else { return view! { <Loading rows=4/> }.into_any() };
                let list = match r {
                    Ok(v) => v,
                    Err(e) => return view! { <ErrorState message=e/> }.into_any(),
                };
                if day_view.get() {
                    let d = day.get();
                    // Open near the current time (or 07:00 on other days), as Google Calendar does.
                    let start_h = if d == today() { Local::now().hour().saturating_sub(1) } else { 7 };
                    request_animation_frame(move || {
                        if let Some(el) = grid_ref.try_get_untracked().flatten() {
                            el.set_scroll_top((f64::from(start_h) * HOUR_PX) as i32);
                        }
                    });
                    view! {
                        <div class="gday-head">
                            <IconButton icon=icondata::LuChevronLeft label="Previous day" on_click=Callback::new(move |_| day.update(|d| *d -= Duration::days(1)))/>
                            <span class="gday-date">{day_heading(d)}</span>
                            <IconButton icon=icondata::LuChevronRight label="Next day" on_click=Callback::new(move |_| day.update(|d| *d += Duration::days(1)))/>
                            {(d != today()).then(|| view! { <Button variant=Variant::Ghost small=true on_click=Callback::new(move |_| day.set(today()))>"Today"</Button> })}
                        </div>
                        <div class="week-rail">
                            {(0..7).map(|i|{
                                let date=week_start(d)+Duration::days(i);
                                let n=list.iter().filter(|e|e.first_day<=date.to_string() && e.last_day>=date.to_string()).count();
                                view!{<button class:chosen=date==d class:marked={n>0} aria-label=format!("{} · {n} events",date.format("%A %d %B")) on:click=move |_|day.set(date)>
                                    <span>{date.format("%a").to_string()}</span><strong>{date.day()}</strong>
                                </button>}
                            }).collect_view()}
                        </div>
                        <div class="gday-scroll" node_ref=grid_ref>{day_grid(&list, d, 0, 24)}</div>
                    }.into_any()
                } else if month_view.get() {
                    month_grid(list, month, selected, from.get_untracked(), to.get_untracked()).into_any()
                } else {
                    agenda(list).into_any()
                }
            }}
            <p class="muted t-xs">"Repeating events are shown but read-only in Pulse: edit them in Nextcloud."</p>
        </div>
    }
}

fn agenda(list: Vec<EventItem>) -> impl IntoView {
    let nav = use_nav();
    let t = today();
    let days = by_day(list, t, t + Duration::days(60));
    if days.is_empty() {
        return view! {
            <Card><EmptyState icon=icondata::LuCalendarDays title="Nothing in the next 60 days"
                body="New events you add here show up in Nextcloud after the next sync."
                action=("New event", Callback::new(move |_| nav.push(Screen::EventEdit(None, Some(today())))))/></Card>
        }
        .into_any();
    }
    view! {
        <div class="stack-lg">
            {days.into_iter().map(|(d, evs)| {
                let key = d.to_string();
                view! {
                    <section class="section">
                        <h2 class="section-title">{day_heading(d)}</h2>
                        <div class="list">{evs.into_iter().map(|e| event_row(e, &key)).collect_view()}</div>
                    </section>
                }
            }).collect_view()}
        </div>
    }
    .into_any()
}

fn month_grid(
    list: Vec<EventItem>,
    month: RwSignal<NaiveDate>,
    selected: RwSignal<NaiveDate>,
    from: NaiveDate,
    to: NaiveDate,
) -> impl IntoView {
    let nav = use_nav();
    let days = by_day(list, from, to);
    let m = month.get_untracked();
    let shift = move |n: i32| {
        let cur = month.get_untracked();
        let next = if n > 0 {
            cur.checked_add_months(chrono::Months::new(1))
        } else {
            cur.checked_sub_months(chrono::Months::new(1))
        };
        if let Some(d) = next {
            month.set(d);
            selected.set(d);
        }
    };
    let t = today();
    let cells: Vec<_> = (0..42)
        .map(|i| {
            let d = from + Duration::days(i);
            let n = days.get(&d).map_or(0, Vec::len);
            let label = format!(
                "{}, {} event{}",
                d.format("%A %-d %B"),
                n,
                if n == 1 { "" } else { "s" }
            );
            view! {
                <button type="button" class="mday" class:other=d.month() != m.month() class:today=d == t
                    class:sel=move || selected.get() == d aria-label=label on:click=move |_| selected.set(d)>
                    <span>{d.day()}</span>
                    {(n > 0).then(|| view! { <i class="mdot" aria-hidden="true"></i> })}
                </button>
            }
        })
        .collect();
    let days = StoredValue::new(days);
    view! {
        <div class="stack">
            <div class="section-head">
                <IconButton icon=icondata::LuChevronLeft label="Previous month" on_click=Callback::new(move |_| shift(-1))/>
                <h2 class="section-title">{m.format("%B %Y").to_string()}</h2>
                <IconButton icon=icondata::LuChevronRight label="Next month" on_click=Callback::new(move |_| shift(1))/>
            </div>
            <div class="mgrid" role="grid">
                {["M", "T", "W", "T", "F", "S", "S"].map(|w| view! { <span class="mhead" aria-hidden="true">{w}</span> }).collect_view()}
                {cells}
            </div>
            {move || {
                let d = selected.get();
                let key = d.to_string();
                let evs = days.with_value(|m| m.get(&d).cloned().unwrap_or_default());
                view! {
                    <section class="section">
                        <div class="section-head">
                            <h2 class="section-title">{day_heading(d)}</h2>
                            <Button variant=Variant::Ghost icon=icondata::LuPlus on_click=Callback::new(move |_| nav.push(Screen::EventEdit(None, Some(d))))>"Add"</Button>
                        </div>
                        {if evs.is_empty() {
                            view! { <p class="muted t-sm">"No events."</p> }.into_any()
                        } else {
                            view! { <div class="list">{evs.into_iter().map(|e| event_row(e, &key)).collect_view()}</div> }.into_any()
                        }}
                    </section>
                }
            }}
        </div>
    }
}

// ---------------------------------------------------------------- event editor

#[component]
pub fn EventEditScreen(id: Option<String>, date: Option<NaiveDate>) -> impl IntoView {
    let ctx = use_ctx();
    let id = StoredValue::new(id);
    let cals = LocalResource::new(|| ipc::call0::<Vec<CalendarInfo>>("calendars_list"));
    let detail = LocalResource::new(move || {
        let id = id.get_value();
        async move {
            match id {
                Some(id) => ipc::call::<_, EventDetail>(
                    "event_get",
                    &json!({ "id": id, "tz": device_tz() }),
                )
                .await
                .map(Some),
                None => Ok(None),
            }
        }
    });
    Effect::new(move || {
        ctx.title.set(Some(if id.get_value().is_some() {
            "Event".into()
        } else {
            "New event".into()
        }))
    });
    move || match (cals.get(), detail.get()) {
        (Some(Ok(c)), Some(Ok(d))) => {
            view! { <EventForm cals=c detail=d id=id.get_value() date=date/> }.into_any()
        }
        (Some(Err(e)), _) | (_, Some(Err(e))) => view! { <ErrorState message=e/> }.into_any(),
        _ => view! { <Loading rows=4/> }.into_any(),
    }
}

#[component]
fn EventForm(
    cals: Vec<CalendarInfo>,
    detail: Option<EventDetail>,
    id: Option<String>,
    date: Option<NaiveDate>,
) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let start_day = date.unwrap_or_else(|| CAL_DAY.get().unwrap_or_else(today));
    let hour = CHOSEN_HOUR.take().unwrap_or(9);
    let day = start_day.to_string();
    let default_cal = cals
        .iter()
        .find(|c| c.is_default)
        .or(cals.iter().find(|c| c.enabled))
        .map(|c| c.id.clone())
        .unwrap_or_default();
    let read_only = detail.as_ref().is_some_and(|d| d.recurring);
    let pending = detail.as_ref().is_some_and(|d| d.pending);
    let inp = detail.map(|d| d.input).unwrap_or(EventInput {
        calendar_id: default_cal,
        summary: String::new(),
        location: String::new(),
        all_day: false,
        start_date: day.clone(),
        start_time: format!("{hour:02}:00"),
        end_date: (start_day + Duration::days(i64::from(hour == 23))).to_string(),
        end_time: format!("{:02}:00", (hour + 1) % 24),
    });
    let cal = RwSignal::new(inp.calendar_id.clone());
    let summary = RwSignal::new(inp.summary);
    let location = RwSignal::new(inp.location);
    let all_day = RwSignal::new(inp.all_day);
    let sd = RwSignal::new(inp.start_date);
    let st = RwSignal::new(inp.start_time);
    let ed = RwSignal::new(inp.end_date);
    let et = RwSignal::new(inp.end_time);
    let busy = RwSignal::new(false);
    let id = StoredValue::new(id);
    let save = move |_| {
        let input = EventInput {
            calendar_id: cal.get_untracked(),
            summary: summary.get_untracked(),
            location: location.get_untracked(),
            all_day: all_day.get_untracked(),
            start_date: sd.get_untracked(),
            start_time: st.get_untracked(),
            end_date: ed.get_untracked(),
            end_time: et.get_untracked(),
        };
        busy.set(true);
        spawn_local(async move {
            let r = ipc::call::<_, String>(
                "event_save",
                &json!({ "id": id.get_value(), "input": input, "tz": device_tz() }),
            )
            .await;
            busy.set(false);
            match r {
                Ok(_) => {
                    toast(ctx, "Saved. Syncing…");
                    sync_now(ctx, None);
                    nav.back();
                }
                Err(e) => ctx.error(e),
            }
        });
    };
    let confirm = RwSignal::new(false);
    let delete = Callback::new(move |_| {
        let Some(eid) = id.get_value() else { return };
        spawn_local(async move {
            match ipc::call::<_, ()>("event_delete", &json!({ "id": eid })).await {
                Ok(()) => {
                    confirm.try_set(false);
                    toast(ctx, "Event deleted");
                    sync_now(ctx, None);
                    nav.back();
                }
                Err(e) => ctx.error(e),
            }
        });
    });
    let date_field = move |label: &'static str, v: RwSignal<String>| {
        view! { <div class="field"><label>{label}<input type="date" prop:value=move || v.get() on:input=move |e| v.set(event_target_value(&e)) disabled=read_only/></label></div> }
    };
    let time_field = move |label: &'static str, v: RwSignal<String>| {
        view! { <div class="field"><label>{label}<input type="time" prop:value=move || v.get() on:input=move |e| v.set(event_target_value(&e)) disabled=read_only/></label></div> }
    };
    let no_cals = cals.is_empty();
    view! {
        <div class="stack-lg">
            {read_only.then(|| view! { <Banner tone=Tone::Info>"This is a repeating event. Pulse shows it but can't edit it yet: change it in Nextcloud."</Banner> })}
            {pending.then(|| view! { <Banner tone=Tone::Warn>"Not synced yet. It's sent to Nextcloud on the next sync."</Banner> })}
            {no_cals.then(|| view! { <Banner tone=Tone::Warn>"No calendars yet. Set up Nextcloud in Settings, then sync."</Banner> })}
            <TextField label="Title" value=summary/>
            <TextField label="Location" value=location/>
            <div class="field">
                <label for="ev-cal">"Calendar"</label>
                <select id="ev-cal" disabled=read_only on:change=move |e| cal.set(event_target_value(&e))>
                    {cals.into_iter().filter(|c| c.enabled || c.id == inp.calendar_id).map(|c| {
                        let sel = c.id == inp.calendar_id;
                        view! { <option value=c.id.clone() selected=sel>{c.name}</option> }
                    }).collect_view()}
                </select>
            </div>
            <Toggle label="All day" value=all_day/>
            <div class="grid-2">
                {date_field("Starts", sd)}
                <Show when=move || !all_day.get()>{time_field("At", st)}</Show>
                {date_field("Ends", ed)}
                <Show when=move || !all_day.get()>{time_field("At", et)}</Show>
            </div>
            {(!read_only).then(|| view! {
                <Button busy=busy.into() disabled=no_cals on_click=Callback::new(save)>"Save"</Button>
            })}
            {id.get_value().map(|eid| view! {
                <crate::notes_ui::EntityNotes kind=EntityKind::Event id=eid/>
            })}
            {(id.get_value().is_some() && !read_only).then(|| view! {
                <Button variant=Variant::Danger on_click=Callback::new(move |_| confirm.set(true))>"Delete event"</Button>
            })}
        </div>
        <Sheet open=confirm title="Delete event?">
            <div class="stack">
                <p class="muted">"It is also removed from Nextcloud on the next sync."</p>
                <Button variant=Variant::Danger on_click=delete>"Delete event"</Button>
            </div>
        </Sheet>
    }
}

// ---------------------------------------------------------------- settings + sync log

#[component]
pub fn CaldavSettingsScreen() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let url = RwSignal::new(String::new());
    let user = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let ca = RwSignal::new(String::new());
    let saved = RwSignal::new(None::<CaldavSettings>);
    let result = RwSignal::new(None::<Result<String, String>>);
    let busy = RwSignal::new(false);
    spawn_local(async move {
        if let Ok(s) = ipc::call0::<CaldavSettings>("caldav_settings").await {
            url.set(s.url.clone());
            user.set(s.username.clone());
            saved.set(Some(s));
        }
    });
    let cals = LocalResource::new(move || {
        ctx.refresh.track();
        ipc::call0::<Vec<CalendarInfo>>("calendars_list")
    });
    let input = move || CaldavInput {
        url: url.get_untracked(),
        username: user.get_untracked(),
        password: Some(password.get_untracked()).filter(|p| !p.is_empty()),
        ca_pem: Some(ca.get_untracked()).filter(|c| !c.trim().is_empty()),
    };
    // Save, then test: one tap does both.
    let save_test = move |_| {
        let i = input();
        busy.set(true);
        result.set(None);
        spawn_local(async move {
            let r =
                match ipc::call::<_, CaldavSettings>("caldav_save", &json!({ "input": i })).await {
                    Ok(s) => {
                        saved.set(Some(s));
                        password.set(String::new());
                        ca.set(String::new());
                        ipc::call0::<String>("caldav_test").await
                    }
                    Err(e) => Err(e),
                };
            busy.set(false);
            if r.is_ok() {
                sync_now(ctx, None);
            }
            result.set(Some(r));
            ctx.refresh.update(|n| *n += 1);
        });
    };
    let forget = move |_| {
        ctx.act::<CaldavSettings>("caldav_forget", json!({}), move |s| {
            url.set(String::new());
            user.set(String::new());
            saved.set(Some(s));
            result.set(None);
        });
    };
    let remove_ca = move |_| {
        let mut i = input();
        i.ca_pem = Some(String::new());
        ctx.act::<CaldavSettings>("caldav_save", json!({ "input": i }), move |s| {
            saved.set(Some(s))
        });
    };
    let set_cal = move |id: String, enabled: bool, default: bool| {
        ctx.act::<Vec<CalendarInfo>>(
            "calendar_set",
            json!({ "id": id, "enabled": enabled, "default": default }),
            |_| (),
        );
    };
    view! {
        <div class="stack-lg">
            <Card title="Account">
                <div class="stack">
                    <p class="t-sm muted">"Use an app password, not your login password. In Nextcloud open Personal settings → Security → Devices & sessions, type \"Pulse\" and tap Create new app password. Copy the password it shows."</p>
                    <TextField label="Server URL" value=url placeholder="https://cloud.example.org" input_type="url" inputmode="url"
                        hint="Your Nextcloud address. Pulse finds the calendars itself."/>
                    <TextField label="Username" value=user/>
                    <div class="field">
                        <label for="dav-pass">"App password"</label>
                        <input id="dav-pass" type="password" autocomplete="off"
                            placeholder=move || if saved.get().is_some_and(|s| s.has_password) { "Saved. Type to replace." } else { "" }
                            prop:value=move || password.get() on:input=move |e| password.set(event_target_value(&e))/>
                        <p class="field-msg">"Stored in Android's secure keystore. Never shown again."</p>
                    </div>
                    <details>
                        <summary class="t-sm">"Private certificate (optional)"</summary>
                        <div class="field">
                            <label for="dav-ca">"CA certificate (PEM)"</label>
                            <textarea id="dav-ca" rows="4" placeholder="-----BEGIN CERTIFICATE-----" prop:value=move || ca.get() on:input=move |e| ca.set(event_target_value(&e))></textarea>
                            <p class="field-msg">"Only if your server uses your own certificate authority."</p>
                        </div>
                        {move || saved.get().filter(|s| s.has_ca).map(|_| view! {
                            <Button variant=Variant::Ghost on_click=Callback::new(remove_ca)>"Remove saved certificate"</Button>
                        })}
                    </details>
                    <Button busy=busy.into() on_click=Callback::new(save_test)>"Save and test connection"</Button>
                    {move || result.get().map(|r| match r {
                        Ok(m) => view! { <Banner tone=Tone::Success>{m}</Banner> }.into_any(),
                        Err(e) => view! { <Banner tone=Tone::Error>{e}</Banner> }.into_any(),
                    })}
                </div>
            </Card>
            {move || match cals.get() {
                Some(Ok(v)) if !v.is_empty() => view! {
                    <section class="section">
                        <h2 class="section-title">"Calendars"</h2>
                        <p class="t-sm muted">"Tick the calendars to show. The star marks where new events go."</p>
                        <div class="list">
                            {v.into_iter().map(|c| {
                                let (i1, i2) = (c.id.clone(), c.id.clone());
                                let (en, def) = (c.enabled, c.is_default);
                                view! {
                                    <div class="row">
                                        <label class="row-text check-row">
                                            <input type="checkbox" checked=en on:change=move |e| set_cal(i1.clone(), event_target_checked(&e), def)/>
                                            <span class="row-title">{c.name}</span>
                                        </label>
                                        <IconButton icon=if def { icondata::LuStar } else { icondata::LuStarOff }
                                            label=if def { "Default for new events" } else { "Make default" }
                                            on_click=Callback::new(move |_| set_cal(i2.clone(), true, true))/>
                                    </div>
                                }
                            }).collect_view()}
                        </div>
                    </section>
                }.into_any(),
                _ => ().into_any(),
            }}
            <div class="list">
                <ListRow title="Sync log".into() subtitle="Each sync, its result and any conflicts".into() chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::SyncLog))/>
            </div>
            {move || saved.get().filter(|s| !s.url.is_empty()).map(|_| view! {
                <Button variant=Variant::Danger on_click=Callback::new(forget)>"Remove account from this phone"</Button>
            })}
        </div>
    }
}

#[component]
pub fn SyncLogScreen() -> impl IntoView {
    let ctx = use_ctx();
    let runs = LocalResource::new(move || {
        ctx.refresh.track();
        ipc::call0::<Vec<SyncRun>>("sync_log")
    });
    move || {
        match runs.get() {
        None => view! { <Loading rows=4/> }.into_any(),
        Some(Err(e)) => view! { <ErrorState message=e/> }.into_any(),
        Some(Ok(v)) if v.is_empty() => view! {
            <Card><EmptyState icon=icondata::LuHistory title="No syncs yet" body="Syncs run when the app opens, after edits, and when you pull down on the calendar."/></Card>
        }.into_any(),
        Some(Ok(v)) => view! {
            <div class="list">
                {v.into_iter().map(|r| {
                    let head = match r.status.as_str() {
                        "ok" => "Synced",
                        "partial" => "Synced with problems",
                        "offline" => "Offline",
                        "error" => "Failed",
                        _ => "Running",
                    };
                    let counts = format!("{} sent · {} received · {} removed", r.pushed, r.pulled, r.removed);
                    view! {
                        <div class="row sync-run">
                            <span class="row-text">
                                <span class="row-title">{format!("{head} · {}", when_local(&r.started_at))}</span>
                                <span class="row-sub">{counts}</span>
                                {r.error.map(|e| view! { <span class="row-sub error-text">{e}</span> })}
                                {r.conflicts.into_iter().map(|c| view! {
                                    <span class="row-sub">{format!("Conflict on \"{}\": {}", c.summary, c.detail)}</span>
                                }).collect_view()}
                            </span>
                        </div>
                    }
                }).collect_view()}
            </div>
        }.into_any(),
    }
    }
}

// ---------------------------------------------------------------- Today card

/// Today's events for the dashboard.
#[component]
pub fn TodayEvents() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let status = RwSignal::new(None::<SyncStatus>);
    status_resource(status);
    // Tracks refresh so a new day is picked up.
    let t = Memo::new(move |_| {
        ctx.refresh.track();
        today()
    });
    let events = events_resource(t, t);
    view! {
        <section class="section">
            <div class="section-head">
                <h2 class="section-title">"Calendar"</h2>
                <Button variant=Variant::Ghost on_click=Callback::new(move |_| nav.push(Screen::Calendar))>"Open"</Button>
            </div>
            {move || status.get().filter(|s| s.configured && s.last.as_ref().is_some_and(|r| r.status == "offline")).map(|s| view! {
                <p class="badge-line"><span class="badge">"Offline"</span>
                    {format!(" Last synced {}", s.last_ok_at.as_deref().map_or("never".to_string(), when_local))}</p>
            })}
            {move || match events.get() {
                None => view! { <Loading rows=2/> }.into_any(),
                Some(Err(e)) => view! { <p class="muted t-sm">{e}</p> }.into_any(),
                Some(Ok(v)) if v.is_empty() => view! {
                    <Card on_click=Callback::new(move |_| nav.push(Screen::Calendar))>
                        <p class="muted t-sm">"No events today."</p>
                    </Card>
                }.into_any(),
                Some(Ok(v)) => {
                    let t = today();
                    let (a, b) = compact_hours(&v, t);
                    view! { <Card on_click=Callback::new(move |_| nav.push(Screen::Calendar))>{day_grid(&v, t, a, b)}</Card> }.into_any()
                }
            }}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: &str, day: &str, s: &str, e: &str) -> EventItem {
        EventItem {
            id: id.into(),
            first_day: day.into(),
            last_day: day.into(),
            start_hm: s.into(),
            end_hm: e.into(),
            ..Default::default()
        }
    }

    #[test]
    fn overlapping_events_share_columns() {
        let d = "2026-12-15";
        let v = vec![
            ev("a", d, "09:00", "10:00"),
            ev("b", d, "09:30", "11:00"),
            ev("c", d, "10:00", "10:30"),
            ev("d", d, "12:00", "12:00"),
        ];
        let p = day_layout(&v, d);
        let get = |id: &str| p.iter().find(|x| x.event.id == id).unwrap();
        assert_eq!((get("a").col, get("a").cols), (0, 2));
        assert_eq!((get("b").col, get("b").cols), (1, 2));
        assert_eq!(
            get("c").col,
            0,
            "c starts when a ends, so it reuses column 0"
        );
        assert_eq!(
            (get("d").start, get("d").end, get("d").cols),
            (720, 740, 1),
            "zero-length gets 20 min, alone"
        );
    }

    #[test]
    fn multi_day_events_are_cut_at_midnight() {
        let mut e = ev("x", "2026-12-14", "22:00", "02:00");
        e.last_day = "2026-12-15".into();
        assert_eq!(
            (
                day_layout(&[e.clone()], "2026-12-14")[0].start,
                day_layout(&[e.clone()], "2026-12-14")[0].end
            ),
            (1320, 1440)
        );
        assert_eq!(
            (
                day_layout(&[e.clone()], "2026-12-15")[0].start,
                day_layout(&[e], "2026-12-15")[0].end
            ),
            (0, 120)
        );
    }

    #[test]
    fn colours_are_checked() {
        assert_eq!(ev_colour(&Some("#0082c9".into())), "#0082c9");
        assert_eq!(ev_colour(&Some("red;x:y".into())), "var(--accent)");
    }
}

#[test]
fn week_across_year_boundary() {
    let sunday = NaiveDate::from_ymd_opt(2027, 1, 3).unwrap();
    assert_eq!(week_start(sunday).to_string(), "2026-12-28");
}
