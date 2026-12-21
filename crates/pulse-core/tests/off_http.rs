//! Open Food Facts client against a local mock server (no real network): found, not found,
//! partial nutrients, kJ only, network error, rate limiting, off-host redirects, oversized
//! bodies. Plus one opt-in live test.

use pulse_core::off::{OffClient, OffError};
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const NUTELLA: &str = "3017620422003";

async fn server_with(code: &str, body: serde_json::Value) -> MockServer {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/api/v2/product/{code}")))
        .and(query_param("fields", "code,product_name,brands,nutriments,serving_size,serving_quantity,serving_quantity_unit"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&s)
        .await;
    s
}

fn client(s: &MockServer) -> OffClient {
    OffClient::for_tests(&s.uri()).unwrap()
}

#[tokio::test]
async fn found_product_with_real_shape() {
    // Values as returned by the live API for this barcode on 2026-12-14.
    let s = server_with(NUTELLA, json!({
        "code": NUTELLA, "status": 1, "status_verbose": "product found",
        "product": { "product_name": "Nutella", "brands": "Ferrero, Nutella", "nutriments": {
            "energy-kcal_100g": 539, "energy-kj_100g": 2252, "energy_100g": 2252, "energy_unit": "kJ",
            "proteins_100g": 6.3, "fat_100g": 30.9, "carbohydrates_100g": 57.5, "sugars_100g": 56.3, "salt_100g": 0.107 } }
    })).await;
    let (f, raw) = client(&s).product(NUTELLA).await.unwrap().unwrap();
    assert_eq!(f.name, "Nutella");
    assert_eq!(f.brand.as_deref(), Some("Ferrero, Nutella"));
    assert_eq!(f.per_100g.kcal, Some(539.0));
    assert_eq!(f.per_100g.carbs, Some(57.5));
    assert_eq!(f.serving_g, None, "no serving data in the response");
    assert!(raw.contains("Ferrero"));
    // The request carried our User-Agent.
    let reqs = s.received_requests().await.unwrap();
    assert!(
        reqs[0]
            .headers
            .get("user-agent")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("Pulse/")
    );
}

#[tokio::test]
async fn not_found_is_status_zero_with_http_200() {
    let s = server_with(
        "0000000000000",
        json!({"code": "0000000000000", "status": 0, "status_verbose": "product not found"}),
    )
    .await;
    assert_eq!(client(&s).product("0000000000000").await, Ok(None));
}

#[tokio::test]
async fn http_404_is_not_found_too() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&s)
        .await;
    assert_eq!(client(&s).product(NUTELLA).await, Ok(None));
}

#[tokio::test]
async fn partial_and_kj_only_nutrients() {
    let s = server_with(NUTELLA, json!({"status": 1, "product": {"product_name": "Mystery bar",
        "nutriments": {"energy_100g": 1046, "fat_100g": "12,5"}, "serving_quantity": "40", "serving_quantity_unit": "g"}})).await;
    let (f, _) = client(&s).product(NUTELLA).await.unwrap().unwrap();
    assert!(
        (f.per_100g.kcal.unwrap() - 1046.0 / 4.184).abs() < 1e-9,
        "kJ converted"
    );
    assert_eq!(f.per_100g.fat, Some(12.5), "string with decimal comma");
    assert_eq!(
        (f.per_100g.protein, f.per_100g.salt),
        (None, None),
        "missing stays unknown"
    );
    assert_eq!(f.serving_g, Some(40.0));
}

#[tokio::test]
async fn nameless_product_counts_as_unknown() {
    let s = server_with(NUTELLA, json!({"status": 1, "product": {"nutriments": {}}})).await;
    assert_eq!(client(&s).product(NUTELLA).await, Ok(None));
}

#[tokio::test]
async fn network_error_and_rate_limit_and_bad_json() {
    // Port 1 is never served here: connection refused. (A dropped mock server's port can be
    // reused by a parallel test, so don't use one of those.)
    assert_eq!(
        OffClient::for_tests("http://127.0.0.1:1")
            .unwrap()
            .product(NUTELLA)
            .await,
        Err(OffError::Network)
    );

    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&s)
        .await;
    assert_eq!(
        client(&s).product(NUTELLA).await,
        Err(OffError::RateLimited)
    );

    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&s)
        .await;
    assert_eq!(
        client(&s).product(NUTELLA).await,
        Err(OffError::RateLimited)
    );

    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&s)
        .await;
    assert_eq!(
        client(&s).product(NUTELLA).await,
        Err(OffError::BadResponse)
    );
}

#[tokio::test]
async fn bad_barcode_never_reaches_the_network() {
    let s = MockServer::start().await;
    assert_eq!(
        client(&s).product("../../etc").await,
        Err(OffError::BadBarcode)
    );
    assert_eq!(
        client(&s).product("3017620422004").await,
        Err(OffError::BadBarcode)
    );
    assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn redirects_off_the_host_are_not_followed() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "http://example.com/steal"),
        )
        .mount(&s)
        .await;
    assert_eq!(
        client(&s).product(NUTELLA).await,
        Err(OffError::BadResponse)
    );
}

#[tokio::test]
async fn oversized_body_is_refused() {
    let s = MockServer::start().await;
    let big = format!(
        "{{\"status\":1,\"product\":{{\"product_name\":\"{}\"}}}}",
        "x".repeat(3 * 1024 * 1024)
    );
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(big))
        .mount(&s)
        .await;
    assert_eq!(
        client(&s).product(NUTELLA).await,
        Err(OffError::BadResponse)
    );
}

#[tokio::test]
async fn search_parses_products_and_skips_bad_codes() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/cgi/search.pl"))
        .and(query_param("search_terms", "hazelnut spread"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"products": [
            {"code": NUTELLA, "product_name": "Nutella", "nutriments": {"energy-kcal_100g": 539}},
            {"code": "123", "product_name": "Bad code"},
            {"code": "96385074", "product_name": "Other spread"}
        ]})))
        .mount(&s)
        .await;
    let r = client(&s).search(" hazelnut spread ").await.unwrap();
    assert_eq!(
        r.iter().map(|(f, _)| f.name.as_str()).collect::<Vec<_>>(),
        vec!["Nutella", "Other spread"]
    );
    assert!(client(&s).search("   ").await.unwrap().is_empty());
}

/// Opt-in live check against the real API: `cargo test -p pulse-core --test off_http -- --ignored`.
#[tokio::test]
#[ignore]
async fn live_open_food_facts() {
    let (f, _) = OffClient::new(None)
        .unwrap()
        .product(NUTELLA)
        .await
        .unwrap()
        .expect("known product");
    println!(
        "live OFF: {} · {:?} kcal/100 g · brand {:?}",
        f.name, f.per_100g.kcal, f.brand
    );
    assert!(f.name.to_lowercase().contains("nutella"));
    assert!(f.per_100g.kcal.is_some_and(|k| (400.0..700.0).contains(&k)));
}
