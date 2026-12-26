//! Nutrition service API: the local food cache (Open Food Facts and custom foods), meal log,
//! daily totals vs targets, copy a day, recent/frequent foods. HTTP lives in `off.rs`; this
//! module never touches the network, so everything here works offline.

use crate::db::{Op, Source, log_change, new_id, now_utc};
use crate::{Db, Error};
use chrono::NaiveDate;
use pulse_types::{
    DayTotals, Food, FoodData, MealEntry, MealInput, MealSlot, Nutrients, NutritionDay,
    NutritionTargets,
};
use rusqlite::{OptionalExtension, Row, params};

const MAX_GRAMS: f64 = 5000.0;

fn bad(m: &str) -> Error {
    Error::Invalid(m.to_string())
}

fn finite_in(v: Option<f64>, max: f64, what: &str) -> Result<Option<f64>, Error> {
    match v {
        Some(x) if !x.is_finite() || x < 0.0 || x > max => Err(Error::Invalid(format!(
            "{what} must be between 0 and {max}."
        ))),
        v => Ok(v),
    }
}

/// Trust boundary for foods (OFF data is untrusted too). Per 100 g: energy ≤ 1000 kcal,
/// each macro ≤ 100 g, salt ≤ 100 g.
pub fn validate_food(f: &FoodData) -> Result<FoodData, Error> {
    let name: String = f.name.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(bad("Give the food a name (up to 200 characters)."));
    }
    let brand = f
        .brand
        .as_deref()
        .map(|b| {
            b.trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect::<String>()
        })
        .filter(|b| !b.is_empty());
    if let Some(b) = &f.barcode
        && (b.is_empty() || b.len() > 14 || !b.bytes().all(|c| c.is_ascii_digit()))
    {
        return Err(bad("Barcodes are digits only."));
    }
    let n = &f.per_100g;
    Ok(FoodData {
        barcode: f.barcode.clone(),
        name,
        brand,
        per_100g: Nutrients {
            kcal: finite_in(n.kcal, 1000.0, "Energy per 100 g")?,
            protein: finite_in(n.protein, 100.0, "Protein per 100 g")?,
            fat: finite_in(n.fat, 100.0, "Fat per 100 g")?,
            carbs: finite_in(n.carbs, 100.0, "Carbs per 100 g")?,
            sugar: finite_in(n.sugar, 100.0, "Sugar per 100 g")?,
            salt: finite_in(n.salt, 100.0, "Salt per 100 g")?,
        },
        serving_g: finite_in(f.serving_g, MAX_GRAMS, "Serving size")?.filter(|s| *s > 0.0),
    })
}

pub fn validate_targets(t: &NutritionTargets) -> Result<NutritionTargets, Error> {
    Ok(NutritionTargets {
        kcal: finite_in(t.kcal, 20_000.0, "Energy target")?,
        protein_g: finite_in(t.protein_g, 2000.0, "Protein target")?,
        fat_g: finite_in(t.fat_g, 2000.0, "Fat target")?,
        carbs_g: finite_in(t.carbs_g, 2000.0, "Carbs target")?,
    })
}

/// Nutrients for `grams` of a food. Unknown per-100 g values stay unknown.
pub fn portion(per_100g: &Nutrients, grams: f64) -> Nutrients {
    let f = |v: Option<f64>| v.map(|x| x * grams / 100.0);
    Nutrients {
        kcal: f(per_100g.kcal),
        protein: f(per_100g.protein),
        fat: f(per_100g.fat),
        carbs: f(per_100g.carbs),
        sugar: f(per_100g.sugar),
        salt: f(per_100g.salt),
    }
}

/// Sums a day. An entry with an unknown value adds 0 and is counted in `*_missing`.
pub fn totals(entries: &[MealEntry]) -> DayTotals {
    let mut t = DayTotals::default();
    for e in entries {
        let n = &e.nutrients;
        match n.kcal {
            Some(k) => t.kcal += k,
            None => t.kcal_missing += 1,
        }
        if n.protein.is_none() || n.fat.is_none() || n.carbs.is_none() {
            t.macros_missing += 1;
        }
        t.protein += n.protein.unwrap_or(0.0);
        t.fat += n.fat.unwrap_or(0.0);
        t.carbs += n.carbs.unwrap_or(0.0);
    }
    t
}

