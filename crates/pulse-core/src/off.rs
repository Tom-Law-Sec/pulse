//! Open Food Facts client. The only HTTP in M3, and it goes to exactly one host.
//!
//! - Host allowlist enforced here: the production base URL is a constant, redirects are only
//!   followed while they stay on that host, and responses are capped at 2 MB.
//! - Product reads: `GET /api/v2/product/{barcode}?fields=…`. Not-found is HTTP 200 with
//!   `status: 0`. Search (explicit submit only): legacy `/cgi/search.pl`, the only full-text
//!   search OFF offers. OFF limits: 15 product reads and 10 searches per minute per IP.
//! - Missing nutrients stay `None` (never 0). kJ-only energy converts at 4.184 kJ per kcal.

use pulse_types::{FoodData, Nutrients};
use serde_json::Value;
use std::time::Duration;

pub const OFF_BASE: &str = "https://world.openfoodfacts.org";
const MAX_BODY: usize = 2 * 1024 * 1024;
const FIELDS: &str =
    "code,product_name,brands,nutriments,serving_size,serving_quantity,serving_quantity_unit";

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum OffError {
    #[error("That isn't a valid barcode (8, 12, 13 or 14 digits with a correct check digit).")]
    BadBarcode,
    #[error("Couldn't reach Open Food Facts. Check your connection and try again.")]
    Network,
    #[error("Open Food Facts is busy. Try again in a minute.")]
    RateLimited,
    #[error("Open Food Facts sent an unexpected reply.")]
    BadResponse,
}

/// GTIN check digit (EAN-8/13, UPC-A, GTIN-14).
fn gtin_ok(d: &[u8]) -> bool {
    let (body, check) = d.split_at(d.len() - 1);
    let sum: u32 = body
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &x)| x as u32 * if i % 2 == 0 { 3 } else { 1 })
        .sum();
    (10 - sum % 10) % 10 == check[0] as u32
}

/// UPC-E (8 digits, number system 0/1) → UPC-A, or `None`.
fn upce_to_upca(d: &[u8]) -> Option<Vec<u8>> {
    if d.len() != 8 || d[0] > 1 {
        return None;
    }
    let (ns, m, check) = (d[0], &d[1..7], d[7]);
    let mfr_prod: Vec<u8> = match m[5] {
        0..=2 => [&m[0..2], &[m[5], 0, 0, 0, 0], &m[2..5]].concat(),
        3 => [&m[0..3], &[0, 0, 0, 0, 0], &m[3..5]].concat(),
        4 => [&m[0..4], &[0, 0, 0, 0, 0], &m[4..5]].concat(),
        _ => [&m[0..5], &[0, 0, 0, 0], &m[5..6]].concat(),
    };
    Some([&[ns][..], &mfr_prod, &[check]].concat())
}

/// Digits only with a valid check digit. Returns the code to query (UPC-E expanded to UPC-A).
pub fn normalise_barcode(s: &str) -> Result<String, OffError> {
    let s: String = s
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if !s.chars().all(|c| c.is_ascii_digit()) {
        return Err(OffError::BadBarcode);
    }
    let d: Vec<u8> = s.bytes().map(|b| b - b'0').collect();
    let ok = match d.len() {
        12..=14 => gtin_ok(&d),
        8 if gtin_ok(&d) => true,
        8 => {
            return upce_to_upca(&d)
                .filter(|a| gtin_ok(a))
                .map(|a| a.iter().map(|x| (x + b'0') as char).collect())
                .ok_or(OffError::BadBarcode);
        }
        _ => false,
    };
    if ok { Ok(s) } else { Err(OffError::BadBarcode) }
}

pub fn kj_to_kcal(kj: f64) -> f64 {
    kj / 4.184
}

/// OFF sends numbers, but some fields arrive as strings on older products.
fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().replace(',', ".").parse().ok(),
        _ => None,
    }
    .filter(|x: &f64| x.is_finite() && *x >= 0.0)
}

fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(|s| s.trim().chars().take(200).collect::<String>())
        .filter(|s| !s.is_empty())
}

/// One OFF product object → our food record. `None` if it has no usable name.
pub fn parse_product(p: &Value, barcode: &str) -> Option<FoodData> {
    let n = p.get("nutriments").cloned().unwrap_or(Value::Null);
    let g = |k: &str| num(n.get(k));
    let kcal = g("energy-kcal_100g").or_else(|| {
        g("energy-kj_100g").map(kj_to_kcal).or_else(|| {
            // `energy_100g` is in kJ unless `energy_unit` says kcal.
            let unit = n.get("energy_unit").and_then(Value::as_str).unwrap_or("kJ");
            g("energy_100g").map(|e| {
                if unit.eq_ignore_ascii_case("kcal") {
                    e
                } else {
                    kj_to_kcal(e)
                }
            })
        })
    });
    let serving_unit = p.get("serving_quantity_unit").and_then(Value::as_str);
    let serving_g = num(p.get("serving_quantity"))
        .filter(|q| *q > 0.0 && matches!(serving_unit, None | Some("g") | Some("ml")));
    Some(FoodData {
        barcode: Some(barcode.to_string()),
        name: text(p.get("product_name"))?,
        brand: text(p.get("brands")),
        per_100g: Nutrients {
            kcal,
            protein: g("proteins_100g"),
            fat: g("fat_100g"),
            carbs: g("carbohydrates_100g"),
            sugar: g("sugars_100g"),
            salt: g("salt_100g"),
        },
        serving_g,
    })
}

