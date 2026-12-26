//! Workouts (brief §9.5, docs/ADDON_HEALTH_TODAY.md): programs pasted as text, schedules,
//! session logging with feel 1-10, the exercise library and the Gadgetbridge import.
//! Program text, exercise data and imported names are untrusted: always rendered as text.

use crate::components::{
    Banner, Button, Card, Chip, EmptyState, ErrorState, IconButton, ListRow, Loading, Sheet,
    TextField, Tone, Variant,
};
use crate::habits_ui::{Ctx, Toast, use_ctx};
use crate::ipc;
use crate::nav::{Nav, Screen, use_nav};
use crate::programme_ui::{ProgrammeDays, position, repeat_label};
use chrono::{Datelike, Local, NaiveDate};
use leptos::prelude::*;
use leptos::task::spawn_local;
use pulse_types::ProgrammeGuidance;
use pulse_types::{
    Exercise, ExerciseFilter, ExerciseSummary, Feel, GbPreview, GbResult, HealthDay, ImportBatch,
    ParsedProgram, Program, ProgramInput, ProgrammeStatus, ScheduleMode, ScheduledSession,
    SessionStatus, WorkoutDetail, WorkoutExercise, WorkoutSchedule, WorkoutSet, WorkoutSummary,
};
use serde_json::json;

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MUSCLES: [&str; 12] = [
    "chest",
    "lats",
    "middle back",
    "shoulders",
    "biceps",
    "triceps",
    "quadriceps",
    "hamstrings",
    "glutes",
    "calves",
    "abdominals",
    "lower back",
];
const EQUIPMENT: [&str; 7] = [
    "barbell",
    "dumbbell",
    "cable",
    "machine",
    "body only",
    "kettlebells",
    "bands",
];
const DEFAULT_REST_S: f64 = 90.0;

fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn toast(ctx: Ctx, msg: impl Into<String>) {
    ctx.toast.set(Some(Toast {
        msg: msg.into(),
        undo: None,
    }));
}

fn num(s: &str) -> Option<f64> {
    s.trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

pub fn fmt_duration(s: i64) -> String {
    let m = (s + 30) / 60;
    if m >= 60 {
        format!("{} h {:02} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}

/// "8,400" for counts.
pub fn thousands(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// "55 min · 1,200 kg · 2 PRs · feel 8/10 · avg 120 bpm · 310 kcal".
pub fn summary_line(s: &WorkoutSummary) -> String {
    let mut p = Vec::new();
    if let Some(d) = s.duration_s {
        p.push(fmt_duration(d));
    }
    if s.volume_kg > 0.0 {
        p.push(format!("{} kg", display_load(s.volume_kg)));
    }
    if !s.prs.is_empty() {
        p.push(format!(
            "{} PR{}",
            s.prs.len(),
            if s.prs.len() == 1 { "" } else { "s" }
        ));
    }
    if let Some(f) = s.feel {
        p.push(format!("feel {f}/10"));
    }
    if let Some(h) = s.avg_hr {
        p.push(format!("avg {h} bpm"));
    }
    if let Some(st) = s.steps.filter(|v| *v > 0) {
        p.push(format!("{} steps", thousands(st)));
    }
    if let Some(k) = s.kcal {
        p.push(format!("{k:.0} kcal"));
    }
    p.join(" · ")
}

// ------------------------------------------------------------------ Health day section

/// Sessions, activities and merge offers for the Health day view.
pub fn health_section(h: HealthDay, ctx: Ctx, nav: Nav) -> impl IntoView {
    let date = h.date;
    let (activities, offers) = (h.activities, h.merge_offers);
    // A finished session is shown by its workout card.
    let sessions: Vec<_> = h
        .sessions
        .into_iter()
        .filter(|s| {
            !(s.status == SessionStatus::Done
                && activities
                    .iter()
                    .any(|a| Some(&a.id) == s.workout_id.as_ref()))
        })
        .collect();
    let empty = sessions.is_empty() && activities.is_empty();
    let move_open = RwSignal::new(None::<ScheduledSession>);
    view! {
        <section class="section">
            <div class="section-head">
                <h3 class="section-title">"Workouts and activity"</h3>
                <IconButton icon=icondata::LuDumbbell label="Workouts" on_click=Callback::new(move |_| nav.push(Screen::Workouts))/>
            </div>
            {empty.then(|| view! {
                <p class="muted t-sm">"Nothing planned or logged. Paste a program under Workouts, or log one now."</p>
            })}
            {sessions.into_iter().map(|s| session_card(s, ctx, nav, move_open)).collect_view()}
            {offers.into_iter().map(|o| {
                let (a, w) = (o.activity_id.clone(), o.workout_id.clone());
                view! {
                    <div class="card merge-offer">
                        <p class="t-sm">{format!("{} from Gadgetbridge overlaps your workout ({}%). Add its heart rate and calories to the workout?", o.activity_title, o.overlap_pct)}</p>
                        <Button variant=Variant::Secondary icon=icondata::LuMerge on_click=Callback::new(move |_| {
                            let (a, w) = (a.clone(), w.clone());
                            spawn_local(async move {
                                match ipc::call::<_, ()>("activity_merge", &json!({ "activity_id": a, "workout_id": w })).await {
                                    Ok(()) => { toast(ctx, "Merged. Undo it from the workout."); ctx.refresh.update(|n| *n += 1) }
                                    Err(e) => ctx.error(e),
                                }
                            })
                        })>"Merge"</Button>
                    </div>
                }
            }).collect_view()}
            {activities.into_iter().map(|a| {
                let id = a.id.clone();
                let manual = a.source == "manual";
                let title = if manual { a.title.clone() } else { format!("{} · Watch", a.title) };
                let status = if manual && a.ended_at.is_none() { "In progress" } else if manual { "Done" } else { "Imported" };
                view! {
                    <button class="card activity" class:done=manual on:click=move |_| nav.push(Screen::Workout(id.clone()))>
                        <span class="activity-head">
                            <span class="row-title">{title}</span>
                            <span class="status-pill" class:ok=status == "Done">{status}</span>
                        </span>
                        <span class="row-sub">{summary_line(&a)}</span>
                        {(!a.prs.is_empty()).then(|| view! {
                            <span class="row-sub pr">{a.prs.iter().map(|p| format!("PR {} {} {}", p.exercise, p.kind.to_lowercase(), p.value)).collect::<Vec<_>>().join(" · ")}</span>
                        })}
                    </button>
                }
            }).collect_view()}
            <div class="row-wrap">
                <Button variant=Variant::Ghost icon=icondata::LuPlus on_click=Callback::new(move |_| {
                    spawn_local(async move {
                        match ipc::call::<_, String>("workout_start", &json!({ "session": null, "day_id": null, "date": date })).await {
                            Ok(id) => nav.push(Screen::Workout(id)),
                            Err(e) => ctx.error(e),
                        }
                    })
                })>"Log a workout"</Button>
            </div>
        </section>
        <MoveSheet session=move_open/>
    }
}

/// Start (or resume) a scheduled session and open the logger.
pub fn start_session(s: ScheduledSession, ctx: Ctx, nav: Nav) {
    spawn_local(async move {
        let date = s.local_date;
        match ipc::call::<_, String>(
            "workout_start",
            &json!({ "session": s, "day_id": null, "date": date }),
        )
        .await
        {
            Ok(id) => nav.push(Screen::Workout(id)),
            Err(e) => ctx.error(e),
        }
    })
}

fn session_card(
    s: ScheduledSession,
    ctx: Ctx,
    nav: Nav,
    move_open: RwSignal<Option<ScheduledSession>>,
) -> impl IntoView {
    let status = s.status;
    let sub = if s.cardio {
        format!("{} · cardio", s.program_name)
    } else {
        format!(
            "{} · {} exercise{}",
            s.program_name,
            s.exercise_count,
            if s.exercise_count == 1 { "" } else { "s" }
        )
    };
    let moved = s
        .original_date
        .filter(|o| *o != s.local_date)
        .map(|o| format!("Moved from {}", o.format("%a %-d %b")));
    let (s1, s2, s3) = (s.clone(), s.clone(), s.clone());
    let start = move |_| start_session(s1.clone(), ctx, nav);
    let skip = move |_| {
        let s = s2.clone();
        let cmd = if s.status == SessionStatus::Skipped {
            "session_unskip"
        } else {
            "session_skip"
        };
        spawn_local(async move {
            match ipc::call::<_, ()>(cmd, &json!({ "session": s })).await {
                Ok(()) => ctx.refresh.update(|n| *n += 1),
                Err(e) => ctx.error(e),
            }
        })
    };
    view! {
        <div class="card session" class:skipped=status == SessionStatus::Skipped>
            <div class="activity-head">
                <span class="row-title">{s.day_name.clone()}</span>
                <span class="status-pill" class:live=status == SessionStatus::InProgress class:ok=status == SessionStatus::Done>{status.label()}</span>
            </div>
            <p class="row-sub">{sub}</p>
            {s.programme.map(|p| view! { <p class="programme-cycle">{position(p)}</p> })}
            {moved.map(|m| view! { <p class="row-sub">{m}</p> })}
            <div class="row-wrap">
                {match status {
                    SessionStatus::Scheduled => view! {
                        <Button icon=icondata::LuPlay on_click=Callback::new(start)>"Start"</Button>
                        <Button variant=Variant::Ghost on_click=Callback::new(move |_| move_open.set(Some(s3.clone())))>"Move"</Button>
                        <Button variant=Variant::Ghost on_click=Callback::new(skip)>"Skip"</Button>
                    }.into_any(),
                    SessionStatus::InProgress => view! {
                        <Button icon=icondata::LuPlay on_click=Callback::new(start)>"Resume"</Button>
                    }.into_any(),
                    SessionStatus::Skipped => view! {
                        <Button variant=Variant::Ghost on_click=Callback::new(skip)>"Undo skip"</Button>
                    }.into_any(),
                    SessionStatus::Done => s.workout_id.map(|id| view! {
                        <Button variant=Variant::Secondary on_click=Callback::new(move |_| nav.push(Screen::Workout(id.clone())))>"View results"</Button>
                    }).into_any(),
                }}
            </div>
        </div>
    }
}

#[component]
fn MoveSheet(session: RwSignal<Option<ScheduledSession>>) -> impl IntoView {
    let ctx = use_ctx();
    let open = RwSignal::new(false);
    let to = RwSignal::new(String::new());
    Effect::new(move || {
        if let Some(s) = session.get() {
            to.set((s.local_date + chrono::Duration::days(1)).to_string());
            open.set(true);
        }
    });
    Effect::new(move || {
        if !open.get() {
            session.set(None);
        }
    });
    let save = move |_| {
        let Some(s) = session.get_untracked() else {
            return;
        };
        let Ok(d) = to.get_untracked().parse::<NaiveDate>() else {
            return ctx.error("Pick a date.".into());
        };
        spawn_local(async move {
            match ipc::call::<_, ()>("session_move", &json!({ "session": s, "to": d })).await {
                Ok(()) => {
                    open.set(false);
                    toast(ctx, format!("Moved to {}", d.format("%A %-d %B")));
                    ctx.refresh.update(|n| *n += 1);
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    view! {
        <Sheet open=open title="Move session">
            <div class="stack">
                <div class="field">
                    <label for="move-to">"New date"</label>
                    <input id="move-to" type="date" prop:value=move || to.get() on:input=move |e| to.set(event_target_value(&e))/>
                </div>
                <Button on_click=Callback::new(save)>"Move"</Button>
            </div>
        </Sheet>
    }
}

// ------------------------------------------------------------------ hub

#[component]
pub fn WorkoutsScreen() -> impl IntoView {
    let chat = crate::chat::use_chat();
    let ctx = use_ctx();
    let nav = use_nav();
    let programs = LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call0::<Vec<Program>>("programs_list").await }
    });
    let history = LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call0::<Vec<WorkoutSummary>>("workout_history").await }
    });
    view! {
        <div class="stack-lg">
            <ThisWeek/>
            <section class="section">
                <h3 class="section-title">"Programmes"</h3>
                <div class="list">
                    <ListRow title="Import programme".into() subtitle="Review dates, targets and exercise matches from JSON".into() icon=icondata::LuFileUp chevron=true
                        on_click=Callback::new(move |_| nav.push(Screen::ProgrammeImport(None)))/>
                </div>
                {move || match programs.get() {
                    None => view! { <Loading rows=2/> }.into_any(),
                    Some(Err(e)) => view! { <ErrorState message=e/> }.into_any(),
                    Some(Ok(p)) if p.is_empty() => ().into_any(),
                    Some(Ok(p)) => view! {
                        <div class="list">
                            {p.into_iter().map(|p| {
                                let id = p.id.clone();
                                let sub = format!("{} sessions · {}", p.days.len(), schedule_text(&p));
                                view! { <ListRow title=p.name subtitle=sub chevron=true on_click=Callback::new(move |_| nav.push(Screen::Program(id.clone())))/> }
                            }).collect_view()}
                        </div>
                    }.into_any(),
                }}
            </section>
            <section class="section">
                <h3 class="section-title">"History"</h3>
                {move || match history.get() {
                    None => view! { <Loading rows=3/> }.into_any(),
                    Some(Err(e)) => view! { <ErrorState message=e/> }.into_any(),
                    Some(Ok(h)) if h.is_empty() => view! { <p class="muted t-sm">"Finished workouts show here."</p> }.into_any(),
                    Some(Ok(h)) => view! {
                        <div class="list">
                            {h.into_iter().map(|w| {
                                let id = w.id.clone();
                                let title = format!("{} · {}", w.local_date.format("%a %-d %b"), w.title);
                                view! { <ListRow title=title subtitle=summary_line(&w) chevron=true on_click=Callback::new(move |_| nav.push(Screen::Workout(id.clone())))/> }
                            }).collect_view()}
                        </div>
                    }.into_any(),
                }}
            </section>
            <div class="list">
                {move ||chat.paired().then(||view!{
                    <ListRow title="Plan with Wren".into() subtitle="Set goals, training days and equipment".into() icon=icondata::LuSparkles chevron=true
                        on_click=Callback::new(move |_|{
                            chat.send("Help me plan my training. If I attach a Pulse programme JSON, ask for my local start date, then preview it with workouts.import_program using the attachment file ID. Otherwise ask about my goals, constraints, equipment and schedule, check my history and use my exercise library. Wait for my confirmation before saving or scheduling.".into(),||());
                            nav.tab(Screen::Chat);
                        })/>
                })}
                <ListRow title="Paste a program".into() subtitle="From a coach, an app or an AI chat".into() icon=icondata::LuClipboardPaste chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::ProgramPaste))/>
                <ListRow title="Exercise library".into() subtitle="Search, filter, add your own".into() icon=icondata::LuBookOpen chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::Exercises(None)))/>
                <ListRow title="Watch & imports".into() subtitle="Samsung Health · Garmin Connect · Bluetooth".into() icon=icondata::LuWatch chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::GbImport))/>
            </div>
        </div>
    }
}

