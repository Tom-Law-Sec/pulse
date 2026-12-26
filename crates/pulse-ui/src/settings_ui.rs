//! Settings (brief §9.9): preferences, data (demo, backup, restore, delete all), licences.

use crate::components::{Button, Card, Chip, ListRow, Loading, Sheet, TextField, Variant};
use crate::habits_ui::{Ctx, use_ctx};
use crate::nav::{Nav, Screen, use_nav};
use crate::{calendar_ui, finance_ui, ipc, workouts_ui};
use leptos::prelude::*;
use leptos::task::spawn_local;
use pulse_types::{BackupInfo, DataState};
use serde::Deserialize;
use serde_json::json;

// ---------- theme ----------

const THEME_KEY: &str = "pulse.theme";
const THEMES: [(&str, &str); 3] = [("system", "System"), ("dark", "Dark"), ("light", "Light")];
const HEAT_KEY: &str = "pulse.heat";
const HEATS: [(&str, &str); 2] = [("ember", "Ember"), ("green", "Green")];

/// A display preference only, so it lives in the WebView's local storage, not in the database
/// (a backup doesn't carry it; D35).
fn stored(key: &str, default: &str) -> String {
    window()
        .local_storage()
        .ok()
        .flatten()
        .and_then(|s| s.get_item(key).ok().flatten())
        .unwrap_or_else(|| default.into())
}

/// Display preferences, for Wren (sent with the phone's settings on sync).
pub fn display_prefs() -> Vec<(String, String)> {
    vec![
        ("ui.theme".into(), stored(THEME_KEY, "system")),
        ("ui.heatmap".into(), stored(HEAT_KEY, "ember")),
    ]
}

fn stored_theme() -> String {
    stored(THEME_KEY, "system")
}

/// Sets `data-theme` and `data-heat` on `<html>` from the stored choices. Call before mounting.
pub fn apply_theme() {
    let light = match stored_theme().as_str() {
        "light" => true,
        "dark" => false,
        _ => window()
            .match_media("(prefers-color-scheme: light)")
            .ok()
            .flatten()
            .is_some_and(|m| m.matches()),
    };
    if let Some(root) = document().document_element() {
        let _ = if light {
            root.set_attribute("data-theme", "light")
        } else {
            root.remove_attribute("data-theme")
        };
        let _ = if stored(HEAT_KEY, "ember") == "green" {
            root.set_attribute("data-heat", "green")
        } else {
            root.remove_attribute("data-heat")
        };
    }
}

#[derive(Deserialize, Clone)]
struct Setup {
    currency: Option<String>,
}

