//! The briefing's topics and headlines.

use crate::DbState;
use crate::habits_cmd::with;
use pulse_core::news;
use pulse_types::NewsItem;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::State;

/// Headlines are asked for at most twice an hour unless the topics change.
type Cache = Option<(Instant, Vec<String>, Vec<NewsItem>)>;
static CACHE: Mutex<Cache> = Mutex::new(None);
const KEEP: Duration = Duration::from_secs(30 * 60);

fn chosen(db: &State<'_, DbState>) -> Result<Vec<String>, String> {
    let saved = with(db, |d| d.sync_state(news::TOPICS_KEY))?.unwrap_or_default();
    let keys: Vec<String> = saved.split(',').map(str::to_string).collect();
    Ok(news::known(&keys))
}

#[tauri::command(rename_all = "snake_case")]
pub fn news_topics(db: State<'_, DbState>) -> Result<Vec<String>, String> {
    chosen(&db)
}

#[tauri::command(rename_all = "snake_case")]
pub fn news_set_topics(db: State<'_, DbState>, topics: Vec<String>) -> Result<(), String> {
    let keep = news::known(&topics).join(",");
    with(&db, |d| d.set_sync_state(news::TOPICS_KEY, &keep))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn news_feed(db: State<'_, DbState>) -> Result<Vec<NewsItem>, String> {
    let topics = chosen(&db)?;
    if let Ok(c) = CACHE.lock()
        && let Some((at, for_topics, items)) = &*c
        && at.elapsed() < KEEP
        && *for_topics == topics
    {
        return Ok(items.clone());
    }
    let items = news::fetch(&topics).await?;
    if let Ok(mut c) = CACHE.lock() {
        *c = Some((Instant::now(), topics, items.clone()));
    }
    Ok(items)
}
