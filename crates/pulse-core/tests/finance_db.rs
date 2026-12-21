//! Finance: migrations to v3, CSV import end-to-end from the synthetic fixtures, dedupe on
//! re-import, undo by batch, rules, summaries and the change log.

use chrono::NaiveDate;
use pulse_core::csv_import::{self, ImportRow};
use pulse_core::{Db, ImportMeta, Source};
use pulse_types::{AmountColumns, CsvMapping, DateOrder, Direction, NoteInput, TxInput};
use std::path::PathBuf;

fn fixture(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/csv")
        .join(name);
    std::fs::read(p).unwrap()
}

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

/// File → (mapping, preview rows, good rows), with the suggested mapping.
fn parse(
    name: &str,
    currency: &str,
    order: Option<DateOrder>,
) -> (CsvMapping, Vec<pulse_types::PreviewRow>, Vec<ImportRow>) {
    let (text, _) = csv_import::decode(&fixture(name));
    let delim = csv_import::sniff_delimiter(&text);
    let rows = csv_import::records(&text, delim);
    let mut m = csv_import::suggest(&rows, delim, currency);
    if order.is_some() {
        m.date_order = order;
    }
    let (p, g) = csv_import::apply(&rows, &m);
    (m, p, g)
}

fn import(
    db: &mut Db,
    name: &str,
    profile: &str,
    currency: &str,
    order: Option<DateOrder>,
) -> pulse_types::ImportResult {
    let (m, _, good) = parse(name, currency, order);
    db.commit_import(
        &ImportMeta {
            kind: "csv",
            file_name: name,
            profile,
            currency,
            keep_deleted: false,
        },
        Some(&m),
        &good,
        Source::Import,
    )
    .unwrap()
}

