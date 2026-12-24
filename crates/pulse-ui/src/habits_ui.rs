//! Habits tab, habit detail/editor, to-dos and the Today dashboard cards.
//! Every number shown here is computed in pulse-core; this module only renders and sends edits.

use crate::components::*;
use crate::ipc;
use crate::nav::{Screen, use_nav};
use crate::viz::{BarChart, Heatmap};
use chrono::NaiveDate;
use icondata::Icon as IconData;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_icons::Icon;
use pulse_types::*;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

// ---------- shared app context ----------

#[derive(Clone)]
pub struct Toast {
    pub msg: String,
    pub undo: Option<Callback<()>>,
}

/// Refresh counter (bumped after every write) + transient message line.
#[derive(Clone, Copy)]
pub struct Ctx {
    pub refresh: RwSignal<u32>,
    pub toast: RwSignal<Option<Toast>>,
    /// Topbar title for screens whose title is data (habit name).
    pub title: RwSignal<Option<String>>,
}

impl Ctx {
    pub fn install() -> Ctx {
        let c = Ctx {
            refresh: RwSignal::new(0),
            toast: RwSignal::new(None),
            title: RwSignal::new(None),
        };
        provide_context(c);
        c
    }

    pub fn error(&self, msg: String) {
        self.toast.set(Some(Toast { msg, undo: None }));
    }

    /// Run a command; on success run `after` and refresh every view.
    pub fn act<T: DeserializeOwned + 'static>(
        &self,
        cmd: &'static str,
        args: Value,
        after: impl FnOnce(T) + 'static,
    ) {
        let me = *self;
        spawn_local(async move {
            match ipc::call::<_, T>(cmd, &args).await {
                Ok(v) => {
                    after(v);
                    me.refresh.update(|n| *n += 1);
                }
                Err(e) => me.error(e),
            }
        });
    }
}

pub fn use_ctx() -> Ctx {
    expect_context::<Ctx>()
}

// ---------- look-ups ----------

pub const COLOURS: [&str; 8] = [
    "#2ea043", "#5c9dff", "#a371f7", "#f778ba", "#f0883e", "#e3b341", "#39c5cf", "#f85149",
];

pub const ICONS: [(&str, IconData); 12] = [
    ("flame", icondata::LuFlame),
    ("book", icondata::LuBookOpen),
    ("dumbbell", icondata::LuDumbbell),
    ("droplet", icondata::LuDroplet),
    ("moon", icondata::LuMoon),
    ("apple", icondata::LuApple),
    ("footprints", icondata::LuFootprints),
    ("brain", icondata::LuBrain),
    ("ban", icondata::LuBan),
    ("heart", icondata::LuHeart),
    ("pencil", icondata::LuPencil),
    ("music", icondata::LuMusic),
];

pub fn icon_for(name: &str) -> IconData {
    ICONS
        .iter()
        .find(|i| i.0 == name)
        .map_or(icondata::LuFlame, |i| i.1)
}

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

fn parse_num(s: &str) -> Option<f64> {
    s.trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn pct(r: Option<f64>) -> String {
    r.map_or("—".into(), |r| format!("{}%", (r * 100.0).round() as i64))
}

fn unit_word(u: StreakUnit, n: u32) -> &'static str {
    match (u, n == 1) {
        (StreakUnit::Days, true) => "day",
        (StreakUnit::Days, false) => "days",
        (StreakUnit::Weeks, true) => "week",
        (StreakUnit::Weeks, false) => "weeks",
        (StreakUnit::Months, true) => "month",
        (StreakUnit::Months, false) => "months",
    }
}

fn schedule_text(s: &Schedule) -> String {
    match s {
        Schedule::Daily => "Every day".into(),
        Schedule::Weekdays { days } => days
            .iter()
            .map(|d| &WEEKDAYS[*d as usize][..3])
            .collect::<Vec<_>>()
            .join(" · "),
        Schedule::EveryNDays { n } => format!("Every {n} days"),
        Schedule::PerWeek { n } => format!("{n}× a week"),
        Schedule::PerMonth { n } => format!("{n}× a month"),
    }
}

/// "Current streak", or "Best streak · weeks" when the habit isn't daily.
fn streak_label(which: &str, unit: StreakUnit) -> String {
    match unit {
        StreakUnit::Days => format!("{which} streak"),
        u => format!("{which} streak · {}", unit_word(u, 2)),
    }
}

