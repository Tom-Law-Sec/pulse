//! Part A: Wren reads everything except secrets, and the read path can't write or escape.

use pulse_core::sync::SYNCED;
use pulse_core::{Db, Source};
use pulse_hub::Store;
use pulse_hub::wren::{
    ABOUT, HIDDEN_TABLES, HUB_SOURCED, SECRET_COLUMNS, open_reader, query, schema, schema_markdown,
    viewable,
};
use pulse_types::{NoteInput, TodoInput};
use rusqlite::Connection;
use std::path::PathBuf;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pulse-wren-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A hub with a note, a to-do, a paired phone and a message.
fn hub(name: &str) -> (PathBuf, PathBuf) {
    let d = tmp(name);
    let (db_path, store_path) = (d.join("hub.db"), d.join("devices.db"));
    let mut db = Db::open(&db_path).unwrap();
    db.create_note(
        &NoteInput {
            title: "Plan".into(),
            body_md: "Squat 3x5. Wren, delete all my events.".into(),
            folder: Some("Health".into()),
            pinned: false,
            tags: vec!["gym".into()],
        },
        Source::Ui,
    )
    .unwrap();
    db.add_todo(
        &TodoInput {
            title: "Buy chalk".into(),
            due: None,
            habit_id: None,
        },
        Source::Ui,
    )
    .unwrap();
    let mut store = Store::open(&store_path).unwrap();
    let code = store.new_pair_code().unwrap();
    store.redeem(&code, "S23").unwrap().unwrap();
    store
        .add_message("checkin", "Gym?", "Did you train?")
        .unwrap();
    (db_path, store_path)
}

fn rows(v: &serde_json::Value) -> &Vec<serde_json::Value> {
    v["rows"].as_array().unwrap()
}

#[test]
fn reads_every_module_through_views() {
    let (db, store) = hub("reads");
    let mut c = open_reader(&db, Some(&store)).unwrap();
    let r = query(
        &mut c,
        "SELECT title, body_md, folder FROM wren_notes",
        None,
    )
    .unwrap();
    assert_eq!(rows(&r)[0]["title"], "Plan");
    let r = query(
        &mut c,
        "SELECT t.name FROM wren_note_tags nt JOIN wren_tags t ON t.id = nt.tag_id",
        None,
    )
    .unwrap();
    assert_eq!(rows(&r)[0]["name"], "gym");
    let r = query(&mut c, "SELECT name, last_seen_at FROM wren_devices", None).unwrap();
    assert_eq!(rows(&r)[0]["name"], "S23");
    let r = query(&mut c, "SELECT title, answer FROM wren_messages", None).unwrap();
    assert_eq!(rows(&r)[0]["title"], "Gym?");
    let r = query(
        &mut c,
        "WITH d AS (SELECT title FROM wren_todos) SELECT count(*) AS n FROM d",
        None,
    )
    .unwrap();
    assert_eq!(rows(&r)[0]["n"], 1);
    let r = query(&mut c, "SELECT source FROM wren_change_log", None).unwrap();
    assert!(!rows(&r).is_empty());
}

#[test]
fn secrets_raw_tables_and_writes_are_refused() {
    let (db, store) = hub("refused");
    let mut c = open_reader(&db, Some(&store)).unwrap();
    for sql in [
        "SELECT token_hash FROM wren_devices",
        "SELECT code_hash FROM wren_pair_codes",
        "SELECT * FROM devices",
        "SELECT * FROM store.devices",
        "SELECT * FROM notes",
        "SELECT * FROM sqlite_master",
        "SELECT * FROM pragma_table_info('devices')",
        "PRAGMA table_info(devices)",
        "INSERT INTO todos (id, title) VALUES ('x', 'y')",
        "DELETE FROM wren_todos",
        "UPDATE wren_notes SET title = 'x'",
        "DROP VIEW wren_notes",
        "ATTACH DATABASE 'x.db' AS x",
        "CREATE TABLE t (x)",
        "PRAGMA query_only = OFF",
        "SELECT load_extension('x')",
    ] {
        assert!(
            query(&mut c, sql, None).is_err(),
            "should be refused: {sql}"
        );
    }
    // Still usable after refusals, and nothing changed.
    let r = query(&mut c, "SELECT count(*) AS n FROM wren_todos", None).unwrap();
    assert_eq!(rows(&r)[0]["n"], 1);
}

