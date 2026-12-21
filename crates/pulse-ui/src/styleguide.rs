//! Settings → Developer → Style guide: every token and shared component on one screen,
//! with the phase 3 "Graphite and ember" direction (docs/UI_AUDIT.md).

use crate::components::*;
use crate::viz::{BarChart, Heatmap};
use crate::wren::{Wren, WrenState};
use chrono::{Datelike, Duration, Local};
use leptos::prelude::*;
use leptos_icons::Icon;
use pulse_types::HeatCell;

const SWATCHES: [&str; 17] = [
    "sidebar",
    "bg",
    "surface-1",
    "surface-2",
    "surface-3",
    "text",
    "text-muted",
    "text-faint",
    "accent",
    "success",
    "error",
    "warn",
    "heat-0",
    "heat-1",
    "heat-2",
    "heat-3",
    "heat-4",
];

/// Deterministic demo data (no RNG crate): `days` ending today, some days not due.
fn demo_cells(seed: u32, days: i64) -> Vec<HeatCell> {
    let today = Local::now().date_naive();
    let mut s = seed;
    (0..days)
        .rev()
        .map(|back| {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let r = (s >> 16) % 100;
            let date = today - Duration::days(back);
            let due = if r < 8 { 0 } else { 4 };
            let done = if due == 0 { 0 } else { ((r * 5) / 100).min(4) };
            HeatCell {
                date,
                level: (due > 0).then_some(done as u8),
                done,
                due,
            }
        })
        .collect()
}