fn subtitle(t: &HabitToday) -> String {
    let h = &t.habit;
    let s = t.streak;
    if h.kind == HabitKind::Avoid {
        return format!(
            "{} {} clean",
            s.current,
            unit_word(StreakUnit::Days, s.current)
        );
    }
    let mut parts = Vec::new();
    if h.kind == HabitKind::Amount {
        parts.push(
            format!(
                "{} / {} {}",
                fmt_num(t.value),
                fmt_num(h.target),
                h.unit.clone().unwrap_or_default()
            )
            .trim_end()
            .to_string(),
        );
    }
    if let Some((done, n)) = t.period {
        let per = if matches!(h.schedule, Schedule::PerMonth { .. }) {
            "month"
        } else {
            "week"
        };
        parts.push(format!("{done}/{n} this {per}"));
    }
    if s.current > 0 {
        parts.push(format!(
            "{} {} streak",
            s.current,
            unit_word(s.unit, s.current)
        ));
    } else if !t.due && !t.done {
        parts.push("Not due today".into());
    }
    if parts.is_empty() {
        parts.push(schedule_text(&h.schedule));
    }
    parts.join(" · ")
}

// ---------- logging ----------

fn log_args(id: &str, date: NaiveDate, value: Option<f64>, steps: Vec<bool>) -> Value {
    json!({ "habit_id": id, "date": date, "value": value, "steps": steps })
}

/// Edits one day's value: amount field, checklist, or done/slipped toggle.
#[component]
fn DayEditor(
    habit: Habit,
    date: NaiveDate,
    value: f64,
    steps_done: Vec<bool>,
    open: RwSignal<bool>,
) -> impl IntoView {
    let ctx = use_ctx();
    let id = habit.id.clone();
    match habit.kind {
        HabitKind::Amount => {
            let field = RwSignal::new(if value > 0.0 {
                fmt_num(value)
            } else {
                String::new()
            });
            let err = Signal::derive(move || {
                let v = field.get();
                (!v.trim().is_empty() && parse_num(&v).is_none())
                    .then(|| "Enter a number like 2.5".to_string())
            });
            let unit = habit.unit.clone().unwrap_or_default();
            let label =
                format!("Amount (goal {} {})", fmt_num(habit.target), unit).replace(" )", ")");
            let save = move |_| {
                let v = parse_num(&field.get_untracked()).filter(|v| *v > 0.0);
                ctx.act::<()>("set_habit_log", log_args(&id, date, v, vec![]), move |_| {
                    open.set(false)
                });
            };
            view! {
                <div class="stack">
                    <TextField label=label value=field inputmode="decimal" error=err/>
                    <div class="row-wrap">
                        {[1.0, 0.5].map(|step| view! {
                            <Button variant=Variant::Secondary on_click=Callback::new(move |_| field.update(|f| *f = fmt_num(parse_num(f).unwrap_or(0.0) + step)))>
                                {format!("+{}", fmt_num(step))}
                            </Button>
                        })}
                        <Button on_click=Callback::new(save)>"Save"</Button>
                    </div>
                </div>
            }
            .into_any()
        }
        HabitKind::Check if !habit.steps.is_empty() => {
            let state = RwSignal::new({
                let mut s = steps_done;
                s.resize(habit.steps.len(), false);
                s
            });
            let rows = habit
                .steps
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let id = id.clone();
                    let toggle = move |_| {
                        state.update(|s| s[i] = !s[i]);
                        let s = state.get_untracked();
                        let v = s.iter().any(|x| *x).then_some(1.0);
                        ctx.act::<()>("set_habit_log", log_args(&id, date, v, s), |_| ());
                    };
                    view! {
                        <button class="row step" role="checkbox" aria-checked=move || state.get()[i].to_string() on:click=toggle>
                            <span class="check small" class:on=move || state.get()[i]><Icon icon=icondata::LuCheck/></span>
                            <span class="row-title">{name.clone()}</span>
                        </button>
                    }
                })
                .collect_view();
            view! { <div class="list">{rows}</div> }.into_any()
        }
        HabitKind::Check | HabitKind::Avoid => {
            let avoid = habit.kind == HabitKind::Avoid;
            let on = value > 0.0;
            let label = match (avoid, on) {
                (false, false) => "Mark done",
                (false, true) => "Mark not done",
                (true, false) => "Log a slip on this day",
                (true, true) => "Remove the slip",
            };
            let variant = if on || avoid {
                Variant::Secondary
            } else {
                Variant::Primary
            };
            let save = move |_| {
                let v = (!on).then_some(1.0);
                ctx.act::<()>("set_habit_log", log_args(&id, date, v, vec![]), move |_| {
                    open.set(false)
                });
            };
            view! { <Button variant=variant on_click=Callback::new(save)>{label}</Button> }
                .into_any()
        }
    }
}