const FOOD_COLS: &str = "id, barcode, name, brand, kcal_100g, protein_100g, fat_100g, carbs_100g, sugar_100g, salt_100g, serving_g, source";

fn food_row(r: &Row) -> rusqlite::Result<Food> {
    food_row_at(r, 0)
}

fn food_row_at(r: &Row, o: usize) -> rusqlite::Result<Food> {
    Ok(Food {
        id: r.get(o)?,
        data: FoodData {
            barcode: r.get(o + 1)?,
            name: r.get(o + 2)?,
            brand: r.get(o + 3)?,
            per_100g: Nutrients {
                kcal: r.get(o + 4)?,
                protein: r.get(o + 5)?,
                fat: r.get(o + 6)?,
                carbs: r.get(o + 7)?,
                sugar: r.get(o + 8)?,
                salt: r.get(o + 9)?,
            },
            serving_g: r.get(o + 10)?,
        },
        source: r.get(o + 11)?,
    })
}

impl Db {
    pub fn food(&self, id: &str) -> Result<Food, Error> {
        self.conn
            .query_row(
                &format!("SELECT {FOOD_COLS} FROM foods WHERE id = ?1 AND deleted_at IS NULL"),
                [id],
                food_row,
            )
            .optional()?
            .ok_or(Error::NotFound("food"))
    }

    /// Cached food for a barcode (offline lookup).
    pub fn food_by_barcode(&self, barcode: &str) -> Result<Option<Food>, Error> {
        let mut query = self.conn.prepare_cached(&format!(
            "SELECT {FOOD_COLS} FROM foods WHERE barcode = ?1 AND deleted_at IS NULL"
        ))?;
        for code in crate::off::barcode_variants(barcode) {
            if let Some(food) = query.query_row([code], food_row).optional()? {
                return Ok(Some(food));
            }
        }
        Ok(None)
    }