/// Client-side throttle that keeps us under OFF's published limits (15 product reads and
/// 10 searches per minute per IP). The app holds one per kind.
#[derive(Debug)]
pub struct RateLimiter {
    max: usize,
    window: Duration,
    hits: std::collections::VecDeque<std::time::Instant>,
}

impl RateLimiter {
    pub fn new(max: usize, window: Duration) -> Self {
        Self {
            max,
            window,
            hits: Default::default(),
        }
    }

    /// Product reads: 10 a minute (OFF allows 15).
    pub fn products() -> Self {
        Self::new(10, Duration::from_secs(60))
    }

    /// Searches: 5 a minute (OFF allows 10, and asks for no search-as-you-type).
    pub fn searches() -> Self {
        Self::new(5, Duration::from_secs(60))
    }

    pub fn try_acquire(&mut self, now: std::time::Instant) -> Result<(), OffError> {
        while self
            .hits
            .front()
            .is_some_and(|t| now.duration_since(*t) >= self.window)
        {
            self.hits.pop_front();
        }
        if self.hits.len() >= self.max {
            return Err(OffError::RateLimited);
        }
        self.hits.push_back(now);
        Ok(())
    }
}

pub struct OffClient {
    http: reqwest::Client,
    base: String,
}

impl OffClient {
    /// `contact` goes in the User-Agent as OFF asks; it's a user setting, never guessed.
    pub fn new(contact: Option<&str>) -> Result<Self, OffError> {
        Self::build(OFF_BASE, contact)
    }