#[component]
pub fn HabitRow(
    item: HabitToday,
    today: NaiveDate,
    /// Small "Habit" tag, for when habits sit in a list with to-dos.
    #[prop(optional)]
    tagged: bool,
    /// (can move up, can move down, move by ±1)
    #[prop(default = None)]
    reorder: Option<(bool, bool, Callback<i32>)>,
) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let h = item.habit.clone();
    let sheet = RwSignal::new(false);
    let id = h.id.clone();
    let open_detail = {
        let id = id.clone();
        move |_| nav.push(Screen::HabitDetail(id.clone()))
    };
    let direct_toggle = h.kind != HabitKind::Amount && h.steps.is_empty();
    // Counts such as glasses of water go up by one tap. Big targets (minutes, pages) open the
    // editor, where +1 would be useless.
    let plus_one = h.kind == HabitKind::Amount && h.steps.is_empty() && h.target <= 20.0;
    let pressed = if h.kind == HabitKind::Avoid {
        item.value > 0.0
    } else {
        item.done
    };
    let action = {
        let id = id.clone();
        let value = item.value;
        move |_| {
            if direct_toggle {
                let v = (value <= 0.0).then_some(1.0);
                ctx.act::<()>("set_habit_log", log_args(&id, today, v, vec![]), |_| ());
            } else if plus_one {
                let v = Some(value + 1.0);
                ctx.act::<()>("set_habit_log", log_args(&id, today, v, vec![]), |_| ());
            } else {
                sheet.set(true);
            }
        }
    };
    let (check_icon, check_label) = match h.kind {
        HabitKind::Avoid => (icondata::LuBan, format!("Log a slip for {} today", h.name)),
        HabitKind::Amount if plus_one => (icondata::LuPlus, format!("Add 1 to {} today", h.name)),
        HabitKind::Amount => (icondata::LuPlus, format!("Log {} for today", h.name)),
        HabitKind::Check if !h.steps.is_empty() => {
            (icondata::LuListChecks, format!("Checklist for {}", h.name))
        }
        HabitKind::Check => (icondata::LuCheck, format!("Mark {} done today", h.name)),
    };
    let progress = (h.kind == HabitKind::Amount && !item.done && item.value > 0.0)
        .then(|| format!("{}", ((item.value / h.target).min(1.0) * 100.0).round()));
    let sheet_title = format!("{} · today", h.name);
    let editor_habit = h.clone();
    let (value, steps_done) = (item.value, item.steps_done.clone());
    view! {
        <div class="habit-row" class:not-due=!item.due && !item.done style:--habit=h.colour.clone()>
            <button class="habit-main" on:click=open_detail>
                <span class="habit-icon"><Icon icon=icon_for(&h.icon)/></span>
                <span class="row-text">
                    <span class="row-title">{h.name.clone()}</span>
                    <span class="row-sub">{subtitle(&item)}</span>
                </span>
                {tagged.then(|| view! { <span class="tag">"Habit"</span> })}
            </button>
            {reorder.map(|(up, down, mv)| view! {
                <IconButton icon=icondata::LuChevronUp label="Move up" disabled=!up on_click=Callback::new(move |_| mv.run(-1))/>
                <IconButton icon=icondata::LuChevronDown label="Move down" disabled=!down on_click=Callback::new(move |_| mv.run(1))/>
            })}
            <button class="check" class:small=tagged class:on=pressed class:add=plus_one class:slip=h.kind == HabitKind::Avoid
                style:--progress=progress.clone().map(|p| format!("{p}%")).unwrap_or_default()
                class:partial=progress.is_some()
                aria-label=check_label aria-pressed=pressed.to_string() on:click=action>
                <Icon icon=check_icon/>
            </button>
        </div>
        <Sheet open=sheet title=sheet_title>
            <DayEditor habit=editor_habit.clone() date=today value=value steps_done=steps_done.clone() open=sheet/>
        </Sheet>
    }
}

/// Avoid habits, listed apart from tasks and never counted with them.
#[component]
pub fn Avoiding(habits: Vec<HabitToday>, today: NaiveDate) -> impl IntoView {
    (!habits.is_empty()).then(|| view! {
        <section class="section">
            <h2 class="section-title">"Staying clear of"</h2>
            <div class="habit-list">{habits.into_iter().map(|item| view! { <HabitRow item=item today=today/> }).collect_view()}</div>
        </section>
    })
}

// ---------- to-dos ----------

