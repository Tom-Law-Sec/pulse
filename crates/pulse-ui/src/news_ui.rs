//! The daily briefing on Today: pick topics once, then scroll the headlines.

use crate::components::*;
use crate::habits_ui::use_ctx;
use crate::ipc;
use leptos::prelude::*;
use leptos::task::spawn_local;
use pulse_types::NewsItem;
use serde_json::json;

/// Keys match `pulse_core::news::TOPICS`; the phone drops any it doesn't know.
const TOPICS: [(&str, &str); 9] = [
    ("world", "World"),
    ("uk", "UK"),
    ("tech", "Technology"),
    ("science", "Science"),
    ("business", "Business"),
    ("health", "Health"),
    ("sport", "Sport"),
    ("security", "Cyber security"),
    ("gaming", "Gaming"),
];

fn host(link: &str) -> String {
    let rest = link.strip_prefix("https://").unwrap_or(link);
    let host = rest.split('/').next().unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

#[component]
pub fn News() -> impl IntoView {
    let ctx = use_ctx();
    // None until read.
    let chosen = RwSignal::new(None::<Vec<String>>);
    let picking = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let generation = RwSignal::new(0_u64);
    let items = RwSignal::new(None::<Result<Vec<NewsItem>, String>>);
    let load = move || {
        generation.update(|v| *v += 1);
        let expected = generation.get_untracked();
        items.set(None);
        spawn_local(async move {
            let result = ipc::call0("news_feed").await;
            if generation.try_get_untracked() == Some(expected) {
                items.try_set(Some(result));
            }
        });
    };
    let read = move || {
        items.set(None);
        spawn_local(async move {
            match ipc::call0::<Vec<String>>("news_topics").await {
                Ok(saved) => {
                    let any = !saved.is_empty();
                    if chosen.try_set(Some(saved)).is_some() {
                        return;
                    }
                    if any {
                        load();
                    } else {
                        picking.set(true);
                    }
                }
                Err(e) => {
                    items.try_set(Some(Err(e)));
                }
            }
        });
    };
    read();
    let save = move |_| {
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        generation.update(|v| *v += 1);
        items.set(None);
        picking.set(false);
        let topics = chosen.get_untracked().unwrap_or_default();
        spawn_local(async move {
            let args = json!({ "topics": topics });
            let result = ipc::call::<_, ()>("news_set_topics", &args).await;
            if saving.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(()) => load(),
                Err(e) => {
                    picking.set(true);
                    ctx.error(e);
                }
            }
        });
    };
    let toggle = move |k: &'static str| {
        picking.set(true);
        chosen.update(|c| {
            let c = c.get_or_insert_default();
            match c.iter().position(|x| x == k) {
                Some(i) => {
                    c.remove(i);
                }
                None => c.push(k.to_string()),
            }
        });
    };
    view! {
        <section class="section">
            <h2 class="section-title">"News"</h2>
            {move || if picking.get() {
                view! {
                    <Card title="What are you interested in?">
                        <div class="stack">
                            <p class="muted t-sm">"Your phone reads headlines from several news sites for the topics you pick."</p>
                            <div class="chips" role="group" aria-label="News topics">
                                {TOPICS.iter().map(|(k, label)| {
                                    let k: &'static str = k;
                                    view! { <Chip label=label.to_string()
                                        selected=Signal::derive(move || chosen.with(|c| c.as_ref().is_some_and(|c| c.iter().any(|x| x == k))))
                                        on_click=Callback::new(move |_| toggle(k))/> }
                                }).collect_view()}
                            </div>
                            <Button disabled=saving on_click=Callback::new(save)>"Save"</Button>
                        </div>
                    </Card>
                }.into_any()
            } else {
                view! {
                    {move || match (chosen.with(|c| c.as_ref().is_some_and(Vec::is_empty)), items.get()) {
                        (true, _) => view! { <p class="muted t-sm">"No topics picked."</p> }.into_any(),
                        (_, None) => view! { <Loading rows=3/> }.into_any(),
                        (_, Some(Err(e))) => view! {
                            <p class="error-text" role="alert">{e}</p>
                            <Button variant=Variant::Secondary on_click=Callback::new(move |_| {
                                if chosen.with_untracked(Option::is_none) { read() } else { load() }
                            })>"Try again"</Button>
                        }.into_any(),
                        (_, Some(Ok(v))) => view! {
                            <div class="list">
                                {v.into_iter().map(|i| {
                                    let from = host(&i.link);
                                    let url = i.link.clone();
                                    view! { <ListRow title=i.title subtitle=from
                                        on_click=Callback::new(move |_| {
                                            ctx.act::<()>("chat_link_open", json!({ "url": url.clone() }), |_| ())
                                        })/> }
                                }).collect_view()}
                            </div>
                        }.into_any(),
                    }}
                    <Button variant=Variant::Ghost disabled=Signal::derive(move || saving.get() || chosen.with(Option::is_none))
                        on_click=Callback::new(move |_| picking.set(true))>"Topics"</Button>
                }.into_any()
            }}
        </section>
    }
}
