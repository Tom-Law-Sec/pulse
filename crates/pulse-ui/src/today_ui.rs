//! Today dashboard: insights, calendar, habits and to-dos, last workout, month spend, food.
//! Each card loads on its own, is tappable, and has its own empty state.

use crate::components::*;
use crate::habits_ui::use_ctx;
use crate::ipc;
use crate::nav::{Screen, use_nav};
use crate::workouts_ui::{summary_line, thousands};
use chrono::{Datelike, Local, NaiveDate};
use leptos::prelude::*;
use leptos_icons::Icon;
use pulse_types::*;
use serde::Deserialize;
use serde_json::json;

fn today() -> NaiveDate {
    Local::now().date_naive()
}

#[derive(Deserialize)]
struct Setup {
    currency: Option<String>,
}

/// Words for a structured insight, and the tab it leads to.
pub fn insight_text(i: &Insight) -> (String, Screen) {
    match i {
        Insight::Workouts { done, planned } if *planned > 0 => (
            format!("{done} of {planned} planned workouts done this week."),
            Screen::Health,
        ),
        Insight::Workouts { done, .. } => (
            format!(
                "{done} workout{} logged this week.",
                if *done == 1 { "" } else { "s" }
            ),
            Screen::Health,
        ),
        Insight::ProteinUnder {
            days_under,
            days_logged,
            target_g,
        } => (
            format!(
                "Protein was under your {target_g:.0} g target on {days_under} of the last {days_logged} days you logged."
            ),
            Screen::Health,
        ),
        Insight::Budget {
            category,
            spent_minor,
            budget_minor,
            currency,
            days_left,
        } => (
            format!(
                "{category}: {} of {} spent, {days_left} day{} left this month.",
                format_minor(*spent_minor, currency),
                format_minor(*budget_minor, currency),
                if *days_left == 1 { "" } else { "s" }
            ),
            Screen::Finance,
        ),
        Insight::Streak {
            habit,
            current,
            unit,
        } => {
            let u = match (unit, *current == 1) {
                (StreakUnit::Days, true) => "day",
                (StreakUnit::Days, false) => "days",
                (StreakUnit::Weeks, true) => "week",
                (StreakUnit::Weeks, false) => "weeks",
                (StreakUnit::Months, true) => "month",
                (StreakUnit::Months, false) => "months",
            };
            (
                format!("{habit}: {current} {u} in a row. Keep it going."),
                Screen::Habits,
            )
        }
    }
}

#[component]
pub fn TodayScreen() -> impl IntoView {
    view! {
        <div class="stack-lg dashboard">
            <crate::hub_ui::HubBanner/>
            <Welcome/>
            <WrenPanel/>
            <TasksAndHabits/>
            <Schedule/>
            <Numbers/>
            <Insights/>
            <LastWorkout/>
        </div>
    }
}

/// Wren's latest message with its suggested replies, and the way into the chat.
#[component]
fn WrenPanel() -> impl IntoView {
    let nav = use_nav();
    let chat = crate::chat::use_chat();
    let ask = move |q: Option<String>| {
        if let Some(q) = q {
            chat.send(q, || ());
        }
        nav.tab(Screen::Chat);
    };
    let mood = crate::hub_ui::wren_mood(chat.state);
    let said = move || {
        if chat.paired() {
            return chat.log.with(|l| {
                l.iter()
                    .rev()
                    .find(|e| e.role == "wren" && !e.text.is_empty())
                    .map(|e| gist(&e.text))
            });
        }
        chat.msgs
            .with(|m| m.iter().rev().find(|m| m.from_wren).map(|m| m.text.clone()))
    };
    // Wren's own suggested replies; before any, the two quick questions.
    let replies = move || {
        let r = chat.replies.get();
        if r.is_empty() {
            vec![
                "What's left today?".to_string(),
                "Did I train today?".to_string(),
            ]
        } else {
            r
        }
    };
    view! {
        <section class="wren-hero" aria-label="Wren">
            <div class="wren-hero-top">
                <crate::wren::Wren state=mood size=76/>
                <div class="wren-say">
                    <span class="mono">"Wren · "{move || mood.get().label()}</span>
                    <p>{move || said().unwrap_or_else(|| "Ask me about your day.".to_string())}</p>
                </div>
            </div>
            <div class="replies">
                {move || replies().into_iter().enumerate().map(|(i, r)| {
                    let q = r.clone();
                    let v = if i == 0 { Variant::Primary } else { Variant::Secondary };
                    view! { <Button variant=v on_click=Callback::new(move |_| ask(Some(q.clone())))>{r}</Button> }
                }).collect_view()}
            </div>
            <button class="ask-wren" on:click=move |_| ask(None)>
                <span>"Ask Wren"</span>
                <span class="send" aria-hidden="true"><Icon icon=icondata::LuArrowUp/></span>
            </button>
        </section>
    }
}

