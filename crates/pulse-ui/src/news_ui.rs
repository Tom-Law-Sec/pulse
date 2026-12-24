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
    let items = RwSignal::new(None::<Result<Vec<NewsItem>, String>>);
    let load = move || {
        items.set(None);
        spawn_local(async move {
            items.set(Some(ipc::call0("news_feed").await));
        });
    };
    spawn_local(async move {
        let saved = ipc::call0::<Vec<String>>("news_topics")
            .await
            .unwrap_or_default();
        let any = !saved.is_empty();
        chosen.set(Some(saved));
        if any {
            load();
        }
    });
    let save = move |_| {
        picking.set(false);
        let topics = chosen.get_untracked().unwrap_or_default();
        spawn_local(async move {
            let args = json!({ "topics": topics });
            match ipc::call::<_, ()>("news_set_topics", &args).await {
                Ok(()) => load(),
                Err(e) => ctx.error(e),
            }
        });
    };
    // Choosing: nothing saved yet, or "Topics" was pressed.
    let fresh = RwSignal::new(true);
    Effect::new(move |_| {
        if items.with(Option::is_some) {
            fresh.set(false);
        }
    });
    let choosing = move || {
        picking.get() || (fresh.get() && chosen.with(|c| c.as_ref().is_some_and(Vec::is_empty)))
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
            {move || if choosing() {
                view! {
                    <Card title="What are you interested in?">
                        <div class="stack">
                            <p class="muted t-sm">"Your phone reads headlines from BBC, Ars Technica and Eurogamer for the topics you pick."</p>
                            <div class="chips" role="group" aria-label="News topics">
                                {TOPICS.iter().map(|(k, label)| {
                                    let k: &'static str = k;
                                    view! { <Chip label=label.to_string()
                                        selected=Signal::derive(move || chosen.with(|c| c.as_ref().is_some_and(|c| c.iter().any(|x| x == k))))
                                        on_click=Callback::new(move |_| toggle(k))/> }
                                }).collect_view()}
                            </div>
                            <Button on_click=Callback::new(save)>"Save"</Button>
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
                            <Button variant=Variant::Secondary on_click=Callback::new(move |_| load())>"Try again"</Button>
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
                    <Button variant=Variant::Ghost on_click=Callback::new(move |_| picking.set(true))>"Topics"</Button>
                }.into_any()
            }}
        </section>
    }
}