/// A Saturday programme spans the calendar-week boundary. Keep all four sessions
/// together. Legacy plans and conflicting programme anchors use the calendar week.
fn training_week_start(date: NaiveDate, plans: &[ProgrammeStatus]) -> NaiveDate {
    let mut weekdays = plans
        .iter()
        .filter(|p| p.position.is_some())
        .map(|p| p.start_date.weekday());
    let first = weekdays
        .next()
        .filter(|first| weekdays.all(|w| w == *first))
        .unwrap_or(chrono::Weekday::Mon);
    date.week(first).first_day()
}

/// Today's session with Start or Resume (or when the next one is), then this week at a glance.
#[component]
fn ThisWeek() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let move_open = RwSignal::new(None::<ScheduledSession>);
    let data = LocalResource::new(move || {
        ctx.refresh.track();
        async move {
            let today = Local::now().date_naive();
            let programmes =
                ipc::call::<_, Vec<ProgrammeStatus>>("programme_status", &json!({ "date": today }))
                    .await?;
            let week_start = training_week_start(today, &programmes);
            // This week for the strip, and a week ahead for "next session".
            let mut days = Vec::new();
            let mut d = week_start;
            while d <= today + chrono::Duration::days(7) {
                let h = ipc::call::<_, HealthDay>("health_day", &json!({ "date": d })).await?;
                days.push((d, h.sessions));
                d += chrono::Duration::days(1);
            }
            let history = ipc::call0::<Vec<WorkoutSummary>>("workout_history").await?;
            Ok::<_, String>((today, week_start, days, history, programmes))
        }
    });
    move || {
        let (today, week_start, days, history, programmes) = match data.get() {
            None => return view! { <Loading rows=2/> }.into_any(),
            Some(Err(e)) => return view! { <ErrorState message=e/> }.into_any(),
            Some(Ok(v)) => v,
        };
        let live = |s: &&ScheduledSession| s.status != SessionStatus::Skipped;
        let on = |d: chrono::NaiveDate| {
            days.iter().find(|x| x.0 == d).map_or(Vec::new(), |x| {
                x.1.iter().filter(live).cloned().collect::<Vec<_>>()
            })
        };
        let done_on = |d: chrono::NaiveDate| {
            history
                .iter()
                .any(|w| w.local_date == d && w.merged_into.is_none() && w.ended_at.is_some())
        };
        let todays = on(today);
        let open = todays
            .iter()
            .find(|s| s.status != SessionStatus::Done)
            .cloned();
        let card = if !programmes.is_empty() {
            let today_sessions = days
                .iter()
                .find(|(date, _)| *date == today)
                .map(|(_, ss)| ss.clone())
                .unwrap_or_default();
            let heading = if todays.is_empty() {
                "Today · Rest day"
            } else if open.is_none() {
                "Today · Done"
            } else {
                "Today"
            };
            view! {
                <h2>{heading}</h2>
                <div class="stack">
                    {programmes.into_iter().map(|plan| {
                        let label = match plan.position {
                            Some(p) => position(p),
                            None if today < plan.start_date => format!("Starts {}", plan.start_date.format("%a %-d %b")),
                            None => "Programme complete".into(),
                        };
                        let id = plan.instance_id;
                        view! {
                            <div class="programme">
                                <button type="button" class="programme-link" on:click=move |_| nav.push(Screen::Program(id.clone()))>
                                    <strong>{plan.name}</strong>
                                    <span class="programme-cycle">{label}</span>
                                </button>
                                {plan.next.map(|next| {
                                    let when = if next.local_date == today { "Today".into() } else { next.local_date.format("%a %-d %b").to_string() };
                                    view!{
                                        <details class="programme-targets">
                                            <summary>{format!("{} · {when} · Targets", next.day_name)}</summary>
                                            <ol class="plan-list t-sm">{plan.targets.into_iter().map(|t|view!{ <li>{t}</li> }).collect_view()}</ol>
                                        </details>
                                    }
                                })}
                            </div>
                        }
                    }).collect_view()}
                    {today_sessions.into_iter().map(|s| session_card(s, ctx, nav, move_open)).collect_view()}
                </div>
            }.into_any()
        } else if let Some(s) = open {
            let label = if s.status == SessionStatus::InProgress {
                "Resume workout"
            } else {
                "Start workout"
            };
            let last = history
                .iter()
                .find(|w| w.title == s.day_name && w.ended_at.is_some())
                .map(|w| format!("Last time: {}", summary_line(w)));
            let (title, sub) = (s.day_name.clone(), format!("Today, {}", s.program_name));
            view! {
                <p class="muted t-sm">{sub}</p>
                <h2>{title}</h2>
                {last.map(|t| view! { <p class="muted t-sm">{t}</p> })}
                <Button on_click=Callback::new(move |_| start_session(s.clone(), ctx, nav))>{label}</Button>
            }
            .into_any()
        } else {
            let next = days.iter().filter(|x| x.0 > today).find_map(|x| {
                x.1.iter()
                    .find(live)
                    .map(|s| format!("Next: {} on {}", s.day_name, x.0.format("%a %-d %b")))
            });
            let title = if !todays.is_empty() {
                "Done for today"
            } else if next.is_some() {
                "Rest day"
            } else {
                "Nothing scheduled"
            };
            view! {
                <h2>{title}</h2>
                <p class="muted t-sm">{next.unwrap_or_else(|| "Give a programme training days to see them here.".to_string())}</p>
            }
            .into_any()
        };
        let (mut planned, mut done) = (0, 0);
        let strip = (0..7)
            .map(|i| {
                let d = week_start + chrono::Duration::days(i);
                let sessions = on(d);
                let did = done_on(d) || sessions.iter().any(|s| s.status == SessionStatus::Done);
                planned += usize::from(did || !sessions.is_empty());
                done += usize::from(did);
                let state = if did { "done" } else if !sessions.is_empty() { "planned" } else { "open" };
                let label = format!("{}: {}", d.format("%A"), if did { "done" } else if state == "planned" { "planned" } else { "nothing planned" });
                let letter = d.format("%a").to_string()[..1].to_string();
                view! { <span class=format!("week-day {state}") class:today=d == today role="img" aria-label=label>{letter}</span> }
            })
            .collect_view();
        let start = today - chrono::Duration::days(6);
        let recent: Vec<_> = history
            .iter()
            .filter(|w| {
                w.local_date >= start
                    && w.local_date <= today
                    && w.merged_into.is_none()
                    && w.ended_at.is_some()
            })
            .collect();
        let sets: u32 = recent.iter().map(|w| w.sets_done).sum();
        let load = display_load(recent.iter().map(|w| w.volume_kg).sum());
        view! {
            <section class="card training">{card}</section>
            <MoveSheet session=move_open/>
            <section class="card">
                <div class="section-head"><h3 class="card-title">"This week"</h3><span class="mono">{(planned > 0).then(|| format!("{done} of {planned} done"))}</span></div>
                <div class="week-strip">{strip}</div>
                <p class="muted t-sm">{format!("{sets} sets, {load} kg lifted in the last 7 days")}</p>
            </section>
        }
        .into_any()
    }
}

