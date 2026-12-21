//! Ada Finance into Pulse finance (D45). Ada is the user's own finance app on the hub's server.
//! The hub only GETs its read-only API, with a token of its own (`pulse_api_token` on Ada's
//! side, revocable on its own), and stores new statement lines as an import in hub.db, so the
//! phone and Wren see them. It never reads Ada's database or Ada's own token.

use crate::Hub;
use chrono::{Days, NaiveDate};
use pulse_core::csv_import::ImportRow;
use pulse_core::{ImportMeta, Source};
use serde::Deserialize;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Ada listens on loopback only.
pub const URL: &str = "http://127.0.0.1:8098";
pub const EVERY: Duration = Duration::from_secs(900);
/// Ada returns at most this many lines per request, newest first.
const CAP: usize = 200;
const FIRST_DAY: NaiveDate = NaiveDate::from_ymd_opt(2000, 1, 1).unwrap();

/// Reads the token file (mode 0600, one line). Errors never include the token.
pub fn read_key(path: &Path) -> Result<String, String> {
    crate::caldav::private_file(path)?;
    let k = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let k = k.trim().to_string();
    if k.is_empty() || !k.chars().all(|c| c.is_ascii_graphic()) {
        return Err(format!("{} must hold one token line", path.display()));
    }
    Ok(k)
}

#[derive(Deserialize)]
struct Line {
    date: String,
    description: String,
    amount: i64,
    #[serde(default)]
    category: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    transactions: Vec<Line>,
}

