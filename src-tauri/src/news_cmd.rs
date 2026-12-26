//! The briefing's topics and headlines.

use crate::DbState;
use crate::habits_cmd::with;
use pulse_core::news;
use pulse_types::NewsItem;
use std::time::{Duration, Instant};
use tauri::State;
use tokio::sync::Mutex;

/// Headlines are asked for at most twice an hour unless the topics change.
type Cache = Option<(Instant, Vec<String>, Vec<NewsItem>)>;
static CACHE: Mutex<Cache> = Mutex::const_new(None);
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
    // Share an in-flight refresh across repeated visits to Today. No database
    // lock is held during the requests. Recheck preferences after waiting.
    let mut cache = CACHE.lock().await;
    let topics = chosen(&db)?;
    if topics.is_empty() {
        *cache = None;
        return Ok(Vec::new());
    }
    if let Some((at, for_topics, items)) = &*cache
        && at.elapsed() < KEEP
        && *for_topics == topics
    {
        return Ok(items.clone());
    }
    let items = news::fetch(&topics).await?;
    if chosen(&db)? != topics {
        return Err("Your news topics changed. Reload the briefing.".into());
    }
    *cache = Some((Instant::now(), topics, items.clone()));
    Ok(items)
}