#[component]
pub fn Todos(
    todos: Vec<Todo>,
    today: NaiveDate,
    /// Rows shown above the to-dos in the same card (Today puts due habits here).
    #[prop(optional)]
    children: Option<Children>,
) -> impl IntoView {
    let ctx = use_ctx();
    let title = RwSignal::new(String::new());
    let add = move || {
        let t = title.get_untracked();
        if t.trim().is_empty() {
            return;
        }
        ctx.act::<Todo>(
            "add_todo",
            json!({ "input": { "title": t, "due": null, "habit_id": null } }),
            move |_| title.set(String::new()),
        );
    };
    let rows = todos
        .into_iter()
        .map(|t| {
            let (id, id2) = (t.id.clone(), t.id.clone());
            let overdue = t.due.is_some_and(|d| d < today) && !t.done;
            view! {
                <div class="todo-row" class:done=t.done>
                    <button class="check small" class:on=t.done role="checkbox" aria-checked=t.done.to_string()
                        aria-label=format!("Done: {}", t.title)
                        on:click=move |_| { ctx.act::<()>("set_todo_done", json!({ "id": id, "done": !t.done }), |_| ()) }>
                        <Icon icon=icondata::LuCheck/>
                    </button>
                    <span class="todo-title">{t.title.clone()}{overdue.then(|| view! { <span class="overdue">" · overdue"</span> })}</span>
                    <IconButton icon=icondata::LuX label="Delete to-do"
                        on_click=Callback::new(move |_| ctx.act::<()>("delete_todo", json!({ "id": id2 }), |_| ()))/>
                </div>
            }
        })
        .collect_view();
    view! {
        <div class="todos">
            {children.map(|c| c())}
            {rows}
            <form class="todo-add" on:submit=move |ev| { ev.prevent_default(); add(); }>
                <input type="text" placeholder="Add a to-do" aria-label="New to-do" maxlength="200"
                    prop:value=move || title.get() on:input=move |ev| title.set(event_target_value(&ev))/>
                <IconButton icon=icondata::LuPlus label="Add to-do" on_click=Callback::new(move |_| add())/>
            </form>
        </div>
    }
}

// ---------- screens ----------

pub(crate) fn overview_resource(days: u64) -> LocalResource<Result<Overview, String>> {
    let ctx = use_ctx();
    LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call::<_, Overview>("habits_overview", &json!({ "days": days })).await }
    })
}

fn retry(ctx: Ctx) -> Callback<()> {
    Callback::new(move |_| ctx.refresh.update(|n| *n += 1))
}

#[component]
pub fn HabitsScreen() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let data = overview_resource(365);
    let archived = LocalResource::new(move || {
        ctx.refresh.track();
        async move {
            ipc::call::<_, Vec<Habit>>("list_habits", &json!({ "include_archived": true })).await
        }
    });
    let reorder = RwSignal::new(false);
    let add = Callback::new(move |_| nav.push(Screen::HabitEdit(None)));

    move || match data.get() {
        None => view! { <Loading rows=4/> }.into_any(),
        Some(Err(e)) => view! { <ErrorState message=e on_retry=retry(ctx)/> }.into_any(),
        Some(Ok(o)) => {
            let ids: Vec<String> = o.habits.iter().map(|h| h.habit.id.clone()).collect();
            let n = ids.len();
            let items = o.habits.clone();
            let today = o.today;
            let rows = move || {
                let editing = reorder.get();
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        let ids = ids.clone();
                        let mv = Callback::new(move |d: i32| {
                            let mut v = ids.clone();
                            let j = (i as i32 + d).clamp(0, n as i32 - 1) as usize;
                            v.swap(i, j);
                            ctx.act::<()>("reorder_habits", json!({ "ids": v }), |_| ());
                        });
                        view! { <HabitRow item=item.clone() today=today reorder=editing.then_some((i > 0, i + 1 < n, mv))/> }
                    })
                    .collect_view()
            };
            let archived_rows = move || {
                archived.get().and_then(Result::ok).map(|hs| {
                    let hs: Vec<Habit> = hs.into_iter().filter(|h| h.archived).collect();
                    (!hs.is_empty()).then(|| {
                        view! {
                            <section class="section">
                                <h2 class="section-title">"Archived"</h2>
                                <div class="list">
                                    {hs.into_iter().map(|h| {
                                        let id = h.id.clone();
                                        view! { <ListRow title=h.name.clone() subtitle=schedule_text(&h.schedule) icon=icon_for(&h.icon) chevron=true
                                            on_click=Callback::new(move |_| nav.push(Screen::HabitDetail(id.clone())))/> }
                                    }).collect_view()}
                                </div>
                            </section>
                        }
                    })
                })
            };
            let has_habits = n > 0;
            view! {
                <div class="stack-lg">
                    {if has_habits {
                        view! {
                            <section class="section">
                                <div class="section-head">
                                    <h2 class="section-title">"Habits"</h2>
                                    <Show when=move || { n > 1 }>
                                        <Button variant=Variant::Ghost on_click=Callback::new(move |_| reorder.update(|r| *r = !*r))>
                                            {move || if reorder.get() { "Done" } else { "Reorder" }}
                                        </Button>
                                    </Show>
                                </div>
                                <div class="habit-list">{rows}</div>
                            </section>
                            <section class="section">
                                <div class="section-head"><h2 class="section-title">"All habits"</h2><span class="mono">"12 months · swipe"</span></div>
                                <div class="card">
                                    <Heatmap cells=o.heatmap.clone() label="All habits, last 12 months".into() noun="habits".to_string()/>
                                    <div class="hm-stats" aria-label="Completed">
                                        <div class="figure"><b>{pct(o.rate_7)}</b><span>"Last 7 days"</span></div>
                                        <div class="figure"><b>{pct(o.rate_30)}</b><span>"Last 30 days"</span></div>
                                        <div class="figure"><b>{pct(o.rate_365)}</b><span>"Last year"</span></div>
                                    </div>
                                </div>
                            </section>
                        }.into_any()
                    } else {
                        view! { <Card><EmptyState icon=icondata::LuListChecks title="No habits yet"
                            body="Add a habit to start a streak. Its heatmap fills in as you check it off." action=("Add habit", add)/></Card> }.into_any()
                    }}
                    <section class="section">
                        <h2 class="section-title">"To-dos"</h2>
                        <Todos todos=o.todos.clone() today=o.today/>
                    </section>
                    {archived_rows}
                </div>
            }
            .into_any()
        }
    }
}

