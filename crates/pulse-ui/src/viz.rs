//! Hand-rolled SVG visuals: contribution heatmap and a small bar chart.
//! Colours come from tokens.css; inline styles go through CSSOM (`style:`), which the CSP allows.

use chrono::{Datelike, NaiveDate};
use leptos::prelude::*;
use pulse_types::HeatCell;

const CELL: i32 = 14;
const STEP: i32 = CELL + 4;
const TOP: i32 = 18;

/// Week columns starting Monday, oldest left; scrolls to the newest week on mount.
/// `cells` are consecutive local days, oldest first, ending today (no future days).
/// `color` marks a per-habit map; it uses the same ember (or green) scale as the overall one.
#[component]
pub fn Heatmap(
    cells: Vec<HeatCell>,
    label: String,
    #[prop(optional)] color: Option<String>,
    /// Called with the tapped day (e.g. to open a backfill sheet).
    #[prop(optional)]
    on_select: Option<Callback<NaiveDate>>,
    /// Tooltip noun: "3 of 4 habits · Tue 12 Nov 2026". Default "done".
    #[prop(optional)]
    noun: Option<String>,
) -> impl IntoView {
    let Some(first) = cells.first().map(|c| c.date) else {
        return view! { <p class="muted">"No days to show yet."</p> }.into_any();
    };
    let offset = first.weekday().num_days_from_monday() as i32;
    let pos = move |i: usize| {
        let n = i as i32 + offset;
        ((n / 7) * STEP, TOP + (n % 7) * STEP)
    };
    let cols = (cells.len() as i32 + offset + 6) / 7;
    let width = cols * STEP - 4;
    let height = TOP + 7 * STEP - 4;

    let months = cells
        .iter()
        .enumerate()
        .filter(|(_, c)| c.date.day() == 1)
        .map(|(i, c)| {
            let x = pos(i).0;
            view! { <text x=x y=11 class="hm-label">{c.date.format("%b").to_string()}</text> }
        })
        .collect_view();

    let selected = RwSignal::new(None::<usize>);
    // Tap anywhere else dismisses the tooltip (cell taps stop propagation).
    let dismiss = window_event_listener(leptos::ev::click, move |_| selected.set(None));
    on_cleanup(move || dismiss.remove());
    let scaled = color.is_some();
    let today = chrono::Local::now().date_naive();
    let noun = noun.unwrap_or_else(|| "done".into());
    let say = {
        let noun = noun.clone();
        move |c: &HeatCell| match c.level {
            None => format!("{} · nothing due", fmt_day(c.date, today)),
            Some(_) => format!(
                "{} · {} of {} {}",
                fmt_day(c.date, today),
                c.done,
                c.due,
                noun
            ),
        }
    };
    let rects = cells
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let (x, y) = pos(i);
            let date = c.date;
            let class = match c.level {
                None => "hm-cell none".to_string(),
                Some(k) if scaled => format!("hm-cell hc-{}", k.min(4)),
                Some(k) => format!("hm-cell h-{}", k.min(4)),
            };
            let spoken = say(c);
            view! {
                <rect x=x y=y width=CELL height=CELL rx=3 class=class
                    class:today=date == today
                    role="button" tabindex="-1" aria-label=spoken
                    class:sel=move || selected.get() == Some(i)
                    on:click=move |ev: leptos::ev::MouseEvent| {
                        ev.stop_propagation();
                        selected.set(Some(i));
                        if let Some(cb) = on_select { cb.run(date) }
                    }/>
            }
        })
        .collect_view();

    let total_done = cells
        .iter()
        .filter(|c| c.level.is_some_and(|l| l > 0))
        .count();
    let total_due = cells.iter().filter(|c| c.level.is_some()).count();
    let aria = format!("{label}: active on {total_done} of {total_due} due days");
    let detail_cells = cells.clone();
    let last = cells.last().copied();
    let detail = move || match selected.get() {
        Some(i) => say(&detail_cells[i]),
        None => last
            .filter(|c| c.date == today)
            .map(|c| say(&c))
            .unwrap_or_else(|| "Tap a day for details".into()),
    };

    // Timing of build + first mount (PLAN risk: heatmap < 16 ms per frame). Logs counts only.
    let t0 = window().performance().map(|p| p.now());
    let n_cells = cells.len();
    let scroller = NodeRef::<leptos::html::Div>::new();
    Effect::new(move || {
        if let Some(el) = scroller.get() {
            el.set_scroll_left(el.scroll_width());
            if let (Some(t0), Some(p)) = (t0, window().performance()) {
                leptos::logging::log!(
                    "heatmap {} cells mounted in {:.1} ms",
                    n_cells,
                    p.now() - t0
                );
            }
        }
    });

    view! {
        <figure class="heatmap" style:--habit=color.unwrap_or_default()>
            <div class="hm-scroll" node_ref=scroller>
                <svg width=width height=height role="img" aria-label=aria>
                    {months}
                    {rects}
                </svg>
            </div>
            <figcaption class="hm-foot">
                <span class="hm-detail" aria-live="polite">{detail}</span>
                <span class="hm-legend" aria-hidden="true">
                    "Less"
                    {(0..=4).map(|k| view! {
                        <svg width=10 height=10><rect width=10 height=10 rx=2
                            class=if scaled { format!("hm-cell hc-{k}") } else { format!("hm-cell h-{k}") }/></svg>
                    }).collect_view()}
                    "More"
                </span>
            </figcaption>
        </figure>
    }
    .into_any()
}

/// "Today", or "Tue 8 Dec" (year added when it isn't this year).
fn fmt_day(d: NaiveDate, today: NaiveDate) -> String {
    if d == today {
        "Today".into()
    } else if d.year() == today.year() {
        d.format("%a %-d %b").to_string()
    } else {
        d.format("%a %-d %b %Y").to_string()
    }
}

/// Simple vertical bars, values ≥ 0. Display only: never feed money through f64 maths.
/// `key` is the one bar drawn in the accent (e.g. today); the rest are neutral.
#[component]
pub fn BarChart(
    bars: Vec<(String, f64)>,
    label: String,
    #[prop(default = None)] key: Option<usize>,
) -> impl IntoView {
    const W: f64 = 320.0;
    const H: f64 = 120.0;
    let max = bars.iter().map(|b| b.1).fold(0.0, f64::max).max(1e-9);
    let slot = W / bars.len().max(1) as f64;
    let items = bars
        .iter()
        .enumerate()
        .map(|(i, (name, v))| {
            let h = (v / max) * (H - 20.0);
            let x = i as f64 * slot + slot * 0.2;
            view! {
                <rect x=x y=H - 16.0 - h width=slot * 0.6 height=h rx=3 class="bar" class:key=key == Some(i)/>
                <text x=x + slot * 0.3 y=H - 2.0 text-anchor="middle" class="hm-label">{name.clone()}</text>
            }
        })
        .collect_view();
    view! {
        <svg class="chart" viewBox=format!("0 0 {W} {H}") role="img" aria-label=label>{items}</svg>
    }
}