#[component]
pub fn SettingsScreen() -> impl IntoView {
    let nav = use_nav();
    let ctx = use_ctx();
    let theme = RwSignal::new(stored_theme());
    let set_theme = move |t: &'static str| {
        if let Some(s) = window().local_storage().ok().flatten() {
            let _ = s.set_item(THEME_KEY, t);
        }
        theme.set(t.into());
        apply_theme();
    };
    let heat = RwSignal::new(stored(HEAT_KEY, "ember"));
    let set_heat = move |h: &'static str| {
        if let Some(s) = window().local_storage().ok().flatten() {
            let _ = s.set_item(HEAT_KEY, h);
        }
        heat.set(h.into());
        apply_theme();
    };
    let setup = LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call0::<Setup>("finance_setup").await }
    });
    // A memo, so the hub's status ticks don't remount the stop switch.
    let hub = crate::hub_ui::use_hub();
    let paired = Memo::new(move |_| hub.0.with(|h| h.as_ref().is_some_and(|h| h.paired)));
    let currency_open = RwSignal::new(false);
    // The picker refreshes the context when a currency is chosen: close the sheet then.
    Effect::new(move |prev: Option<u32>| {
        let n = ctx.refresh.get();
        if prev.is_some_and(|p| p != n) {
            currency_open.set(false);
        }
        n
    });
    let currency = move || {
        setup
            .get()
            .and_then(Result::ok)
            .and_then(|s| s.currency)
            .unwrap_or_else(|| "Not set".into())
    };

    view! {
        <div class="stack-lg">
            <Card title="Preferences">
                <div class="field">
                    <span class="t-sm muted" id="theme-label">"Theme"</span>
                    <div class="chips" role="group" aria-labelledby="theme-label">
                        {THEMES.iter().map(|(k, label)| {
                            let k: &'static str = k;
                            view! { <Chip label=label.to_string() selected=Signal::derive(move || theme.get() == k)
                                on_click=Callback::new(move |_| set_theme(k))/> }
                        }).collect_view()}
                    </div>
                </div>
                <div class="field">
                    <span class="t-sm muted" id="heat-label">"Heatmap colour"</span>
                    <div class="chips" role="group" aria-labelledby="heat-label">
                        {HEATS.iter().map(|(k, label)| {
                            let k: &'static str = k;
                            view! { <Chip label=label.to_string() selected=Signal::derive(move || heat.get() == k)
                                on_click=Callback::new(move |_| set_heat(k))/> }
                        }).collect_view()}
                    </div>
                </div>
            </Card>
            <div class="list">
                {move || view! { <ListRow title="Currency".into() trailing=currency() chevron=true
                    on_click=Callback::new(move |_| currency_open.set(true))/> }}
                <ListRow title="Wren animations".into() subtitle="Preview the crane’s activity states".into() chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::WrenSprites))/>
                <ListRow title="Weight unit".into() trailing="kg".into()
                    subtitle="Pounds aren't available yet".into()/>
                <ListRow title="Week starts on".into() trailing="Monday".into()
                    subtitle="Used by streaks, insights and the calendar".into()/>
            </div>
            <DataCard/>
            <workouts_ui::MediaPackCard/>
            {move || paired.get().then(|| view! { <EmergencyStop/> })}
            <div class="list">
                <ListRow title="Widgets".into() subtitle="Home screen widgets: add and customise".into() chevron=true
                    on_click=Callback::new(move |_| spawn_local(async move {
                        if let Err(e) = ipc::call0::<()>("widgets_open").await {
                            ctx.error(e);
                        }
                    }))/>
                <ListRow title="Wren hub".into() subtitle="Pair with your server, sync status".into() chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::Hub))/>
                <ListRow title="Nextcloud calendar".into() subtitle="Account, calendars and sync log".into() chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::CaldavSettings))/>
                <ListRow title="Education".into() subtitle="Notebook address and study tools".into() chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::Education))/>
                <ListRow title="Licences".into() subtitle="Open-source software and data in Pulse".into() chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::Licences))/>
                <ListRow title="Developer".into() subtitle="Spike checks and style guide".into() chevron=true
                    on_click=Callback::new(move |_| nav.push(Screen::Developer))/>
            </div>
            <Sheet open=currency_open title="Currency">
                <p class="muted t-sm">"Changing it doesn't convert existing transactions."</p>
                <finance_ui::CurrencyPicker/>
            </Sheet>
        </div>
    }
}

/// Whether the stop may be switched to `v`, given the last known state. Turning it on is always
/// allowed, even when the state is unknown; turning it off needs a known "on".
fn stop_allowed(known: &Option<Result<bool, String>>, v: bool) -> bool {
    v || matches!(known, Some(Ok(true)))
}

/// The hub's emergency stop (paired only). Read from the hub each time; an unreadable state
/// shows as unknown, never as off, and can still be switched on.
#[component]
fn EmergencyStop() -> impl IntoView {
    let ctx = use_ctx();
    // The last known state: None until the first read, Err when the read failed.
    let on = RwSignal::new(None::<Result<bool, String>>);
    // A switch request in flight; the last known state stays on screen meanwhile.
    let pending = RwSignal::new(false);
    let fetch =
        move || spawn_local(async move { on.set(Some(ipc::call0::<bool>("ops_stop_get").await)) });
    fetch();
    let set = move |v: bool| {
        if pending.get_untracked() || !stop_allowed(&on.get_untracked(), v) {
            on.update(|_| {}); // put the checkbox back where the state says
            return;
        }
        pending.set(true);
        spawn_local(async move {
            match ipc::call::<_, bool>("ops_stop_set", &json!({ "on": v })).await {
                Ok(b) => on.set(Some(Ok(b))),
                Err(e) => {
                    ctx.error(e);
                    on.update(|_| {}); // the checkbox moved: show the last known state again
                    fetch();
                }
            }
            pending.set(false);
        })
    };
    view! {
        <Card title="Wren on your servers">
            <label class="toggle">
                <span>"Emergency stop: Wren can't run approved plans"</span>
                <input type="checkbox" role="switch"
                    prop:checked=move || matches!(on.get(), Some(Ok(true)))
                    prop:disabled=move || pending.get()
                    on:change=move |ev| set(event_target_checked(&ev))/>
                <span class="toggle-track" aria-hidden="true"></span>
            </label>
            {move || match on.get() {
                None => Some(view! { <p class="muted t-sm">"Checking…"</p> }.into_any()),
                Some(Err(e)) => Some(view! {
                    <div class="row-wrap">
                        <p class="muted t-sm">{format!("State unknown: {e}. You can still turn the stop on.")}</p>
                        <Button variant=Variant::Secondary on_click=Callback::new(move |_| fetch())>"Retry"</Button>
                    </div>
                }.into_any()),
                Some(Ok(_)) => None,
            }}
        </Card>
    }
}