#[test]
fn upgrades_v2_with_notes_and_seeds_categories() {
    let dir = std::env::temp_dir().join(format!("pulse-fin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v2.db");
    let _ = std::fs::remove_file(&path);
    {
        let mut db = Db::open_at_version(&path, 2).unwrap();
        db.create_note(
            &NoteInput {
                title: "Keep me".into(),
                body_md: "x".into(),
                folder: None,
                pinned: false,
                tags: vec![],
            },
            Source::Ui,
        )
        .unwrap();
    }
    let db = Db::open(&path).unwrap();
    assert_eq!(
        db.schema_version().unwrap(),
        pulse_core::SCHEMA_VERSION as i64
    );
    assert_eq!(db.list_notes(&Default::default()).unwrap().len(), 1);
    let cats = db.categories().unwrap();
    assert!(
        cats.iter()
            .any(|c| c.name == "Groceries" && c.kind == Direction::Out)
    );
    assert!(
        cats.iter()
            .any(|c| c.name == "Income" && c.kind == Direction::In)
    );
    drop(db);
    // Seeding happens once: reopening doesn't duplicate.
    assert_eq!(
        Db::open(&path).unwrap().categories().unwrap().len(),
        cats.len()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_fixture_parses_as_documented() {
    let (m, p, g) = parse("comma_signed_mdy.csv", "USD", None);
    assert_eq!(
        (m.date_order, m.category_col, p.len(), g.len()),
        (Some(DateOrder::Mdy), Some(3), 6, 6)
    );
    assert_eq!(g[5].payee, "Lunch, Bistro & Co");
    assert_eq!(g[3].amount_minor, 250000);

    let (m, p, g) = parse("semicolon_comma_dmy_bom.csv", "EUR", None);
    assert_eq!(
        (m.header_row, m.date_order, m.decimal_comma),
        (Some(2), Some(DateOrder::Dmy), true)
    );
    assert_eq!(
        g.iter().map(|r| r.amount_minor).collect::<Vec<_>>(),
        vec![-123456, -480, 310000]
    );
    assert_eq!(g[0].payee, "Supermarkt Süd");
    assert_eq!(
        p.len(),
        4,
        "the balance footer is shown as an error, not dropped"
    );
    assert!(p[3].error.is_some());

    let (m, _, g) = parse("cp1252_debit_credit.csv", "GBP", Some(DateOrder::Dmy));
    assert!(matches!(m.amount, AmountColumns::DebitCredit { .. }));
    assert_eq!(g[0].payee, "Café Renée € breakfast");
    assert_eq!(
        g.iter().map(|r| r.amount_minor).collect::<Vec<_>>(),
        vec![-720, 1500, -95000]
    );

    let (m, p, g) = parse("ambiguous_dates.csv", "EUR", None);
    assert_eq!(m.date_order, None);
    assert!(
        g.is_empty()
            && p.iter()
                .all(|r| r.error.as_deref() == Some("choose a date format"))
    );

    let (_, _, g) = parse("tab_iso_time.tsv", "EUR", None);
    assert_eq!(
        g.iter()
            .map(|r| (r.local_date, r.amount_minor))
            .collect::<Vec<_>>(),
        vec![(d("2026-12-10"), -4510), (d("2026-12-11"), -999)]
    );
}

#[test]
fn reimport_adds_nothing_and_undo_then_reimport_restores() {
    let mut db = Db::open_in_memory().unwrap();
    let first = import(&mut db, "comma_signed_mdy.csv", "Test Bank", "USD", None);
    assert_eq!(
        (first.added, first.duplicates),
        (6, 0),
        "both same-day coffees import"
    );
    let again = import(&mut db, "comma_signed_mdy.csv", "test bank ", "USD", None);
    assert_eq!((again.added, again.duplicates), (0, 6));

    // Preview says the same before committing.
    let (_, p, g) = parse("comma_signed_mdy.csv", "USD", None);
    let pv = db
        .import_preview(p, &g, "Test Bank", "USD", vec![])
        .unwrap();
    assert_eq!((pv.ok, pv.duplicates, pv.errors), (0, 6, 0));
    assert!(pv.rows.iter().all(|r| r.duplicate));

    assert_eq!(db.undo_import(&first.batch_id, Source::Ui).unwrap(), 6);
    assert_eq!(
        db.month_summary(d("2026-12-01"), "USD")
            .unwrap()
            .transactions
            .len(),
        0
    );
    let third = import(&mut db, "comma_signed_mdy.csv", "Test Bank", "USD", None);
    assert_eq!(third.added, 6, "after undo the rows import again");
    let batches = db.import_batches("csv").unwrap();
    assert_eq!(batches.len(), 3);
    assert!(batches.iter().any(|b| b.undone));
    // The profile was saved under the bank's name for next time.
    let profiles = db.import_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].mapping.date_order, Some(DateOrder::Mdy));
}

#[test]
fn same_rows_from_two_banks_are_not_duplicates() {
    let mut db = Db::open_in_memory().unwrap();
    assert_eq!(
        import(&mut db, "comma_signed_mdy.csv", "Bank A", "USD", None).added,
        6
    );
    assert_eq!(
        import(&mut db, "comma_signed_mdy.csv", "Bank B", "USD", None).added,
        6
    );
}

#[test]
fn categories_from_file_then_rules() {
    let mut db = Db::open_in_memory().unwrap();
    let cats = db.categories().unwrap();
    let id = |n: &str| cats.iter().find(|c| c.name == n).unwrap().id.clone();
    db.add_category_rule("coffee corner", &id("Eating out"), Source::Ui)
        .unwrap();
    db.add_category_rule("TRANSIT", &id("Transport"), Source::Ui)
        .unwrap();
    import(&mut db, "comma_signed_mdy.csv", "Bank", "USD", None);
    let s = db.month_summary(d("2026-12-14"), "USD").unwrap();
    let cat_of = |payee: &str| {
        s.transactions
            .iter()
            .find(|t| t.payee == payee)
            .unwrap()
            .category_id
            .clone()
    };
    assert_eq!(
        cat_of("GROCER MART 0042"),
        Some(id("Groceries")),
        "file category column"
    );
    assert_eq!(cat_of("Coffee Corner"), Some(id("Eating out")), "rule");
    assert_eq!(
        cat_of("City Transit"),
        Some(id("Transport")),
        "rule, case-insensitive"
    );
    assert_eq!(
        cat_of("Acme Payroll"),
        Some(id("Income")),
        "income category for money in"
    );

    // A rule added later can be applied to what's still uncategorised.
    let mut db = Db::open_in_memory().unwrap();
    import(&mut db, "comma_signed_mdy.csv", "Bank", "USD", None);
    let cats = db.categories().unwrap();
    let transport = cats
        .iter()
        .find(|c| c.name == "Transport")
        .unwrap()
        .id
        .clone();
    db.add_category_rule("transit", &transport, Source::Ui)
        .unwrap();
    assert_eq!(db.apply_rules_to_uncategorised(Source::Ui).unwrap(), 1);
}

#[test]
fn month_summary_keeps_currencies_apart() {
    let mut db = Db::open_in_memory().unwrap();
    db.set_currency("eur", Source::Ui).unwrap();
    assert_eq!(db.currency().unwrap().as_deref(), Some("EUR"));
    assert!(db.set_currency("euro", Source::Ui).is_err());
    let groceries = db
        .categories()
        .unwrap()
        .into_iter()
        .find(|c| c.name == "Groceries")
        .unwrap();
    let t = |date: &str, amt: i64, cur: &str, dir: Direction, cat: Option<String>| TxInput {
        local_date: d(date),
        amount_minor: amt,
        currency: cur.into(),
        direction: dir,
        category_id: cat,
        payee: "x".into(),
        note: String::new(),
    };
    db.create_transaction(
        &t(
            "2026-12-01",
            1000,
            "EUR",
            Direction::Out,
            Some(groceries.id.clone()),
        ),
        Source::Ui,
    )
    .unwrap();
    db.create_transaction(
        &t("2026-12-31", 250, "EUR", Direction::Out, None),
        Source::Ui,
    )
    .unwrap();
    db.create_transaction(
        &t("2026-12-15", 500000, "EUR", Direction::In, None),
        Source::Ui,
    )
    .unwrap();
    db.create_transaction(
        &t("2026-12-15", 999, "USD", Direction::Out, None),
        Source::Ui,
    )
    .unwrap();
    db.create_transaction(
        &t("2027-01-01", 777, "EUR", Direction::Out, None),
        Source::Ui,
    )
    .unwrap();
    let s = db.month_summary(d("2026-12-20"), "EUR").unwrap();
    assert_eq!((s.total_in, s.total_out, s.net), (500000, 1250, 498750));
    assert_eq!(s.other_currencies, vec!["USD".to_string()]);
    assert_eq!(s.daily_out.len(), 31);
    assert_eq!((s.daily_out[0], s.daily_out[30]), (1000, 250));
    assert_eq!(
        s.by_category
            .iter()
            .map(|c| (c.name.as_str(), c.total_minor))
            .collect::<Vec<_>>(),
        vec![("Groceries", 1000), ("Uncategorised", 250)]
    );

    // Deleting a category uncategorises its transactions.
    db.delete_category(&groceries.id, Source::Ui).unwrap();
    let s = db.month_summary(d("2026-12-20"), "EUR").unwrap();
    assert_eq!(
        s.by_category
            .iter()
            .map(|c| (c.name.as_str(), c.total_minor))
            .collect::<Vec<_>>(),
        vec![("Uncategorised", 1250)]
    );
}

#[test]
fn delete_restore_and_change_log() {
    let dir = std::env::temp_dir().join(format!("pulse-fin-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("log.db");
    let _ = std::fs::remove_file(&path);
    let mut db = Db::open(&path).unwrap();
    let input = TxInput {
        local_date: d("2026-12-14"),
        amount_minor: 420,
        currency: "EUR".into(),
        direction: Direction::Out,
        category_id: None,
        payee: "Bakery".into(),
        note: String::new(),
    };
    let t = db.create_transaction(&input, Source::Ui).unwrap();
    db.delete_transaction(&t.id, Source::Ui).unwrap();
    assert!(db.transaction(&t.id).is_err());
    db.restore_transaction(&t.id, Source::Wren).unwrap();
    assert_eq!(db.transaction(&t.id).unwrap().amount_minor, 420);
    assert!(
        db.create_transaction(
            &TxInput {
                category_id: Some("nope".into()),
                ..input.clone()
            },
            Source::Ui
        )
        .is_err()
    );
    let r = import(&mut db, "tab_iso_time.tsv", "Bank", "EUR", None);
    db.undo_import(&r.batch_id, Source::Ui).unwrap();

    let c = rusqlite::Connection::open(&path).unwrap();
    let ops: Vec<(String, String)> = c
        .prepare("SELECT op, source FROM change_log WHERE entity = 'transactions' AND entity_id = ?1 ORDER BY rowid")
        .unwrap()
        .query_map([&t.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let s = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(
        ops,
        vec![s("insert", "ui"), s("delete", "ui"), s("update", "wren")]
    );
    let count = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        count(
            "SELECT count(*) FROM change_log WHERE entity = 'transactions' AND source = 'import'"
        ),
        2
    );
    assert_eq!(
        count("SELECT count(*) FROM change_log WHERE entity = 'transactions' AND op = 'delete'"),
        3
    );
    assert_eq!(
        count("SELECT count(*) FROM change_log WHERE entity = 'import_batches'"),
        2
    );
    assert_eq!(
        count("SELECT count(*) FROM change_log WHERE entity = 'import_profiles'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM change_log WHERE entity = 'categories'"),
        11,
        "seeded defaults are logged"
    );
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
