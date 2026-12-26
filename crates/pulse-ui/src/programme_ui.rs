//! Every route goes through the same bounded native selection, preview and confirmation.
//! The WebView forwards the file bytes without decoding or rewriting the JSON.
use crate::components::{Banner, Button, Tone, Variant};
use crate::habits_ui::{Toast, use_ctx};
use crate::ipc;
use crate::nav::{Screen, use_nav};
use chrono::{Datelike, Duration, Local, NaiveDate, Weekday};
use leptos::prelude::*;
use leptos::task::spawn_local;
use pulse_types::{ProgramDay, ProgrammePosition, ProgrammePreview};
use serde_json::json;

fn next_saturday(date: NaiveDate) -> NaiveDate {
    let offset =
        (Weekday::Sat.num_days_from_monday() + 7 - date.weekday().num_days_from_monday()) % 7;
    date + Duration::days(i64::from(offset))
}

pub fn position(p: ProgrammePosition) -> String {
    if p.week == p.template_week {
        format!("Week {} of {} · Cycle {}", p.week, p.weeks, p.cycle)
    } else {
        format!(
            "Week {} · Plan week {} · Cycle {}",
            p.week, p.template_week, p.cycle
        )
    }
}

pub fn repeat_label(weeks: u32, repeat: Option<u32>) -> String {
    match repeat {
        None => "Runs once".into(),
        Some(w) if w == weeks => format!("Week {w} repeats"),
        Some(w) => format!("Weeks {w}–{weeks} repeat"),
    }
}

fn cancel(selection: u32) {
    spawn_local(async move {
        let _ = ipc::call::<_, ()>("program_file_cancel", &json!({ "selection": selection })).await;
    });
}

enum Pick {
    File(web_sys::File),
    System,
    Chat(String, String),
    Recheck,
}

type Picked = (u32, usize);

async fn from_web(file: web_sys::File) -> Result<Picked, String> {
    if file.size() > 2_097_152.0 {
        return Err("Choose a programme JSON file up to 2 MiB.".into());
    }
    let url = crate::chat::data_url(&file)
        .await
        .ok_or("Couldn’t read this file. Try the system picker or save a copy to Downloads.")?;
    let (_, data) = url
        .split_once(',')
        .ok_or("Couldn’t read the file. Try the system picker.")?;
    ipc::call("program_file_input", &json!({ "data": data })).await
}