/// Days in a row where every due habit was done, and the best such run in `cells`.
/// Days with nothing due don't break a run; an unfinished today doesn't either.
pub fn day_streaks(cells: &[HeatCell], today: NaiveDate) -> (u32, u32) {
    let met = |c: &HeatCell| c.due > 0 && c.done >= c.due;
    let (mut run, mut best) = (0u32, 0u32);
    for c in cells.iter().filter(|c| c.due > 0) {
        if met(c) {
            run += 1;
            best = best.max(run);
        } else if c.date != today {
            run = 0;
        }
    }
    (run, best)
}

/// To-dos with today's due habits in one list, then the habits heatmap with three figures.
#[component]
fn TasksAndHabits() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let data = crate::habits_ui::overview_resource(366);
    move || {
        match data.get() {
        None => view! { <Loading rows=3/> }.into_any(),
        Some(Err(e)) => view! { <ErrorState message=e on_retry=Callback::new(move |_| ctx.refresh.update(|n| *n += 1))/> }.into_any(),
        Some(Ok(o)) => {
            let today = o.today;
            let any_habits = !o.habits.is_empty();
            let due: Vec<HabitToday> = o.habits.into_iter().filter(|h| h.due || h.done).collect();
            let total = due.len() + o.todos.len();
            let done = due.iter().filter(|h| h.done).count() + o.todos.iter().filter(|t| t.done).count();
            let (current, best) = day_streaks(&o.heatmap, today);
            let recent: Vec<HeatCell> = o.heatmap.iter().rev().take(18 * 7).rev().cloned().collect();
            let rate = o.rate_30.map_or("–".to_string(), |r| format!("{:.0}%", r * 100.0));
            let habit_rows = due.into_iter().map(|item| view! {
                <crate::habits_ui::HabitRow item=item today=today tagged=true/>
            }).collect_view();
            view! {
                <section class="section">
                    <div class="section-head">
                        <h2 class="section-title">"Tasks"</h2>
                        <span class="mono">{(total > 0).then(|| format!("{done} of {total}"))}</span>
                    </div>
                    {(total>0).then(|| bar(pct(done as i64,total as i64)))}
                    <crate::habits_ui::Todos todos=o.todos.clone() today=today>{habit_rows}</crate::habits_ui::Todos>
                </section>
                <section class="section">
                    <div class="section-head">
                        <h2 class="section-title">"Habits"</h2>
                        {any_habits.then(|| view! { <span class="mono">"Last 18 weeks"</span> })}
                    </div>
                    {if any_habits {
                        view! { <div class="card">
                            <crate::viz::Heatmap cells=recent label="All habits, last 18 weeks".into() noun="habits".to_string()/>
                            <div class="hm-stats">
                                <div class="figure"><b>{current}</b><span>"Current streak"</span></div>
                                <div class="figure"><b>{best}</b><span>"Best streak"</span></div>
                                <div class="figure"><b>{rate}</b><span>"Last 30 days"</span></div>
                            </div>
                        </div> }.into_any()
                    } else {
                        view! { <Card><EmptyState icon=icondata::LuListChecks title="No habits yet"
                            body="Add one on the Habits tab. Habits show up here on the days they're due."
                            action=("Open Habits", Callback::new(move |_| nav.tab(Screen::Habits)))/></Card> }.into_any()
                    }}
                </section>
            }.into_any()
        }
    }
    }
}