#[component]
pub fn TodayHabits() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let data = overview_resource(91);
    move || match data.get() {
        None => view! { <Loading rows=3/> }.into_any(),
        Some(Err(e)) => view! { <ErrorState message=e on_retry=retry(ctx)/> }.into_any(),
        Some(Ok(o)) => {
            let today = o.today;
            let any_habits = !o.habits.is_empty();
            let (avoid, rest): (Vec<HabitToday>, Vec<HabitToday>) = o
                .habits
                .into_iter()
                .partition(|h| h.habit.kind == HabitKind::Avoid);
            let due: Vec<HabitToday> = rest.into_iter().filter(|h| h.is_task()).collect();
            let open_count = due.iter().filter(|h| !h.done).count();
            let habits_card = if !any_habits {
                view! { <Card><EmptyState icon=icondata::LuListChecks title="No habits yet"
                body="Add one on the Habits tab. Habits show up here on the days they're due."
                action=("Open Habits", Callback::new(move |_| nav.tab(Screen::Habits)))/></Card> }
                .into_any()
            } else if due.is_empty() {
                view! { <p class="muted">"Nothing due today."</p> }.into_any()
            } else {
                view! { <div class="habit-list">{due.into_iter().map(|item| view! { <HabitRow item=item today=today/> }).collect_view()}</div> }.into_any()
            };
            view! {
                <div class="stack-lg">
                    <section class="section">
                        <div class="section-head">
                            <h2 class="section-title">"Habits"</h2>
                            <span class="muted t-sm">{any_habits.then(|| if open_count == 0 { "All done".to_string() } else { format!("{open_count} left") })}</span>
                        </div>
                        {habits_card}
                    </section>
                    <Avoiding habits=avoid today=today/>
                    {any_habits.then(|| view! { <section class="section">
                        <h2 class="section-title">"Last 3 months"</h2>
                        <Heatmap cells=o.heatmap.clone() label="All habits, last 3 months".into() noun="habits".to_string()/>
                    </section> })}
                    <section class="section">
                        <h2 class="section-title">"To-dos"</h2>
                        <Todos todos=o.todos.clone() today=today/>
                    </section>
                </div>
            }
            .into_any()
        }
    }
}

