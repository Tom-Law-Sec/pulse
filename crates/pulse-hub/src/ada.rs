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

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        // The token must never follow a redirect to another host.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())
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
    let c = client()?;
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
    let c = client()?;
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

/// The last import's result, for the app.
static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The server the owner chose in the app, beside hub.db (mode 0600): URL line, token line.
fn chosen_file(hub: &Hub) -> Option<std::path::PathBuf> {
    Some(hub.files.as_ref()?.0.parent()?.join("finance-server"))
}

fn chosen(hub: &Hub) -> Option<(String, String)> {
    let f = chosen_file(hub)?;
    crate::caldav::private_file(&f).ok()?;
    let text = std::fs::read_to_string(f).ok()?;
    let mut lines = text.lines();
    let url = check_url(lines.next()?).ok()?;
    Some((url, lines.next()?.to_string()))
}

/// https anywhere, or http on this machine. No credentials, query or fragment.
fn check_url(url: &str) -> Result<String, String> {
    let bad = "Use https://, or http://127.0.0.1 for a server on the hub itself.";
    let u = reqwest::Url::parse(url.trim()).map_err(|_| bad)?;
    let local = matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if !(u.scheme() == "https" || (u.scheme() == "http" && local))
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.as_str().len() > 300
    {
        return Err(bad.into());
    }
    Ok(u.as_str().trim_end_matches('/').to_string())
}

pub fn current(hub: &Hub) -> pulse_types::FinanceServer {
    pulse_types::FinanceServer {
        url: chosen(hub).map(|c| c.0).unwrap_or_default(),
        token: String::new(),
        status: LAST.lock().unwrap_or_else(|p| p.into_inner()).clone(),
    }
}

async fn import(hub: &Hub, base: &str, key: &str) -> Result<String, String> {
    let s = sync_once(hub, base, key).await;
    let v = match snapshots_once(hub, base, key).await {
        Ok(n) => format!("{n} views changed"),
        Err(e) => format!("views error: {e}"),
    };
    let line = format!("{s}; {v}");
    eprintln!("pulse-hub: ada {line}");
    *LAST.lock().unwrap_or_else(|p| p.into_inner()) = line.clone();
    match s.strip_prefix("error: ") {
        Some(e) => Err(e.to_string()),
        None => Ok(line),
    }
}

/// Connects a server, only once an import from it has worked; an empty URL goes back to the
/// default. Nothing already imported is removed.
pub async fn connect(
    hub: &Hub,
    new: &pulse_types::FinanceServer,
) -> Result<pulse_types::FinanceServer, String> {
    let file = chosen_file(hub).ok_or("This hub has no data folder.")?;
    let failed = |_| "Couldn't save the finance server on the hub.".to_string();
    if new.url.trim().is_empty() {
        if file.try_exists().map_err(failed)? {
            std::fs::remove_file(&file).map_err(failed)?;
        }
        return Ok(current(hub));
    }
    let url = check_url(&new.url)?;
    let token = new.token.trim();
    if token.is_empty() || token.len() > 500 || !token.chars().all(|c| c.is_ascii_graphic()) {
        return Err("Enter the server's read-only token.".into());
    }
    import(hub, &url, token).await?;
    let temp = file.with_extension("new");
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let text = format!("{url}\n{token}\n");
    std::io::Write::write_all(&mut options.open(&temp).map_err(failed)?, text.as_bytes())
        .map_err(failed)?;
    std::fs::rename(&temp, &file).map_err(failed)?;
    Ok(current(hub))
}

/// Imports now and every `EVERY`: from the chosen server, else the default one if it has a token.
pub async fn run(hub: Arc<Hub>, default_key: Option<String>) {
    loop {
        if let Some((url, key)) =
            chosen(&hub).or_else(|| default_key.clone().map(|k| (URL.to_string(), k)))
        {
            let _ = import(&hub, &url, &key).await;
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod url_tests {
    #[test]
    fn only_https_or_this_machine() {
        for ok in ["https://money.example.test/", "http://127.0.0.1:8098"] {
            assert!(super::check_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://192.168.1.5:80",
            "file:///etc/passwd",
            "https://user:pw@host.test",
            "https://host.test/?t=1",
            "nonsense",
        ] {
            assert!(super::check_url(bad).is_err(), "{bad}");
        }
    }
}