fn after_reset(ctx: Ctx, nav: Nav, msg: &str) {
    ctx.refresh.update(|n| *n += 1);
    ctx.toast.set(Some(crate::habits_ui::Toast {
        msg: msg.into(),
        undo: None,
    }));
    nav.tab(Screen::Today);
}

/// Loads demo data into an empty database. Shared by Settings and the empty Today screen.
pub fn load_demo(ctx: Ctx, nav: Nav) {
    spawn_local(async move {
        match ipc::call::<_, ()>("demo_load", &json!({ "tz": calendar_ui::device_tz() })).await {
            Ok(()) => {
                ctx.refresh.update(|n| *n += 1);
                ctx.toast.set(Some(crate::habits_ui::Toast {
                    msg: "Demo data loaded. Remove it in Settings → Data.".into(),
                    undo: None,
                }));
                nav.tab(Screen::Today);
            }
            Err(e) => ctx.error(e),
        }
    });
}

pub fn data_state(ctx: Ctx) -> LocalResource<Result<DataState, String>> {
    LocalResource::new(move || {
        ctx.refresh.track();
        async move { ipc::call0::<DataState>("data_state").await }
    })
}

#[component]
fn DataCard() -> impl IntoView {
    let ctx = use_ctx();
    let nav = use_nav();
    let state = data_state(ctx);
    let busy = RwSignal::new(false);
    let picked = RwSignal::new(None::<BackupInfo>);
    let restore_open = RwSignal::new(false);
    let wipe_open = RwSignal::new(false);
    let demo_open = RwSignal::new(false);
    let typed = RwSignal::new(String::new());

    let export = move |_| {
        busy.set(true);
        spawn_local(async move {
            match ipc::call0::<Option<u64>>("backup_export").await {
                Ok(Some(n)) => ctx.toast.set(Some(crate::habits_ui::Toast {
                    msg: format!("Backup saved ({:.1} MB).", n as f64 / 1_048_576.0),
                    undo: None,
                })),
                Ok(None) => {}
                Err(e) => ctx.error(e),
            }
            busy.set(false);
        });
    };
    let pick = move |_| {
        busy.set(true);
        spawn_local(async move {
            match ipc::call0::<Option<BackupInfo>>("backup_pick").await {
                Ok(Some(info)) => {
                    picked.set(Some(info));
                    restore_open.set(true);
                }
                Ok(None) => {}
                Err(e) => ctx.error(e),
            }
            busy.set(false);
        });
    };
    let restore = move |_| {
        restore_open.set(false);
        busy.set(true);
        spawn_local(async move {
            match ipc::call0::<()>("backup_restore").await {
                Ok(()) => after_reset(
                    ctx,
                    nav,
                    "Backup restored. Your previous data was saved first.",
                ),
                Err(e) => ctx.error(e),
            }
            busy.set(false);
        });
    };
    let wipe = move |_| {
        let confirm = typed.get_untracked();
        wipe_open.set(false);
        demo_open.set(false);
        typed.set(String::new());
        busy.set(true);
        spawn_local(async move {
            match ipc::call::<_, ()>("data_wipe", &json!({ "confirm": confirm })).await {
                Ok(()) => after_reset(ctx, nav, "All data deleted."),
                Err(e) => ctx.error(e),
            }
            busy.set(false);
        });
    };
    let summary = move |i: &BackupInfo| {
        format!(
            "{} habits · {} notes · {} transactions · {} workouts · {} events{}",
            i.habits,
            i.notes,
            i.transactions,
            i.workouts,
            i.events,
            i.last_change
                .as_deref()
                .and_then(|t| t.get(..10))
                .map(|d| format!(" · last change {d}"))
                .unwrap_or_default()
        )
    };

    view! {
        <Card title="Data">
            <div class="stack">
            {move || match state.get() {
                None => view! { <Loading rows=1/> }.into_any(),
                Some(Err(e)) => view! { <p class="error-text">{e}</p> }.into_any(),
                Some(Ok(s)) if s.demo => view! {
                    <p class="t-sm">"Pulse is showing demo data. Remove it before adding your own or connecting your calendar."</p>
                    <Button variant=Variant::Secondary on_click=Callback::new(move |_| demo_open.set(true))>"Remove demo data"</Button>
                }.into_any(),
                Some(Ok(s)) if s.empty => view! {
                    <p class="muted t-sm">"Pulse is empty. Load made-up data to look around; it can only be loaded into an empty app."</p>
                    <Button variant=Variant::Secondary on_click=Callback::new(move |_| load_demo(ctx, nav))>"Load demo data"</Button>
                }.into_any(),
                Some(Ok(_)) => ().into_any(),
            }}
            <p class="muted t-sm">"A backup is one file with everything in Pulse. Keep it somewhere safe: it isn't encrypted."</p>
            <div class="row-wrap">
                <Button variant=Variant::Secondary icon=icondata::LuDownload disabled=busy on_click=Callback::new(export)>"Back up"</Button>
                <Button variant=Variant::Secondary icon=icondata::LuUpload disabled=busy on_click=Callback::new(pick)>"Restore…"</Button>
            </div>
            <div><Button variant=Variant::Danger disabled=busy on_click=Callback::new(move |_| wipe_open.set(true))>"Delete all data…"</Button></div>
            </div>
        </Card>
        <Sheet open=restore_open title="Restore this backup?">
            <p>{move || picked.get().map(|i| summary(&i)).unwrap_or_default()}</p>
            <p class="muted t-sm">"Everything in Pulse now is replaced by the backup. A copy of the current data is kept on this phone first. Afterwards, enter the calendar app password again (Settings → Nextcloud calendar) unless this phone already has it for the same account."</p>
            <Button on_click=Callback::new(restore)>"Restore"</Button>
        </Sheet>
        <Sheet open=wipe_open title="Delete all data?">
            <p>"This deletes every habit, note, transaction, workout, meal and event on this phone, the safety backups and the saved calendar password. Nothing is deleted from your Nextcloud. If this phone is paired with Wren's hub, the hub keeps its copy until you run pulse-hub revoke and clear the hub's data. It can't be undone."</p>
            <TextField label="Type DELETE to confirm" value=typed/>
            <Button variant=Variant::Danger disabled=Signal::derive(move || typed.get().trim() != "DELETE")
                on_click=Callback::new(wipe)>"Delete everything"</Button>
        </Sheet>
        <Sheet open=demo_open title="Remove demo data?">
            <p>"This clears Pulse completely, including anything you added while the demo data was loaded."</p>
            <Button variant=Variant::Danger on_click=Callback::new(wipe)>"Remove demo data"</Button>
        </Sheet>
    }
}

