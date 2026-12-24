//! Ada Finance import against a mock of Ada's read-only API (same cap, auth and order).

use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use pulse_core::Db;
use pulse_hub::ada::sync_once;
use pulse_hub::tools::call;
use pulse_hub::{Hub, Store};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 250 lines over 50 days (more than one request holds), two identical lines on one day.
fn lines() -> Vec<Value> {
    let mut v: Vec<Value> = (0..250)
        .map(|i| {
            let d = chrono::NaiveDate::from_ymd_opt(2026, 10, 1).unwrap() + chrono::Days::new(i / 5);
            json!({"id": format!("x{i}"), "date": d.to_string(), "description": format!("SHOP {i}"),
                   "merchant": "", "amount": -(100 + i as i64), "category": "Groceries", "kind": "normal"})
        })
        .collect();
    v.push(json!({"date": "2026-10-03", "description": "COFFEE", "amount": -250, "category": "Eating out"}));
    v.push(json!({"date": "2026-10-03", "description": "COFFEE", "amount": -250, "category": "Eating out"}));
    v.push(json!({"date": "2026-10-04", "description": "SALARY", "amount": 250000, "category": "Income"}));
    v.push(
        json!({"date": "2026-10-05", "description": "STEAM", "amount": -999, "category": "Gaming"}),
    );
    v.push(
        json!({"date": "2026-10-06", "description": "STEAM", "amount": 999, "category": "Gaming"}),
    );
    for d in ["2026-10-07", "2026-10-08", "2026-10-09"] {
        v.push(json!({"date": d, "description": "CORNER SHOP", "amount": -300, "category": "Uncategorized"}));
    }
    v
}

async fn mock() -> String {
    let app = axum::Router::new().route(
        "/api/ada/v1/transactions",
        get(
            |h: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                if h.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer k") {
                    return (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({"error": "unauthorised"})),
                    );
                }
                let mut t: Vec<Value> = lines()
                    .into_iter()
                    .filter(|l| {
                        l["date"].as_str().unwrap() >= q["from"].as_str()
                            && l["date"].as_str().unwrap() <= q["to"].as_str()
                    })
                    .collect();
                t.sort_by(|a, b| b["date"].as_str().cmp(&a["date"].as_str()));
                t.truncate(200);
                (
                    StatusCode::OK,
                    axum::Json(json!({"transactions": t, "truncated_at": 200})),
                )
            },
        ),
    );
    let app = app.route(
        "/api/ada/v1/{view}",
        get(|axum::extract::Path(v): axum::extract::Path<String>, h: HeaderMap| async move {
            if h.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer k") {
                return (StatusCode::UNAUTHORIZED, axum::Json(json!({"error": "unauthorised"})));
            }
            match v.as_str() {
                "net_worth" => (StatusCode::OK, axum::Json(json!({"net_worth": {"cash": 120000, "investments": 950000, "liabilities": 30000, "net": 1040000}, "generated": 1.79e9, "read_only": true}))),
                "investments" => (StatusCode::OK, axum::Json(json!({"accounts": [{"key": "isa", "name": "ISA", "latest_value": 950000, "latest_as_of": "2026-11-30", "state": "ok"}], "total_latest_value": 950000, "generated": 1.79e9, "read_only": true}))),
                "isa_allowance" => (StatusCode::OK, axum::Json(json!({"isa_allowance": {"tax_year": "2026/27", "allowance": 2000000, "used": 500000, "remaining": 1500000}, "generated": 1.79e9, "read_only": true}))),
                _ => (StatusCode::NOT_FOUND, axum::Json(json!({"error": "unknown tool"}))),
            }
        }),
    );

    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

