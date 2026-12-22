//! Wren hub (W2): pairing, sync status, conflict log, and the "Wren offline" banner.
//! All traffic happens in Rust; the token never reaches this side.

use crate::calendar_ui::when_local;
use crate::components::*;
use crate::habits_ui::{Ctx, use_ctx};
use crate::ipc;
use crate::wren::WrenState;
use leptos::prelude::*;
use leptos::task::spawn_local;
use pulse_types::{HubStatus, SyncConflictEntry};
use serde_json::json;
use std::time::Duration;

/// App-wide hub status, and whether a sync the owner can see is running.
#[derive(Clone, Copy)]
pub struct Hub(pub RwSignal<Option<HubStatus>>, Ctx, pub RwSignal<bool>);

impl Hub {
    /// Syncs on start, within ~3 s of a local edit, and every 10 s to pull Wren's writes,
    /// while the app is open (`hub_tick` decides). Offline edits go out on reconnect.
    /// shortcut: nothing syncs while the app is closed; add a WorkManager job if Wren needs
    /// edits made offline-then-backgrounded sooner than the next app open.
    pub fn install(ctx: Ctx) -> Hub {
        let h = Hub(RwSignal::new(None), ctx, RwSignal::new(false));
        provide_context(h);
        h.sync();
        window_event_listener_untyped("online", move |_| h.sync());
        window_event_listener_untyped("visibilitychange", move |_| {
            // Not `sync`: that refreshes every view, also one with a half-filled form.
            if !document().hidden() {
                h.tick();
            }
        });
        if let Ok(handle) = set_interval_with_handle(move || h.tick(), Duration::from_secs(3)) {
            on_cleanup(move || handle.clear());
        }
        h
    }

    fn tick(self) {
        spawn_local(async move {
            let args = serde_json::json!({
                "tz": crate::calendar_ui::device_tz(),
                "prefs": crate::settings_ui::display_prefs(),
            });
            if let Ok(Some((s, pulled))) =
                ipc::call::<_, Option<(HubStatus, u32)>>("hub_tick", &args).await
            {
                let refresh = s.last_error.is_none() && pulled > 0;
                self.0.set(Some(s));
                if refresh {
                    self.1.refresh.update(|n| *n += 1);
                }
            }
        });
    }

    /// One real attempt; does nothing while one is running.
    pub fn sync(self) {
        if self.2.get_untracked() {
            return;
        }
        self.2.set(true);
        spawn_local(async move {
            let r = ipc::call0::<HubStatus>("hub_sync_now").await;
            self.2.set(false);
            match r {
                Ok(s) => {
                    let pulled = s.paired && s.last_error.is_none();
                    self.0.set(Some(s));
                    if pulled {
                        self.1.refresh.update(|n| *n += 1);
                    }
                }
                Err(e) => self.1.error(e),
            }
        });
    }
}

pub fn use_hub() -> Hub {
    expect_context::<Hub>()
}

/// Wren's sprite state: sleeping while paired and the hub can't be reached, unless busy.
pub fn wren_mood(state: RwSignal<WrenState>) -> Signal<WrenState> {
    let hub = use_hub();
    let feed = crate::chat::use_chat().feed_err;
    Signal::derive(move || {
        let s = state.get();
        let offline = hub
            .0
            .get()
            .is_some_and(|h| h.paired && h.last_error.is_some());
        if s == WrenState::Idle && offline && feed.with(Option::is_some) {
            WrenState::Offline
        } else {
            s
        }
    })
}

pub(crate) fn last_synced(s: &HubStatus) -> String {
    s.last_ok_at
        .as_deref()
        .map_or("never".to_string(), when_local)
}

/// "Last synced 14:05 · 3 changes waiting".
fn sync_note(s: &HubStatus) -> String {
    let waiting = match s.queued {
        0 => String::new(),
        1 => " · 1 change waiting".into(),
        n => format!(" · {n} changes waiting"),
    };
    format!("Last synced {}{waiting}", last_synced(s))
}

/// What went wrong and the one thing to do about it. Shown only when paired and the last sync failed.
#[component]
pub fn HubBanner() -> impl IntoView {
    let hub = use_hub();
    let nav = crate::nav::use_nav();
    move || {
        let s = hub.0.get()?;
        let e = s.last_error.clone().filter(|_| s.paired)?;
        let pair = s.needs_pairing;
        let act = move |_| match pair {
            true => nav.push(crate::nav::Screen::Hub),
            false => hub.sync(),
        };
        let label = move || match (pair, hub.2.get()) {
            (true, _) => "Pair again",
            (_, true) => "Syncing…",
            _ => "Retry sync",
        };
        Some(view! {
            <button class="retry-sync" aria-busy=move || hub.2.get().to_string() on:click=act>
                <span role="status"><strong>{e}</strong><small>{sync_note(&s)}</small></span>
                <b>{label}</b>
            </button>
        })
    }
}