// ---------- licences ----------

#[derive(Deserialize)]
struct Crate {
    name: String,
    version: String,
    license: String,
}

/// Data and assets that ship in, or are fetched by, the app. Terms checked against each
/// project's own licence page (M6).
const DATA: [(&str, &str); 6] = [
    (
        "Lucide icons",
        "ISC License; icons derived from Feather under the MIT License. © Lucide Icons and Contributors, © Cole Bemis.",
    ),
    (
        "free-exercise-db (yuhonas)",
        "Public domain (The Unlicense). Exercise data and the optional media pack.",
    ),
    (
        "wger exercise data",
        "CC BY-SA 3.0 or 4.0 (creativecommons.org/licenses/by-sa/4.0) or CC0; licence and author on each exercise's page. Changed for Pulse: formatting removed, duplicates merged with free-exercise-db.",
    ),
    (
        "Open Food Facts",
        "Database: Open Database License (ODbL 1.0). Contents: Database Contents License (DbCL 1.0). Images: CC BY-SA 3.0. Data © Open Food Facts contributors, openfoodfacts.org.",
    ),
    (
        "UK food composition (CoFID 2021)",
        "© Crown copyright 2021. Contains public sector information licensed under the Open Government Licence v3.0. https://www.nationalarchives.gov.uk/doc/open-government-licence/version/3/",
    ),
    ("Pulse", "GPL-3.0-or-later."),
];

#[component]
pub fn LicencesScreen() -> impl IntoView {
    let crates: Vec<Crate> =
        serde_json::from_str(include_str!("../licences.json")).unwrap_or_default();
    let n = crates.len();
    view! {
        <div class="stack-lg">
            <div class="list">
                {DATA.iter().map(|(name, terms)| view! {
                    <ListRow title=name.to_string() subtitle=terms.to_string()/>
                }).collect_view()}
            </div>
            <h2 class="section-title">{format!("Crates and fonts ({n})")}</h2>
            <ul class="licence-list">
                {crates.into_iter().map(|c| view! {
                    <li><span>{c.name}" "{c.version}</span><span class="muted">{c.license}</span></li>
                }).collect_view()}
            </ul>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::stop_allowed;

    /// The owner can always stop Wren; only turning the stop off needs the real state.
    #[test]
    fn stop_switch_rules() {
        let unknown: [Option<Result<bool, String>>; 2] = [None, Some(Err("offline".into()))];
        for k in &unknown {
            assert!(stop_allowed(k, true));
            assert!(!stop_allowed(k, false));
        }
        assert!(stop_allowed(&Some(Ok(true)), false));
        assert!(stop_allowed(&Some(Ok(false)), true));
        assert!(!stop_allowed(&Some(Ok(false)), false));
    }
}