#[component]
pub fn ProgrammeImportScreen(source: Option<(String, String)>) -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let start = RwSignal::new(next_saturday(Local::now().date_naive()).to_string());
    let selection = RwSignal::new(None::<u32>);
    let label = RwSignal::new(None::<String>);
    let input = NodeRef::<leptos::html::Input>::new();
    let preview = RwSignal::new(None::<ProgrammePreview>);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    on_cleanup(move || {
        if let Some(id) = selection.try_get_untracked().flatten() {
            cancel(id);
        }
    });
    let read = move |pick: Pick| {
        if busy.get_untracked() {
            return;
        }
        let Ok(start_date) = start.get_untracked().parse::<NaiveDate>() else {
            return error.set(Some("Choose a start date first.".into()));
        };
        busy.set(true);
        error.set(None);
        let current = selection.get_untracked();
        spawn_local(async move {
            let (choice, name) = match pick {
                Pick::File(file) => {
                    let name = file.name();
                    (from_web(file).await.map(Some), Some(name))
                }
                Pick::System => (
                    ipc::call0::<Option<Picked>>("program_file_pick").await,
                    Some("System picker".into()),
                ),
                Pick::Chat(id, name) => (
                    ipc::call::<_, Picked>("program_file_chat", &json!({"id":id}))
                        .await
                        .map(Some),
                    Some(name),
                ),
                Pick::Recheck => (Ok(current.map(|id| (id, 0))), None),
            };
            let (id, bytes) = match choice {
                Ok(Some(picked)) => picked,
                Ok(None) => {
                    busy.try_set(false);
                    return;
                }
                Err(e) => {
                    if let Some(id) = current {
                        cancel(id);
                    }
                    selection.try_set(None);
                    preview.try_set(None);
                    label.try_set(None);
                    error.try_set(Some(e));
                    busy.try_set(false);
                    return;
                }
            };
            if selection.try_set(Some(id)).is_some() {
                cancel(id);
                return;
            }
            if let Some(name) = name {
                label.set(Some(format!("{name} · {bytes} bytes")));
            }
            preview.set(None);
            let args = json!({ "selection": id, "start_date": start_date });
            let result = ipc::call::<_, ProgrammePreview>("program_file_preview", &args).await;
            busy.try_set(false);
            match result {
                Ok(p) => {
                    preview.try_set(Some(p));
                }
                Err(e) => {
                    error.try_set(Some(e));
                }
            }
        });
    };
    if let Some((id, name)) = source {
        read(Pick::Chat(id, name));
    }
    let picked = move |_| {
        if let Some(input) = input.get_untracked() {
            let file = input.files().and_then(|files| files.get(0));
            input.set_value("");
            if let Some(file) = file {
                read(Pick::File(file));
            }
        }
    };
    let save = move |_| {
        if busy.get_untracked() {
            return;
        }
        let Some(id) = selection.get_untracked() else {
            return;
        };
        let Some((date, fingerprint)) =
            preview.with_untracked(|p| p.as_ref().map(|p| (p.start_date, p.fingerprint.clone())))
        else {
            return;
        };
        if start.get_untracked() != date.to_string() {
            preview.set(None);
            return;
        }
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            let args = json!({ "selection": id, "start_date": date, "fingerprint": fingerprint });
            let result = ipc::call::<_, String>("program_file_confirm", &args).await;
            let left_page = busy.try_set(false).is_some();
            match result {
                Ok(id) => {
                    ctx.refresh.try_update(|n| *n += 1);
                    if !left_page {
                        selection.set(None);
                        ctx.toast.set(Some(Toast {
                            msg: "Programme saved.".into(),
                            undo: None,
                        }));
                        nav.replace(Screen::Program(id));
                    }
                }
                Err(e) => {
                    preview.try_set(None);
                    error.try_set(Some(e));
                }
            }
        });
    };
    view! {
        <div class="stack-lg programme">
            <section class="stack">
                <div class="field">
                    <label for="programme-start">"First training day"</label>
                    <input type="date" id="programme-start" disabled=move || busy.get()
                        prop:value=move || start.get() on:input=move |e| {
                            start.set(event_target_value(&e));
                            preview.set(None);
                            error.set(None);
                        }/>
                </div>
                <p class="muted t-sm">"Choose a Pulse programme JSON file up to 2 MiB. To read a PDF, attach it in Wren chat."</p>
                <input id="programme-file" node_ref=input hidden type="file"
                    accept=".json,application/json,text/plain,application/octet-stream" on:change=picked/>
                {move || label.get().map(|name|view!{<p class="t-sm file-name">{name}</p>})}
                <div class="row-wrap">
                    <Button icon=icondata::LuFileUp variant=Variant::Secondary disabled=busy
                        on_click=Callback::new(move |_| {
                            if let Some(el) = input.get_untracked() { el.click(); }
                        })>
                        {move || if selection.get().is_some() { "Change file" } else { "Choose file" }}
                    </Button>
                    {move || (selection.get().is_some() && preview.with(Option::is_none) && error.with(Option::is_none)).then(|| view! {
                        <Button disabled=busy on_click=Callback::new(move |_| read(Pick::Recheck))>"Update preview"</Button>
                    })}
                    <Button variant=Variant::Ghost small=true disabled=busy
                        on_click=Callback::new(move |_| read(Pick::System))>"Use system picker"</Button>
                </div>
                {move || busy.get().then(||view!{<p class="muted t-sm" role="status">"Working…"</p>})}
                {move || error.get().map(|e|view!{<Banner tone=Tone::Error>{e}</Banner>})}
            </section>
            {move || preview.get().map(|p| {
                let action = if p.existing { "Confirm update" } else { "Confirm and save" };
                view! {
                    <Preview data=p/>
                    <Button busy=busy.into() on_click=Callback::new(save)>{action}</Button>
                    <Button variant=Variant::Ghost disabled=busy on_click=Callback::new(move |_| nav.back())>"Cancel"</Button>
                }
            })}
        </div>
    }
}