/// Today's events and planned workouts, in time order (untimed workouts last).
#[component]
fn Schedule() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let status = RwSignal::new(None::<pulse_types::SyncStatus>);
    crate::calendar_ui::status_resource(status);
    // Tracks refresh so a new day is picked up.
    let t = Memo::new(move |_| {
        ctx.refresh.track();
        today()
    });
    let events = crate::calendar_ui::events_resource(t, t);
    let health = LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call::<_, HealthDay>("health_day", &json!({ "date": today() })).await }
    });
    let body = move || {
        let (Some(ev), Some(h)) = (events.get(), health.get()) else {
            return view! { <Loading rows=2/> }.into_any();
        };
        let ev = match ev {
            Ok(v) => v,
            Err(e) => return view! { <p class="muted t-sm">{e}</p> }.into_any(),
        };
        let sessions: Vec<ScheduledSession> = h
            .map(|h| h.sessions)
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.status != SessionStatus::Skipped)
            .collect();
        let now = Local::now().format("%H:%M").to_string();
        let day = today().to_string();
        let left = ev
            .iter()
            .filter(|e| e.all_day || e.last_day > day || e.end_hm > now)
            .count()
            + sessions
                .iter()
                .filter(|s| s.status != SessionStatus::Done)
                .count();
        let head = view! {
            <div class="section-head">
                <h2 class="section-title">"Schedule"</h2>
                <span class="mono">{(left > 0).then(|| format!("{left} left"))}</span>
            </div>
        };
        if ev.is_empty() && sessions.is_empty() {
            return view! { {head} <Card on_click=Callback::new(move |_| nav.push(Screen::Calendar))>
                <p class="muted t-sm">"Nothing scheduled today."</p>
            </Card> }.into_any();
        }
        // Google-Calendar-style hour grid for today's events; tap a block to open it.
        let grid = (!ev.is_empty()).then(|| {
            let t = today();
            let (a, b) = crate::calendar_ui::compact_hours(&ev, t);
            view! { <Card>{crate::calendar_ui::day_grid(&ev, t, a, b)}</Card> }
        });
        let s_rows = sessions.into_iter().map(|s| {
            let sub = if s.cardio { format!("{} · cardio", s.program_name) } else {
                format!("{} · {} exercise{}", s.program_name, s.exercise_count, if s.exercise_count == 1 { "" } else { "s" })
            };
            let status = s.status;
            let (title, s2) = (s.day_name.clone(), s.clone());
            view! {
                <div class="row">
                    <span class="time">"–"</span>
                    <span class="row-text"><span class="row-title">{title}</span><span class="row-sub">{sub}</span></span>
                    {match status {
                        SessionStatus::Done => view! { <span class="mono faint">"Done"</span> }.into_any(),
                        st => view! { <Button variant=Variant::Secondary small=true
                            on_click=Callback::new(move |_| crate::workouts_ui::start_session(s2.clone(), ctx, nav))>
                            {if st == SessionStatus::InProgress { "Resume" } else { "Start" }}</Button> }.into_any(),
                    }}
                </div>
            }
        }).collect_view();
        view! { {head} {grid} <div class="list">{s_rows}</div> }.into_any()
    };
    view! {
        <section class="section">
            {body}
            {move || status.get().filter(|s| s.configured && s.last.as_ref().is_some_and(|r| r.status == "offline")).map(|s| view! {
                <p class="muted t-sm">{format!("Calendar offline · last synced {}", s.last_ok_at.as_deref().map_or("never".to_string(), crate::calendar_ui::when_local))}</p>
            })}
        </section>
    }
}

/// Percent of `part` in `whole` for a progress bar, integers only (money never goes through floats).
fn pct(part: i64, whole: i64) -> i64 {
    if whole <= 0 {
        0
    } else {
        (part.saturating_mul(100) / whole).clamp(0, 100)
    }
}

fn bar(p: i64) -> impl IntoView {
    view! { <span class="progress" role="progressbar" aria-valuenow=p.to_string() aria-valuemin="0" aria-valuemax="100"><i style:width=format!("{p}%")></i></span> }
}

