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
        .and(query_param("fields", "code,product_name,product_name_en,generic_name_en,generic_name,brands,nutriments,serving_size,serving_quantity,serving_quantity_unit,countries_tags"))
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

#[test]
fn aliases_preserve_identity_and_private_codes_stay_local() {
    use pulse_core::off::{barcode_variants, lookup_codes};
    assert_eq!(lookup_codes("05000119115881").unwrap()[0], "5000119115881");
    assert_eq!(
        lookup_codes("036000291452").unwrap(),
        ["036000291452", "0036000291452"]
    );
    assert_eq!(barcode_variants("0241"), ["0241"]);
    assert!(lookup_codes("0241").is_err());
    assert!(lookup_codes("5000119115882").is_err());
    assert!(barcode_variants("garbage").is_empty());
    assert_eq!(barcode_variants("14056390227457"), ["14056390227457"]);
}

#[tokio::test]
async fn english_and_generic_names_rescue_incomplete_product_records() {
    for name in ["product_name_en", "generic_name_en", "generic_name"] {
        let s = server_with(
            NUTELLA,
            json!({"status":1, "product":{"code":"03017620422003",
            "product_name":" ",(name):"Test spread","nutriments":{"proteins_100g":4}}}),
        )
        .await;
        let (f, _) = client(&s).product(NUTELLA).await.unwrap().unwrap();
        assert_eq!(f.name, "Test spread");
        assert_eq!(f.per_100g.kcal, None);
    }
    let s = server_with(
        NUTELLA,
        json!({"status":1,"product":{"code":"96385074","product_name":"Wrong item"}}),
    )
    .await;
    assert_eq!(
        client(&s).product(NUTELLA).await,
        Err(OffError::BadResponse)
    );
}

#[tokio::test]
async fn search_prefers_uk_without_hiding_other_products() {
    let s = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"products":[
        {"code":NUTELLA,"product_name":"Spread"},
        {"code":"96385074","generic_name_en":"Local spread","countries_tags":["en:united-kingdom"]}
    ]}))).mount(&s).await;
    let hits = client(&s).search("spread").await.unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].0.name, "Local spread");
}

#[tokio::test]
#[ignore = "public Open Food Facts UK product lookups"]
async fn live_uk_supermarket_products() {
    let client = OffClient::new(None).unwrap();
    for (shop, code, name) in [
        ("Tesco", "5000119115881", "milk"),
        ("Morrisons", "5010251268147", "milk"),
        ("Lidl", "4056489148722", "greek"),
        ("Aldi", "4088600266008", "yoghurt"),
    ] {
        let (data, _) = client.product(code).await.unwrap().expect(shop);
        assert!(data.name.to_lowercase().contains(name), "{shop}");
        assert_eq!(data.barcode.as_deref(), Some(code));
        assert!(pulse_core::validate_food(&data).is_ok(), "{shop}");
        assert!(data.per_100g.kcal.is_some(), "{shop}");
        println!("{shop} {code}: {} with label energy", data.name);
    }
}

#[tokio::test]
async fn unavailable_product_api_still_checks_the_index_with_its_own_quota() {
    let s = MockServer::start().await;
    let code = "5025840005294";
    Mock::given(method("GET"))
        .and(path(format!("/api/v2/product/{code}")))
        .respond_with(ResponseTemplate::new(503))
        .expect(2)
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("q", code))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"hits":[
            {"code":"5025840005256","product_name":"Strawberry pot"},
            {"code":code,"product_name":"Strawberry pouch","nutriments":{"proteins_100g":12.4}}
        ]})))
        .expect(2)
        .mount(&s)
        .await;
    let c = client(&s);
    for product_quota in [true, false] {
        let (food, _) = c
            .lookup(code, || product_quota, || true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(food.barcode.as_deref(), Some(code));
        assert_eq!(food.per_100g.protein, Some(12.4));
    }
    assert_eq!(
        c.lookup(code, || true, || false).await,
        Err(OffError::RateLimited)
    );
    assert_eq!(
        c.lookup("0241", || true, || true).await,
        Err(OffError::BadBarcode)
    );
}

#[tokio::test]
async fn fallback_index_requires_an_exact_pack_and_supports_array_brands() {
    let s = MockServer::start().await;
    Mock::given(method("GET")).and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"hits":[
            {"code":"96385074","product_name":"A similar pack","countries":["en:united-kingdom"]},
            {"code":"05000119115881","brands":["xx:Tesco"],"product_name_en":"Milk","nutriments":{"energy-kcal_100g":60}}
        ]}))).mount(&s).await;
    let (f, _) = client(&s)
        .search_barcode("5000119115881")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(f.name, "Milk");
    assert_eq!(f.brand.as_deref(), Some("Tesco"));
    assert_eq!(f.per_100g.kcal, Some(60.0));
    assert!(client(&s).search_barcode(NUTELLA).await.unwrap().is_none());
    assert_eq!(s.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
#[ignore = "public Open Food Facts index queries"]
async fn live_uk_search_index() {
    let c = OffClient::new(None).unwrap();
    let hits = c.search("Tesco milk").await.unwrap();
    assert!(
        hits.iter()
            .any(|(f, _)| f.name.to_lowercase().contains("milk") && f.per_100g.kcal.is_some())
    );
    let (f, _) = c.search_barcode("5000119115881").await.unwrap().unwrap();
    assert_eq!(f.barcode.as_deref(), Some("5000119115881"));
    println!("{} name matches, exact barcode found", hits.len());
}