#[component]
fn Preview(data: ProgrammePreview) -> impl IntoView {
    let week = RwSignal::new(1u32);
    let total = data.weeks;
    let matched = data.matches.iter().filter(|m| m.matched.is_some()).count();
    let matched_label = format!("{matched} of {} in your library", data.matches.len());
    let has_new = matched < data.matches.len();
    let end = data
        .sessions
        .last()
        .map(|s| s.date)
        .unwrap_or(data.start_date);
    let range = format!(
        "{} – {}",
        data.start_date.format("%a %-d %b %Y"),
        end.format("%a %-d %b %Y")
    );
    let count = format!("{total} weeks · {} sessions", data.sessions.len());
    let repeat = repeat_label(total, data.repeat_from_week);
    view! {
        <section class="card training">
            <p class="row-sub" role="status">"Programme preview"</p>
            <h2>{data.name}</h2>
            <p>{count}</p>
            <p class="row-sub">{range}</p>
            <p class="programme-cycle">{repeat}</p>
            {data.existing.then(||view! {
                <p class="t-sm">"This updates the existing programme. Your logged sessions will be kept."</p>
            })}
        </section>
        <section class="stack">
            <h2 class="section-title">"Dates and targets"</h2>
            <WeekPicker week=week total=total/>
            <div class="list">
                {move || {
                    let selected = week.get();
                    data.sessions.iter().filter(|s| s.week == selected).map(|s| {
                        let date = s.date.format("%a %-d %b %Y").to_string();
                        view! {
                            <details class="programme-day">
                                <summary><span class="row-sub">{date}</span><strong>{s.name.clone()}</strong></summary>
                                <ol class="plan-list t-sm">{s.targets.iter().map(|t| view!{ <li>{t.clone()}</li> }).collect_view()}</ol>
                            </details>
                        }
                    }).collect_view()
                }}
            </div>
        </section>
        <section class="stack">
            <h2 class="section-title">"Exercise matches"</h2>
            <details class="list programme-matches" open=has_new>
                <summary>{matched_label}</summary>
                {data.matches.into_iter().map(|m| {
                    let sub = m.matched.map_or_else(|| "New custom exercise".to_string(),
                        |x| format!("{} · {:.0}% match", x.name, x.score * 100.0));
                    view!{ <p class="programme-match"><strong>{m.name}</strong><span class="row-sub">{sub}</span></p> }
                }).collect_view()}
            </details>
        </section>
    }
}

#[component]
fn WeekPicker(week: RwSignal<u32>, total: u32) -> impl IntoView {
    // Keep comparisons out of the tag: a '>' can close a Leptos attribute early.
    let first = move || week.get() <= 1;
    let last = move || week.get() >= total;
    let select_week = move |ev| {
        if let Ok(n) = event_target_value(&ev).parse::<u32>()
            && (1..=total).contains(&n)
        {
            week.set(n);
        }
    };
    view! {
        <div class="programme-weeks field">
            <button type="button" aria-label="Previous week" disabled=first
                on:click=move |_| week.update(|w| *w = w.saturating_sub(1).max(1))>"‹"</button>
            <select aria-label="Programme week" prop:value=move || week.get().to_string()
                on:change=select_week>
                {(1..=total).map(|w|view!{<option value=w.to_string()>{format!("Week {w} of {total}")}</option>}).collect_view()}
            </select>
            <button type="button" aria-label="Next week" disabled=last
                on:click=move |_| week.update(|w| *w = w.saturating_add(1).min(total))>"›"</button>
        </div>
    }
}

/// Render one week at a time even for a long programme.
#[component]
pub fn ProgrammeDays(days: Vec<ProgramDay>, per_week: usize, first_week: u32) -> impl IntoView {
    let count = per_week.max(1);
    let total = (days.len().div_ceil(count) as u32).max(1);
    let week = RwSignal::new(first_week.clamp(1, total));
    view! {
        <WeekPicker week=week total=total/>
        {move || {
            let offset = (week.get() - 1) as usize * count;
            days.iter().skip(offset).take(count).map(|d|view! {
                <section class="section programme">
                    <h3 class="section-title">{d.name.clone()}</h3>
                    <ol class="list">
                        {d.items.iter().map(|item|view! {
                            <li class="programme-match">
                                <strong>{item.exercise_name.clone()}</strong>
                                <span class="row-sub">{item.notes.clone()}</span>
                            </li>
                        }).collect_view()}
                    </ol>
                </section>
            }).collect_view()
        }}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_defaults_to_local_saturday_including_today_across_dst() {
        for (start, expected) in [
            ("2026-03-28", "2026-03-28"),
            ("2026-03-29", "2026-04-04"),
            ("2026-10-25", "2026-10-31"),
            ("2026-12-31", "2027-01-02"),
        ] {
            assert_eq!(next_saturday(start.parse().unwrap()).to_string(), expected);
        }
    }

    #[test]
    fn preview_distinguishes_elapsed_weeks_and_repeat_cycles() {
        assert_eq!(repeat_label(20, Some(17)), "Weeks 17–20 repeat");
        assert_eq!(repeat_label(2, Some(2)), "Week 2 repeats");
        assert_eq!(repeat_label(7, None), "Runs once");
        let p = ProgrammePosition {
            week: 25,
            template_week: 17,
            cycle: 3,
            weeks: 20,
        };
        assert_eq!(position(p), "Week 25 · Plan week 17 · Cycle 3");
    }
}