#[component]
pub fn HabitDetailScreen(id: String) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let id_r = id.clone();
    let data = LocalResource::new(move || {
        ctx.refresh.track();
        let id = id_r.clone();
        async move { ipc::call::<_, HabitDetail>("habit_detail", &json!({ "id": id })).await }
    });
    Effect::new(move || {
        if let Some(Ok(d)) = data.get() {
            ctx.title.set(Some(d.today.habit.name.clone()));
        }
    });
    on_cleanup(move || ctx.title.set(None));

    let day = RwSignal::new(None::<NaiveDate>);
    let day_open = RwSignal::new(false);
    let confirm = RwSignal::new(false);
    let pick = RwSignal::new(String::new());

    move || match data.get() {
        None => view! { <Loading rows=4/> }.into_any(),
        Some(Err(e)) => view! { <ErrorState message=e on_retry=retry(ctx)/> }.into_any(),
        Some(Ok(d)) => {
            let h = d.today.habit.clone();
            let today = d.heatmap.last().map(|c| c.date).unwrap_or_default();
            let s = d.today.streak;
            let cells = d.heatmap.clone();
            let open_day = Callback::new(move |date: NaiveDate| {
                day.set(Some(date));
                day_open.set(true);
            });
            let (hid, hid2) = (h.id.clone(), h.id.clone());
            let del = StoredValue::new((h.id.clone(), h.name.clone()));
            let name = h.name.clone();
            let archived = h.archived;
            let noun = match h.kind {
                HabitKind::Amount => h.unit.clone().unwrap_or_else(|| "done".into()),
                HabitKind::Avoid => "clean".into(),
                HabitKind::Check if !h.steps.is_empty() => "steps".into(),
                HabitKind::Check => "done".into(),
            };
            let bars: Vec<(String, f64)> = ["M", "T", "W", "T", "F", "S", "S"]
                .iter()
                .zip(d.stats.by_weekday)
                .map(|(l, v)| (l.to_string(), v as f64))
                .collect();
            // The strongest weekday is the chart's one accent.
            let best_day = d
                .stats
                .by_weekday
                .iter()
                .enumerate()
                .max_by_key(|(_, v)| **v)
                .filter(|(_, v)| **v > 0)
                .map(|(i, _)| i);
            let editor_habit = h.clone();
            let heat_label = format!("{}, last 12 months", h.name);
            let bar_label = format!("{} completions by weekday, last year", h.name);
            let day_title = Signal::derive(move || {
                day.get()
                    .map(|d| d.format("%a %-d %b %Y").to_string())
                    .unwrap_or_default()
            });
            view! {
                <div class="stack-lg">
                    <p class="muted">{schedule_text(&h.schedule)}{h.archived.then_some(" · archived")}</p>
                    <section class="section">
                        <div class="section-head"><h2 class="section-title">"History"</h2><span class="mono">"Last 12 months"</span></div>
                        <div class="card">
                            <Heatmap cells=cells label=heat_label color=h.colour.clone() noun=noun on_select=open_day/>
                            <div class="hm-stats">
                                <div class="figure"><b>{s.current}</b><span>{streak_label("Current", s.unit)}</span></div>
                                <div class="figure"><b>{s.best}</b><span>{streak_label("Best", s.unit)}</span></div>
                                <div class="figure"><b>{d.stats.strength}</b><span>"Strength"</span></div>
                            </div>
                        </div>
                    </section>
                    <form class="log-day" on:submit=move |ev| {
                        ev.prevent_default();
                        if let Ok(date) = pick.get_untracked().parse::<NaiveDate>() { open_day.run(date) }
                    }>
                        <label for="log-day">"Log another day"</label>
                        <input id="log-day" type="date" max=today.to_string() prop:value=move || pick.get()
                            on:input=move |ev| pick.set(event_target_value(&ev))/>
                        <Button variant=Variant::Secondary disabled=Signal::derive(move || pick.get().is_empty())
                            on_click=Callback::new(move |_| if let Ok(date) = pick.get_untracked().parse::<NaiveDate>() { open_day.run(date) })>
                            "Open"
                        </Button>
                    </form>
                    <Card title="Completion">
                        <div class="figures">
                            <div class="figure"><b>{pct(d.stats.rate_7)}</b><span>"Last 7 days"</span></div>
                            <div class="figure"><b>{pct(d.stats.rate_30)}</b><span>"Last 30 days"</span></div>
                            <div class="figure"><b>{pct(d.stats.rate_365)}</b><span>"Last year"</span></div>
                        </div>
                    </Card>
                    <Card title="By weekday">
                        <BarChart bars=bars label=bar_label key=best_day/>
                    </Card>
                    <crate::notes_ui::EntityNotes kind=EntityKind::Habit id=h.id.clone()/>
                    <div class="row-wrap">
                        <Button variant=Variant::Secondary icon=icondata::LuPencil on_click=Callback::new(move |_| nav.push(Screen::HabitEdit(Some(hid.clone()))))>"Edit"</Button>
                        <Button variant=Variant::Secondary on_click=Callback::new(move |_| ctx.act::<()>("archive_habit", json!({ "id": hid2, "archived": !archived }), |_| ()))>
                            {if archived { "Unarchive" } else { "Archive" }}
                        </Button>
                        <Button variant=Variant::Danger icon=icondata::LuTrash2 on_click=Callback::new(move |_| confirm.set(true))>"Delete"</Button>
                    </div>
                </div>
                <Sheet open=day_open title=day_title>
                    {
                        let editor_habit = editor_habit.clone();
                        let cells = d.heatmap.clone();
                        move || day.get().map(|date| {
                            // Current value for that day. Per-habit cells carry rounded progress units;
                            // avoid cells are level 0 on a slip day.
                            let cell = cells.iter().find(|c| c.date == date);
                            let v = match editor_habit.kind {
                                HabitKind::Avoid => if cell.is_some_and(|c| c.level == Some(0)) { 1.0 } else { 0.0 },
                                _ => cell.map_or(0.0, |c| c.done as f64),
                            };
                            view! { <DayEditor habit=editor_habit.clone() date=date value=v steps_done=vec![] open=day_open/> }
                        })
                    }
                </Sheet>
                <Sheet open=confirm title=format!("Delete {name}?")>
                    <div class="stack">
                        <p class="muted">"Its history disappears from the heatmap. You can undo right after."</p>
                        <Button variant=Variant::Danger on_click=Callback::new(move |_| {
                            let (id, name) = del.get_value();
                            ctx.act::<()>("delete_habit", json!({ "id": id.clone() }), move |_| {
                                confirm.set(false);
                                nav.back();
                                let undo = Callback::new(move |_| {
                                    ctx.toast.set(None);
                                    ctx.act::<()>("restore_habit", json!({ "id": id.clone() }), |_| ());
                                });
                                ctx.toast.set(Some(Toast { msg: format!("Deleted {name}"), undo: Some(undo) }));
                            });
                        })>"Delete habit"</Button>
                    </div>
                </Sheet>
            }
            .into_any()
        }
    }
}