#[component]
pub fn StyleGuide() -> impl IntoView {
    let light = RwSignal::new(false);
    let green = RwSignal::new(false);
    Effect::new(move || {
        let root = document().document_element().expect("html element");
        let _ = if light.get() {
            root.set_attribute("data-theme", "light")
        } else {
            root.remove_attribute("data-theme")
        };
        let _ = if green.get() {
            root.set_attribute("data-heat", "green")
        } else {
            root.remove_attribute("data-heat")
        };
    });
    on_cleanup(move || {
        crate::settings_ui::apply_theme();
    });

    let name = RwSignal::new(String::new());
    let amount = RwSignal::new("12,50".to_string());
    let amount_err = Signal::derive(move || {
        let ok = amount
            .get()
            .replace(',', ".")
            .parse::<f64>()
            .is_ok_and(|v| v >= 0.0);
        (!ok).then(|| "Enter an amount like 12.50".to_string())
    });
    let chip = RwSignal::new(0usize);
    let notify = RwSignal::new(true);
    let sheet = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let done = RwSignal::new(true);
    // 18 week columns, Monday first, ending today.
    let weeks18 = 17 * 7 + Local::now().weekday().num_days_from_monday() as i64 + 1;

    view! {
        <div class="sg">
            <Toggle label="Light theme preview" value=light/>
            <Toggle label="GitHub green heatmap" value=green/>

            <section>
                <h2>"Colour"</h2>
                <div class="swatches">
                    {SWATCHES.map(|t| view! {
                        <div class="swatch"><i style:background=format!("var(--{t})")></i>{t}</div>
                    })}
                </div>
            </section>

            <section>
                <h2>"Type"</h2>
                <p class="t-lg">"Monday 14 December"</p>
                <p class="t-xl mono-fig">"1,240"</p>
                <p class="t-md">"Body 15. Pull session moved to 18:00."</p>
                <p class="t-sm muted">"Secondary 13 · Day B, 6 exercises"</p>
                <p class="mono">"Mono 12 · 12:40 · 3 left · 1 of 4"</p>
            </section>

            <section>
                <h2>"Buttons"</h2>
                <div class="row-wrap">
                    <Button>"Add it"</Button>
                    <Button variant=Variant::Secondary>"Something else"</Button>
                    <Button variant=Variant::Ghost>"Later"</Button>
                </div>
                <div class="row-wrap">
                    <Button icon=icondata::LuPlus variant=Variant::Secondary>"Add habit"</Button>
                    <Button variant=Variant::Danger icon=icondata::LuTrash2>"Delete"</Button>
                    <Button disabled=true>"Disabled"</Button>
                    <Button busy=busy.into() on_click=Callback::new(move |_| busy.set(true))>"Save"</Button>
                    <IconButton icon=icondata::LuSearch label="Search"/>
                </div>
            </section>

            <section>
                <h2>"Navigation"</h2>
                <nav class="sg-drawer" aria-label="Drawer sample">
                    <div class="drawer-head">
                        <Wren state=WrenState::Idle size=40/>
                        <div class="row-text">
                            <span class="name">"Wren"</span>
                            <span class="status online">"Online via home-server"</span>
                        </div>
                    </div>
                    <button class="drawer-item active"><Icon icon=icondata::LuHouse/><span>"Today"</span></button>
                    <button class="drawer-item"><Icon icon=icondata::LuMessageCircle/><span>"Wren"</span><span class="mono accent">"2"</span></button>
                    <button class="drawer-item"><Icon icon=icondata::LuCircleCheck/><span>"Habits"</span><span class="mono">"1/4"</span></button>
                    <button class="drawer-item"><Icon icon=icondata::LuCalendar/><span>"Calendar"</span><span class="mono">"3 today"</span></button>
                    <div class="drawer-foot">
                        <button class="drawer-item"><Icon icon=icondata::LuSettings/><span>"Settings"</span></button>
                        <span class="mono">"Synced 12:40 · Pulse 0.3"</span>
                    </div>
                </nav>
            </section>

            <section>
                <h2>"Wren panel"</h2>
                <div class="wren-hero">
                    <div class="wren-hero-top">
                        <Wren state=WrenState::Idle size=64/>
                        <div class="wren-say">
                            <span class="mono">"Wren · 12:31"</span>
                            <p>"You skipped Pull on Thursday. Want it back on the plan for tonight at 18:00?"</p>
                        </div>
                    </div>
                    <div class="replies">
                        <Button>"Add it"</Button>
                        <Button variant=Variant::Secondary>"Something else"</Button>
                        <Button variant=Variant::Ghost>"Later"</Button>
                    </div>
                    <button class="ask-wren">
                        <span>"Ask Wren"</span>
                        <span class="send" aria-hidden="true"><Icon icon=icondata::LuArrowUp/></span>
                    </button>
                </div>
            </section>

            <section>
                <div class="section-head"><h2 class="section-title">"Tasks"</h2><span class="mono">"1 of 4"</span></div>
                <div class="todos">
                    <div class="todo-row" class:done=move || done.get()>
                        <button class="check small" class:on=move || done.get() aria-label="Done: Book physio"
                            on:click=move |_| done.update(|d| *d = !*d)><Icon icon=icondata::LuCheck/></button>
                        <span class="todo-title">"Book physio"</span>
                        <span class="mono">"09:12"</span>
                    </div>
                    <div class="todo-row">
                        <button class="check small" aria-label="Done: Renew car insurance"><Icon icon=icondata::LuCheck/></button>
                        <span class="todo-title">"Renew car insurance"</span>
                        <span class="sr-only">"Wren is waiting on this"</span>
                        <span class="wren-mark" aria-hidden="true"><Icon icon=icondata::LuMessageCircle/></span>
                    </div>
                    <div class="todo-row">
                        <button class="check small" aria-label="Done: Read 10 pages"><Icon icon=icondata::LuCheck/></button>
                        <span class="todo-title">"Read 10 pages"</span>
                        <span class="tag">"Habit"</span>
                    </div>
                </div>
            </section>

            <section>
                <div class="section-head"><h2 class="section-title">"Schedule"</h2><span class="mono">"3 left"</span></div>
                <div class="list">
                    <div class="row"><span class="time">"13:00"</span><span class="row-text"><span class="row-title">"Lunch with Alex"</span></span><span class="mono">"1 h"</span></div>
                    <div class="row"><span class="time">"18:00"</span>
                        <span class="row-text"><span class="row-title">"Pull session"</span><span class="row-sub">"Day B · 6 exercises"</span></span>
                        <button class="btn btn-secondary small">"Start"</button>
                    </div>
                </div>
            </section>

            <section>
                <div class="section-head"><h2 class="section-title">"Habits"</h2><span class="mono">"Last 18 weeks"</span></div>
                <div class="card">
                    <Heatmap cells=demo_cells(7, weeks18) label="All habits, last 18 weeks".into() noun="habits".to_string()/>
                    <div class="hm-stats">
                        <div class="figure"><b>"12"</b><span>"Current streak"</span></div>
                        <div class="figure"><b>"31"</b><span>"Best streak"</span></div>
                        <div class="figure"><b>"68%"</b><span>"Last 30 days"</span></div>
                    </div>
                </div>
            </section>

            <section>
                <h2>"Numbers"</h2>
                <div class="list">
                    <div class="num-row">
                        <div class="line"><span>"Eaten"</span><span class="mono">"1,240 of 2,400 kcal"</span></div>
                        <span class="progress" role="progressbar" aria-valuenow="52" aria-valuemin="0" aria-valuemax="100"><i style:width="52%"></i></span>
                    </div>
                    <div class="num-row">
                        <div class="line"><span>"Spent in December"</span><span class="mono">"£312 of £600"</span></div>
                        <span class="progress" role="progressbar" aria-valuenow="52" aria-valuemin="0" aria-valuemax="100"><i style:width="52%"></i></span>
                    </div>
                </div>
            </section>

            <section>
                <h2>"Inputs"</h2>
                <TextField label="Habit name" value=name placeholder="Read 20 pages" hint="Shown on Today and in reminders"/>
                <TextField label="Amount" value=amount inputmode="decimal" error=amount_err/>
                <div class="chips" role="group" aria-label="Frequency">
                    {["Daily", "Weekdays", "3× a week", "Custom"].into_iter().enumerate().map(|(i, l)| view! {
                        <Chip label=l.to_string() selected=Signal::derive(move || chip.get() == i)
                            on_click=Callback::new(move |_| chip.set(i))/>
                    }).collect_view()}
                </div>
                <Toggle label="Reminders" value=notify/>
            </section>

            <section>
                <h2>"Lists and a chart"</h2>
                <div class="list">
                    <ListRow title="Read 20 pages".into() subtitle="Daily · 12-day streak".into() icon=icondata::LuBookOpen trailing="3/4".into() chevron=true/>
                    <ListRow title="Gym".into() subtitle="Mon · Wed · Fri".into() icon=icondata::LuDumbbell chevron=true/>
                    <ListRow title="Groceries".into() icon=icondata::LuWallet trailing="−£42.10".into()/>
                </div>
                <Card title="Volume this week">
                    <BarChart label="Kilograms lifted per day this week".into() key=Some(6)
                        bars=vec![("M".into(), 4.0), ("T".into(), 3.0), ("W".into(), 4.0), ("T".into(), 1.0), ("F".into(), 2.0), ("S".into(), 0.0), ("S".into(), 3.0)]/>
                </Card>
            </section>

            <section>
                <h2>"Status"</h2>
                <Banner tone=Tone::Info>"Offline · calendar last synced 2 h ago"</Banner>
                <Banner tone=Tone::Success>"Imported 214 transactions"</Banner>
                <Banner tone=Tone::Warn>"3 rows skipped: unknown date format"</Banner>
                <Banner tone=Tone::Error>"Couldn't reach Nextcloud"</Banner>
            </section>

            <section>
                <h2>"States"</h2>
                <Card><EmptyState icon=icondata::LuUtensils title="No meals logged today" body="Scan a barcode or search for a food"
                    action=("Scan a barcode", Callback::new(|_| ()))/></Card>
                <Card><ErrorState message="The database is busy. Your data is safe.".into() on_retry=Callback::new(|_| ())/></Card>
                <Loading rows=2/>
            </section>

            <section>
                <h2>"Sheet"</h2>
                <Button variant=Variant::Secondary on_click=Callback::new(move |_| sheet.set(true))>"Open bottom sheet"</Button>
            </section>
        </div>
        <Sheet open=sheet title="Log progress">
            <p class="muted">"Sheets hold quick edits without leaving the screen."</p>
        </Sheet>
    }
}