    /// Stores (or refreshes) a product fetched from Open Food Facts. The raw JSON is kept for
    /// later re-parsing; it is never rendered.
    pub fn cache_off_food(
        &mut self,
        data: &FoodData,
        raw_json: &str,
        source: Source,
    ) -> Result<Food, Error> {
        let f = validate_food(data)?;
        let barcode = f
            .barcode
            .clone()
            .ok_or_else(|| bad("A fetched product needs a barcode."))?;
        // A refresh (or an in-flight lookup) must never replace a user label.
        let barcode = match self.food_by_barcode(&barcode)? {
            Some(food) if food.source == "custom" => return Ok(food),
            Some(food) => food.data.barcode.unwrap_or(barcode),
            None => barcode,
        };
        let raw: String = raw_json.chars().take(200_000).collect();
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM foods WHERE barcode = ?1 AND deleted_at IS NULL",
                [&barcode],
                |r| r.get(0),
            )
            .optional()?;
        let n = &f.per_100g;
        let id = match existing {
            Some(id) => {
                tx.execute(
                    "UPDATE foods SET name = ?2, brand = ?3, kcal_100g = ?4, protein_100g = ?5, fat_100g = ?6, carbs_100g = ?7,
                     sugar_100g = ?8, salt_100g = ?9, serving_g = ?10, source = 'off', fetched_at = ?11, raw_json = ?12, updated_at = ?11
                     WHERE id = ?1",
                    params![id, f.name, f.brand, n.kcal, n.protein, n.fat, n.carbs, n.sugar, n.salt, f.serving_g, now, raw],
                )?;
                log_change(&tx, "foods", &id, Op::Update, source)?;
                id
            }
            None => {
                let id = new_id();
                tx.execute(
                    "INSERT INTO foods (id, barcode, name, brand, kcal_100g, protein_100g, fat_100g, carbs_100g, sugar_100g, salt_100g,
                     serving_g, source, fetched_at, raw_json, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'off', ?12, ?13, ?12, ?12)",
                    params![id, barcode, f.name, f.brand, n.kcal, n.protein, n.fat, n.carbs, n.sugar, n.salt, f.serving_g, now, raw],
                )?;
                log_change(&tx, "foods", &id, Op::Insert, source)?;
                id
            }
        };
        tx.commit()?;
        self.food(&id)
    }

    /// A homemade or unlisted food with values the user typed. A barcode is optional (for
    /// products OFF doesn't know).
    pub fn create_custom_food(&mut self, data: &FoodData, source: Source) -> Result<Food, Error> {
        let f = validate_food(data)?;
        if let Some(b) = &f.barcode
            && self.food_by_barcode(b)?.is_some()
        {
            return Err(bad("A food with that barcode is already saved."));
        }
        let (id, now) = (new_id(), now_utc());
        let n = &f.per_100g;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO foods (id, barcode, name, brand, kcal_100g, protein_100g, fat_100g, carbs_100g, sugar_100g, salt_100g,
             serving_g, source, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'custom', ?12, ?12)",
            params![id, f.barcode, f.name, f.brand, n.kcal, n.protein, n.fat, n.carbs, n.sugar, n.salt, f.serving_g, now],
        )?;
        log_change(&tx, "foods", &id, Op::Insert, source)?;
        tx.commit()?;
        self.food(&id)
    }

    /// Local search over cached and custom foods (name or brand contains every word).
    pub fn search_foods(&self, q: &str, limit: usize) -> Result<Vec<Food>, Error> {
        let words: Vec<String> = q
            .split_whitespace()
            .take(6)
            .map(|w| {
                format!(
                    "%{}%",
                    w.replace('\\', "\\\\")
                        .replace('%', "\\%")
                        .replace('_', "\\_")
                )
            })
            .collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let cond = (1..=words.len())
            .map(|i| {
                format!("(name LIKE ?{i} ESCAPE '\\' OR coalesce(brand, '') LIKE ?{i} ESCAPE '\\')")
            })
            .collect::<Vec<_>>()
            .join(" AND ");
        let mut st = self.conn.prepare(&format!(
            "SELECT {FOOD_COLS} FROM foods WHERE deleted_at IS NULL AND {cond} ORDER BY name COLLATE NOCASE LIMIT {}",
            limit.min(100)
        ))?;
        let v = st
            .query_map(rusqlite::params_from_iter(words.iter()), food_row)?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// Foods logged most recently (distinct), newest first.
    pub fn recent_foods(&self, limit: usize) -> Result<Vec<Food>, Error> {
        let f = FOOD_COLS
            .split(", ")
            .map(|c| format!("f.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut st = self.conn.prepare(&format!(
            "SELECT {f} FROM foods f JOIN (SELECT food_id, max(rowid) AS last FROM meals WHERE deleted_at IS NULL GROUP BY food_id) m
             ON m.food_id = f.id WHERE f.deleted_at IS NULL ORDER BY m.last DESC LIMIT {}",
            limit.min(50)
        ))?;
        let v = st.query_map([], food_row)?.collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// Foods logged most often in the last 90 days of entries.
    pub fn frequent_foods(&self, limit: usize) -> Result<Vec<Food>, Error> {
        let f = FOOD_COLS
            .split(", ")
            .map(|c| format!("f.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut st = self.conn.prepare(&format!(
            "SELECT {f} FROM foods f JOIN (SELECT food_id, count(*) AS n FROM meals WHERE deleted_at IS NULL
             AND local_date >= date('now', '-90 days') GROUP BY food_id) m ON m.food_id = f.id
             WHERE f.deleted_at IS NULL AND m.n >= 2 ORDER BY m.n DESC, f.name LIMIT {}",
            limit.min(50)
        ))?;
        let v = st.query_map([], food_row)?.collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn add_meal(&mut self, m: &MealInput, source: Source) -> Result<String, Error> {
        if !m.grams.is_finite() || m.grams <= 0.0 || m.grams > MAX_GRAMS {
            return Err(bad("Enter an amount between 0 and 5000 g."));
        }
        self.food(&m.food_id)?;
        let (id, now) = (new_id(), now_utc());
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO meals (id, local_date, slot, food_id, grams, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![id, m.local_date, m.slot.as_str(), m.food_id, m.grams, now],
        )?;
        log_change(&tx, "meals", &id, Op::Insert, source)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn update_meal(
        &mut self,
        id: &str,
        slot: MealSlot,
        grams: f64,
        source: Source,
    ) -> Result<(), Error> {
        if !grams.is_finite() || grams <= 0.0 || grams > MAX_GRAMS {
            return Err(bad("Enter an amount between 0 and 5000 g."));
        }
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE meals SET slot = ?2, grams = ?3, updated_at = ?4 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, slot.as_str(), grams, now_utc()],
        )?;
        if n == 0 {
            return Err(Error::NotFound("meal"));
        }
        log_change(&tx, "meals", id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_meal(&mut self, id: &str, source: Source) -> Result<(), Error> {
        self.set_meal_deleted(id, true, source)
    }

    pub fn restore_meal(&mut self, id: &str, source: Source) -> Result<(), Error> {
        self.set_meal_deleted(id, false, source)
    }

    fn set_meal_deleted(&mut self, id: &str, deleted: bool, source: Source) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let n = if deleted {
            tx.execute("UPDATE meals SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL", params![id, now])?
        } else {
            tx.execute("UPDATE meals SET deleted_at = NULL, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NOT NULL", params![id, now])?
        };
        if n == 0 {
            return Err(Error::NotFound("meal"));
        }
        log_change(
            &tx,
            "meals",
            id,
            if deleted { Op::Delete } else { Op::Update },
            source,
        )?;
        tx.commit()?;
        Ok(())
    }

    fn meals_on(&self, date: NaiveDate) -> Result<Vec<MealEntry>, Error> {
        let f = FOOD_COLS
            .split(", ")
            .map(|c| format!("f.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut st = self.conn.prepare(&format!(
            "SELECT m.id, m.slot, m.grams, {f} FROM meals m JOIN foods f ON f.id = m.food_id
             WHERE m.deleted_at IS NULL AND m.local_date = ?1 ORDER BY m.created_at"
        ))?;
        let v = st
            .query_map([date], |r| {
                let slot: String = r.get(1)?;
                let grams: f64 = r.get(2)?;
                let food = food_row_at(r, 3)?;
                Ok(MealEntry {
                    id: r.get(0)?,
                    slot: MealSlot::parse(&slot).unwrap_or(MealSlot::Snacks),
                    nutrients: portion(&food.data.per_100g, grams),
                    food,
                    grams,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn nutrition_day(&self, date: NaiveDate) -> Result<NutritionDay, Error> {
        let entries = self.meals_on(date)?;
        Ok(NutritionDay {
            date,
            totals: totals(&entries),
            entries,
            targets: self.targets_on(date)?,
        })
    }

    /// Copies every entry of `from` onto `to` (same slots and amounts). Returns how many.
    /// An entry `to` already has (same slot, food and grams) is skipped, so a repeated tap
    /// doesn't double the day.
    pub fn copy_day(
        &mut self,
        from: NaiveDate,
        to: NaiveDate,
        source: Source,
    ) -> Result<usize, Error> {
        let have = self.meals_on(to)?;
        let entries: Vec<_> = self
            .meals_on(from)?
            .into_iter()
            .filter(|e| {
                !have
                    .iter()
                    .any(|h| h.slot == e.slot && h.food.id == e.food.id && h.grams == e.grams)
            })
            .collect();
        let now = now_utc();
        let tx = self.conn.transaction()?;
        for e in &entries {
            let id = new_id();
            tx.execute(
                "INSERT INTO meals (id, local_date, slot, food_id, grams, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![id, to, e.slot.as_str(), e.food.id, e.grams, now],
            )?;
            log_change(&tx, "meals", &id, Op::Insert, source)?;
        }
        tx.commit()?;
        Ok(entries.len())
    }

    /// Targets in effect on `date`: the latest row with `effective_from <= date`.
    pub fn targets_on(&self, date: NaiveDate) -> Result<NutritionTargets, Error> {
        Ok(self
            .conn
            .query_row(
                "SELECT kcal, protein_g, fat_g, carbs_g FROM nutrition_targets
                 WHERE deleted_at IS NULL AND effective_from <= ?1 ORDER BY effective_from DESC LIMIT 1",
                [date],
                |r| Ok(NutritionTargets { kcal: r.get(0)?, protein_g: r.get(1)?, fat_g: r.get(2)?, carbs_g: r.get(3)? }),
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Sets targets from `from` onwards. Earlier days keep the targets they had.
    pub fn set_targets(
        &mut self,
        from: NaiveDate,
        t: &NutritionTargets,
        source: Source,
    ) -> Result<(), Error> {
        let t = validate_targets(t)?;
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM nutrition_targets WHERE effective_from = ?1 AND deleted_at IS NULL",
                [from],
                |r| r.get(0),
            )
            .optional()?;
        match existing {
            Some(id) => {
                tx.execute(
                    "UPDATE nutrition_targets SET kcal = ?2, protein_g = ?3, fat_g = ?4, carbs_g = ?5, updated_at = ?6 WHERE id = ?1",
                    params![id, t.kcal, t.protein_g, t.fat_g, t.carbs_g, now],
                )?;
                log_change(&tx, "nutrition_targets", &id, Op::Update, source)?;
            }
            None => {
                let id = new_id();
                tx.execute(
                    "INSERT INTO nutrition_targets (id, effective_from, kcal, protein_g, fat_g, carbs_g, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                    params![id, from, t.kcal, t.protein_g, t.fat_g, t.carbs_g, now],
                )?;
                log_change(&tx, "nutrition_targets", &id, Op::Insert, source)?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn food(kcal: Option<f64>, protein: Option<f64>) -> Food {
        Food {
            id: "f".into(),
            source: "custom".into(),
            data: FoodData {
                barcode: None,
                name: "x".into(),
                brand: None,
                per_100g: Nutrients {
                    kcal,
                    protein,
                    fat: Some(1.0),
                    carbs: Some(2.0),
                    sugar: None,
                    salt: None,
                },
                serving_g: None,
            },
        }
    }

    fn entry(f: Food, grams: f64) -> MealEntry {
        MealEntry {
            id: "m".into(),
            slot: MealSlot::Lunch,
            nutrients: portion(&f.data.per_100g, grams),
            food: f,
            grams,
        }
    }

    #[test]
    fn portions_scale_and_unknown_stays_unknown() {
        let n = portion(&food(Some(539.0), None).data.per_100g, 15.0);
        assert!((n.kcal.unwrap() - 80.85).abs() < 1e-9);
        assert_eq!(n.protein, None);
        assert_eq!(n.sugar, None);
    }

    #[test]
    fn totals_count_missing_instead_of_zeroing() {
        let t = totals(&[
            entry(food(Some(100.0), Some(10.0)), 200.0),
            entry(food(None, None), 50.0),
        ]);
        assert!((t.kcal - 200.0).abs() < 1e-9);
        assert!((t.protein - 20.0).abs() < 1e-9);
        assert_eq!((t.kcal_missing, t.macros_missing), (1, 1));
    }

    #[test]
    fn validates_foods_and_targets() {
        let ok = FoodData {
            barcode: Some("3017620422003".into()),
            name: " Nutella ".into(),
            brand: Some("".into()),
            per_100g: Nutrients::default(),
            serving_g: Some(0.0),
        };
        let v = validate_food(&ok).unwrap();
        assert_eq!(
            (v.name.as_str(), v.brand, v.serving_g),
            ("Nutella", None, None)
        );
        let mut bad_f = ok.clone();
        bad_f.per_100g.fat = Some(120.0);
        assert!(validate_food(&bad_f).is_err());
        bad_f.per_100g.fat = Some(f64::NAN);
        assert!(validate_food(&bad_f).is_err());
        assert!(
            validate_food(&FoodData {
                barcode: Some("12a".into()),
                ..ok.clone()
            })
            .is_err()
        );
        assert!(
            validate_food(&FoodData {
                name: "  ".into(),
                ..ok
            })
            .is_err()
        );
        assert!(
            validate_targets(&NutritionTargets {
                kcal: Some(-1.0),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_targets(&NutritionTargets {
                kcal: Some(2400.0),
                protein_g: Some(150.0),
                ..Default::default()
            })
            .is_ok()
        );
    }
}
