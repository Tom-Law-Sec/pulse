//! Optional, read-only Open Food Facts catalogue. It never joins the sync DB.
//! Each request opens the latest complete snapshot, even during a refresh.
use crate::{ApiError, Hub, blocking, err};
use axum::{Json, extract::State, http::StatusCode};
use pulse_core::{off::lookup_codes, validate_food};
use pulse_types::{FoodData, Nutrients};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row};
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

const COLUMNS: &str =
    "p.code,p.name,p.brand,p.kcal,p.protein,p.fat,p.carbs,p.sugar,p.salt,p.serving";

fn unavailable() -> ApiError {
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        "Food catalogue unavailable",
    )
}

fn open(hub: &Hub) -> Result<Connection, ApiError> {
    let path = hub.food_catalogue.as_ref().ok_or_else(unavailable)?;
    let mut c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| unavailable())?;
    let started = Instant::now();
    c.progress_handler(
        2000,
        Some(move || started.elapsed() > Duration::from_millis(400)),
    )
    .map_err(|_| unavailable())?;
    Ok(c)
}

fn food(r: &Row<'_>) -> rusqlite::Result<FoodData> {
    Ok(FoodData {
        barcode: Some(r.get(0)?),
        name: r.get(1)?,
        brand: r.get(2)?,
        per_100g: Nutrients {
            kcal: r.get(3)?,
            protein: r.get(4)?,
            fat: r.get(5)?,
            carbs: r.get(6)?,
            sugar: r.get(7)?,
            salt: r.get(8)?,
        },
        serving_g: r.get(9)?,
    })
}

#[derive(Deserialize)]
pub(crate) struct Scan {
    barcode: String,
}

pub(crate) async fn lookup(
    State(hub): State<Arc<Hub>>,
    Json(scan): Json<Scan>,
) -> Result<Json<Option<FoodData>>, ApiError> {
    let code = pulse_core::off::normalise_barcode(&scan.barcode)
        .map_err(|_| err(StatusCode::BAD_REQUEST, "Invalid barcode"))?;
    blocking(move || {
        let c = open(&hub)?;
        let sql = format!("SELECT {COLUMNS} FROM products p WHERE p.code=?1");
        for alias in pulse_core::off::barcode_variants(&code) {
            if let Some(item) = c
                .query_row(&sql, [alias], food)
                .optional()
                .map_err(|_| unavailable())?
                && let Ok(item) = validate_food(&item)
            {
                return Ok(Json(Some(item)));
            }
        }
        Ok(Json(None))
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct Search {
    q: String,
}

pub(crate) async fn search(
    State(hub): State<Arc<Hub>>,
    Json(search): Json<Search>,
) -> Result<Json<Vec<FoodData>>, ApiError> {
    if search.q.len() > 512 {
        return Err(err(StatusCode::BAD_REQUEST, "Search too long"));
    }
    // Never pass query syntax from the phone through to MATCH.
    let terms = search.q.replace(['\'', '’'], "");
    let pattern = terms
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.chars().count() >= 2)
        .take(12)
        .map(|s| format!("\"{s}\"*"))
        .collect::<Vec<_>>()
        .join(" AND ");
    if pattern.is_empty() {
        return Ok(Json(vec![]));
    }
    blocking(move || {
        let c = open(&hub)?;
        let sql = format!(
            "SELECT {COLUMNS} FROM names JOIN products p ON p.code=names.code
            WHERE names MATCH ?1 ORDER BY p.uk DESC,rank,p.kcal IS NULL,p.code LIMIT 20"
        );
        let mut stmt = c.prepare(&sql).map_err(|_| unavailable())?;
        let rows = stmt.query_map([pattern], food).map_err(|_| unavailable())?;
        let mut page = Vec::new();
        for row in rows {
            let item = row.map_err(|_| unavailable())?;
            if item
                .barcode
                .as_deref()
                .is_some_and(|s| lookup_codes(s).is_ok())
                && let Ok(item) = validate_food(&item)
            {
                page.push(item);
            }
        }
        Ok(Json(page))
    })
    .await
}