    /// Test support: point at a local mock server. Only loopback addresses are accepted.
    #[doc(hidden)]
    pub fn for_tests(base: &str) -> Result<Self, OffError> {
        let host = reqwest::Url::parse(base)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string));
        if !matches!(host.as_deref(), Some("127.0.0.1" | "localhost")) {
            return Err(OffError::BadResponse);
        }
        Self::build(base, None)
    }

    fn build(base: &str, contact: Option<&str>) -> Result<Self, OffError> {
        let allowed = reqwest::Url::parse(base)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .ok_or(OffError::BadResponse)?;
        let contact = contact
            .map(|c| {
                c.chars()
                    .filter(|c| !c.is_control())
                    .take(100)
                    .collect::<String>()
            })
            .filter(|c| !c.trim().is_empty());
        let ua = match contact {
            Some(c) => format!("Pulse/{} (personal use; {c})", env!("CARGO_PKG_VERSION")),
            None => format!("Pulse/{} (personal use)", env!("CARGO_PKG_VERSION")),
        };
        let http = reqwest::Client::builder()
            .user_agent(ua)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::custom(move |a| {
                if a.url().host_str() == Some(allowed.as_str()) && a.previous().len() < 3 {
                    a.follow()
                } else {
                    a.stop()
                }
            }))
            .build()
            .map_err(|_| OffError::Network)?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').to_string(),
        })
    }

    async fn get_json(&self, url: &str) -> Result<Value, OffError> {
        let mut resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|_| OffError::Network)?;
        match resp.status().as_u16() {
            200 => {}
            429 | 503 => return Err(OffError::RateLimited),
            404 => return Ok(Value::Null),
            _ => return Err(OffError::BadResponse),
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| OffError::Network)? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_BODY {
                return Err(OffError::BadResponse);
            }
        }
        serde_json::from_slice(&body).map_err(|_| OffError::BadResponse)
    }

    /// `Ok(None)` = OFF doesn't know this product (or has no name for it).
    pub async fn product(&self, barcode: &str) -> Result<Option<(FoodData, String)>, OffError> {
        let code = normalise_barcode(barcode)?;
        let v = self
            .get_json(&format!(
                "{}/api/v2/product/{code}?fields={FIELDS}",
                self.base
            ))
            .await?;
        if v.get("status").and_then(Value::as_i64) != Some(1) {
            return Ok(None);
        }
        let Some(p) = v.get("product") else {
            return Ok(None);
        };
        Ok(parse_product(p, &code).map(|f| (f, p.to_string())))
    }

    /// Full-text search, for an explicit submit only (OFF allows 10 searches a minute).
    pub async fn search(&self, query: &str) -> Result<Vec<(FoodData, String)>, OffError> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let url = reqwest::Url::parse_with_params(
            &format!("{}/cgi/search.pl", self.base),
            &[
                ("search_terms", q),
                ("search_simple", "1"),
                ("action", "process"),
                ("json", "1"),
                ("page_size", "20"),
                ("fields", FIELDS),
            ],
        )
        .map_err(|_| OffError::BadResponse)?;
        let v = self.get_json(url.as_str()).await?;
        let products = v
            .get("products")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(products
            .iter()
            .filter_map(|p| {
                let code = p.get("code").and_then(Value::as_str)?;
                let code = normalise_barcode(code).ok()?;
                parse_product(p, &code).map(|f| (f, p.to_string()))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn barcodes() {
        assert_eq!(
            normalise_barcode("3017620422003").as_deref(),
            Ok("3017620422003")
        );
        assert_eq!(
            normalise_barcode("3017620422004"),
            Err(OffError::BadBarcode)
        );
        assert_eq!(
            normalise_barcode("96385074").as_deref(),
            Ok("96385074"),
            "EAN-8"
        );
        assert_eq!(
            normalise_barcode("036000291452").as_deref(),
            Ok("036000291452"),
            "UPC-A"
        );
        assert_eq!(
            normalise_barcode("04252614").as_deref(),
            Ok("042100005264"),
            "UPC-E expands"
        );
        // 8 digits valid as both EAN-8 and UPC-E: typed digits carry no symbology, EAN-8 wins.
        assert_eq!(normalise_barcode("01234565").as_deref(), Ok("01234565"));
        assert_eq!(
            normalise_barcode(" 3017-6204 22003 ").as_deref(),
            Ok("3017620422003")
        );
        for bad in [
            "",
            "abc",
            "123",
            "30176204220031234",
            "../../x",
            "301762042200a",
        ] {
            assert_eq!(normalise_barcode(bad), Err(OffError::BadBarcode), "{bad:?}");
        }
    }

    #[test]
    fn kj_conversion() {
        assert!((kj_to_kcal(2252.0) - 538.24).abs() < 0.01);
        assert!((kj_to_kcal(4.184) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn parses_full_partial_and_kj_only_products() {
        let full = json!({"product_name": "Nutella", "brands": "Ferrero, Nutella", "nutriments": {
            "energy-kcal_100g": 539, "energy-kj_100g": 2252, "proteins_100g": 6.3, "fat_100g": 30.9,
            "carbohydrates_100g": 57.5, "sugars_100g": 56.3, "salt_100g": 0.107}});
        let f = parse_product(&full, "3017620422003").unwrap();
        assert_eq!(f.per_100g.kcal, Some(539.0));
        assert_eq!(f.per_100g.salt, Some(0.107));
        assert_eq!(f.serving_g, None);

        let kj_only = json!({"product_name": "X", "nutriments": {"energy_100g": "418.4", "fat_100g": 1}, "serving_quantity": "30", "serving_quantity_unit": "g"});
        let f = parse_product(&kj_only, "1").unwrap();
        assert!((f.per_100g.kcal.unwrap() - 100.0).abs() < 1e-9);
        assert_eq!(f.per_100g.protein, None, "missing stays unknown, not 0");
        assert_eq!(f.serving_g, Some(30.0));

        let bad = json!({"product_name": "Y", "nutriments": {"fat_100g": -3, "salt_100g": "n/a"}, "serving_quantity": 2, "serving_quantity_unit": "tbsp"});
        let f = parse_product(&bad, "1").unwrap();
        assert_eq!(
            (f.per_100g.fat, f.per_100g.salt, f.serving_g),
            (None, None, None)
        );

        assert!(parse_product(&json!({"brands": "no name"}), "1").is_none());
    }

    #[test]
    fn rate_limiter_slides() {
        let t0 = std::time::Instant::now();
        let mut r = RateLimiter::new(2, Duration::from_secs(60));
        assert!(r.try_acquire(t0).is_ok());
        assert!(r.try_acquire(t0 + Duration::from_secs(1)).is_ok());
        assert_eq!(
            r.try_acquire(t0 + Duration::from_secs(2)),
            Err(OffError::RateLimited)
        );
        assert!(
            r.try_acquire(t0 + Duration::from_secs(60)).is_ok(),
            "first hit left the window"
        );
        assert_eq!(
            r.try_acquire(t0 + Duration::from_secs(60)),
            Err(OffError::RateLimited)
        );
    }

    #[test]
    fn test_client_only_talks_to_loopback() {
        assert!(OffClient::for_tests("http://127.0.0.1:1234").is_ok());
        assert!(OffClient::for_tests("https://evil.example").is_err());
    }
}
