//! Nutrition: food cache (OFF upsert by barcode, custom foods), meal log, totals with unknown
//! values, targets by effective date, copy a day, recent/frequent, local search.

use chrono::NaiveDate;
use pulse_core::{Db, Source};
use pulse_types::{FoodData, MealInput, MealSlot, Nutrients, NutritionTargets};

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn data(name: &str, barcode: Option<&str>, kcal: Option<f64>) -> FoodData {
    FoodData {
        barcode: barcode.map(Into::into),
        name: name.into(),
        brand: None,
        per_100g: Nutrients {
            kcal,
            protein: Some(10.0),
            fat: Some(5.0),
            carbs: Some(20.0),
            sugar: None,
            salt: None,
        },
        serving_g: Some(30.0),
    }
}

fn meal(date: &str, slot: MealSlot, food: &str, grams: f64) -> MealInput {
    MealInput {
        local_date: d(date),
        slot,
        food_id: food.into(),
        grams,
    }
}

#[test]
fn off_cache_upserts_by_barcode() {
    let mut db = Db::open_in_memory().unwrap();
    let a = db
        .cache_off_food(
            &data("Nutella", Some("3017620422003"), Some(539.0)),
            "{}",
            Source::Ui,
        )
        .unwrap();
    let b = db
        .cache_off_food(
            &data("Nutella 2", Some("3017620422003"), Some(540.0)),
            "{}",
            Source::Ui,
        )
        .unwrap();
    assert_eq!(a.id, b.id, "refetch updates the cached row");
    assert_eq!(
        db.food_by_barcode("3017620422003")
            .unwrap()
            .unwrap()
            .data
            .name,
        "Nutella 2"
    );
    assert_eq!(b.source, "off");
    assert!(
        db.cache_off_food(&data("No code", None, None), "{}", Source::Ui)
            .is_err()
    );
    assert!(
        db.create_custom_food(&data("Clash", Some("3017620422003"), None), Source::Ui)
            .is_err()
    );
}

#[test]
fn day_totals_targets_and_copy() {
    let mut db = Db::open_in_memory().unwrap();
    let oats = db
        .create_custom_food(&data("Oats", None, Some(370.0)), Source::Ui)
        .unwrap();
    let mystery = db
        .create_custom_food(&data("Mystery", None, None), Source::Ui)
        .unwrap();
    db.add_meal(
        &meal("2026-12-13", MealSlot::Breakfast, &oats.id, 50.0),
        Source::Ui,
    )
    .unwrap();
    db.add_meal(
        &meal("2026-12-13", MealSlot::Snacks, &mystery.id, 20.0),
        Source::Ui,
    )
    .unwrap();
    let day = db.nutrition_day(d("2026-12-13")).unwrap();
    assert_eq!(day.entries.len(), 2);
    assert!((day.totals.kcal - 185.0).abs() < 1e-9);
    assert_eq!(day.totals.kcal_missing, 1);
    assert!((day.totals.protein - 7.0).abs() < 1e-9);

    db.set_targets(
        d("2026-12-01"),
        &NutritionTargets {
            kcal: Some(2400.0),
            protein_g: Some(150.0),
            ..Default::default()
        },
        Source::Ui,
    )
    .unwrap();
    db.set_targets(
        d("2026-12-14"),
        &NutritionTargets {
            kcal: Some(2200.0),
            ..Default::default()
        },
        Source::Ui,
    )
    .unwrap();
    assert_eq!(
        db.targets_on(d("2026-11-30")).unwrap(),
        NutritionTargets::default()
    );
    assert_eq!(db.targets_on(d("2026-12-13")).unwrap().kcal, Some(2400.0));
    assert_eq!(db.targets_on(d("2026-12-20")).unwrap().kcal, Some(2200.0));
    assert_eq!(
        db.targets_on(d("2026-12-20")).unwrap().protein_g,
        None,
        "a new target row replaces the whole set"
    );
    db.set_targets(
        d("2026-12-14"),
        &NutritionTargets {
            kcal: Some(2300.0),
            ..Default::default()
        },
        Source::Ui,
    )
    .unwrap();
    assert_eq!(
        db.targets_on(d("2026-12-14")).unwrap().kcal,
        Some(2300.0),
        "same day updates"
    );

    assert_eq!(
        db.copy_day(d("2026-12-13"), d("2026-12-14"), Source::Ui)
            .unwrap(),
        2
    );
    assert_eq!(
        db.copy_day(d("2026-12-13"), d("2026-12-14"), Source::Ui)
            .unwrap(),
        0,
        "copying again adds nothing"
    );
    let today = db.nutrition_day(d("2026-12-14")).unwrap();
    assert_eq!(
        today
            .entries
            .iter()
            .map(|e| (e.slot, e.grams))
            .collect::<Vec<_>>(),
        vec![(MealSlot::Breakfast, 50.0), (MealSlot::Snacks, 20.0)]
    );
    assert_eq!(today.targets.kcal, Some(2300.0));

    let id = &today.entries[0].id;
    db.update_meal(id, MealSlot::Lunch, 80.0, Source::Ui)
        .unwrap();
    db.delete_meal(id, Source::Ui).unwrap();
    assert_eq!(db.nutrition_day(d("2026-12-14")).unwrap().entries.len(), 1);
    db.restore_meal(id, Source::Ui).unwrap();
    let e = db
        .nutrition_day(d("2026-12-14"))
        .unwrap()
        .entries
        .into_iter()
        .find(|e| &e.id == id)
        .unwrap();
    assert_eq!((e.slot, e.grams), (MealSlot::Lunch, 80.0));
    assert!(
        db.add_meal(
            &meal("2026-12-14", MealSlot::Lunch, &oats.id, 0.0),
            Source::Ui
        )
        .is_err()
    );
    assert!(
        db.add_meal(
            &meal("2026-12-14", MealSlot::Lunch, &oats.id, f64::INFINITY),
            Source::Ui
        )
        .is_err()
    );
    assert!(
        db.add_meal(
            &meal("2026-12-14", MealSlot::Lunch, "missing", 10.0),
            Source::Ui
        )
        .is_err()
    );
}