fn count(hub: &Hub) -> i64 {
    let r = call(hub, "pulse.query", &json!({"sql": "SELECT count(*) AS n FROM wren_transactions WHERE deleted_at IS NULL AND source = 'ada'"})).unwrap();
    r["data"]["rows"][0]["n"].as_i64().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn ada_lines_arrive_once_and_deletes_stick() {
    let url = mock().await;
    let d = std::env::temp_dir().join(format!("pulse-hub-ada-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let (db, store) = (d.join("hub.db"), d.join("devices.db"));
    let hub = Hub::new(Db::open(&db).unwrap(), Store::open(&store).unwrap())
        .unwrap()
        .with_files(db, store);

    assert!(sync_once(&hub, &url, "nope").await.contains("refused"));
    let s = sync_once(&hub, &url, "k").await;
    assert_eq!(
        s, "ok 258 lines, 258 new",
        "split past the cap; the two coffees both kept"
    );
    assert_eq!(count(&hub), 258);
    let batches = || hub.db.lock().unwrap().import_batches("ada").unwrap().len();
    assert_eq!(batches(), 1);

    // Nothing new: no new rows and no empty batch.
    assert_eq!(sync_once(&hub, &url, "k").await, "ok 258 lines, 0 new");
    assert_eq!(batches(), 1);

    // A line the user deletes stays deleted.
    let r = call(
        &hub,
        "pulse.query",
        &json!({"sql": "SELECT id FROM wren_transactions WHERE payee = 'SALARY'"}),
    )
    .unwrap();
    let id = r["data"]["rows"][0]["id"].as_str().unwrap().to_string();
    hub.db
        .lock()
        .unwrap()
        .delete_transaction(&id, pulse_core::Source::Ui)
        .unwrap();
    sync_once(&hub, &url, "k").await;
    assert_eq!(count(&hub), 257);

    // Category names that match Pulse's are used; Wren reads it like any transaction.
    let r = call(&hub, "pulse.query", &json!({"sql": "SELECT count(*) AS n FROM wren_transactions t JOIN wren_categories c ON c.id = t.category_id WHERE t.source = 'ada' AND c.name = 'Groceries'"})).unwrap();
    assert_eq!(r["data"]["rows"][0]["n"], 250);

    // Ada's names Pulse lacks become categories (Gaming, out); "Uncategorized" does not, and
    // the Gaming refund stays for sorting.
    let q = |sql: &str| {
        call(&hub, "pulse.query", &json!({ "sql": sql })).unwrap()["data"]["rows"].clone()
    };
    assert_eq!(
        q("SELECT kind FROM wren_categories WHERE name = 'Gaming' AND deleted_at IS NULL"),
        json!([{"kind": "out"}])
    );
    assert_eq!(
        q("SELECT count(*) AS n FROM wren_categories WHERE name LIKE 'Uncategori%'"),
        json!([{"n": 0}])
    );

    // Wren sees the rest grouped by payee and sorts a group at once, undoably.
    let g = call(&hub, "finance.uncategorised", &json!({ "with_ids": true })).unwrap();
    let groups = g["data"].as_array().unwrap();
    assert_eq!(
        (groups[0]["payee"].as_str(), groups[0]["count"].as_i64()),
        (Some("CORNER SHOP"), Some(3))
    );
    assert_eq!(groups.len(), 2, "corner shop, steam refund");
    let shop: Vec<Value> = groups[0]["ids"].as_array().unwrap().clone();
    let cat = q("SELECT id FROM wren_categories WHERE name = 'Groceries'")[0]["id"].clone();
    let w = call(
        &hub,
        "finance.categorise",
        &json!({ "ids": shop, "category_id": cat }),
    )
    .unwrap();
    assert_eq!(w["result"], 3);
    assert_eq!(
        call(&hub, "finance.uncategorised", &json!({})).unwrap()["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // A re-import never overwrites what Wren set.
    sync_once(&hub, &url, "k").await;
    assert_eq!(
        call(&hub, "finance.uncategorised", &json!({})).unwrap()["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let u = call(&hub, "actions.undo", &json!({ "id": w["action_id"] })).unwrap();
    assert_eq!(u["status"], "undone");
    assert_eq!(
        call(&hub, "finance.uncategorised", &json!({})).unwrap()["data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Ada's views arrive as snapshots; unknown views are skipped; unchanged data writes nothing.
    use pulse_hub::ada::snapshots_once;
    assert_eq!(snapshots_once(&hub, &url, "k").await, Ok(3));
    assert_eq!(snapshots_once(&hub, &url, "k").await, Ok(0));
    let dash = call(&hub, "finance.dashboard", &json!({})).unwrap();
    assert_eq!(
        dash["data"]["net_worth"]["data"]["net_worth"]["net"],
        1040000
    );
    assert_eq!(
        dash["data"]["isa_allowance"]["data"]["isa_allowance"]["remaining"],
        1500000
    );
    assert!(dash["data"]["net_worth"]["data"].get("generated").is_none());
    assert!(
        dash["data"]["net_worth"]["as_of"]
            .as_str()
            .unwrap()
            .starts_with("2026-")
    );
    assert!(dash["notice"].is_string(), "untrusted-data notice");
    let _ = std::fs::remove_dir_all(&d);
}