async fn page(
    c: &reqwest::Client,
    base: &str,
    key: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<Line>, String> {
    let r = c
        .get(format!(
            "{base}/api/ada/v1/transactions?from={from}&to={to}"
        ))
        .bearer_auth(key)
        .send()
        .await
        .map_err(|e| format!("Ada unreachable: {}", e.without_url()))?;
    match r.status().as_u16() {
        200 => {}
        401 => return Err("Ada refused the token (revoked?)".into()),
        s => return Err(format!("Ada answered {s}")),
    }
    Ok(r.json::<Page>()
        .await
        .map_err(|e| format!("Ada sent something unexpected: {}", e.without_url()))?
        .transactions)
}

/// Every line from `from` to `to`. A range that hits Ada's cap is split in half until it fits.
async fn all(base: &str, key: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Line>, String> {
    let c = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let (mut todo, mut out) = (vec![(from, to)], Vec::new());
    while let Some((s, e)) = todo.pop() {
        let lines = page(&c, base, key, s, e).await?;
        if lines.len() < CAP {
            out.extend(lines);
        } else if s < e {
            let mid = s + Days::new((e - s).num_days() as u64 / 2);
            todo.push((s, mid));
            todo.push((mid + Days::new(1), e));
        } else {
            return Err(format!("Ada has {CAP}+ lines on {s}; nothing imported"));
        }
    }
    Ok(out)
}

/// One import run. Returns a one-line status for the log (counts only, never descriptions).
pub async fn sync_once(hub: &Hub, base: &str, key: &str) -> String {
    let today = chrono::Utc::now().date_naive();
    let lines = match all(base, key, FIRST_DAY, today).await {
        Ok(l) => l,
        Err(e) => return format!("error: {e}"),
    };
    let mut rows: Vec<ImportRow> = lines
        .into_iter()
        .filter(|l| l.amount != 0)
        .filter_map(|l| {
            Some(ImportRow {
                line: 0,
                local_date: NaiveDate::parse_from_str(l.date.get(..10)?, "%Y-%m-%d").ok()?,
                amount_minor: l.amount,
                payee: l.description,
                category: l.category,
            })
        })
        .collect();
    // Dedupe counts repeats of the same day/amount/payee in order, so the order must be stable.
    rows.sort_by(|a, b| {
        (a.local_date, a.amount_minor, &a.payee).cmp(&(b.local_date, b.amount_minor, &b.payee))
    });
    for (i, r) in rows.iter_mut().enumerate() {
        r.line = i + 1;
    }
    let meta = ImportMeta {
        kind: "ada",
        file_name: "Ada Finance",
        profile: "Ada Finance",
        // Ada keeps pence.
        currency: "GBP",
        keep_deleted: true,
    };
    let mut db = hub.db.lock().unwrap_or_else(|p| p.into_inner());
    if let Err(e) = add_categories(&mut db, &rows) {
        return format!("error: {e}");
    }
    match db.commit_import(&meta, None, &rows, Source::Import) {
        Ok(r) => format!("ok {} lines, {} new", rows.len(), r.added),
        Err(e) => format!("error: {e}"),
    }
}

/// Ada's category names that Pulse lacks become Pulse categories, in the direction most of
/// their lines go (a refund in "Eating out" stays uncategorised). Ada's "Uncategorized" is not
/// a category.
fn add_categories(db: &mut pulse_core::Db, rows: &[ImportRow]) -> Result<(), pulse_core::Error> {
    use pulse_types::{CategoryInput, Direction};
    let mut seen: Vec<(String, i64)> = Vec::new(); // (name, lines out minus lines in)
    for r in rows {
        let Some(n) = r
            .category
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        if n.eq_ignore_ascii_case("uncategorized") || n.eq_ignore_ascii_case("uncategorised") {
            continue;
        }
        let d = if r.amount_minor < 0 { 1 } else { -1 };
        match seen.iter_mut().find(|s| s.0.eq_ignore_ascii_case(n)) {
            Some(s) => s.1 += d,
            None => seen.push((n.to_string(), d)),
        }
    }
    let have = db.categories()?;
    for (name, lean) in seen {
        if have.iter().any(|c| c.name.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let input = CategoryInput {
            name: name.chars().take(40).collect(),
            kind: if lean >= 0 {
                Direction::Out
            } else {
                Direction::In
            },
            colour: "#8b949e".into(),
            icon: "circle".into(),
            budget_minor: None,
        };
        // An odd name the validator refuses stays uncategorised for Wren or the user to sort.
        let _ = db.create_category(&input, Source::Import);
    }
    Ok(())
}

/// Ada's views copied as snapshots (D47). Not `investment_projection`: it is hypothetical.
const VIEWS: &[&str] = &[
    "summary",
    "net_worth",
    "accounts",
    "investments",
    "investment_allocation",
    "investment_performance",
    "investment_fees",
    "isa_allowance",
    "budgets",
    "subscriptions",
    "upcoming",
    "goals",
];

/// Copies Ada's views into `finance_snapshots`. Returns how many changed.
pub async fn snapshots_once(hub: &Hub, base: &str, key: &str) -> Result<usize, String> {
    let c = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let mut got = Vec::new();
    for v in VIEWS {
        let r = c
            .get(format!("{base}/api/ada/v1/{v}"))
            .bearer_auth(key)
            .send()
            .await
            .map_err(|e| format!("Ada unreachable: {}", e.without_url()))?;
        match r.status().as_u16() {
            200 => {}
            404 => continue, // a view this Ada version doesn't have
            401 => return Err("Ada refused the token (revoked?)".into()),
            s => return Err(format!("Ada answered {s} for {v}")),
        }
        let mut d: serde_json::Value = r
            .json()
            .await
            .map_err(|e| format!("Ada sent something unexpected: {}", e.without_url()))?;
        let at = d
            .as_object_mut()
            .and_then(|o| {
                o.remove("read_only");
                o.remove("generated")
            })
            .and_then(|g| g.as_f64())
            .and_then(|s| chrono::DateTime::from_timestamp(s as i64, 0))
            .unwrap_or_else(chrono::Utc::now)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        got.push((v, d, at));
    }
    let mut db = hub.db.lock().unwrap_or_else(|p| p.into_inner());
    let mut n = 0;
    for (v, d, at) in got {
        if db
            .put_finance_snapshot(v, &d, &at, Source::Import)
            .map_err(|e| e.to_string())?
        {
            n += 1;
        }
    }
    Ok(n)
}

/// Imports now and every `EVERY`.
pub async fn run(hub: Arc<Hub>, key: String) {
    loop {
        let s = sync_once(&hub, URL, &key).await;
        let v = match snapshots_once(&hub, URL, &key).await {
            Ok(n) => format!("{n} views changed"),
            Err(e) => format!("views error: {e}"),
        };
        eprintln!("pulse-hub: ada {s}; {v}");
        tokio::time::sleep(EVERY).await;
    }
}