#[component]
pub fn HubScreen() -> impl IntoView {
    let ctx = use_ctx();
    let hub = use_hub();
    let code = RwSignal::new(String::new());
    let name = RwSignal::new("Pulse phone".to_string());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    spawn_local(async move {
        if let Ok(s) = ipc::call0::<HubStatus>("hub_status").await {
            hub.0.set(Some(s));
        }
    });
    let conflicts = LocalResource::new(move || {
        hub.0.track();
        ipc::call0::<Vec<SyncConflictEntry>>("hub_conflicts")
    });
    let pair = move |c: String| {
        code.set(String::new());
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let r = ipc::call::<_, HubStatus>(
                "hub_pair",
                &json!({ "code": c, "device_name": name.get_untracked() }),
            )
            .await;
            busy.set(false);
            match r {
                Ok(s) => {
                    hub.0.set(Some(s));
                    ctx.refresh.update(|n| *n += 1);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let scan = move |_| {
        error.set(None);
        spawn_local(async move {
            match ipc::call0::<Option<String>>("hub_scan").await {
                Ok(Some(c)) => pair(c),
                Ok(None) => {}
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let unpair = move |_| {
        ctx.act::<HubStatus>("hub_unpair", json!({}), move |s| hub.0.set(Some(s)));
    };
    let battery = move |_| ctx.act::<()>("hub_battery", json!({}), |_| ());
    view! {
        <div class="stack-lg">
            {move || {
                let s = hub.0.get().unwrap_or_default();
                if !s.paired {
                    view! {
                        <Card title="Pair with Wren's hub">
                            <div class="stack">
                                <p class="t-sm muted">"The hub runs on your server and keeps a copy of your Pulse data for Wren. Pair only with your own server on your private VPN. Pairing shares your tracker data with that server."</p>
                                <p class="t-sm muted">"On the server, run " <code>"pulse-server pair"</code> ". It shows a QR code that works once, for 10 minutes."</p>
                                <TextField label="This phone's name" value=name hint="Shown in the hub's device list."/>
                                <Button busy=busy.into() on_click=Callback::new(scan)>"Scan pairing code"</Button>
                                <div class="field">
                                    <label for="hub-code">"Or paste the code"</label>
                                    <input id="hub-code" type="password" autocomplete="off" autocapitalize="off" spellcheck="false"
                                        placeholder="pulse-hub:1?…"
                                        prop:value=move || code.get() on:input=move |e| code.set(event_target_value(&e))/>
                                </div>
                                <Button variant=Variant::Secondary busy=busy.into()
                                    on_click=Callback::new(move |_| pair(code.get_untracked()))>"Pair"</Button>
                            </div>
                        </Card>
                    }.into_any()
                } else {
                    let state = match &s.last_error {
                        None if s.last_ok_at.is_some() => "Connected".to_string(),
                        None => "Not synced yet".to_string(),
                        Some(e) => e.clone(),
                    };
                    view! {
                        <div class="list">
                            <ListRow title="Status".into() trailing=state/>
                            <ListRow title="Last synced".into() trailing=last_synced(&s)/>
                            <ListRow title="Waiting to be sent".into() trailing=s.queued.to_string()
                                subtitle="Kept on this phone until the hub has them".into()/>
                            <ListRow title="Sync conflicts".into() trailing=s.conflicts.to_string()
                                subtitle="Rows changed on both sides; the newer change was kept".into()/>
                        </div>
                        <Button busy=hub.2.into() on_click=Callback::new(move |_| hub.sync())>"Sync now"</Button>
                        <p class="t-sm muted">"Wren's messages arrive as notifications. To keep the connection open in the background, let Pulse run without battery limits."</p>
                        <Button variant=Variant::Secondary on_click=Callback::new(battery)>"Allow in background"</Button>
                        <Button variant=Variant::Ghost on_click=Callback::new(unpair)>"Unpair this phone"</Button>
                        <p class="t-sm muted">"Unpairing keeps your data on this phone. Also run " <code>"pulse-hub revoke"</code> " on the server to cancel this phone's access."</p>
                    }.into_any()
                }
            }}
            {move || error.get().map(|e| view! { <Banner tone=Tone::Error>{e}</Banner> })}
            {move || match conflicts.get() {
                Some(Ok(v)) if !v.is_empty() => view! {
                    <section class="section">
                        <h2 class="section-title">"Conflict log"</h2>
                        <div class="list">
                            {v.into_iter().map(|c| {
                                let label = ["title", "name", "summary"].iter()
                                    .find_map(|k| c.kept.get(*k).and_then(|v| v.as_str()).map(str::to_string))
                                    .unwrap_or_else(|| c.entity.replace('_', " "));
                                let why = if c.reason == "same_key" { "Same item made on both sides, merged" } else { "Changed on both sides, newer kept" };
                                view! { <ListRow title=label subtitle=format!("{why} · {}", when_local(&c.at))/> }
                            }).collect_view()}
                        </div>
                    </section>
                }.into_any(),
                _ => ().into_any(),
            }}
        </div>
    }
}