/// The first paragraph of a reply without its Markdown marks, for the one-line card.
/// shortcut: crude, no lists or tables; upgrade if the card should render Markdown.
fn gist(md: &str) -> String {
    let first = md
        .split("\n\n")
        .map(str::trim)
        .find(|p| !p.is_empty())
        .unwrap_or("");
    let mut s = first
        .trim_start_matches(['#', '>', '-', ' '])
        .replace(['*', '`'], "");
    while let Some(i) = s.find("](") {
        let Some(j) = s[i..].find(')') else { break };
        s.replace_range(i..=i + j, "");
    }
    s.replace(['[', ']'], "")
}

/// Eaten and spent, each with a bar when there's a target.
#[component]
fn Numbers() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let health = LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call::<_, HealthDay>("health_day", &json!({ "date": today() })).await }
    });
    let money = LocalResource::new(move || {
        ctx.refresh.track();
        async move {
            let s = ipc::call0::<Setup>("finance_setup").await?;
            // No currency chosen yet: Finance hasn't been set up, so there is nothing to spend.
            let Some(currency) = s.currency else {
                return Ok(None);
            };
            let month = today().with_day(1).expect("day 1");
            ipc::call::<_, MonthSummary>(
                "finance_month",
                &json!({ "month": month, "currency": currency }),
            )
            .await
            .map(Some)
        }
    });
    let eaten = move || match health.get() {
        None => view! { <Loading rows=1/> }.into_any(),
        Some(Err(e)) => view! { <p class="muted t-sm num-row">{e}</p> }.into_any(),
        Some(Ok(h)) => {
            let (t, g) = (h.nutrition.totals, h.nutrition.targets);
            let line = match g.kcal {
                Some(x) => format!(
                    "{} of {} kcal",
                    thousands(t.kcal.round() as i64),
                    thousands(x.round() as i64)
                ),
                None => format!("{} kcal", thousands(t.kcal.round() as i64)),
            };
            let mut sub = Vec::new();
            if !h.nutrition.entries.is_empty() {
                sub.push(format!(
                    "protein {:.0} g · carbs {:.0} g · fat {:.0} g",
                    t.protein, t.carbs, t.fat
                ));
            }
            if let Some(s) = h.steps.filter(|s| *s > 0) {
                sub.push(format!("{} steps", thousands(s)));
            }
            if !h.activities.is_empty() {
                sub.push(format!(
                    "{} activit{}",
                    h.activities.len(),
                    if h.activities.len() == 1 { "y" } else { "ies" }
                ));
            }
            let p = g.kcal.map(|x| pct(t.kcal.round() as i64, x.round() as i64));
            view! {
                <button type="button" class="num-row" on:click=move |_| nav.tab(Screen::Health)>
                    <span class="line"><span>"Eaten"</span><span class="mono">{line}</span></span>
                    {p.map(bar)}
                    {(!sub.is_empty()).then(|| view! { <span class="row-sub">{sub.join(" · ")}</span> })}
                </button>
            }.into_any()
        }
    };
    let spent = move || match money.get() {
        None => view! { <Loading rows=1/> }.into_any(),
        Some(Err(e)) => view! { <p class="muted t-sm num-row">{e}</p> }.into_any(),
        Some(Ok(None)) => ().into_any(),
        Some(Ok(Some(m))) => {
            let budget: i64 = m.by_category.iter().filter_map(|c| c.budget_minor).sum();
            let spent = format_minor(m.total_out, &m.currency);
            let line = if budget > 0 {
                format!("{spent} of {}", format_minor(budget, &m.currency))
            } else {
                spent
            };
            let over = budget > 0 && m.total_out > budget;
            let month = today().format("%B").to_string();
            view! {
                <button type="button" class="num-row" on:click=move |_| nav.tab(Screen::Finance)>
                    <span class="line"><span>{format!("Spent in {month}")}</span><span class="mono" class:error-text=over>{line}</span></span>
                    {(budget > 0).then(|| bar(pct(m.total_out, budget)))}
                    {(!m.other_currencies.is_empty()).then(|| view! { <span class="row-sub">{format!("Also spending in {} (not included).", m.other_currencies.join(", "))}</span> })}
                </button>
            }.into_any()
        }
    };
    view! {
        <section class="section">
            <h2 class="section-title">"Numbers"</h2>
            <div class="list">{eaten}{spent}</div>
        </section>
    }
}