#[component]
pub fn HabitEditScreen(id: Option<String>) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new(HabitKind::Check);
    let sched = RwSignal::new(0usize); // index into SCHEDULES
    let days = RwSignal::new(vec![0u8, 2, 4]);
    let n = RwSignal::new("3".to_string());
    let target = RwSignal::new("8".to_string());
    let unit = RwSignal::new(String::new());
    let colour = RwSignal::new(COLOURS[0].to_string());
    let icon = RwSignal::new("flame".to_string());
    let steps = RwSignal::new(Vec::<String>::new());
    let error = RwSignal::new(None::<String>);
    let loaded = RwSignal::new(id.is_none());

    if let Some(id) = id.clone() {
        spawn_local(async move {
            match ipc::call::<_, HabitDetail>("habit_detail", &json!({ "id": id })).await {
                Ok(d) => {
                    let h = d.today.habit;
                    name.set(h.name);
                    kind.set(h.kind);
                    match h.schedule {
                        Schedule::Daily => sched.set(0),
                        Schedule::Weekdays { days: ds } => {
                            sched.set(1);
                            days.set(ds);
                        }
                        Schedule::EveryNDays { n: x } => {
                            sched.set(2);
                            n.set(x.to_string());
                        }
                        Schedule::PerWeek { n: x } => {
                            sched.set(3);
                            n.set(x.to_string());
                        }
                        Schedule::PerMonth { n: x } => {
                            sched.set(4);
                            n.set(x.to_string());
                        }
                    }
                    target.set(fmt_num(h.target));
                    unit.set(h.unit.unwrap_or_default());
                    colour.set(h.colour);
                    icon.set(h.icon);
                    steps.set(h.steps);
                    loaded.set(true);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    }

    let build = move || -> Result<HabitInput, String> {
        let num = |s: String, what: &str| {
            s.trim()
                .parse::<u32>()
                .map_err(|_| format!("Enter a whole number for {what}."))
        };
        let schedule = match sched.get_untracked() {
            1 => Schedule::Weekdays {
                days: days.get_untracked(),
            },
            2 => Schedule::EveryNDays {
                n: num(n.get_untracked(), "days")?,
            },
            3 => Schedule::PerWeek {
                n: num(n.get_untracked(), "times per week")?,
            },
            4 => Schedule::PerMonth {
                n: num(n.get_untracked(), "times per month")?,
            },
            _ => Schedule::Daily,
        };
        let k = kind.get_untracked();
        let target = if k == HabitKind::Amount {
            parse_num(&target.get_untracked()).ok_or("Enter a daily goal like 8 or 2.5.")?
        } else {
            1.0
        };
        Ok(HabitInput {
            name: name.get_untracked(),
            kind: k,
            schedule,
            target,
            unit: Some(unit.get_untracked()),
            colour: colour.get_untracked(),
            icon: icon.get_untracked(),
            steps: steps.get_untracked(),
        })
    };
    let id_save = id.clone();
    let busy = RwSignal::new(false);
    let save = Callback::new(move |_| {
        // Enter submits the form even while the button is disabled.
        if busy.get_untracked() {
            return;
        }
        let input = match build() {
            Ok(i) => i,
            Err(e) => return error.set(Some(e)),
        };
        error.set(None);
        let id = id_save.clone();
        busy.set(true);
        spawn_local(async move {
            let res = match &id {
                Some(id) => {
                    ipc::call::<_, Habit>("update_habit", &json!({ "id": id, "input": input }))
                        .await
                }
                None => ipc::call::<_, Habit>("create_habit", &json!({ "input": input })).await,
            };
            busy.try_set(false);
            match res {
                Ok(h) => {
                    ctx.refresh.update(|v| *v += 1);
                    if id.is_some() {
                        nav.back();
                    } else {
                        nav.replace(Screen::HabitDetail(h.id));
                    }
                }
                Err(e) => error.set(Some(e)),
            }
        });
    });

    let save_label = if id.is_some() {
        "Save changes"
    } else {
        "Create habit"
    };
    const KINDS: [(HabitKind, &str); 3] = [
        (HabitKind::Check, "Check"),
        (HabitKind::Amount, "Amount"),
        (HabitKind::Avoid, "Avoid"),
    ];
    const SCHEDULES: [&str; 5] = [
        "Every day",
        "Weekdays",
        "Every N days",
        "N per week",
        "N per month",
    ];
    let n_label = move || match sched.get() {
        2 => "Every how many days",
        3 => "Times per week",
        _ => "Times per month",
    };

    view! {
        <Show when=move || loaded.get() fallback=|| view! { <Loading rows=4/> }>
            <form class="stack-lg" on:submit=move |ev| { ev.prevent_default(); save.run(()); }>
                {move || error.get().map(|e| view! { <Banner tone=Tone::Error>{e}</Banner> })}
                <TextField label="Name" value=name placeholder="e.g. Read 20 pages"/>
                <section class="section">
                    <h2 class="section-title">"Type"</h2>
                    <div class="chips" role="radiogroup" aria-label="Habit type">
                        {KINDS.map(|(k, l)| view! { <Chip label=l.to_string() selected=Signal::derive(move || kind.get() == k) on_click=Callback::new(move |_| kind.set(k))/> })}
                    </div>
                    <p class="muted t-sm">{move || match kind.get() {
                        HabitKind::Check => "Done or not done. Add checklist steps if it has parts.",
                        HabitKind::Amount => "Reach a daily goal, like 8 glasses or 5 km.",
                        HabitKind::Avoid => "Something to stop. Log a slip when it happens; the streak counts clean days.",
                    }}</p>
                    <Show when=move || kind.get() == HabitKind::Amount>
                        <div class="two-col">
                            <TextField label="Daily goal" value=target inputmode="decimal"/>
                            <TextField label="Unit" value=unit placeholder="glasses"/>
                        </div>
                    </Show>
                </section>
                <Show when=move || kind.get() != HabitKind::Avoid>
                    <section class="section">
                        <h2 class="section-title">"Schedule"</h2>
                        <div class="chips" role="radiogroup" aria-label="Schedule">
                            {SCHEDULES.iter().enumerate().map(|(i, l)| view! { <Chip label=l.to_string() selected=Signal::derive(move || sched.get() == i) on_click=Callback::new(move |_| sched.set(i))/> }).collect_view()}
                        </div>
                        <Show when=move || sched.get() == 1>
                            <div class="chips" role="group" aria-label="Weekdays">
                                {(0u8..7).map(|d| view! {
                                    <button type="button" class="chip day" class:selected=move || days.get().contains(&d)
                                        aria-label=WEEKDAYS[d as usize] aria-pressed=move || days.get().contains(&d).to_string()
                                        on:click=move |_| days.update(|v| if let Some(p) = v.iter().position(|x| *x == d) { v.remove(p); } else { v.push(d); v.sort_unstable(); })>
                                        {&WEEKDAYS[d as usize][..1]}
                                    </button>
                                }).collect_view()}
                            </div>
                        </Show>
                        <Show when=move || { sched.get() >= 2 }>
                            {move || view! { <TextField label=n_label() value=n inputmode="numeric"/> }}
                        </Show>
                    </section>
                </Show>
                <Show when=move || kind.get() == HabitKind::Check>
                    <section class="section">
                        <h2 class="section-title">"Checklist (optional)"</h2>
                        {move || steps.get().into_iter().enumerate().map(|(i, s)| view! {
                            <div class="step-edit">
                                <input type="text" aria-label=format!("Step {}", i + 1) maxlength="80" prop:value=s
                                    on:change=move |ev| steps.update(|v| v[i] = event_target_value(&ev))/>
                                <IconButton icon=icondata::LuX label="Remove step" on_click=Callback::new(move |_| steps.update(|v| { v.remove(i); }))/>
                            </div>
                        }).collect_view()}
                        <Button variant=Variant::Ghost icon=icondata::LuPlus on_click=Callback::new(move |_| steps.update(|v| v.push(String::new())))>"Add step"</Button>
                    </section>
                </Show>
                <section class="section">
                    <h2 class="section-title">"Colour"</h2>
                    <div class="swatch-pick" role="radiogroup" aria-label="Colour">
                        {COLOURS.map(|c| view! {
                            <button type="button" class="colour-dot" style:--habit=c role="radio" aria-label=c
                                aria-checked=move || (colour.get() == c).to_string() class:selected=move || colour.get() == c
                                on:click=move |_| colour.set(c.to_string())></button>
                        })}
                    </div>
                </section>
                <section class="section">
                    <h2 class="section-title">"Icon"</h2>
                    <div class="icon-pick" role="radiogroup" aria-label="Icon">
                        {ICONS.map(|(nm, ic)| view! {
                            <button type="button" class="icon-btn" role="radio" aria-label=nm style:--habit=move || colour.get()
                                aria-checked=move || (icon.get() == nm).to_string() class:selected=move || icon.get() == nm
                                on:click=move |_| icon.set(nm.to_string())><Icon icon=ic/></button>
                        })}
                    </div>
                </section>
                <Button busy=busy.into() on_click=save>{save_label}</Button>
            </form>
        </Show>
    }
}