#[test]
fn local_search_recent_and_frequent() {
    let mut db = Db::open_in_memory().unwrap();
    let a = db
        .create_custom_food(
            &FoodData {
                brand: Some("Farm Co".into()),
                ..data("Greek yoghurt 100%", None, Some(97.0))
            },
            Source::Ui,
        )
        .unwrap();
    let b = db
        .create_custom_food(&data("Banana", None, Some(89.0)), Source::Ui)
        .unwrap();
    assert_eq!(
        db.search_foods("yog farm", 10).unwrap().len(),
        1,
        "every word, name or brand"
    );
    assert_eq!(
        db.search_foods("100%", 10).unwrap().len(),
        1,
        "% is literal"
    );
    assert_eq!(db.search_foods("_", 10).unwrap().len(), 0, "_ is literal");
    assert!(db.search_foods("  ", 10).unwrap().is_empty());
    let today = chrono::Local::now().date_naive().to_string();
    db.add_meal(&meal(&today, MealSlot::Lunch, &a.id, 150.0), Source::Ui)
        .unwrap();
    db.add_meal(&meal(&today, MealSlot::Snacks, &b.id, 120.0), Source::Ui)
        .unwrap();
    db.add_meal(&meal(&today, MealSlot::Snacks, &b.id, 120.0), Source::Ui)
        .unwrap();
    let recent: Vec<String> = db
        .recent_foods(10)
        .unwrap()
        .into_iter()
        .map(|f| f.data.name)
        .collect();
    assert_eq!(recent, vec!["Banana", "Greek yoghurt 100%"]);
    let frequent: Vec<String> = db
        .frequent_foods(10)
        .unwrap()
        .into_iter()
        .map(|f| f.data.name)
        .collect();
    assert_eq!(frequent, vec!["Banana"], "needs at least 2 entries");
}

#[test]
fn retail_codes_match_zero_padded_gtins_without_overwriting_custom_labels() {
    let mut db = Db::open_in_memory().unwrap();
    let user = db
        .create_custom_food(
            &data("Label", Some("05000119115881"), Some(63.0)),
            Source::Ui,
        )
        .unwrap();
    assert_eq!(
        db.food_by_barcode("5000119115881").unwrap().unwrap().id,
        user.id
    );
    let fetched = db
        .cache_off_food(
            &data("Online", Some("5000119115881"), Some(54.0)),
            "{}",
            Source::Ui,
        )
        .unwrap();
    assert_eq!(fetched, user);
    let short = db
        .create_custom_food(&data("Shop bread", Some("0241"), None), Source::Ui)
        .unwrap();
    assert_eq!(db.food_by_barcode("02-41").unwrap().unwrap(), short);
    assert!(db.food_by_barcode("241").unwrap().is_none());
    assert!(db.food_by_barcode("5000119115882").unwrap().is_none());
}

#[test]
fn gtin_aliases_refresh_the_same_cache_entry() {
    let mut db = Db::open_in_memory().unwrap();
    let first = db
        .cache_off_food(
            &data("Coffee", Some("036000291452"), Some(50.0)),
            "{}",
            Source::Ui,
        )
        .unwrap();
    let other = db
        .cache_off_food(
            &data("Coffee", Some("0036000291452"), Some(60.0)),
            "{}",
            Source::Ui,
        )
        .unwrap();
    assert_eq!(other.id, first.id);
    assert_eq!(other.data.per_100g.kcal, Some(60.0));
    assert_eq!(
        db.food_by_barcode("00036000291452").unwrap().unwrap(),
        other
    );
}