/// First launch only: a short welcome with the option to look around with demo data.
#[component]
fn Welcome() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let state = crate::settings_ui::data_state(ctx);
    move || {
        state.get().and_then(Result::ok).filter(|s| s.empty).map(|_| view! {
            <Card title="Welcome to Pulse">
                <p class="muted t-sm">"Everything stays on this phone. Start with a habit, a note or a transaction, or load made-up demo data to look around first. You can remove it in Settings."</p>
                <Button variant=Variant::Secondary on_click=Callback::new(move |_| crate::settings_ui::load_demo(ctx, nav))>"Load demo data"</Button>
            </Card>
        })
    }
}

#[component]
fn Insights() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let data = LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call::<_, Vec<Insight>>("insights", &json!({ "today": today() })).await }
    });
    move || {
        match data.get() {
        Some(Ok(v)) if !v.is_empty() => view! {
            <section class="section">
                <h2 class="section-title">"Insights"</h2>
                <div class="list">
                    {v.iter().map(|i| {
                        let (text, to) = insight_text(i);
                        view! { <ListRow title=text icon=icondata::LuLightbulb chevron=true on_click=Callback::new(move |_| nav.tab(to.clone()))/> }
                    }).collect_view()}
                </div>
            </section>
        }.into_any(),
        // No insight is not an error: the card just isn't shown until there's something to say.
        _ => ().into_any(),
    }
    }
}

#[component]
fn LastWorkout() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let data = LocalResource::new(move || {
        ctx.refresh.track();
        ipc::call0::<Vec<WorkoutSummary>>("workout_history")
    });
    view! {
        <section class="section">
            <h2 class="section-title">"Last workout"</h2>
            {move || match data.get() {
                None => view! { <Loading rows=1/> }.into_any(),
                Some(Err(e)) => view! { <p class="muted t-sm">{e}</p> }.into_any(),
                Some(Ok(v)) => match v.into_iter().find(|w| w.ended_at.is_some() || w.source != "manual") {
                    Some(w) => {
                        let id = w.id.clone();
                        let when = w.local_date.format("%a %-d %b").to_string();
                        view! { <div class="list"><ListRow title=format!("{} · {when}", w.title) subtitle=summary_line(&w) chevron=true
                            on_click=Callback::new(move |_| nav.push(Screen::Workout(id.clone())))/></div> }.into_any()
                    }
                    None => view! { <Card on_click=Callback::new(move |_| nav.push(Screen::Workouts))>
                        <p class="muted t-sm">"No workouts yet. Paste a program or start an empty workout on the Health tab."</p>
                    </Card> }.into_any(),
                },
            }}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(d: u32, done: u32, due: u32) -> HeatCell {
        let date = NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        HeatCell {
            date,
            level: None,
            done,
            due,
        }
    }

    #[test]
    fn streaks_skip_empty_days_and_unfinished_today() {
        let cells = [
            cell(1, 2, 2),
            cell(2, 1, 2),
            cell(3, 2, 2),
            cell(4, 0, 0),
            cell(5, 3, 3),
            cell(6, 1, 2),
        ];
        // 3 and 5 count (4 had nothing due); today (6) is unfinished and doesn't break it.
        assert_eq!(day_streaks(&cells, cell(6, 0, 0).date), (2, 2));
        // On a later day the unfinished 6th breaks the run.
        assert_eq!(day_streaks(&cells, cell(7, 0, 0).date), (0, 2));
    }

    #[test]
    fn pct_is_clamped_integer() {
        assert_eq!(pct(31_200, 60_000), 52);
        assert_eq!(pct(70_000, 60_000), 100);
        assert_eq!(pct(5, 0), 0);
    }

    #[test]
    fn gist_drops_markdown_marks() {
        let md = "## Status **ok** with `code` and [a link](https://x.org/a) here.\n\n| a | b |";
        assert_eq!(gist(md), "Status ok with code and a link here.");
    }
}