fn schedule_text(p: &Program) -> String {
    let Some(s) = &p.schedule else {
        return "not scheduled".into();
    };
    let wd = |n: &u8| WEEKDAYS.get(*n as usize - 1).copied().unwrap_or("?");
    match &s.mode {
        ScheduleMode::Weekdays { days } => {
            let mut d: Vec<_> = days.iter().map(|(w, _)| *w).collect();
            d.sort();
            d.iter().map(wd).collect::<Vec<_>>().join(", ")
        }
        ScheduleMode::Rotate { weekdays, .. } => format!(
            "rotating on {}",
            weekdays.iter().map(wd).collect::<Vec<_>>().join(", ")
        ),
        ScheduleMode::Sequence {
            weekdays,
            order,
            repeat_from_week,
        } => {
            let weeks = (order.len() / weekdays.len().max(1)) as u32;
            format!(
                "{} · {}",
                weekdays.iter().map(wd).collect::<Vec<_>>().join(", "),
                repeat_label(weeks, *repeat_from_week)
            )
        }
    }
}

// ------------------------------------------------------------------ paste → preview → save

#[component]
pub fn ProgramPasteScreen() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let text = RwSignal::new(String::new());
    let parsed = RwSignal::new(None::<ParsedProgram>);
    let name = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let preview = move |_| {
        let t = text.get_untracked();
        if t.trim().is_empty() {
            return ctx.error("Paste the program text first.".into());
        }
        busy.set(true);
        spawn_local(async move {
            let r = ipc::call::<_, ParsedProgram>("program_parse", &json!({ "text": t })).await;
            busy.set(false);
            match r {
                Ok(p) => {
                    // Gone if the screen was left while parsing.
                    let Some(current) = name.try_get_untracked() else {
                        return;
                    };
                    if current.trim().is_empty() {
                        name.set(p.name.clone().unwrap_or_else(|| "My program".into()));
                    }
                    parsed.set(Some(p));
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    let save = move |_| {
        let Some(p) = parsed.get_untracked() else {
            return;
        };
        let input = ProgramInput {
            name: name.get_untracked(),
            raw_text: text.get_untracked(),
            days: p.days,
        };
        busy.set(true);
        spawn_local(async move {
            let r = ipc::call::<_, String>("program_save", &json!({ "input": input })).await;
            busy.set(false);
            match r {
                Ok(id) => {
                    ctx.refresh.update(|n| *n += 1);
                    toast(ctx, "Program saved. Now pick the days you train.");
                    nav.replace(Screen::Program(id));
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    // Clearing a match makes the item a new custom exercise on save.
    let unmatch = move |day: usize, item: usize| {
        parsed.update(|p| {
            if let Some(it) = p
                .as_mut()
                .and_then(|p| p.days.get_mut(day))
                .and_then(|d| d.items.get_mut(item))
            {
                it.matched = None;
            }
        })
    };
    view! {
        <div class="stack-lg">
            <div class="field">
                <label for="program-text">"Program text"</label>
                <textarea id="program-text" class="program-text" rows="10"
                    placeholder="Day A – Upper\n1. Bench press 3x5 @ 80kg\n2. Pull-ups 3 x AMRAP, rest 2 min"
                    prop:value=move || text.get() on:input=move |e| text.set(event_target_value(&e))></textarea>
                <p class="field-msg">"Edit the text and preview again until it reads right. The text is kept with the program."</p>
            </div>
            <Button variant=Variant::Secondary busy=busy.into() on_click=Callback::new(preview)>"Preview"</Button>
            {move || parsed.get().map(|p| {
                let unparsed: usize = p.days.iter().map(|d| d.unparsed.len()).sum();
                let items: usize = p.days.iter().filter(|d| !d.cardio).map(|d| d.items.len()).sum();
                let cardio_days = p.days.iter().filter(|d| d.cardio).count();
                view! {
                    <TextField label="Program name" value=name/>
                    <p class="t-sm muted">{format!("{} days · {items} exercises{}", p.days.len(), match cardio_days { 0 => String::new(), n => format!(" · {n} cardio") })}</p>
                    {(unparsed > 0).then(|| view! {
                        <Banner tone=Tone::Warn>{format!("{unparsed} line{} weren't read as exercises (notes, nutrition, cardio, typos). They're listed under their day and kept in the saved text.", if unparsed == 1 { "" } else { "s" })}</Banner>
                    })}
                    {p.days.into_iter().enumerate().map(|(di, d)| { let cardio = d.cardio; view! {
                        <section class="section">
                            <h3 class="section-title">{d.name}</h3>
                            {cardio.then(|| view! { <p class="t-sm muted">"Cardio day: schedule it like any day, then log duration and feel."</p> })}
                            <div class="list">
                                {d.items.into_iter().enumerate().map(|(ii, it)| {
                                    let rx = it.rx.describe();
                                    let group = it.superset_group.clone().map(|g| format!("Superset {g} · ")).unwrap_or_default();
                                    view! {
                                        <div class="row parsed-item">
                                            <span class="row-text">
                                                <span class="row-title">{it.name.clone()}</span>
                                                <span class="row-sub">{format!("{group}{rx}")}</span>
                                                {(!it.notes.is_empty()).then(|| view! { <span class="row-sub">{it.notes.clone()}</span> })}
                                                {match &it.matched {
                                                    _ if cardio => ().into_any(),
                                                    Some(m) => {
                                                        let pct = (m.score * 100.0).round() as u32;
                                                        view! {
                                                            <span class="match" class:weak=pct < 75>
                                                                {format!("Library: {} · {pct}% match", m.name)}
                                                                <button type="button" class="link" on:click=move |_| unmatch(di, ii)>"Not this"</button>
                                                            </span>
                                                        }.into_any()
                                                    }
                                                    None => view! { <span class="match new">"New exercise (added to your library)"</span> }.into_any(),
                                                }}
                                            </span>
                                        </div>
                                    }
                                }).collect_view()}
                                {d.unparsed.into_iter().map(|u| view! {
                                    <div class="row unparsed"><span class="row-text"><span class="row-sub">{format!("Line {} · not an exercise", u.line)}</span><span class="row-title">{u.text}</span></span></div>
                                }).collect_view()}
                            </div>
                        </section>
                    }}).collect_view()}
                    <Button busy=busy.into() on_click=Callback::new(save)>"Save program"</Button>
                }
            })}
        </div>
    }
}

// ------------------------------------------------------------------ program + schedule

#[component]
pub fn ProgramScreen(id: String) -> impl IntoView {
    let ctx = use_ctx();
    let id2 = id.clone();
    let data = LocalResource::new(move || {
        ctx.refresh.track();
        let id = id2.clone();
        async move {
            let p = ipc::call::<_, Program>("program_get", &json!({ "id": id })).await;
            if let Ok(p) = &p {
                ctx.title.set(Some(p.name.clone()));
            }
            p
        }
    });
    view! {
        {move || match data.get() {
            None => view! { <Loading rows=4/> }.into_any(),
            Some(Err(e)) => view! { <ErrorState message=e/> }.into_any(),
            Some(Ok(p)) => view! { <ProgramBody p=p/> }.into_any(),
        }}
    }
}

#[component]
fn ProgramBody(p: Program) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let days: Vec<(String, String)> = p
        .days
        .iter()
        .map(|d| (d.id.clone(), d.name.clone()))
        .collect();
    let rotate = RwSignal::new(matches!(
        p.schedule.as_ref().map(|s| &s.mode),
        Some(ScheduleMode::Rotate { .. })
    ));
    // Weekdays mode: weekday (1-7) → day index.
    let map = RwSignal::new([None::<usize>; 7]);
    let train = RwSignal::new([false; 7]);
    let start = RwSignal::new(
        p.schedule
            .as_ref()
            .map_or_else(today, |s| s.start_date)
            .to_string(),
    );
    let end = RwSignal::new(
        p.schedule
            .as_ref()
            .and_then(|s| s.end_date)
            .map(|d| d.to_string())
            .unwrap_or_default(),
    );
    match p.schedule.as_ref().map(|s| &s.mode) {
        Some(ScheduleMode::Weekdays { days: m }) => map.update(|a| {
            for (w, d) in m {
                a[*w as usize - 1] = days.iter().position(|x| &x.0 == d);
            }
        }),
        Some(ScheduleMode::Rotate { weekdays, .. }) => train.update(|a| {
            for w in weekdays {
                a[*w as usize - 1] = true;
            }
        }),
        Some(ScheduleMode::Sequence { .. }) | None => {}
    }
    let pid = p.id.clone();
    let days2 = days.clone();
    let save = move |_| {
        let Ok(start_date) = start.get_untracked().parse::<NaiveDate>() else {
            return ctx.error("Pick a start date.".into());
        };
        let end_date = match end.get_untracked().trim() {
            "" => None,
            e => match e.parse::<NaiveDate>() {
                Ok(d) => Some(d),
                Err(_) => return ctx.error("The end date isn't valid.".into()),
            },
        };
        let mode = if rotate.get_untracked() {
            ScheduleMode::Rotate {
                weekdays: (1..=7u8)
                    .filter(|w| train.get_untracked()[*w as usize - 1])
                    .collect(),
                order: days2.iter().map(|d| d.0.clone()).collect(),
            }
        } else {
            ScheduleMode::Weekdays {
                days: (1..=7u8)
                    .filter_map(|w| {
                        map.get_untracked()[w as usize - 1].map(|i| (w, days2[i].0.clone()))
                    })
                    .collect(),
            }
        };
        let input = json!({ "input": { "program_id": pid, "mode": mode, "start_date": start_date, "end_date": end_date } });
        spawn_local(async move {
            match ipc::call::<_, WorkoutSchedule>("schedule_set", &input).await {
                Ok(_) => {
                    toast(ctx, "Schedule saved. Sessions show on the Health tab.");
                    ctx.refresh.update(|n| *n += 1);
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    let pid = p.id.clone();
    let confirm = RwSignal::new(false);
    let delete = Callback::new(move |_| {
        let id = pid.clone();
        spawn_local(async move {
            match ipc::call::<_, ()>("program_delete", &json!({ "id": id })).await {
                Ok(()) => {
                    confirm.try_set(false);
                    toast(ctx, "Program deleted. Logged workouts are kept.");
                    ctx.refresh.update(|n| *n += 1);
                    nav.back();
                }
                Err(e) => ctx.error(e),
            }
        })
    });
    let days3 = days.clone();
    let sequence = p.schedule.as_ref().and_then(|s| match &s.mode {
        ScheduleMode::Sequence { weekdays, .. } => {
            Some((s.start_date, weekdays.len(), schedule_text(&p)))
        }
        _ => None,
    });
    view! {
        <div class="stack-lg">
            {if let Some((start_date, per_week, description)) = sequence {
                let id = p.id.clone();
                let date = today();
                let data = LocalResource::new(move || async move {
                    ipc::call::<_, Vec<ProgrammeStatus>>("programme_status", &json!({ "date": date })).await
                });
                let source = StoredValue::new(p.days);
                view! {
                    <section class="card training programme">
                        <p>{description}</p>
                        <p class="row-sub">{format!("Starts {}", start_date.format("%a %-d %b %Y"))}</p>
                        <p class="row-sub">"Moving or skipping a session keeps the other dates in place."</p>
                    </section>
                    {move || match data.get() {
                        None => view! {<Loading rows=2/>}.into_any(),
                        Some(Err(e)) => view!{ <ErrorState message=e/> }.into_any(),
                        Some(Ok(list)) => {
                            let pos = list.iter().find(|s| s.instance_id == id).and_then(|s| s.position);
                            let week = pos.map_or(1, |p| p.template_week);
                            view! {
                                {pos.map(|p|view!{<p class="programme-cycle">{format!("Today · {}", position(p))}</p>})}
                                <ProgrammeDays days=source.get_value() per_week=per_week first_week=week/>
                            }.into_any()
                        }
                    }}
                }.into_any()
            } else { view! {
            <Card title="Schedule">
                <div class="stack">
                    <div class="chips">
                        <Chip label="Fixed weekdays".into() selected=Signal::derive(move || !rotate.get()) on_click=Callback::new(move |_| rotate.set(false))/>
                        <Chip label="Rotate on training days".into() selected=Signal::derive(move || rotate.get()) on_click=Callback::new(move |_| rotate.set(true))/>
                    </div>
                    {move || if rotate.get() {
                        view! {
                            <p class="t-sm muted">"Days run in order on the weekdays you train; a skipped session doesn't shift the rest."</p>
                            <div class="chips">
                                {(0..7).map(|i| view! {
                                    <Chip label=WEEKDAYS[i].into() selected=Signal::derive(move || train.get()[i]) on_click=Callback::new(move |_| train.update(|a| a[i] = !a[i]))/>
                                }).collect_view()}
                            </div>
                        }.into_any()
                    } else {
                        let days = days3.clone();
                        view! {
                            <p class="t-sm muted">"Tap a weekday to cycle through the program days."</p>
                            <div class="weekday-map">
                                {(0..7).map(|i| {
                                    let days = days.clone();
                                    let n = days.len();
                                    view! {
                                        <button type="button" class="wd" class:set=move || map.get()[i].is_some()
                                            aria-label=WEEKDAYS[i]
                                            on:click=move |_| map.update(|a| a[i] = match a[i] { None if n > 0 => Some(0), Some(k) if k + 1 < n => Some(k + 1), _ => None })>
                                            <span class="wd-name">{WEEKDAYS[i]}</span>
                                            <span class="wd-day">{move || map.get()[i].and_then(|k| days.get(k)).map_or("Rest".to_string(), |d| d.1.clone())}</span>
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }}
                    <div class="field">
                        <label for="sched-start">"Start"</label>
                        <input id="sched-start" type="date" prop:value=move || start.get() on:input=move |e| start.set(event_target_value(&e))/>
                    </div>
                    <div class="field">
                        <label for="sched-end">"End (optional)"</label>
                        <input id="sched-end" type="date" prop:value=move || end.get() on:input=move |e| end.set(event_target_value(&e))/>
                    </div>
                    <Button on_click=Callback::new(save)>"Save schedule"</Button>
                </div>
            </Card>
            {p.days.into_iter().map(|d| view! {
                <section class="section">
                    <h3 class="section-title">{d.name}</h3>
                    <div class="list">
                        {d.items.into_iter().map(|it| {
                            let sub = [it.superset_group.map(|g| format!("Superset {g}")), Some(it.rx.describe()).filter(|s| !s.is_empty()), Some(it.notes).filter(|s| !s.is_empty())]
                                .into_iter().flatten().collect::<Vec<_>>().join(" · ");
                            view! { <ListRow title=it.exercise_name subtitle=sub/> }
                        }).collect_view()}
                    </div>
                </section>
            }).collect_view()}
            }.into_any() }}
            <Button variant=Variant::Danger on_click=Callback::new(move |_| confirm.set(true))>"Delete program"</Button>
        </div>
        <Sheet open=confirm title="Delete program?">
            <div class="stack">
                <p class="muted">"Logged workouts are kept. The program itself can't be brought back."</p>
                <Button variant=Variant::Danger on_click=delete>"Delete program"</Button>
            </div>
        </Sheet>
    }
}

// ------------------------------------------------------------------ logger

#[component]
pub fn WorkoutScreen(id: String) -> impl IntoView {
    let ctx = use_ctx();
    let tick = RwSignal::new(0u32);
    let id2 = id.clone();
    let data = LocalResource::new(move || {
        tick.track();
        ctx.refresh.track();
        let id = id2.clone();
        async move {
            let d = ipc::call::<_, WorkoutDetail>("workout_detail", &json!({ "id": id })).await;
            if let Ok(d) = &d {
                ctx.title.set(Some(d.summary.title.clone()));
            }
            d
        }
    });
    let rest_end = RwSignal::new(None::<f64>);
    view! {
        {move || match data.get() {
            None => view! { <Loading rows=5/> }.into_any(),
            Some(Err(e)) => view! { <ErrorState message=e/> }.into_any(),
            Some(Ok(d)) => workout_body(d, tick, rest_end).into_any(),
        }}
        <RestTimer end=rest_end/>
    }
}

fn workout_body(
    d: WorkoutDetail,
    tick: RwSignal<u32>,
    rest_end: RwSignal<Option<f64>>,
) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let report = crate::muscles::report(&d.exercises);
    let s = d.summary.clone();
    let wid = s.id.clone();
    let feel = d.feel.clone();
    let (line, prs, max_hr) = (summary_line(&s), s.prs.clone(), s.max_hr);
    let feel_note = feel.clone().map(|f| f.note).filter(|n| !n.is_empty());
    let finished = s.ended_at.is_some();
    let completed_programme = finished && d.exercises.iter().any(|e| e.item_id.is_some());
    let imported = s.source != "manual";
    let finish_open = RwSignal::new(false);
    let cardio_plan = d.cardio_plan.clone();
    let cardio = !cardio_plan.is_empty();
    let wid_add = wid.clone();
    let wid_notes = wid.clone();
    let wid_del = wid.clone();
    let confirm = RwSignal::new(false);
    let delete = Callback::new(move |_| {
        let id = wid_del.clone();
        spawn_local(async move {
            match ipc::call::<_, ()>("workout_delete", &json!({ "id": id })).await {
                Ok(()) => {
                    confirm.try_set(false);
                    toast(ctx, "Workout deleted");
                    ctx.refresh.update(|n| *n += 1);
                    nav.back();
                }
                Err(e) => ctx.error(e),
            }
        })
    });
    let started = s
        .started_at
        .parse::<chrono::DateTime<chrono::Utc>>()
        .map(|t| {
            t.with_timezone(&Local)
                .format("%a %-d %b, %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    view! {
        <div class="stack-lg logger">
            <p class="muted t-sm">{format!("Started {started}")}</p>
            {(finished || imported).then(|| view! {
                <Card title="Summary">
                    <p class="t-md">{line}</p>
                    {(!prs.is_empty()).then(|| view! {
                        <ul class="prs">{prs.iter().map(|p| view! { <li>{format!("{}: {} {}", p.exercise, p.kind, p.value)}</li> }).collect_view()}</ul>
                    })}
                    {feel_note.map(|n| view! { <p class="t-sm muted">{n}</p> })}
                    {max_hr.map(|m| view! { <p class="t-sm muted">{format!("Max heart rate {m} bpm")}</p> })}
                </Card>
            })}
            {(imported && report.is_none() && s.activity_type.contains("Strength")).then(||view!{
                <p class="muted t-sm">"No recognised exercises in this export. Muscle estimates need named sets."</p>
            })}
            {finished.then_some(report)}
            {d.merged.into_iter().map(|m| {
                let aid = m.id.clone();
                view! {
                    <div class="card merge-offer">
                        <p class="t-sm">{format!("Merged: {} from Gadgetbridge · {}", m.title, summary_line(&m))}</p>
                        <Button variant=Variant::Ghost on_click=Callback::new(move |_| {
                            let a = aid.clone();
                            spawn_local(async move {
                                match ipc::call::<_, ()>("activity_unmerge", &json!({ "activity_id": a })).await {
                                    Ok(()) => { ctx.refresh.update(|n| *n += 1) }
                                    Err(e) => ctx.error(e),
                                }
                            })
                        })>"Unmerge"</Button>
                    </div>
                }
            }).collect_view()}
            {cardio.then(|| view! {
                <Card title="Cardio plan">
                    <ul class="plan-list">{cardio_plan.into_iter().map(|p| view! { <li>{p}</li> }).collect_view()}</ul>
                    {(!finished).then(|| view! { <p class="t-sm muted">"Do the session, then tap Finish to log how long it took and how it felt."</p> })}
                </Card>
            })}
            {d.exercises.into_iter().map(|e| if completed_programme {
                let actual = actuals(&e.sets);
                view! {
                    <section class="card exercise programme">
                        <h3 class="card-title">{e.name}</h3>
                        <p class="t-sm"><strong>"Target · "</strong>{e.target}</p>
                        <p class="t-sm"><strong>"Actual · "</strong>{actual}</p>
                        {e.result.map(|line| view! {<p class="t-sm"><strong>"Result · "</strong>{line}</p>})}
                        {e.last_time.map(|l| view! { <p class="t-sm last-time">{l}</p> })}
                    </section>
                }.into_any()
            } else if imported {
                view! {<section class="card"><h3>{e.name}</h3>
                    {e.sets.iter().map(|s|{
                        let mut parts=Vec::new();
                        if let Some(v)=s.input.weight_kg {parts.push(format!("{v} kg"));}
                        if let Some(v)=s.input.reps {parts.push(format!("{v} reps"));}
                        if let Some(v)=s.input.duration_s {parts.push(format!("{v} s"));}
                        view!{<p class="mono">{parts.join(" · ")}</p>}
                    }).collect_view()}
                </section>}.into_any()
            } else {exercise_block(e, wid.clone(), tick, rest_end).into_any()}).collect_view()}
            {(!imported && !cardio && !completed_programme).then(|| view! {
                <Button variant=Variant::Secondary icon=icondata::LuPlus on_click=Callback::new(move |_| nav.push(Screen::Exercises(Some(wid_add.clone()))))>"Add exercise"</Button>
            })}
            {(!finished && !imported).then(|| view! {
                <Button icon=icondata::LuFlag on_click=Callback::new(move |_| finish_open.set(true))>"Finish workout"</Button>
            })}
            <crate::notes_ui::EntityNotes kind=pulse_types::EntityKind::Workout id=wid_notes/>
            <Button variant=Variant::Danger on_click=Callback::new(move |_| confirm.set(true))>"Delete workout"</Button>
        </div>
        <Sheet open=confirm title="Delete workout?">
            <div class="stack">
                <p class="muted">"Its logged sets are deleted and can't be brought back."</p>
                <Button variant=Variant::Danger on_click=delete>"Delete workout"</Button>
            </div>
        </Sheet>
        <FinishSheet open=finish_open workout_id=s.id initial=feel cardio=cardio/>
    }
}

/// Only checked work counts. Unchecked prefilled target values are never actuals.
fn actuals(sets: &[WorkoutSet]) -> String {
    let mut done = Vec::new();
    let mut count = 0;
    for s in sets.iter().map(|s| &s.input).filter(|s| !s.is_warmup) {
        count += 1;
        if !s.done {
            continue;
        }
        let mut parts = Vec::new();
        if let Some(w) = s.weight_kg {
            parts.push(format!("{} kg", fmt_num(w)));
        }
        if let Some(n) = s.reps {
            parts.push(format!("{n} reps"));
        }
        if let Some(t) = s.duration_s {
            parts.push(pulse_types::fmt_secs(t));
        }
        done.push(parts.join(" × "));
    }
    let mut text = format!("{} of {count} done", done.len());
    done.retain(|d| !d.is_empty());
    if !done.is_empty() {
        text.push_str(" · ");
        text.push_str(&done.join(", "));
    }
    text
}

fn rest_after(guidance: Option<ProgrammeGuidance>, last: bool) -> Option<f64> {
    let Some(cue) = guidance else {
        return Some(DEFAULT_REST_S);
    };
    if let Some(seconds) = cue.recovery_s {
        return (!last || cue.include_final_recovery).then_some(f64::from(seconds));
    }
    cue.rest_s.map(f64::from)
}

fn exercise_block(
    e: WorkoutExercise,
    wid: String,
    tick: RwSignal<u32>,
    rest_end: RwSignal<Option<f64>>,
) -> impl IntoView {
    let ctx = use_ctx();
    let item = StoredValue::new(e.item_id.clone());
    let result_wid = wid.clone();
    let result_id = format!("programme-result-{}", e.order);
    let actual = e.item_id.as_ref().map(|_| actuals(&e.sets));
    let total = e.sets.iter().filter(|s| !s.input.is_warmup).count() as u32;
    let guidance = e.guidance;
    let (eid, w1, w2, w3) = (e.exercise_id.clone(), wid.clone(), wid.clone(), wid);
    let (e1, e2, e3) = (eid.clone(), eid.clone(), eid);
    let refresh = move || {
        tick.try_update(|n| *n += 1);
    };
    let add = move |warmup: bool, w: String, ex: String| {
        let item_id = item.get_value();
        spawn_local(async move {
            match ipc::call::<_, String>(
                "set_add",
                &json!({ "workout_id": w, "exercise_id": ex, "item_id": item_id, "warmup": warmup }),
            )
            .await
            {
                Ok(_) => refresh(),
                Err(err) => ctx.error(err),
            }
        })
    };
    let remove = move |_| {
        let (w, ex) = (w3.clone(), e3.clone());
        let item_id = item.get_value();
        spawn_local(async move {
            match ipc::call::<_, ()>(
                "workout_remove_exercise",
                &json!({ "workout_id": w, "exercise_id": ex, "item_id": item_id }),
            )
            .await
            {
                Ok(()) => refresh(),
                Err(err) => ctx.error(err),
            }
        })
    };
    view! {
        <section class="card exercise">
            <div class="activity-head">
                <h3 class="card-title">{e.name.clone()}</h3>
                <IconButton icon=icondata::LuTrash2 label="Remove exercise" on_click=Callback::new(remove)/>
            </div>
            <details class="movement">
                <summary>"Show movement"</summary>
                <Demo id=e.exercise_id.clone() name=e.name.clone()/>
                <button class="form-link" on:click={
                    let id=e.exercise_id.clone();
                    let nav=use_nav();
                    move |_|nav.push(Screen::Exercise(id.clone()))
                }>"Technique and instructions →"</button>
            </details>
            {(!e.target.is_empty()).then(|| view! { <p class="t-sm programme"><strong>"Target · "</strong>{e.target}</p> })}
            {actual.map(|text| view! { <p class="t-sm programme"><strong>"Actual · "</strong>{text}</p> })}
            {e.last_time.map(|l| view! { <p class="t-sm last-time">{l}</p> })}
            <div class="sets">
                {e.sets.into_iter().scan(0u32, |n, s| {
                    if !s.input.is_warmup { *n += 1; }
                    let label = if s.input.is_warmup { "W".to_string() } else { n.to_string() };
                    let rest = rest_after(guidance, *n == total);
                    let check = guidance.is_some_and(|p| p.check);
                    Some(set_row(s, label, tick, rest_end, rest, check))
                }).collect_view()}
            </div>
            {e.item_id.map(|item_id| {
                let status = RwSignal::new("");
                view! {
                    <div class="field">
                        <label for=result_id.clone()>"Result (optional)"</label>
                        <input type="text" id=result_id maxlength="240" prop:value=e.result.unwrap_or_default()
                            placeholder="Distance, watts, left/right, RIR…"
                            on:input=move |_| status.set("")
                            on:change=move |ev| {
                                let result = event_target_value(&ev);
                                let args = json!({ "workout_id": result_wid, "item_id": item_id, "result": result });
                                status.set("Saving…");
                                spawn_local(async move {
                                    match ipc::call::<_, ()>("programme_result", &args).await {
                                        Ok(()) => { status.try_set("Saved"); }
                                        Err(e) => { status.try_set("Couldn’t save result"); ctx.error(e); }
                                    }
                                });
                            }/>
                        <span class="row-sub" role="status">{move || status.get()}</span>
                    </div>
                }
            })}
            <div class="row-wrap">
                <Button variant=Variant::Ghost icon=icondata::LuCopy on_click=Callback::new(move |_| add(false, w1.clone(), e1.clone()))>"Add set"</Button>
                <Button variant=Variant::Ghost on_click=Callback::new(move |_| add(true, w2.clone(), e2.clone()))>"Add warm-up"</Button>
            </div>
        </section>
    }
}

fn set_row(
    s: WorkoutSet,
    label: String,
    tick: RwSignal<u32>,
    rest_end: RwSignal<Option<f64>>,
    rest: Option<f64>,
    check: bool,
) -> impl IntoView {
    let ctx = use_ctx();
    let input = StoredValue::new(s.input.clone());
    let weight = RwSignal::new(s.input.weight_kg.map(fmt_num).unwrap_or_default());
    let reps = RwSignal::new(s.input.reps.map(|r| r.to_string()).unwrap_or_default());
    let seconds = RwSignal::new(
        s.input
            .duration_s
            .map(|n| n.to_string())
            .unwrap_or_default(),
    );
    let timed = s.input.duration_s.is_some() && s.input.reps.is_none();
    let hide_weight = check && s.input.weight_kg.is_none();
    let done = s.input.done;
    let id = StoredValue::new(s.id.clone());
    let save = move |mark_done: Option<bool>| {
        let mut i = input.get_value();
        i.weight_kg = num(&weight.get_untracked()).filter(|v| *v >= 0.0);
        if timed {
            let Ok(t) = seconds.get_untracked().trim().parse::<u32>() else {
                return ctx.error("Enter the duration in seconds.".into());
            };
            i.duration_s = Some(t);
        } else {
            i.reps = reps.get_untracked().trim().parse().ok();
        }
        if let Some(d) = mark_done {
            i.done = d;
        }
        input.set_value(i.clone());
        let id = id.get_value();
        spawn_local(async move {
            match ipc::call::<_, ()>("set_update", &json!({ "id": id, "input": i })).await {
                Ok(()) => {
                    if mark_done == Some(true) {
                        rest_end.try_set(rest.map(|secs| js_sys::Date::now() + secs * 1000.0));
                    }
                    if mark_done.is_some() {
                        tick.try_update(|n| *n += 1);
                    }
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    let step = move |sig: RwSignal<String>, by: f64| {
        let v = num(&sig.get_untracked()).unwrap_or(0.0);
        sig.set(fmt_num((v + by).max(0.0)));
        save(None);
    };
    let sid = s.id.clone();
    let del = move |_| {
        let id = sid.clone();
        spawn_local(async move {
            match ipc::call::<_, ()>("set_delete", &json!({ "id": id })).await {
                Ok(()) => {
                    tick.try_update(|n| *n += 1);
                }
                Err(e) => ctx.error(e),
            }
        })
    };

    view! {
        <div class="set" class:done=done class:warmup=s.input.is_warmup>
            <span class="set-n" aria-label=if s.input.is_warmup { "Warm-up set" } else { "Set" }>{label}</span>
            {(!hide_weight).then(|| view! { <div class="stepper weight-step">
                <button type="button" class="step" aria-label="Less weight" on:click=move |_| step(weight, -2.5)>"−"</button>
                <input class="num" type="text" inputmode="decimal" aria-label="Weight in kg" placeholder="kg"
                    prop:value=move || weight.get() on:input=move |e| weight.set(event_target_value(&e)) on:change=move |_| save(None)/>
                <button type="button" class="step" aria-label="More weight" on:click=move |_| step(weight, 2.5)>"+"</button>
            </div> })}
            {if timed {
                view! {
                    <div class="stepper seconds-step">
                        <button type="button" class="step" aria-label="Five seconds less" on:click=move |_| step(seconds, -5.0)>"−"</button>
                        <input class="num" type="text" inputmode="numeric" aria-label="Duration in seconds" placeholder="s"
                            prop:value=move || seconds.get() on:input=move |e| seconds.set(event_target_value(&e)) on:change=move |_| save(None)/>
                        <button type="button" class="step" aria-label="Five seconds more" on:click=move |_| step(seconds, 5.0)>"+"</button>
                    </div>
                }.into_any()
            } else {
                view! {
                    <div class="stepper">
                        <button type="button" class="step" aria-label="Fewer reps" on:click=move |_| step(reps, -1.0)>"−"</button>
                        <input class="num" type="text" inputmode="numeric" aria-label="Reps" placeholder="reps"
                            prop:value=move || reps.get() on:input=move |e| reps.set(event_target_value(&e)) on:change=move |_| save(None)/>
                        <button type="button" class="step" aria-label="More reps" on:click=move |_| step(reps, 1.0)>"+"</button>
                    </div>
                }.into_any()
            }}
            <button type="button" class="check" class:on=done aria-pressed=done.to_string() aria-label="Set done"
                on:click=move |_| save(Some(!done))><span aria-hidden="true">{if done {"✓"} else {""}}</span></button>
            <IconButton icon=icondata::LuX label="Delete set" on_click=Callback::new(del)/>
        </div>
    }
}

/// Rest countdown from a stored end time (timers are throttled in the background, so the
/// remaining time is always computed from the clock, never by counting ticks).
#[component]
fn RestTimer(end: RwSignal<Option<f64>>) -> impl IntoView {
    let now = RwSignal::new(js_sys::Date::now());
    if let Ok(h) = set_interval_with_handle(
        move || now.set(js_sys::Date::now()),
        std::time::Duration::from_millis(500),
    ) {
        on_cleanup(move || h.clear());
    }
    let left = move || end.get().map(|e| ((e - now.get()) / 1000.0).ceil() as i64);
    view! {
        {move || left().map(|l| {
            let text = if l > 0 { format!("Rest {}:{:02}", l / 60, l % 60) } else { "Rest over".to_string() };
            view! {
                <div class="rest-bar" class:over=l <= 0 role="timer" aria-live="polite">
                    <span>{text}</span>
                    <Button variant=Variant::Ghost on_click=Callback::new(move |_| end.update(|e| if let Some(e) = e { *e = e.max(js_sys::Date::now()) + 30_000.0 }))>"+30 s"</Button>
                    <Button variant=Variant::Ghost on_click=Callback::new(move |_| end.set(None))>{if l > 0 { "Skip" } else { "Close" }}</Button>
                </div>
            }
        })}
    }
}

#[component]
fn FinishSheet(
    open: RwSignal<bool>,
    workout_id: String,
    initial: Option<Feel>,
    cardio: bool,
) -> impl IntoView {
    let ctx = use_ctx();
    let minutes = RwSignal::new(String::new());
    let score = RwSignal::new(initial.as_ref().map(|f| f.score));
    let note = RwSignal::new(initial.map(|f| f.note).unwrap_or_default());
    let busy = RwSignal::new(false);
    let workout_id = StoredValue::new(workout_id);
    let save = move |_| {
        let Some(sc) = score.get_untracked() else {
            return ctx.error("Pick how it felt, 1 to 10.".into());
        };
        let feel = Feel {
            score: sc,
            note: note.get_untracked(),
        };
        let id = workout_id.get_value();
        // Cardio is logged by duration typed in; blank keeps the started→finished time.
        let mins = match minutes.get_untracked().trim() {
            "" => None,
            m => match m.parse::<u32>() {
                Ok(v) if (1..=600).contains(&v) => Some(v),
                _ => return ctx.error("Duration must be 1-600 minutes.".into()),
            },
        };
        busy.set(true);
        spawn_local(async move {
            let mut r = ipc::call::<_, WorkoutSummary>(
                "workout_finish",
                &json!({ "id": id, "feel": feel }),
            )
            .await;
            if let (Ok(_), Some(m)) = (&r, mins) {
                r = ipc::call("workout_set_duration", &json!({ "id": id, "minutes": m })).await;
            }
            busy.set(false);
            match r {
                Ok(s) => {
                    open.set(false);
                    toast(ctx, format!("Workout saved · {}", summary_line(&s)));
                    ctx.refresh.update(|n| *n += 1);
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    view! {
        <Sheet open=open title="How did it feel?">
            <div class="stack">
                {cardio.then(|| view! {
                    <TextField label="Duration (minutes)" value=minutes inputmode="numeric" input_type="number"
                        hint="Leave blank to use the time since you started."/>
                })}
                <p class="t-sm muted">"1 = very easy, 10 = everything you had."</p>
                <div class="feel-scale" role="radiogroup" aria-label="Feel, 1 to 10">
                    {(1..=10u8).map(|n| view! {
                        <button type="button" class="feel" class:selected=move || score.get() == Some(n)
                            role="radio" aria-checked=move || (score.get() == Some(n)).to_string()
                            on:click=move |_| score.set(Some(n))>{n}</button>
                    }).collect_view()}
                </div>
                <div class="field">
                    <label for="feel-note">"Note (optional)"</label>
                    <textarea id="feel-note" rows="3" maxlength="2000" prop:value=move || note.get() on:input=move |e| note.set(event_target_value(&e))></textarea>
                </div>
                <Button busy=busy.into() on_click=Callback::new(save)>"Save workout"</Button>
            </div>
        </Sheet>
    }
}

// ------------------------------------------------------------------ exercise library

/// `pick_for`: a workout to add the tapped exercise to (then go back).
#[component]
pub fn ExercisesScreen(pick_for: Option<String>) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let q = RwSignal::new(String::new());
    let muscle = RwSignal::new(None::<&'static str>);
    let equipment = RwSignal::new(None::<&'static str>);
    let new_open = RwSignal::new(false);
    let list = LocalResource::new(move || {
        ctx.refresh.track();
        let f = ExerciseFilter {
            q: q.get(),
            muscle: muscle.get().map(String::from),
            equipment: equipment.get().map(String::from),
        };
        async move {
            ipc::call::<_, Vec<ExerciseSummary>>("exercises_search", &json!({ "filter": f })).await
        }
    });
    let tap = move |id: String| {
        if let Some(w) = pick_for.clone() {
            spawn_local(async move {
                match ipc::call::<_, ()>(
                    "workout_add_exercise",
                    &json!({ "workout_id": w, "exercise_id": id }),
                )
                .await
                {
                    Ok(()) => {
                        ctx.refresh.update(|n| *n += 1);
                        nav.back();
                    }
                    Err(e) => ctx.error(e),
                }
            })
        } else {
            nav.push(Screen::Exercise(id));
        }
    };
    view! {
        <div class="stack">
            <TextField label="Search" value=q placeholder="Name, e.g. squat"/>
            <div class="chips">
                {MUSCLES.into_iter().map(|m| view! {
                    <Chip label=m.into() selected=Signal::derive(move || muscle.get() == Some(m)) on_click=Callback::new(move |_| muscle.update(|x| *x = if *x == Some(m) { None } else { Some(m) }))/>
                }).collect_view()}
            </div>
            <div class="chips">
                {EQUIPMENT.into_iter().map(|m| view! {
                    <Chip label=m.into() selected=Signal::derive(move || equipment.get() == Some(m)) on_click=Callback::new(move |_| equipment.update(|x| *x = if *x == Some(m) { None } else { Some(m) }))/>
                }).collect_view()}
            </div>
            <Button variant=Variant::Ghost icon=icondata::LuPlus on_click=Callback::new(move |_| new_open.set(true))>"New exercise"</Button>
            {move || match list.get() {
                None => view! { <Loading rows=6/> }.into_any(),
                Some(Err(e)) => view! { <ErrorState message=e/> }.into_any(),
                Some(Ok(v)) if v.is_empty() => view! {
                    <EmptyState icon=icondata::LuSearchX title="No matches" body="Try fewer words or clear a filter. You can also add your own exercise."/>
                }.into_any(),
                Some(Ok(v)) => view! {
                    <div class="list">
                        {v.into_iter().map(|e| {
                            let id = e.id.clone();
                            let tap = tap.clone();
                            let sub = [Some(e.primary.join(", ")).filter(|s| !s.is_empty()), e.equipment.clone(), e.custom.then(|| "yours".to_string())]
                                .into_iter().flatten().collect::<Vec<_>>().join(" · ");
                            view! { <ListRow title=e.name subtitle=sub chevron=true on_click=Callback::new(move |_| tap(id.clone()))/> }
                        }).collect_view()}
                    </div>
                }.into_any(),
            }}
        </div>
        <NewExerciseSheet open=new_open/>
    }
}

#[component]
fn NewExerciseSheet(open: RwSignal<bool>) -> impl IntoView {
    let ctx = use_ctx();
    let name = RwSignal::new(String::new());
    let muscle = RwSignal::new(None::<&'static str>);
    let equipment = RwSignal::new(None::<&'static str>);
    let save = move |_| {
        let input = json!({ "input": {
            "name": name.get_untracked(),
            "primary": muscle.get_untracked().into_iter().collect::<Vec<_>>(),
            "equipment": equipment.get_untracked(),
            "instructions": "",
        }});
        spawn_local(async move {
            match ipc::call::<_, Exercise>("exercise_create", &input).await {
                Ok(e) => {
                    open.set(false);
                    name.set(String::new());
                    toast(ctx, format!("{} added to your library", e.name));
                    ctx.refresh.update(|n| *n += 1);
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    view! {
        <Sheet open=open title="New exercise">
            <div class="stack">
                <TextField label="Name" value=name/>
                <p class="t-sm muted">"Main muscle"</p>
                <div class="chips">
                    {MUSCLES.into_iter().map(|m| view! {
                        <Chip label=m.into() selected=Signal::derive(move || muscle.get() == Some(m)) on_click=Callback::new(move |_| muscle.set(Some(m)))/>
                    }).collect_view()}
                </div>
                <p class="t-sm muted">"Equipment"</p>
                <div class="chips">
                    {EQUIPMENT.into_iter().map(|m| view! {
                        <Chip label=m.into() selected=Signal::derive(move || equipment.get() == Some(m)) on_click=Callback::new(move |_| equipment.set(Some(m)))/>
                    }).collect_view()}
                </div>
                <Button on_click=Callback::new(save)>"Add"</Button>
            </div>
        </Sheet>
    }
}

#[component]
pub fn ExerciseScreen(id: String) -> impl IntoView {
    let ctx = use_ctx();
    let data = LocalResource::new(move || {
        let id = id.clone();
        async move {
            let e = ipc::call::<_, Exercise>("exercise_get", &json!({ "id": id })).await;
            if let Ok(e) = &e {
                ctx.title.set(Some(e.name.clone()));
            }
            e
        }
    });
    view! {
        {move || match data.get() {
            None => view! { <Loading rows=4/> }.into_any(),
            Some(Err(e)) => view! { <ErrorState message=e/> }.into_any(),
            Some(Ok(e)) => view! {
                <div class="stack-lg">
                    <Demo id=e.id.clone() name=e.name.clone()/>
                    <p class="t-sm">{[Some(e.primary.join(", ")), Some(e.secondary.join(", ")).filter(|s| !s.is_empty()).map(|s| format!("also {s}")), e.equipment.clone(), Some(e.category.clone()).filter(|s| !s.is_empty())]
                        .into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")}</p>
                    {(!e.aliases.is_empty()).then(|| view! { <p class="t-sm muted">{format!("Also called: {}", e.aliases.join(", "))}</p> })}
                    {(!e.instructions.is_empty()).then(|| view! {
                        <Card title="How to"><p class="instructions">{e.instructions.clone()}</p></Card>
                    })}
                    <p class="t-xs muted">{format!("Source: {} · Licence: {} · {}", e.source, e.license, e.attribution)}</p>
                </div>
            }.into_any(),
        }}
    }
}

/// Start/end images cross-fading (CSS keyframes), or a clean placeholder without media.
#[component]
fn Demo(id: String, name: String) -> impl IntoView {
    let movement = match name.to_lowercase().as_str() {
        "barbell squat" | "barbell back squat" | "back squat" => Some("squat"),
        "romanian deadlift" | "barbell romanian deadlift" => Some("hinge"),
        "barbell bench press" | "bench press" => Some("bench"),
        "barbell curl" | "dumbbell bicep curl" | "dumbbell curl" => Some("curl"),
        _ => None,
    };
    let media = LocalResource::new(move || {
        let id = id.clone();
        async move {
            ipc::call::<_, Vec<String>>("exercise_media", &json!({ "id": id }))
                .await
                .unwrap_or_default()
        }
    });
    view! {
        {move || {
            let alt = format!("{name} demonstration");
            if let Some(m)=movement {
                return view!{<div class="motion-demo"><img src=format!("movements/{m}.svg") alt=alt/></div>}.into_any();
            }
            let imgs = media.get().unwrap_or_default();
            match imgs.len() {
                0 => view! {
                    <div class="demo placeholder" role="img" aria-label="No demonstration downloaded">
                        <leptos_icons::Icon icon=icondata::LuDumbbell/>
                        <span class="t-sm muted">"No demo images. Download the media pack in Settings."</span>
                    </div>
                }.into_any(),
                1 => view! { <div class="demo"><img src=imgs[0].clone() alt=alt/></div> }.into_any(),
                _ => view! {
                    <div class="demo fade" role="img" aria-label=alt>
                        <img src=imgs[0].clone() alt="" class="a"/>
                        <img src=imgs[1].clone() alt="" class="b"/>
                    </div>
                }.into_any(),
            }
        }}
    }
}

// ------------------------------------------------------------------ Gadgetbridge

#[derive(serde::Deserialize, Clone, Default)]
struct GbLinkStatus {
    linked: bool,
    folder: Option<String>,
    last_import: Option<String>,
}

fn gb_offset() -> i32 {
    // Offset east of UTC from the webview clock (`local_minus_utc`, not getTimezoneOffset).
    Local::now().offset().local_minus_utc()
}

/// Checks the linked Gadgetbridge export on start and then every minute; Rust reads it at most
/// every minute and only when the file changed (D48).
pub fn gb_auto_install(ctx: Ctx) {
    let run = move || {
        spawn_local(async move {
            if let Ok(v) =
                ipc::call::<_, serde_json::Value>("health_connect", &json!({"action":"auto"})).await
                && v["changed"].as_u64().unwrap_or_default() > 0
            {
                ctx.refresh.try_update(|n| *n += 1);
            }
            match ipc::call::<_, Option<GbResult>>(
                "watch_sync",
                &json!({"utc_offset_s":gb_offset()}),
            )
            .await
            {
                Ok(Some(report)) if report.added + report.step_days + report.health_days > 0 => {
                    ctx.refresh.try_update(|n| *n += 1);
                    if report.added > 0 {
                        ctx.toast.try_set(Some(Toast {
                            msg: format!("Watch workouts added · {}", report.added),
                            undo: None,
                        }));
                    }
                }
                Err(e) if e.contains("watch file") => {
                    ctx.toast.try_set(Some(Toast { msg: e, undo: None }));
                }
                _ => (),
            }
            let r = ipc::call::<_, Option<GbResult>>(
                "gb_auto",
                &json!({ "utc_offset_s": gb_offset(), "force": false }),
            )
            .await;
            if let Ok(Some(r)) = r
                && (r.added + r.step_days + r.health_days) > 0
            {
                ctx.refresh.update(|n| *n += 1);
            }
        })
    };
    run();
    if let Ok(h) = set_interval_with_handle(run, std::time::Duration::from_secs(60)) {
        on_cleanup(move || h.clear());
    }
}

/// Link Gadgetbridge's auto-export folder, then imports happen by themselves (D48).
#[component]
fn GbAutoCard() -> impl IntoView {
    let ctx = use_ctx();
    let busy = RwSignal::new(false);
    let status = LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call0::<GbLinkStatus>("gb_link_status").await }
    });
    let link = move |_| {
        busy.try_set(true);
        spawn_local(async move {
            let r = ipc::call0::<GbLinkStatus>("gb_link").await;
            busy.try_set(false);
            match r {
                Ok(s) if s.linked => {
                    toast(ctx, "Folder linked. Importing…".to_string());
                    now(ctx, busy);
                }
                Ok(_) => {}
                Err(e) => ctx.error(e),
            }
        })
    };
    let refresh = move |_| {
        busy.try_set(true);
        spawn_local(async move {
            // Ask Gadgetbridge for a fresh export, give it a moment, then read whatever is there.
            let _ = ipc::call0::<()>("gb_request_export").await;
            set_timeout(move || now(ctx, busy), std::time::Duration::from_secs(15));
        })
    };
    let unlink = move |_| {
        spawn_local(async move {
            match ipc::call0::<()>("gb_unlink").await {
                Ok(()) => ctx.refresh.update(|n| *n += 1),
                Err(e) => ctx.error(e),
            }
        })
    };
    view! {
        <Card title="Automatic import">
            {move || match status.get() {
                Some(Ok(s)) if s.linked => view! {
                    <p class="t-sm">{format!("Linked: {}", s.folder.clone().unwrap_or_default())}</p>
                    <p class="t-sm muted">{match s.last_import.as_deref() {
                        Some(t) if !t.is_empty() => format!("Last new data: {} UTC. Pulse checks every minute while open. New readings depend on the watch export.", t.get(..16).unwrap_or(t).replace('T', " ")),
                        _ => "Nothing imported yet. Pulse checks every minute while open. New readings depend on the watch export.".to_string(),
                    }}</p>
                    <div class="row-wrap">
                        <Button busy=busy.into() on_click=Callback::new(refresh)>"Import now"</Button>
                        <Button variant=Variant::Ghost on_click=Callback::new(unlink)>"Unlink"</Button>
                    </div>
                }.into_any(),
                _ => view! {
                    <p class="t-sm muted">"In Gadgetbridge: Settings → Automations → turn on database auto-export to a folder (for example Documents/Gadgetbridge). Then link that folder here. Optional: Settings → Developer options → Intent API, so \"Import now\" can ask for a fresh export."</p>
                    <Button icon=icondata::LuFolderOpen busy=busy.into() on_click=Callback::new(link)>"Link export folder"</Button>
                }.into_any(),
            }}
        </Card>
    }
}

fn now(ctx: Ctx, busy: RwSignal<bool>) {
    busy.try_set(true);
    spawn_local(async move {
        let r = ipc::call::<_, Option<GbResult>>(
            "gb_auto",
            &json!({ "utc_offset_s": gb_offset(), "force": true }),
        )
        .await;
        busy.try_set(false);
        match r {
            Ok(Some(r)) => toast(
                ctx,
                format!(
                    "{} new activities, steps for {} days, {} health values",
                    r.added, r.step_days, r.health_days
                ),
            ),
            Ok(None) => toast(ctx, "No new export since last time.".to_string()),
            Err(e) => ctx.error(e),
        }
        ctx.refresh.update(|n| *n += 1);
    })
}

#[component]
pub fn GbImportScreen() -> impl IntoView {
    let ctx = use_ctx();
    let preview = RwSignal::new(None::<GbPreview>);
    let busy = RwSignal::new(false);
    let batches = LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call0::<Vec<ImportBatch>>("gb_batches").await }
    });
    let pick = move |_| {
        busy.try_set(true);
        // Offset east of UTC from the webview clock (`local_minus_utc`, not getTimezoneOffset).
        let offset = Local::now().offset().local_minus_utc();
        spawn_local(async move {
            let r =
                ipc::call::<_, Option<GbPreview>>("gb_pick", &json!({ "utc_offset_s": offset }))
                    .await;
            busy.try_set(false);
            match r {
                Ok(p) => {
                    preview.try_set(p);
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    let commit = move |_| {
        busy.try_set(true);
        spawn_local(async move {
            let r = ipc::call0::<GbResult>("gb_commit").await;
            busy.try_set(false);
            match r {
                Ok(r) => {
                    preview.set(None);
                    toast(
                        ctx,
                        format!(
                            "Imported {} activities ({} already here), steps for {} days",
                            r.added, r.duplicates, r.step_days
                        ),
                    );
                    ctx.refresh.update(|n| *n += 1);
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    let cancel = move |_| {
        preview.set(None);
        spawn_local(async move {
            let _ = ipc::call0::<()>("gb_cancel").await;
        })
    };
    view! {
        <div class="stack-lg">
            <HealthConnectCard/>
            <WatchHeart/>
            <GbAutoCard/>
            <p class="t-sm muted">"Choose a Garmin activity .fit file or a Gadgetbridge database or export zip. Files stay on this phone."</p>
            {move || preview.get().is_none().then(|| view! {
                <Button icon=icondata::LuFileUp busy=busy.into() on_click=Callback::new(pick)>"Choose FIT or Gadgetbridge file"</Button>
            })}
            {move || preview.get().map(|p| view! {
                <Card title="Preview">
                    <p class="t-sm">{format!("{} · {} device{}", p.file_name, p.devices, if p.devices == 1 { "" } else { "s" })}</p>
                    <p class="t-md">{format!("{} new activities · {} already imported · steps for {} days", p.new, p.duplicates, p.step_days)}</p>
                    <p class="t-sm muted">{format!("Read from {}", p.sample_tables.join(", "))}</p>
                    {(!p.other_tables.is_empty()).then(|| view! {
                        <p class="t-sm muted">{format!("Not imported ({} tables Pulse doesn't use yet): {}", p.other_tables.len(), p.other_tables.join(", "))}</p>
                    })}
                </Card>
                <div class="list">
                    {p.activities.iter().rev().take(50).map(|a| {
                        let sub = [Some(fmt_duration(a.duration_s)), a.steps.map(|s| format!("{} steps", thousands(s))), a.avg_hr.map(|h| format!("avg {h} bpm")), a.kcal.map(|k| format!("{k:.0} kcal"))]
                            .into_iter().flatten().collect::<Vec<_>>().join(" · ");
                        view! { <ListRow title=format!("{} · {}", a.local_date.format("%a %-d %b"), a.kind) subtitle=sub trailing=if a.duplicate { "already here".to_string() } else { "new".to_string() }/> }
                    }).collect_view()}
                </div>
                <div class="row-wrap">
                    <Button busy=busy.into() disabled=p.new == 0 && p.step_days == 0 on_click=Callback::new(commit)>"Import"</Button>
                    <Button variant=Variant::Ghost on_click=Callback::new(cancel)>"Cancel"</Button>
                </div>
            })}
            <section class="section">
                <h3 class="section-title">"Past imports"</h3>
                {move || match batches.get() {
                    None => view! { <Loading rows=1/> }.into_any(),
                    Some(Err(e)) => view! { <ErrorState message=e/> }.into_any(),
                    Some(Ok(b)) if b.is_empty() => view! { <p class="muted t-sm">"None yet."</p> }.into_any(),
                    Some(Ok(b)) => view! {
                        <div class="list">
                            {b.into_iter().map(|b| {
                                let id = b.id.clone();
                                let undone = b.undone;
                                view! {
                                    <div class="row">
                                        <span class="row-text">
                                            <span class="row-title">{b.source_filename.clone()}</span>
                                            <span class="row-sub">{format!("{}{}", b.created_at.get(..10).unwrap_or(""), if undone { " · undone" } else { "" })}</span>
                                        </span>
                                        {(!undone).then(|| view! {
                                            <Button variant=Variant::Ghost on_click=Callback::new(move |_| {
                                                let id = id.clone();
                                                spawn_local(async move {
                                                    match ipc::call::<_, usize>("import_undo", &json!({ "batch_id": id })).await {
                                                        Ok(n) => { toast(ctx, format!("Removed {n} imported items")); ctx.refresh.update(|n| *n += 1) }
                                                        Err(e) => ctx.error(e),
                                                    }
                                                })
                                            })>"Undo"</Button>
                                        })}
                                    </div>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any(),
                }}
            </section>
        </div>
    }
}

// ------------------------------------------------------------------ media pack (Settings)

fn mb(b: u64) -> String {
    format!("{:.0} MB", b as f64 / 1_000_000.0)
}

/// Explicit download of exercise photos: size shown first, progress, cancel.
#[component]
pub fn MediaPackCard() -> impl IntoView {
    let ctx = use_ctx();
    let status = RwSignal::new(None::<Result<pulse_types::MediaStatus, String>>);
    let load =
        move || spawn_local(async move { status.set(Some(ipc::call0("media_status").await)) });
    load();
    // Poll only while a download runs.
    if let Ok(h) = set_interval_with_handle(
        move || {
            if status.with_untracked(|s| matches!(s, Some(Ok(m)) if m.running)) {
                load();
            }
        },
        std::time::Duration::from_millis(1000),
    ) {
        on_cleanup(move || h.clear());
    }
    let run = move |cmd: &'static str| {
        spawn_local(async move {
            if let Err(e) = ipc::call0::<()>(cmd).await {
                ctx.error(e);
            }
            load();
        })
    };
    view! {
        <Card title="Exercise media pack">
            {move || match status.get() {
                None => view! { <Loading rows=1/> }.into_any(),
                Some(Err(e)) => view! { <p class="error-text t-sm">{e}</p> }.into_any(),
                Some(Ok(m)) => view! {
                    <div class="stack">
                        <p class="t-sm muted">"Start and end photos for exercises from free-exercise-db (public domain). Downloaded from raw.githubusercontent.com only when you tap Download; nothing else is fetched."</p>
                        <p class="t-md">{format!("{} of {} images on this phone", m.downloaded, m.total)}</p>
                        {(m.downloaded < m.total).then(|| view! { <p class="t-sm">{format!("About {} to download (estimate)", mb(m.est_remaining_bytes))}</p> })}
                        {m.error.clone().map(|e| view! { <p class="t-sm error-text">{format!("{} failed: {e}", m.failed)}</p> })}
                        {if m.running {
                            view! { <Button variant=Variant::Secondary on_click=Callback::new(move |_| run("media_cancel"))>"Cancel download"</Button> }.into_any()
                        } else if m.downloaded < m.total {
                            view! { <Button variant=Variant::Secondary icon=icondata::LuDownload on_click=Callback::new(move |_| run("media_download"))>{format!("Download ({})", mb(m.est_remaining_bytes))}</Button> }.into_any()
                        } else {
                            view! { <p class="t-sm muted">"All downloaded."</p> }.into_any()
                        }}
                    </div>
                }.into_any(),
            }}
        </Card>
    }
}

#[component]
fn HealthConnectCard() -> impl IntoView {
    let ctx = use_ctx();
    let state = RwSignal::new(serde_json::Value::Null);
    let busy = RwSignal::new(false);
    let request = move |action: &'static str| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let value =
                ipc::call::<_, serde_json::Value>("health_connect", &json!({"action":action}))
                    .await
                    .unwrap_or_else(|_| json!({"status":"error"}));
            if value["changed"].as_u64().unwrap_or_default() > 0 {
                ctx.refresh.try_update(|n| *n += 1);
            }
            state.try_set(value);
            busy.try_set(false);
        })
    };
    request("status");
    let linked = move || state.with(|v| matches!(v["source"].as_str(), Some("samsung" | "garmin")));
    // Permission prompts and Android Settings return to the same mounted screen.
    let handle = window_event_listener(leptos::ev::focus, move |_| {
        if busy.try_get_untracked() == Some(false) {
            request("status");
        }
    });
    on_cleanup(move || handle.remove());
    let background = move || state.with(|v| v["background"].as_str() == Some("on"));
    view! {
        <Card title="Health Connect">
            <p class="t-sm muted">"Keep your watch paired with its app. Allow that app to write to Health Connect, then pick one source below. Pulse reads steps, heart rate, active calories and workouts from today and yesterday. Paired hubs share imported data with Wren."</p>
            <p class="heart-reading" role="status">{move ||state.with(|v|{
                let name=match v["source"].as_str(){Some("samsung")=>"Samsung Health",Some("garmin")=>"Garmin Connect",_=>""};
                match v["status"].as_str(){
                    Some("unsupported")=>"Requires Android 14 or newer.".into(),
                    Some("permission")=>format!("{name} · Allow access, then tap Sync now."),
                    Some("ready")=>{
                        let grants=v["grants"].as_u64().unwrap_or_default();
                        let count=v["sessions"].as_u64().unwrap_or_default();
                        if v["days"]==0 && count==0 {format!("{name} · No recent records. Check sharing in both apps.")}
                        else {format!("{name} · {count} workouts found · {grants}/4 permissions")}
                    },
                    Some("linked")=>format!("{name} · Checks every minute while open"),
                    Some("off")=>"Choose a source".into(),
                    Some("busy")=>"Sync in progress".into(),
                    Some(_)=>"Cannot read Health Connect. Check permissions and retry.".into(),
                    None=>"Checking…".into()
                }
            })}</p>
            {move || (state.get()["status"]!="unsupported").then(||view!{
                <div class="row-wrap">
                    <Button variant=Variant::Secondary on_click=Callback::new(move |_|request("samsung"))>"Samsung Health"</Button>
                    <Button variant=Variant::Secondary on_click=Callback::new(move |_|request("garmin"))>"Garmin Connect"</Button>
                </div>
                {move ||linked().then(||view!{
                    <div class="row-wrap">
                        <Button busy=busy.into() on_click=Callback::new(move |_|request("sync"))>"Sync now"</Button>
                        <Button variant=Variant::Ghost on_click=Callback::new(move |_|request("off"))>"Disconnect"</Button>
                    </div>
                    <h3>"Background sync"</h3>
                    <p class="t-sm muted" role="status">{move ||state.with(|v|{
                        let last=v["checked"].as_i64().filter(|n|*n>0)
                            .and_then(chrono::DateTime::from_timestamp_millis)
                            .map(|t|t.with_timezone(&Local).format("%a %H:%M").to_string());
                        match v["background"].as_str(){
                            Some("on") =>format!("On · {}. Android schedules checks about every 15 minutes and may delay them.",last.map(|s|format!("Last checked {s}")).unwrap_or_else(||"Waiting for first check".into())),
                            Some("permission")=>"Allow background access in Health Connect → App permissions → Pulse → Additional access.".into(),
                            Some("unsupported")=>"This phone needs an Android Health Connect update for background access.".into(),
                            _=>"Check while Pulse is closed, about every 15 minutes. Paired devices also run normal hub sync.".into()
                        }
                    })}</p>
                    {move ||state.with(|v|v["background"]!="unsupported").then(|| view!{
                        <Button variant=Variant::Secondary on_click=Callback::new(move |_|request(if untrack(background) {"pause"} else {"enable"}))>{move||if background() {"Turn off background sync"}else{"Enable background sync"}}</Button>
                    })}
                })}
                <Button variant=Variant::Ghost on_click=Callback::new(move |_|request("settings"))>"Health Connect settings"</Button>
            })}
        </Card>
    }
}

#[component]
fn WatchHeart() -> impl IntoView {
    let status = RwSignal::new(serde_json::Value::Null);
    let waiting = RwSignal::new(false);
    let request = move |action: &'static str| {
        if waiting.get_untracked() {
            return;
        }
        waiting.set(true);
        spawn_local(async move {
            let result =
                ipc::call::<_, serde_json::Value>("watch_heart", &json!({"action":action})).await;
            status.try_set(result.unwrap_or_else(|_| json!({"state":"unsupported"})));
            waiting.try_set(false);
        })
    };
    request("status");
    let active = move || {
        status.with(|v| {
            matches!(
                v["state"].as_str(),
                Some("scanning" | "connecting" | "live" | "confirm" | "contact")
            )
        })
    };
    if let Ok(handle) = set_interval_with_handle(
        move || {
            if status.try_with_untracked(|v| {
                matches!(
                    v["state"].as_str(),
                    Some("scanning" | "connecting" | "live" | "confirm" | "contact")
                )
            }) == Some(true)
            {
                request("status")
            }
        },
        std::time::Duration::from_secs(2),
    ) {
        on_cleanup(move || handle.clear())
    }
    view! {
        <Card title="tactix 7 · Direct sync (beta)">
            <p class="t-sm muted">"Keep Pulse open. Choose your paired watch or use Pair Phone on the watch. Pulse listens for steps and heart rate and checks the last 24 hours of workouts every minute."</p>

            <p class="heart-reading" role="status">{move ||status.with(|v|match v["state"].as_str(){
                Some("live")=>{
                    let mut line=vec![];
                    if let Some(hr)=v["bpm"].as_u64(){line.push(format!("{hr} bpm"))}
                    if let Some(n)=v["steps"].as_i64(){line.push(format!("{} steps",thousands(n)))}
                    if line.is_empty(){"Connected".into()}else{line.join(" · ")}
                },
                Some("scanning")=>"Looking for your watch…".into(),
                Some("confirm")=>"Confirm your watch".into(),
                Some("connecting")=>"Connecting…".into(),
                Some("contact")=>"Check watch fit".into(),
                Some("permission")=>"Allow nearby devices, then try again.".into(),
                Some("bluetooth")=>"Turn on Bluetooth to connect.".into(),
                Some("unsupported")=>"Requires Android 12 or later.".into(),
                Some("timeout"|"failed"|"disconnected")=>"No signal. Check the watch and retry.".into(),
                _=>"Not connected".into(),
            })}</p>
            <p class="t-sm muted">{move ||status.with(|v|v["transfer"].as_str().unwrap_or("").to_string())}</p>
            <Button on_click=Callback::new(move |_|request(if untrack(active) {"stop"}else{"direct"}))>{move||if active(){"Disconnect"}else{"Connect watch"}}</Button>
            {move||(!active()).then(||view!{
                <p class="t-sm muted">"For heart rate only, start Broadcast Heart Rate on the watch."</p>
                <Button variant=Variant::Secondary on_click=Callback::new(move |_|request("start"))>"Use heart-rate broadcast"</Button>
            })}
        </Card>
    }
}

fn display_load(kg: f64) -> String {
    thousands(kg.round() as i64)
}

#[test]
fn weekly_and_session_loads_round_halves_up() {
    assert_eq!(display_load(3172.5), "3,173");
    assert_eq!(display_load(-0.0), "0");
}

#[test]
fn actuals_ignore_warmups_and_unchecked_targets() {
    let set = |done, is_warmup, kg, duration_s| WorkoutSet {
        id: "s".into(),
        set_index: 0,
        input: pulse_types::SetInput {
            done,
            is_warmup,
            weight_kg: kg,
            duration_s,
            ..Default::default()
        },
    };
    let rows = [
        set(true, true, Some(5.0), None),
        set(true, false, Some(12.5), Some(45)),
        set(false, false, Some(40.0), Some(60)),
        set(true, false, None, None),
    ];
    assert_eq!(actuals(&rows), "2 of 3 done · 12.5 kg × 45 s");
}

#[test]
fn rest_timer_respects_interval_recovery_and_the_final_effort() {
    let mut cue = ProgrammeGuidance {
        check: false,
        rest_s: Some(60),
        recovery_s: Some(120),
        include_final_recovery: false,
    };
    assert_eq!(rest_after(Some(cue), false), Some(120.0));
    assert_eq!(rest_after(Some(cue), true), None);
    cue.include_final_recovery = true;
    assert_eq!(rest_after(Some(cue), true), Some(120.0));
    cue.recovery_s = None;
    assert_eq!(rest_after(Some(cue), false), Some(60.0));
    cue.rest_s = None;
    cue.check = true;
    assert_eq!(rest_after(Some(cue), true), None);
    assert_eq!(rest_after(None, true), Some(DEFAULT_REST_S));
}

#[test]
fn week_strip_keeps_saturday_to_tuesday_together() {
    let sat = NaiveDate::from_ymd_opt(2026, 3, 28).unwrap();
    let plan = ProgrammeStatus {
        instance_id: "id".into(),
        name: "test".into(),
        start_date: sat,
        position: Some(pulse_types::ProgrammePosition {
            week: 1,
            template_week: 1,
            cycle: 1,
            weeks: 20,
        }),
        repeat_from_week: Some(17),
        next: None,
        targets: vec![],
    };
    for offset in 0..7 {
        assert_eq!(
            training_week_start(
                sat + chrono::Duration::days(offset),
                std::slice::from_ref(&plan)
            ),
            sat
        );
    }
    assert_eq!(
        training_week_start(sat + chrono::Duration::days(3), &[]),
        sat + chrono::Duration::days(2)
    );
}
