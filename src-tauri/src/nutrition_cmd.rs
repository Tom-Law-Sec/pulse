//! Thin wrappers around the pulse-core nutrition API plus the Open Food Facts lookups.
//! Network calls never hold the DB lock: check the cache, release, fetch, lock again to store.

use crate::DbState;
use crate::habits_cmd::with;
use chrono::NaiveDate;
use pulse_core::Source;
use pulse_core::off::{OffClient, RateLimiter, normalise_barcode};
use pulse_types::{
    BarcodeResult, Food, FoodData, MealInput, MealSlot, NutritionDay, NutritionTargets,
};
use std::sync::Mutex;
use std::time::Instant;
use tauri::{AppHandle, Manager, State};

/// Client-side limits for Open Food Facts (below its published ones).
pub struct OffState {
    products: Mutex<RateLimiter>,
    searches: Mutex<RateLimiter>,
}

impl Default for OffState {
    fn default() -> Self {
        Self {
            products: Mutex::new(RateLimiter::products()),
            searches: Mutex::new(RateLimiter::searches()),
        }
    }
}

const CONTACT_KEY: &str = "off.contact";

fn client(app: &AppHandle) -> Result<OffClient, String> {
    let db = app.state::<DbState>();
    let contact = with(&db, |d| d.setting(CONTACT_KEY))?;
    OffClient::new(contact.as_deref()).map_err(|e| e.to_string())
}

fn acquire(m: &Mutex<RateLimiter>) -> Result<(), String> {
    m.lock()
        .map_err(|_| "internal error")?
        .try_acquire(Instant::now())
        .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn nutrition_day(db: State<'_, DbState>, date: NaiveDate) -> Result<NutritionDay, String> {
    with(&db, |d| d.nutrition_day(date))
}

/// Cache first (works offline). `refresh` re-fetches a cached product.
#[tauri::command(rename_all = "snake_case")]
pub async fn food_lookup(
    app: AppHandle,
    barcode: String,
    refresh: bool,
) -> Result<BarcodeResult, String> {
    let code = normalise_barcode(&barcode).map_err(|e| e.to_string())?;
    let cached = {
        let db = app.state::<DbState>();
        with(&db, |d| d.food_by_barcode(&code))?
    };
    if let Some(f) = &cached
        && !refresh
    {
        return Ok(BarcodeResult {
            food: Some(f.clone()),
            from_cache: true,
            barcode: code,
        });
    }
    acquire(&app.state::<OffState>().products)?;
    let fetched = client(&app)?.product(&code).await;
    log::info!(
        "off lookup: {}",
        match &fetched {
            Ok(Some(_)) => "found",
            Ok(None) => "not found",
            Err(_) => "error",
        }
    );
    match fetched {
        Ok(Some((data, raw))) => {
            let db = app.state::<DbState>();
            let food = with(&db, |d| d.cache_off_food(&data, &raw, Source::Ui))?;
            Ok(BarcodeResult {
                food: Some(food),
                from_cache: false,
                barcode: code,
            })
        }
        Ok(None) => Ok(BarcodeResult {
            food: cached,
            from_cache: true,
            barcode: code,
        }),
        // Offline but cached: keep using the cached copy.
        Err(_) if cached.is_some() => Ok(BarcodeResult {
            food: cached,
            from_cache: true,
            barcode: code,
        }),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command(rename_all = "snake_case")]
pub fn food_search_local(db: State<'_, DbState>, q: String) -> Result<Vec<Food>, String> {
    with(&db, |d| d.search_foods(&q, 30))
}

/// Online search, explicit submit only. Results aren't stored; picking one does a product
/// lookup, which caches it.
#[tauri::command(rename_all = "snake_case")]
pub async fn food_search_online(app: AppHandle, q: String) -> Result<Vec<FoodData>, String> {
    if q.trim().chars().count() < 2 {
        return Err("Type at least 2 characters.".into());
    }
    acquire(&app.state::<OffState>().searches)?;
    let r = client(&app)?.search(&q).await.map_err(|e| e.to_string())?;
    log::info!("off search: {} results", r.len());
    Ok(r.into_iter().map(|(f, _)| f).collect())
}

#[derive(serde::Serialize)]
pub struct QuickFoods {
    recent: Vec<Food>,
    frequent: Vec<Food>,
}

#[tauri::command(rename_all = "snake_case")]
pub fn foods_quick(db: State<'_, DbState>) -> Result<QuickFoods, String> {
    with(&db, |d| {
        Ok(QuickFoods {
            recent: d.recent_foods(10)?,
            frequent: d.frequent_foods(10)?,
        })
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn food_get(db: State<'_, DbState>, id: String) -> Result<Food, String> {
    with(&db, |d| d.food(&id))
}

#[tauri::command(rename_all = "snake_case")]
pub fn food_create_custom(db: State<'_, DbState>, data: FoodData) -> Result<Food, String> {
    with(&db, |d| d.create_custom_food(&data, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn meal_add(db: State<'_, DbState>, input: MealInput) -> Result<String, String> {
    with(&db, |d| d.add_meal(&input, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn meal_update(
    db: State<'_, DbState>,
    id: String,
    slot: MealSlot,
    grams: f64,
) -> Result<(), String> {
    with(&db, |d| d.update_meal(&id, slot, grams, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn meal_delete(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.delete_meal(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn meal_restore(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.restore_meal(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn meals_copy_day(
    db: State<'_, DbState>,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<usize, String> {
    with(&db, |d| d.copy_day(from, to, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn targets_set(
    db: State<'_, DbState>,
    from: NaiveDate,
    targets: NutritionTargets,
) -> Result<(), String> {
    with(&db, |d| d.set_targets(from, &targets, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn off_contact(db: State<'_, DbState>) -> Result<String, String> {
    with(&db, |d| Ok(d.setting(CONTACT_KEY)?.unwrap_or_default()))
}

/// Optional contact for the OFF User-Agent, as OFF asks. Stored only if the user enters one.
#[tauri::command(rename_all = "snake_case")]
pub fn off_set_contact(db: State<'_, DbState>, contact: String) -> Result<(), String> {
    let c: String = contact
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect();
    with(&db, |d| d.set_setting(CONTACT_KEY, &c, Source::Ui))
}

/// Opens the camera scanner (D5) and returns the code read, or `None` if the user closed it.
#[tauri::command]
pub async fn barcode_scan(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_scanner::ScannerExt;
    // The plugin blocks until the camera screen closes, so keep it off the async workers.
    tauri::async_runtime::spawn_blocking(move || {
        app.scanner().scan(tauri_plugin_scanner::Mode::Product)
    })
    .await
    .map_err(|e| e.to_string())?
}
