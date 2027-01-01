//! Health tab: a day view (date strip) with calories and macros vs targets and the meal log.
//! Per docs/ADDON_HEALTH_TODAY.md it also shows scheduled sessions, logged workouts and imported
//! activities for the day (workouts_ui::health_section), under a one-line summary.
//! Food names and brands from the catalogue or the user are always rendered as text.

use crate::components::{
    Banner, Button, Card, Chip, ErrorState, IconButton, Loading, Sheet, TextField, Tone, Variant,
};
use crate::habits_ui::{Ctx, Toast, use_ctx};
use crate::ipc;
use crate::nav::{Nav, Screen, use_nav};
use crate::workouts_ui;
use chrono::{Datelike, Duration, Local, NaiveDate};
use leptos::prelude::*;
use leptos::task::spawn_local;
use pulse_types::{
    BarcodeResult, Food, FoodData, HealthDay, MealEntry, MealInput, MealSlot, Nutrients,
    NutritionTargets,
};
use serde::Deserialize;
use serde_json::json;
use std::cell::Cell;

thread_local! {
    /// Day shown on the Health tab, kept while adding food.
    static DAY: Cell<Option<NaiveDate>> = const { Cell::new(None) };
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// Which day to keep for the next visit. Today is kept as "no selection", so it follows the date.
fn remembered(day: NaiveDate, today: NaiveDate) -> Option<NaiveDate> {
    (day != today).then_some(day)
}

fn num(s: &str) -> Option<f64> {
    s.trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

fn fmt_opt(v: Option<f64>, unit: &str) -> String {
    match v {
        Some(x) if unit == "kcal" => format!("{x:.0} kcal"),
        Some(x) => format!("{x:.1} {unit}"),
        None => "unknown".into(),
    }
}

fn toast(ctx: Ctx, msg: impl Into<String>) {
    ctx.toast.set(Some(Toast {
        msg: msg.into(),
        undo: None,
    }));
}

/// Ring showing `value / target` (full ring past 100%).
#[component]
fn Ring(value: f64, target: Option<f64>, label: String) -> impl IntoView {
    const R: f64 = 42.0;
    let circ = 2.0 * std::f64::consts::PI * R;
    let frac = target
        .filter(|t| *t > 0.0)
        .map_or(0.0, |t| (value / t).clamp(0.0, 1.0));
    let over = target.is_some_and(|t| t > 0.0 && value > t);
    let dash = format!("{:.2} {:.2}", frac * circ, circ);
    view! {
        <svg class="ring" viewBox="0 0 100 100" role="img" aria-label=label>
            <circle cx="50" cy="50" r=R fill="none" class="ring-track" stroke-width="10"/>
            {(frac > 0.0).then(|| view! {
                <circle cx="50" cy="50" r=R fill="none" class="ring-fill" class:over=over stroke-width="10" stroke-linecap="round"
                    stroke-dasharray=dash.clone() transform="rotate(-90 50 50)"/>
            })}
            <text x="50" y="50" text-anchor="middle" class="ring-num">{format!("{value:.0}")}</text>
            <text x="50" y="64" text-anchor="middle" class="ring-sub">{target.map_or("kcal".to_string(), |t| format!("of {t:.0} kcal"))}</text>
        </svg>
    }
}

#[component]
fn MacroBar(name: &'static str, value: f64, target: Option<f64>) -> impl IntoView {
    let frac = target
        .filter(|t| *t > 0.0)
        .map_or(0.0, |t| (value / t).clamp(0.0, 1.0));
    view! {
        <div class="macro">
            <div class="macro-head"><span>{name}</span><span class="muted money">{match target {
                Some(t) => format!("{value:.0} / {t:.0} g"),
                None => format!("{value:.0} g"),
            }}</span></div>
            <svg class="cat-bar" viewBox="0 0 100 6" preserveAspectRatio="none" aria-hidden="true">
                <rect width="100" height="6" rx="3" class="cat-track"/>
                <rect width=format!("{:.1}", frac * 100.0) height="6" rx="3" class="macro-fill"/>
            </svg>
        </div>
    }
}

#[component]
pub fn HealthScreen() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let day = RwSignal::new(DAY.with(|d| d.get()).unwrap_or_else(today));
    Effect::new(move || DAY.with(|d| d.set(remembered(day.get(), today()))));
    // Left open past midnight while showing today: move on with it.
    Effect::new(move || {
        ctx.refresh.track();
        if DAY.with(|d| d.get()).is_none() && day.get_untracked() != today() {
            day.set(today());
        }
    });
    let data = LocalResource::new(move || {
        ctx.refresh.track();
        let date = day.get();
        async move { ipc::call::<_, HealthDay>("health_day", &json!({ "date": date })).await }
    });
    let targets_open = RwSignal::new(false);
    let edit = RwSignal::new(None::<MealEntry>);
    let copy_yesterday = move |_| {
        let to = day.get_untracked();
        spawn_local(async move {
            match ipc::call::<_, usize>(
                "meals_copy_day",
                &json!({ "from": to - Duration::days(1), "to": to }),
            )
            .await
            {
                Ok(0) => toast(ctx, "Nothing new to copy from the day before"),
                Ok(n) => {
                    toast(ctx, format!("Copied {n} entries from the day before"));
                    ctx.refresh.update(|v| *v += 1);
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    view! {
        <div class="stack-lg">
            <DateStrip day=day/>
            {move || match data.get() {
                None => view! { <Loading rows=3/> }.into_any(),
                Some(Err(e)) => view! { <ErrorState message=e on_retry=Callback::new(move |_| ctx.refresh.update(|n| *n += 1))/> }.into_any(),
                Some(Ok(h)) => day_body(h, ctx, nav, edit, targets_open).into_any(),
            }}
            <div class="row-wrap">
                <Button variant=Variant::Secondary on_click=Callback::new(copy_yesterday)>"Copy the day before"</Button>
                <Button variant=Variant::Ghost on_click=Callback::new(move |_| targets_open.set(true))>"Targets"</Button>
            </div>
        </div>
        <TargetsSheet open=targets_open day=day/>
        <MealSheet entry=edit/>
    }
}

#[component]
fn DateStrip(day: RwSignal<NaiveDate>) -> impl IntoView {
    // Week starts on Monday (user preference).
    let week_start = move || {
        let d = day.get();
        d - Duration::days(d.weekday().num_days_from_monday() as i64)
    };
    view! {
        <div class="date-strip">
            <IconButton icon=icondata::LuChevronLeft label="Previous week" on_click=Callback::new(move |_| day.update(|d| *d -= Duration::days(7)))/>
            <div class="days">
                {move || (0..7).map(|i| {
                    let d = week_start() + Duration::days(i);
                    let sel = d == day.get();
                    view! {
                        <button type="button" class="day" class:selected=sel class:today=d == today()
                            aria-pressed=sel.to_string() aria-label=d.format("%A %-d %B").to_string()
                            on:click=move |_| day.set(d)>
                            <span class="day-w">{d.format("%a").to_string().chars().next().map(String::from).unwrap_or_default()}</span>
                            <span class="day-n">{d.day()}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
            <IconButton icon=icondata::LuChevronRight label="Next week" on_click=Callback::new(move |_| day.update(|d| *d += Duration::days(7)))/>
        </div>
        <p class="muted t-sm center">{move || {
            let d = day.get();
            if d == today() { format!("Today · {}", d.format("%A %-d %B")) } else { d.format("%A %-d %B %Y").to_string() }
        }}</p>
    }
}

/// Watch figures (D48) worth a glance, in a fixed order. Raw sleep-stage codes are summed into
/// "night tracked" (may include awake time); Wren sees each code.
fn watch_rows(m: &[(String, f64)]) -> Vec<(String, &'static str)> {
    let get = |k: &str| m.iter().find(|x| x.0 == k).map(|x| x.1);
    let sleep: f64 = m
        .iter()
        .filter(|x| x.0.starts_with("sleep_stage_"))
        .map(|x| x.1)
        .sum();
    let mut out = Vec::new();
    if sleep > 0.0 {
        out.push((
            format!("{}h {:02}m", (sleep / 60.0) as i64, sleep as i64 % 60),
            "Night tracked",
        ));
    }
    for (k, label, unit) in [
        ("sleep_score", "Sleep score", ""),
        ("resting_hr", "Resting HR", " bpm"),
        ("hrv_last_night", "HRV", " ms"),
        ("stress_avg", "Stress", ""),
        ("body_battery_high", "Body battery", ""),
        ("spo2_avg", "SpO₂", "%"),
    ] {
        if let Some(v) = get(k) {
            let v = if k == "body_battery_high" {
                match get("body_battery_low") {
                    Some(lo) => format!("{lo:.0}–{v:.0}"),
                    None => format!("{v:.0}"),
                }
            } else {
                format!("{v:.0}{unit}")
            };
            out.push((v, label));
        }
    }
    let im = get("intensity_moderate_min").unwrap_or(0.0)
        + 2.0 * get("intensity_vigorous_min").unwrap_or(0.0);
    if im > 0.0 {
        out.push((format!("{im:.0} min"), "Intensity"));
    }
    out
}

fn day_body(
    h: HealthDay,
    ctx: Ctx,
    nav: Nav,
    edit: RwSignal<Option<MealEntry>>,
    targets_open: RwSignal<bool>,
) -> impl IntoView {
    let d = h.nutrition.clone();
    let t = d.totals;
    let steps = h
        .steps
        .map(workouts_ui::thousands)
        .unwrap_or_else(|| "—".into());
    let metric = |key: &str| h.metrics.iter().find(|(k, _)| k == key).map(|p| p.1);
    let pulse = metric("watch_last_hr")
        .or_else(|| metric("resting_hr"))
        .map(|n| format!("{n:.0}"))
        .unwrap_or_else(|| "—".into());
    let pulse_label = if metric("watch_last_hr").is_some() {
        "Latest HR"
    } else if metric("resting_hr").is_some() {
        "Resting HR"
    } else {
        "Heart rate"
    };
    let oxygen = metric("vo2_max")
        .map(|n| format!("{n:.1}"))
        .unwrap_or_else(|| "—".into());
    let active: Vec<_> = h
        .activities
        .iter()
        .filter(|a| a.merged_into.is_none())
        .collect();
    let calories: Vec<_> = active.iter().filter_map(|a| a.kcal).collect();
    let daily_active = metric("active_kcal");
    let burned = if let Some(n) = daily_active {
        format!("{n:.0}")
    } else if calories.is_empty() {
        "—".to_string()
    } else {
        format!("{:.0}", calories.iter().sum::<f64>())
    };
    let latest = LocalResource::new(move || async move {
        if h.date != today() {
            return None;
        }
        ipc::call0::<Vec<pulse_types::WorkoutSummary>>("workout_history")
            .await
            .ok()?
            .into_iter()
            .filter(|a| a.local_date <= h.date && a.merged_into.is_none())
            .max_by_key(|a| a.started_at.clone())
    });
    let selected = active
        .iter()
        .max_by_key(|a| &a.started_at)
        .map(|a| (*a).clone());
    let recent = move || {
        selected.clone().or_else(||latest.get().flatten()).map(|a|{
        let id=a.id.clone();
        let title=format!("{} · {}",a.title,a.local_date.format("%-d %b"));
        let detail=workouts_ui::summary_line(&a);
        view!{<button class="recent-session" on:click=move |_|nav.push(Screen::Workout(id.clone()))>
            <span>"Latest activity"</span><strong>{title}</strong><small>{detail}</small>
        </button>}
    })
    };
    let missing =
        h.steps.is_none() && metric("watch_last_hr").is_none() && metric("resting_hr").is_none();
    let watch = watch_rows(&h.metrics);
    let workouts_section = workouts_ui::health_section(h, ctx, nav);
    let date = d.date;
    let to_meals = move |_| {
        if let Some(el) = document().get_element_by_id("meals") {
            el.scroll_into_view();
        }
    };
    view! {
        <section class="health-board" aria-label="Daily activity">
            <div class="health-tile steps"><span><leptos_icons::Icon icon=icondata::LuFootprints/>"Steps"</span><b>{steps}</b><small>"Daily total"</small></div>
            <div class="health-tile burn"><span><leptos_icons::Icon icon=icondata::LuFlame/>"Burned"</span><b>{burned}</b><small>{if daily_active.is_some() {"Active kcal"} else {"Workout kcal"}}</small></div>
            <div class="health-tile pulse"><span><leptos_icons::Icon icon=icondata::LuHeart/>{pulse_label}</span><b>{pulse}</b><small>"Beats / min"</small></div>
            <div class="health-tile air"><span><leptos_icons::Icon icon=icondata::LuWind/>"VO₂ max"</span><b>{oxygen}</b><small>"mL / kg / min"</small></div>
            {recent}
            {missing.then(||view!{<button class="health-connect" on:click=move |_|nav.push(Screen::GbImport)>"Connect watch or import activity →"</button>})}
        </section>
        {(!watch.is_empty()).then(|| view! {
            <Card title="From your watch">
                <div class="figures">
                    {watch.into_iter().map(|(v, l)| view! { <div class="figure"><b class="mono">{v}</b><span>{l}</span></div> }).collect_view()}
                </div>
            </Card>
        })}
        <Card on_click=Callback::new(to_meals)>
            <h3 class="card-title">"Nutrition"</h3>
            {(t.kcal_missing>0).then(||view!{<p class="t-sm muted">"Partial calorie total"</p>})}
            <div class="nutri">
                <Ring value=t.kcal target=d.targets.kcal label=format!("{:.0} kcal eaten", t.kcal)/>
                <div class="macros">
                    <MacroBar name="Protein" value=t.protein target=d.targets.protein_g/>
                    <MacroBar name="Carbs" value=t.carbs target=d.targets.carbs_g/>
                    <MacroBar name="Fat" value=t.fat target=d.targets.fat_g/>
                </div>
            </div>
            {(t.kcal_missing > 0 || t.macros_missing > 0).then(|| view! {
                <p class="muted t-sm">{format!("{} entries have unknown values; totals are a lower bound.", t.kcal_missing.max(t.macros_missing))}</p>
            })}
            {(d.targets == NutritionTargets::default()).then(|| view! {
                <Button variant=Variant::Ghost on_click=Callback::new(move |_| targets_open.set(true))>"Set your targets"</Button>
            })}
        </Card>
        {workouts_section}
        <section class="section" id="meals">
            {MealSlot::ALL.into_iter().map(|slot| {
                let entries: Vec<MealEntry> = d.entries.iter().filter(|e| e.slot == slot).cloned().collect();
                // `+ 0.0` turns the empty sum's -0.0 into 0.
                let kcal: f64 = entries.iter().filter_map(|e| e.nutrients.kcal).sum::<f64>() + 0.0;
                view! {
                    <div class="section-head">
                        <h3 class="section-title">{format!("{} · {:.0} kcal", slot.label(), kcal)}</h3>
                        <IconButton icon=icondata::LuPlus label=slot_add_label(slot)
                            on_click=Callback::new(move |_| nav.push(Screen::FoodAdd(date, slot)))/>
                    </div>
                    {(!entries.is_empty()).then(|| view! {
                        <div class="list">
                            {entries.into_iter().map(|e| {
                                let title = match &e.food.data.brand { Some(b) => format!("{} · {b}", e.food.data.name), None => e.food.data.name.clone() };
                                let sub = format!("{:.0} g · {}", e.grams, fmt_opt(e.nutrients.kcal, "kcal"));
                                view! {
                                    <button class="row" on:click=move |_| edit.set(Some(e.clone()))>
                                        <span class="row-text"><span class="row-title">{title}</span><span class="row-sub">{sub}</span></span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    })}
                }
            }).collect_view()}
        </section>
    }
}

fn slot_add_label(slot: MealSlot) -> &'static str {
    match slot {
        MealSlot::Breakfast => "Add to breakfast",
        MealSlot::Lunch => "Add to lunch",
        MealSlot::Dinner => "Add to dinner",
        MealSlot::Snacks => "Add to snacks",
    }
}

#[component]
fn MealSheet(entry: RwSignal<Option<MealEntry>>) -> impl IntoView {
    let ctx = use_ctx();
    let open = RwSignal::new(false);
    let grams = RwSignal::new(String::new());
    let slot = RwSignal::new(MealSlot::Lunch);
    Effect::new(move || {
        if let Some(e) = entry.get() {
            grams.set(format!("{}", e.grams));
            slot.set(e.slot);
            open.set(true);
        }
    });
    Effect::new(move || {
        if !open.get() {
            entry.set(None);
        }
    });
    let save = move |_| {
        let Some(e) = entry.get_untracked() else {
            return;
        };
        let Some(g) = num(&grams.get_untracked()) else {
            return ctx.error("Enter grams.".into());
        };
        let s = slot.get_untracked();
        spawn_local(async move {
            match ipc::call::<_, ()>("meal_update", &json!({ "id": e.id, "slot": s, "grams": g }))
                .await
            {
                Ok(()) => {
                    open.set(false);
                    ctx.refresh.update(|n| *n += 1);
                }
                Err(err) => ctx.error(err),
            }
        })
    };
    let delete = move |_| {
        let Some(e) = entry.get_untracked() else {
            return;
        };
        spawn_local(async move {
            match ipc::call::<_, ()>("meal_delete", &json!({ "id": e.id })).await {
                Ok(()) => {
                    open.set(false);
                    ctx.refresh.update(|n| *n += 1);
                    let id = e.id.clone();
                    ctx.toast.set(Some(Toast {
                        msg: "Entry removed".into(),
                        undo: Some(Callback::new(move |_| {
                            let id = id.clone();
                            spawn_local(async move {
                                let r =
                                    ipc::call::<_, ()>("meal_restore", &json!({ "id": id })).await;
                                ctx.toast.set(None);
                                match r {
                                    Ok(()) => ctx.refresh.update(|n| *n += 1),
                                    Err(e) => ctx.error(e),
                                }
                            })
                        })),
                    }));
                }
                Err(err) => ctx.error(err),
            }
        })
    };
    view! {
        <Sheet open=open title=Signal::derive(move || entry.get().map(|e| e.food.data.name).unwrap_or_default())>
            <div class="stack">
                <div class="chips">
                    {MealSlot::ALL.into_iter().map(|s| view! {
                        <Chip label=s.label().into() selected=Signal::derive(move || slot.get() == s) on_click=Callback::new(move |_| slot.set(s))/>
                    }).collect_view()}
                </div>
                <TextField label="Amount (g)" value=grams inputmode="decimal"/>
                <Button on_click=Callback::new(save)>"Save"</Button>
                <Button variant=Variant::Danger on_click=Callback::new(delete)>"Remove"</Button>
            </div>
        </Sheet>
    }
}

#[component]
fn TargetsSheet(open: RwSignal<bool>, day: RwSignal<NaiveDate>) -> impl IntoView {
    let ctx = use_ctx();
    let kcal = RwSignal::new(String::new());
    let protein = RwSignal::new(String::new());
    let fat = RwSignal::new(String::new());
    let carbs = RwSignal::new(String::new());
    let contact = RwSignal::new(String::new());
    Effect::new(move || {
        if open.get() {
            let date = day.get_untracked();
            spawn_local(async move {
                if let Ok(d) = ipc::call::<_, pulse_types::NutritionDay>(
                    "nutrition_day",
                    &json!({ "date": date }),
                )
                .await
                {
                    let s = |v: Option<f64>| v.map(|x| format!("{x:.0}")).unwrap_or_default();
                    kcal.set(s(d.targets.kcal));
                    protein.set(s(d.targets.protein_g));
                    fat.set(s(d.targets.fat_g));
                    carbs.set(s(d.targets.carbs_g));
                }
                if let Ok(c) = ipc::call0::<String>("off_contact").await {
                    contact.set(c);
                }
            });
        }
    });
    let save = move |_| {
        let t = NutritionTargets {
            kcal: num(&kcal.get_untracked()),
            protein_g: num(&protein.get_untracked()),
            fat_g: num(&fat.get_untracked()),
            carbs_g: num(&carbs.get_untracked()),
        };
        let (from, c) = (day.get_untracked(), contact.get_untracked());
        spawn_local(async move {
            let r = ipc::call::<_, ()>("targets_set", &json!({ "from": from, "targets": t })).await;
            let r2 = ipc::call::<_, ()>("off_set_contact", &json!({ "contact": c })).await;
            match r.and(r2) {
                Ok(()) => {
                    open.set(false);
                    ctx.refresh.update(|n| *n += 1);
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    view! {
        <Sheet open=open title="Daily targets">
            <div class="stack">
                <p class="muted t-sm">{move || format!("Your own numbers, from {} onwards. Earlier days keep their targets. Leave a field empty for no target.", day.get().format("%-d %b %Y"))}</p>
                <TextField label="Energy (kcal)" value=kcal inputmode="decimal"/>
                <TextField label="Protein (g)" value=protein inputmode="decimal"/>
                <TextField label="Carbs (g)" value=carbs inputmode="decimal"/>
                <TextField label="Fat (g)" value=fat inputmode="decimal"/>
                <TextField label="Contact for Open Food Facts (optional)" value=contact
                    hint="OFF asks apps to name a contact in each request. Leave empty to send none."/>
                <Button on_click=Callback::new(save)>"Save"</Button>
            </div>
        </Sheet>
    }
}

// ------------------------------------------------------------------ add food

#[derive(Clone, Debug, Deserialize)]
struct QuickFoods {
    recent: Vec<Food>,
    frequent: Vec<Food>,
}

static SCAN_ON_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The next food screen opens the barcode scanner at once (a widget's scan button).
pub fn scan_on_open() {
    SCAN_ON_OPEN.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The meal a widget's quick-add most likely means.
pub fn slot_for_now() -> MealSlot {
    match chrono::Timelike::hour(&chrono::Local::now()) {
        4..=10 => MealSlot::Breakfast,
        11..=14 => MealSlot::Lunch,
        17..=21 => MealSlot::Dinner,
        _ => MealSlot::Snacks,
    }
}

/// Keep the scanned digits (including leading zeros) when using a different
/// product as a template. Only the backend validates codes for online lookup.
fn scanned_digits(input: &str) -> Option<String> {
    let digits: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    ((1..=14).contains(&digits.len()) && digits.bytes().all(|c| c.is_ascii_digit()))
        .then_some(digits)
}

fn food_template(code: String, data: Option<FoodData>) -> FoodData {
    let mut food = data.unwrap_or_else(|| FoodData {
        barcode: None,
        name: String::new(),
        brand: None,
        per_100g: Nutrients::default(),
        serving_g: None,
    });
    food.barcode = Some(code).filter(|c| !c.is_empty());
    food
}

#[component]
pub fn FoodAddScreen(date: NaiveDate, meal_slot: MealSlot) -> impl IntoView {
    let ctx = use_ctx();
    let slot = RwSignal::new(meal_slot);
    let barcode = RwSignal::new(String::new());
    let query = RwSignal::new(String::new());
    let online = RwSignal::new(None::<Result<Vec<FoodData>, String>>);
    let busy = RwSignal::new(false);
    let picked = RwSignal::new(None::<Food>);
    let custom_open = RwSignal::new(false);
    let draft = RwSignal::new(food_template(String::new(), None));
    let missed = RwSignal::new(None::<(String, Option<String>)>);
    let pending = Signal::derive(move || {
        missed
            .get()
            .filter(|(code, _)| scanned_digits(&barcode.get()).as_ref() == Some(code))
    });
    let review = move |data: Option<FoodData>| {
        let code = pending
            .get_untracked()
            .map(|(code, _)| code)
            .unwrap_or_default();
        draft.set(food_template(code, data));
        custom_open.set(true);
    };
    Effect::new(move |_| {
        if picked.with(Option::is_some) {
            missed.set(None);
        }
    });
    Effect::new(move |_| {
        query.track();
        online.set(None);
    });
    let quick =
        LocalResource::new(move || async move { ipc::call0::<QuickFoods>("foods_quick").await });
    let local = LocalResource::new(move || {
        let q = query.get();
        async move {
            if q.trim().is_empty() {
                Ok(Vec::new())
            } else {
                ipc::call::<_, Vec<Food>>("food_search_local", &json!({ "q": q })).await
            }
        }
    });
    let uk = LocalResource::new(move || {
        let q = query.get();
        async move {
            if q.trim().chars().count() < 2 {
                Ok(Vec::new())
            } else {
                ipc::call::<_, Vec<FoodData>>("food_search_uk", &json!({ "q": q })).await
            }
        }
    });
    let lookup = move |code: String| {
        if busy.get_untracked() {
            return;
        }
        barcode.set(code.clone());
        missed.set(None);
        busy.set(true);
        spawn_local(async move {
            let r = ipc::call::<_, BarcodeResult>(
                "food_lookup",
                &json!({ "barcode": code, "refresh": false }),
            )
            .await;
            if busy.try_set(false).is_some() || barcode.get_untracked() != code {
                return;
            }
            match r {
                Ok(BarcodeResult { food: Some(f), .. }) => picked.set(Some(f)),
                Ok(BarcodeResult { barcode, .. }) => {
                    missed.set(Some((scanned_digits(&code).unwrap_or(barcode), None)));
                }
                Err(e) => {
                    if let Some(code) = scanned_digits(&code) {
                        missed.set(Some((code, Some(e))));
                    } else {
                        ctx.error(e);
                    }
                }
            }
        })
    };
    let search_online = move |_| {
        let q = query.get_untracked();
        busy.set(true);
        spawn_local(async move {
            let r = ipc::call::<_, Vec<FoodData>>("food_search_online", &json!({ "q": q })).await;
            if busy.try_set(false).is_none() && query.get_untracked() == q {
                online.set(Some(r));
            }
        })
    };
    let food_row = move |f: Food| {
        let title = match &f.data.brand {
            Some(b) => format!("{} · {b}", f.data.name),
            None => f.data.name.clone(),
        };
        let sub = format!(
            "{} per 100 g{}",
            fmt_opt(f.data.per_100g.kcal, "kcal"),
            if f.source == "custom" {
                " · your food"
            } else {
                ""
            }
        );
        view! {
            <button class="row" disabled=move || busy.get() on:click=move |_| {
                if pending.get_untracked().is_some_and(|(code, _)| f.data.barcode.as_ref() != Some(&code)) {
                    review(Some(f.data.clone()));
                } else {
                    picked.set(Some(f.clone()));
                }
            }>
                <span class="row-text"><span class="row-title">{title}</span><span class="row-sub">{sub}</span>
                    {move || pending.get().map(|_| view! { <span class="row-sub">"Review for scanned barcode"</span> })}
                </span>
            </button>
        }
    };
    let scan = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        leptos::task::spawn_local(async move {
            let result = ipc::call0::<Option<String>>("barcode_scan").await;
            if busy.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(Some(code)) => lookup(code),
                Ok(None) => {}
                Err(e) => ctx.error(e),
            }
        })
    };
    if SCAN_ON_OPEN.swap(false, std::sync::atomic::Ordering::Relaxed) {
        scan();
    }
    view! {
        <div class="stack-lg">
            <div class="chips">
                {MealSlot::ALL.into_iter().map(|s| view! {
                    <Chip label=s.label().into() selected=Signal::derive(move || slot.get() == s) on_click=Callback::new(move |_| slot.set(s))/>
                }).collect_view()}
            </div>
            <Card title="Barcode">
                <div class="stack">
                    <Button icon=icondata::LuScanBarcode busy=Signal::derive(move || busy.get()) on_click=Callback::new(move |_| scan())>"Scan with camera"</Button>
                    <TextField label="Barcode number" value=barcode inputmode="numeric" placeholder="EAN-13, EAN-8, UPC-A or UPC-E"
                        hint="Or type the number below the bars. Paired phones check the hub first for new scans."/>
                    <Button variant=Variant::Secondary busy=Signal::derive(move || busy.get()) on_click=Callback::new(move |_| lookup(barcode.get_untracked()))>"Look up"</Button>
                </div>
            </Card>
            {move || pending.get().map(|(code, issue)| {
                let info = issue.unwrap_or_else(|| "No exact match found.".to_string());
                view! {
                    <Card title="Save this barcode">
                        <div class="stack">
                            <p role="status">{info}" · "{code}</p>
                            <p class="muted t-sm">"Search by name or choose a saved food below. Check the label before saving. Next time you can scan this pack offline."</p>
                            <div class="chips">
                                <Button small=true variant=Variant::Secondary disabled=busy on_click=Callback::new(move |_| review(None))>"Enter label"</Button>
                                <Button small=true variant=Variant::Ghost on_click=Callback::new(move |_| {
                                    missed.set(None);
                                    barcode.set(String::new());
                                })>"Clear barcode"</Button>
                            </div>
                        </div>
                    </Card>
                }
            })}
            <section class="section">
                <TextField label="Search foods" value=query placeholder="Food name or brand"/>
                {move || match local.get() {
                    Some(Ok(v)) if !v.is_empty() => view! { <div class="list">{v.into_iter().map(food_row).collect_view()}</div> }.into_any(),
                    _ => ().into_any(),
                }}
                <Show when=move || query.with(|q| q.trim().chars().count() >= 2)>
                    <Button variant=Variant::Secondary busy=Signal::derive(move || busy.get()) on_click=Callback::new(search_online)>
                        {move || format!("Search online for “{}”", query.get().trim())}
                    </Button>
                </Show>
                {move || online.get().map(|r| match r {
                    Err(e) => view! { <Banner tone=Tone::Warn>{e}</Banner> }.into_any(),
                    Ok(v) if v.is_empty() => view! { <p class="muted t-sm">"No matches. Try a shorter name or the brand."</p> }.into_any(),
                    Ok(v) => view! {
                        <div class="list">
                            {v.into_iter().map(|f| {
                                let code = f.barcode.clone().unwrap_or_default();
                                let title = match &f.brand { Some(b) => format!("{} · {b}", f.name), None => f.name.clone() };
                                let sub = format!("{} per 100 g · {code}", fmt_opt(f.per_100g.kcal, "kcal"));
                                view! {
                                    <button class="row" disabled=move || busy.get() on:click=move |_| {
                                        if pending.get_untracked().is_some() {
                                            review(Some(f.clone()));
                                        } else {
                                            lookup(code.clone());
                                        }
                                    }>
                                        <span class="row-text"><span class="row-title">{title}</span><span class="row-sub">{sub}</span>
                                            {move || pending.get().map(|_| view! { <span class="row-sub">"Review for scanned barcode"</span> })}
                                        </span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                        <p class="muted t-sm">"Data from Open Food Facts (ODbL)."</p>
                    }.into_any(),
                })}
                {move || match uk.get() {
                    Some(Ok(v)) if !v.is_empty() => view! {
                        <div class="stack">
                            <h3 class="section-title">"UK reference foods"</h3>
                            <p class="muted t-sm">"CoFID · typical values per 100 g. Check your label."</p>
                            <div class="list">
                                {v.into_iter().take(6).map(|f| {
                                    let name = f.name.clone();
                                    let energy = fmt_opt(f.per_100g.kcal, "kcal");
                                    view! {
                                        <button class="row" disabled=move || busy.get() on:click=move |_| review(Some(f.clone()))>
                                            <span class="row-text"><span class="row-title">{name}</span>
                                                <span class="row-sub">{energy}" · Review and edit"</span>
                                            </span>
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                        </div>
                    }.into_any(),
                    Some(Err(e)) => view! { <Banner tone=Tone::Warn>{e}</Banner> }.into_any(),
                    _ => ().into_any(),
                }}
            </section>
            {move || quick.get().and_then(Result::ok).map(|q| view! {
                {(!q.frequent.is_empty()).then(|| view! {
                    <section class="section"><h3 class="section-title">"Frequent"</h3><div class="list">{q.frequent.into_iter().map(food_row).collect_view()}</div></section>
                })}
                {(!q.recent.is_empty()).then(|| view! {
                    <section class="section"><h3 class="section-title">"Recent"</h3><div class="list">{q.recent.into_iter().map(food_row).collect_view()}</div></section>
                })}
            })}
            <Button variant=Variant::Ghost disabled=busy on_click=Callback::new(move |_| review(None))>"Create your own food"</Button>
        </div>
        <PortionSheet food=picked date=date meal_slot=slot/>
        <CustomFoodSheet open=custom_open draft=draft picked=picked/>
    }
}

fn nutrient_rows(n: &Nutrients, serving: Option<f64>) -> impl IntoView + use<> {
    let s = serving.map(|g| pulse_types_portion(n, g));
    let rows = [
        ("Energy", n.kcal, s.as_ref().and_then(|s| s.kcal), "kcal"),
        (
            "Protein",
            n.protein,
            s.as_ref().and_then(|s| s.protein),
            "g",
        ),
        ("Carbs", n.carbs, s.as_ref().and_then(|s| s.carbs), "g"),
        ("Sugar", n.sugar, s.as_ref().and_then(|s| s.sugar), "g"),
        ("Fat", n.fat, s.as_ref().and_then(|s| s.fat), "g"),
        ("Salt", n.salt, s.as_ref().and_then(|s| s.salt), "g"),
    ];
    view! {
        <table class="nutri-table">
            <thead><tr><th></th><th>"100 g"</th>{serving.map(|g| view! { <th>{format!("Serving ({g:.0} g)")}</th> })}</tr></thead>
            <tbody>
                {rows.into_iter().map(|(name, per, ser, unit)| view! {
                    <tr><th>{name}</th><td>{fmt_opt(per, unit)}</td>{serving.map(|_| view! { <td>{fmt_opt(ser, unit)}</td> })}</tr>
                }).collect_view()}
            </tbody>
        </table>
    }
}

/// Same maths as pulse-core's `portion` (the UI crate can't depend on core).
fn pulse_types_portion(n: &Nutrients, grams: f64) -> Nutrients {
    let f = |v: Option<f64>| v.map(|x| x * grams / 100.0);
    Nutrients {
        kcal: f(n.kcal),
        protein: f(n.protein),
        fat: f(n.fat),
        carbs: f(n.carbs),
        sugar: f(n.sugar),
        salt: f(n.salt),
    }
}

#[component]
fn PortionSheet(
    food: RwSignal<Option<Food>>,
    date: NaiveDate,
    meal_slot: RwSignal<MealSlot>,
) -> impl IntoView {
    let slot = meal_slot;
    let ctx = use_ctx();
    let nav = use_nav();
    let open = RwSignal::new(false);
    let amount = RwSignal::new(String::new());
    let servings = RwSignal::new(false);
    Effect::new(move || {
        if let Some(f) = food.get() {
            servings.set(f.data.serving_g.is_some());
            amount.set(if f.data.serving_g.is_some() {
                "1".into()
            } else {
                "100".into()
            });
            open.set(true);
        }
    });
    Effect::new(move || {
        if !open.get() {
            food.set(None);
        }
    });
    let grams = move || {
        let f = food.get()?;
        let a = num(&amount.get())?;
        Some(if servings.get() {
            a * f.data.serving_g?
        } else {
            a
        })
    };
    let busy = RwSignal::new(false);
    let add = move |_| {
        if busy.get_untracked() {
            return;
        }
        let (Some(f), Some(g)) = (food.get_untracked(), grams()) else {
            return ctx.error("Enter an amount.".into());
        };
        let input = MealInput {
            local_date: date,
            slot: slot.get_untracked(),
            food_id: f.id.clone(),
            grams: g,
        };
        busy.set(true);
        spawn_local(async move {
            let r = ipc::call::<_, String>("meal_add", &json!({ "input": input })).await;
            if busy.try_set(false).is_some() {
                return;
            }
            match r {
                Ok(_) => {
                    open.set(false);
                    ctx.refresh.update(|n| *n += 1);
                    nav.back();
                    toast(
                        ctx,
                        format!(
                            "Added {} to {}",
                            f.data.name,
                            input.slot.label().to_lowercase()
                        ),
                    );
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    view! {
        <Sheet open=open title=Signal::derive(move || food.get().map(|f| f.data.name).unwrap_or_default())>
            {move || food.get().map(|f| {
                let has_serving = f.data.serving_g.is_some();
                view! {
                    <div class="stack">
                        {f.data.brand.clone().map(|b| view! { <p class="muted">{b}</p> })}
                        {nutrient_rows(&f.data.per_100g, f.data.serving_g)}
                        {(f.source == "off").then(|| view! { <p class="muted t-sm">"Data from Open Food Facts (ODbL)."</p> })}
                        {has_serving.then(|| view! {
                            <div class="chips">
                                <Chip label="Servings".into() selected=Signal::derive(move || servings.get()) on_click=Callback::new(move |_| { servings.set(true); amount.set("1".into()) })/>
                                <Chip label="Grams".into() selected=Signal::derive(move || !servings.get()) on_click=Callback::new(move |_| { servings.set(false); amount.set("100".into()) })/>
                            </div>
                        })}
                        <TextField label=if has_serving { "Amount" } else { "Amount (g)" } value=amount inputmode="decimal"/>
                        <p class="t-sm">{move || {
                            let n = food.get().map(|f| f.data.per_100g).unwrap_or_default();
                            match grams() {
                                Some(g) => format!("{g:.0} g · {}", fmt_opt(pulse_types_portion(&n, g).kcal, "kcal")),
                                None => "Enter an amount".into(),
                            }
                        }}</p>
                        <Button busy=busy.into() on_click=Callback::new(add)>"Add"</Button>
                    </div>
                }
            })}
        </Sheet>
    }
}

#[component]
fn CustomFoodSheet(
    open: RwSignal<bool>,
    draft: RwSignal<FoodData>,
    picked: RwSignal<Option<Food>>,
) -> impl IntoView {
    let ctx = use_ctx();
    let barcode = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let brand = RwSignal::new(String::new());
    let fields: [RwSignal<String>; 7] = std::array::from_fn(|_| RwSignal::new(String::new()));
    let [kcal, protein, carbs, sugar, fat, salt, serving] = fields;
    let busy = RwSignal::new(false);
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        let data = draft.get_untracked();
        barcode.set(data.barcode.unwrap_or_default());
        name.set(data.name);
        brand.set(data.brand.unwrap_or_default());
        let n = data.per_100g;
        let values = [
            n.kcal,
            n.protein,
            n.carbs,
            n.sugar,
            n.fat,
            n.salt,
            data.serving_g,
        ];
        for (field, value) in fields.into_iter().zip(values) {
            field.set(value.map(|x| x.to_string()).unwrap_or_default());
        }
    });
    let save = move |_| {
        if busy.get_untracked() {
            return;
        }
        if fields.iter().any(|field| {
            field.with_untracked(|value| !value.trim().is_empty() && num(value).is_none())
        }) {
            return ctx.error("Enter a number for each known value or leave it blank.".into());
        }
        let data = FoodData {
            barcode: Some(barcode.get_untracked().trim().to_string()).filter(|b| !b.is_empty()),
            name: name.get_untracked(),
            brand: Some(brand.get_untracked()).filter(|b| !b.trim().is_empty()),
            per_100g: Nutrients {
                kcal: num(&kcal.get_untracked()),
                protein: num(&protein.get_untracked()),
                fat: num(&fat.get_untracked()),
                carbs: num(&carbs.get_untracked()),
                sugar: num(&sugar.get_untracked()),
                salt: num(&salt.get_untracked()),
            },
            serving_g: num(&serving.get_untracked()),
        };
        busy.set(true);
        spawn_local(async move {
            let r = ipc::call::<_, Food>("food_create_custom", &json!({ "data": data })).await;
            if busy.try_set(false).is_some() || !open.get_untracked() {
                return;
            }
            match r {
                Ok(f) => {
                    open.set(false);
                    picked.set(Some(f));
                }
                Err(e) => ctx.error(e),
            }
        })
    };
    view! {
        <Sheet open=open title=Signal::derive(move || {
            draft.with(|d| if d.barcode.is_some() || !d.name.is_empty() {
                "Check the pack".to_string()
            } else {
                "Your own food".to_string()
            })
        })>
            <div class="stack">
                {move || draft.with(|d| d.barcode.clone()).map(|code| view! {
                    <p class="t-sm">"Save for barcode "{code}" so you can scan it again offline."</p>
                })}
                <Show when=move || draft.with(|d| !d.name.is_empty())>
                    <p class="muted t-sm">"Check the name, serving size and values against the pack. Edit anything that differs."</p>
                </Show>
                <TextField label="Name" value=name placeholder="e.g. Mum's lasagne"/>
                <TextField label="Brand (optional)" value=brand/>
                <Show when=move || draft.with(|d| d.barcode.is_none())>
                    <TextField label="Barcode (optional)" value=barcode inputmode="numeric"/>
                </Show>
                <p class="muted t-sm">"Per 100 g. Leave unknown values blank."</p>
                <div class="two-col">
                    <TextField label="Energy (kcal)" value=kcal inputmode="decimal"/>
                    <TextField label="Protein (g)" value=protein inputmode="decimal"/>
                    <TextField label="Carbs (g)" value=carbs inputmode="decimal"/>
                    <TextField label="Sugar (g)" value=sugar inputmode="decimal"/>
                    <TextField label="Fat (g)" value=fat inputmode="decimal"/>
                    <TextField label="Salt (g)" value=salt inputmode="decimal"/>
                </div>
                <TextField label="Serving size (g, optional)" value=serving inputmode="decimal"/>
                <Button busy=busy.into() on_click=Callback::new(save)>"Save food"</Button>
            </div>
        </Sheet>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_keeps_the_scanned_code_and_preserves_unknown_nutrients() {
        let code = scanned_digits(" 0 123-4567 ").unwrap();
        let mut template = food_template("96385074".into(), None);
        template.name = "Cereal".into();
        template.per_100g.kcal = Some(370.0);
        template.per_100g.salt = Some(0.0);
        let draft = food_template(code, Some(template));
        assert_eq!(draft.barcode.as_deref(), Some("01234567"));
        assert_eq!(draft.name, "Cereal");
        assert_eq!(draft.per_100g.kcal, Some(370.0));
        assert_eq!(draft.per_100g.salt, Some(0.0));
        assert!(draft.per_100g.sugar.is_none());
        assert!(draft.serving_g.is_none());
    }

    #[test]
    fn ordinary_reference_food_review_does_not_invent_a_barcode() {
        assert!(scanned_digits("12ab").is_none());
        assert!(scanned_digits(" - ").is_none());
        assert!(scanned_digits("012345678901234").is_none());
        let mut reference = food_template(String::new(), None);
        reference.name = "Apples".into();
        let draft = food_template(String::new(), Some(reference));
        assert_eq!(draft.name, "Apples");
        assert!(draft.barcode.is_none());
        let fresh = food_template("96385074".into(), None);
        assert!(fresh.name.is_empty());
        assert_eq!(fresh.per_100g, Nutrients::default());
    }

    #[test]
    fn today_is_not_remembered_as_a_fixed_date() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 2).expect("date");
        assert_eq!(remembered(today, today), None);
        let earlier = today - Duration::days(1);
        assert_eq!(remembered(earlier, today), Some(earlier));
    }
}