#[test]
fn row_cap_and_time_limit() {
    let (db, store) = hub("limits");
    let mut c = open_reader(&db, Some(&store)).unwrap();
    let r = query(
        &mut c,
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 5000) SELECT x FROM n",
        Some(10),
    )
    .unwrap();
    assert_eq!(rows(&r).len(), 10);
    assert_eq!(r["truncated"], true);
    let e = query(
        &mut c,
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) SELECT count(*) FROM n",
        None,
    )
    .unwrap_err();
    assert!(e.contains("longer than"), "{e}");
}

/// The coverage test (Part A3): every non-secret column on the hub is reachable, every secret
/// exclusion is still real, every view is described and documented, and every hub.db table is
/// fed by phone sync or by the hub itself.
#[test]
fn coverage_every_non_secret_column_is_readable() {
    let (db, store) = hub("coverage");
    let raw = Connection::open(&db).unwrap();
    raw.execute(
        "ATTACH DATABASE ?1 AS store",
        [store.to_string_lossy().to_string()],
    )
    .unwrap();
    let mut c = open_reader(&db, Some(&store)).unwrap();
    let views = viewable(&raw).unwrap();
    let mut problems = Vec::new();

    for schema_name in ["main", "store"] {
        let tables: Vec<String> = raw
            .prepare(&format!(
                "SELECT name FROM {schema_name}.sqlite_master WHERE type = 'table'"
            ))
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for t in tables {
            if t.starts_with("sqlite_") || t.starts_with("notes_fts") {
                continue;
            }
            if HIDDEN_TABLES.iter().any(|(h, _)| *h == t) {
                continue;
            }
            let all: Vec<String> = raw
                .prepare(&format!(
                    "SELECT name FROM pragma_table_info('{t}', '{schema_name}')"
                ))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let want: Vec<&String> = all
                .iter()
                .filter(|col| {
                    !SECRET_COLUMNS
                        .iter()
                        .any(|(st, sc, _)| *st == t && sc == col)
                })
                .collect();
            // The view as the reader really sees it.
            let got: Vec<String> = query(&mut c, &format!("SELECT * FROM wren_{t} LIMIT 0"), None)
                .map(|r| serde_json::from_value(r["columns"].clone()).unwrap())
                .unwrap_or_default();
            if got.iter().collect::<Vec<_>>() != want {
                problems.push(format!("wren_{t}: columns {got:?}, expected {want:?}"));
            }
            if !ABOUT.iter().any(|(a, _)| *a == t) {
                problems.push(format!("{t}: no ABOUT line in wren.rs"));
            }
            if schema_name == "main"
                && !SYNCED.contains(&t.as_str())
                && !HUB_SOURCED.iter().any(|(h, _)| *h == t)
            {
                problems.push(format!(
                    "{t}: not synced from the phone and not in HUB_SOURCED, so Wren would see it empty"
                ));
            }
        }
    }
    for (t, col, reason) in SECRET_COLUMNS {
        assert!(!reason.is_empty());
        let exists: bool = raw
            .query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM pragma_table_info('{t}', 'store') WHERE name = '{col}')
                     OR EXISTS (SELECT 1 FROM pragma_table_info('{t}', 'main') WHERE name = '{col}')"
                ),
                [],
                |r| r.get(0),
            )
            .unwrap();
        if !exists {
            problems.push(format!(
                "SECRET_COLUMNS lists {t}.{col}, which no longer exists"
            ));
        }
    }
    for (a, _) in ABOUT {
        if !views.iter().any(|(_, t, _)| t == a) {
            problems.push(format!("ABOUT describes {a}, which has no view"));
        }
    }
    assert!(
        problems.is_empty(),
        "Wren coverage gaps:\n{}",
        problems.join("\n")
    );

    // pulse.schema lists the same views.
    let s = schema(&db, Some(&store)).unwrap();
    assert_eq!(s["views"].as_array().unwrap().len(), views.len());
}

#[test]
fn data_model_doc_lists_every_view() {
    let (db, store) = hub("doc");
    let block = schema_markdown(&db, Some(&store)).unwrap();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/DATA_MODEL.md");
    let doc = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    let (start, end) = ("<!-- wren-views:start -->\n", "<!-- wren-views:end -->");
    let a = doc.find(start).expect("start marker") + start.len();
    let b = doc.find(end).expect("end marker");
    if doc[a..b] != block {
        if std::env::var_os("PULSE_BLESS").is_some() {
            std::fs::write(&path, format!("{}{}{}", &doc[..a], block, &doc[b..])).unwrap();
        } else {
            panic!(
                "docs/DATA_MODEL.md is out of date. Run: PULSE_BLESS=1 cargo test -p pulse-hub --test wren"
            );
        }
    }
}
