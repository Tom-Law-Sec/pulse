//! Bank CSV parsing, all pure functions (no DB): decoding, delimiter and header sniffing,
//! dates, amounts in integer minor units, and the dedupe key. `finance.rs` stores the result.
//!
//! Importers produce [`ImportRow`]s. The DB side only ever sees those, so another source (e.g. a
//! finance app's export) needs a new parser here and nothing new in the UI or the DB layer.

use chrono::NaiveDate;
use pulse_types::{AmountColumns, CsvMapping, DateOrder, PreviewRow, currency_exponent};

pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
const PREVIEW_ROWS: usize = 20;

/// One transaction from any importer, before dedupe and storage.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportRow {
    pub line: usize,
    pub local_date: NaiveDate,
    /// Signed minor units: negative = money out. Never 0.
    pub amount_minor: i64,
    pub payee: String,
    pub category: Option<String>,
}

/// Decode: BOM first (UTF-8/UTF-16), then strict UTF-8, then Windows-1252 (which never fails,
/// so it must come last). Returns the text and the encoding name.
pub fn decode(bytes: &[u8]) -> (String, &'static str) {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (text, _) = enc.decode_without_bom_handling(&bytes[bom_len..]);
        let name = if enc == encoding_rs::UTF_8 {
            "UTF-8 (BOM)"
        } else {
            enc.name()
        };
        return (text.into_owned(), name);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_string(), "UTF-8"),
        Err(_) => {
            let (text, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
            (text.into_owned(), "Windows-1252")
        }
    }
}

/// All records, quotes respected, ragged rows allowed (banks put metadata lines on top).
pub fn records(text: &str, delimiter: u8) -> Vec<Vec<String>> {
    csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes())
        .records()
        .filter_map(Result::ok)
        .map(|r| r.iter().map(|c| c.trim().to_string()).collect::<Vec<_>>())
        .filter(|r| r.iter().any(|c| !c.is_empty()))
        .collect()
}

/// The most common field count in a set of rows, and how many rows have it.
fn mode_width(rows: &[Vec<String>]) -> (usize, usize) {
    let mut counts = std::collections::HashMap::new();
    for r in rows {
        *counts.entry(r.len()).or_insert(0usize) += 1;
    }
    counts
        .into_iter()
        .max_by_key(|&(w, n)| (n, w))
        .unwrap_or((0, 0))
}

/// Picks the delimiter whose rows agree most on a width above 1.
pub fn sniff_delimiter(text: &str) -> u8 {
    let sample: String = text.lines().take(60).collect::<Vec<_>>().join("\n");
    b",;\t|"
        .iter()
        .copied()
        .map(|d| {
            let (w, n) = mode_width(&records(&sample, d));
            (d, if w > 1 { n * 100 + w } else { 0 })
        })
        .max_by_key(|&(_, score)| score)
        .map(|(d, _)| d)
        .unwrap_or(b',')
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// Parses a date under one field order. Accepts `/ . - space` separators, 2-digit years
/// (as 20yy), English month names, and a trailing time (`2026-12-14T10:00`).
pub fn parse_date(s: &str, order: DateOrder) -> Option<NaiveDate> {
    let b = s.as_bytes();
    // ISO date-time: keep the date part only.
    let s = if b.len() > 10 && b[4] == b'-' && matches!(b[10], b'T' | b' ') {
        &s[..10]
    } else {
        s
    };
    let toks: Vec<&str> = s
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .take(3)
        .collect();
    if toks.len() != 3 {
        return None;
    }
    let month_name = |t: &str| {
        let t = t.to_ascii_lowercase();
        MONTHS
            .iter()
            .position(|m| t.len() >= 3 && t.starts_with(m))
            .map(|i| i as u32 + 1)
    };
    let num = |t: &str| t.parse::<u32>().ok().filter(|_| t.len() <= 4);
    let year = |t: &str| match (t.len(), num(t)?) {
        (4, y) => Some(y as i32),
        (2, y) => Some(2000 + y as i32),
        _ => None,
    };
    // A month written as a word fixes the order regardless of the chosen one.
    if let Some(i) = toks.iter().position(|t| month_name(t).is_some()) {
        let m = month_name(toks[i])?;
        let (d, y) = match i {
            0 => (num(toks[1])?, year(toks[2])?), // Dec 14 2026
            1 if toks[0].len() == 4 => (num(toks[2])?, year(toks[0])?), // 2026 Dec 14
            1 => (num(toks[0])?, year(toks[2])?), // 14 Dec 2026
            _ => return None,
        };
        return NaiveDate::from_ymd_opt(y, m, d);
    }
    if toks.iter().any(|t| num(t).is_none()) {
        return None;
    }
    let (y, m, d) = match order {
        DateOrder::Ymd if toks[0].len() == 4 => (year(toks[0])?, num(toks[1])?, num(toks[2])?),
        DateOrder::Dmy if toks[2].len() != 3 => (year(toks[2])?, num(toks[1])?, num(toks[0])?),
        DateOrder::Mdy if toks[2].len() != 3 => (year(toks[2])?, num(toks[0])?, num(toks[1])?),
        _ => return None,
    };
    if toks.iter().filter(|t| t.len() == 4).count() > 1 {
        return None;
    }
    NaiveDate::from_ymd_opt(y, m, d)
}

const ORDERS: [DateOrder; 3] = [DateOrder::Dmy, DateOrder::Mdy, DateOrder::Ymd];

/// Orders under which every date-like value parses (values no order can read, such as a
/// stray footer line, are ignored here and reported per row). More than one = ambiguous.
pub fn date_orders<'a>(values: impl Iterator<Item = &'a str> + Clone) -> Vec<DateOrder> {
    let datey = |v: &&str| ORDERS.iter().any(|&o| parse_date(v, o).is_some());
    ORDERS
        .into_iter()
        .filter(|&o| {
            let mut vals = values.clone().filter(datey).peekable();
            vals.peek().is_some() && vals.all(|v| parse_date(v, o).is_some())
        })
        .collect()
}

/// Amount text → minor units, integer maths only. Handles `1.234,56` / `1,234.56`, NBSP and
/// thin-space or apostrophe grouping, `−` (U+2212), `(12.34)`, trailing `12.34-`, `+12`, and
/// currency symbols or codes around the number. `Ok(None)` = empty cell.
pub fn parse_amount(raw: &str, decimal_comma: bool, currency: &str) -> Result<Option<i64>, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let exp = currency_exponent(currency);
    let mut neg = false;
    let mut body = String::new();
    for c in s.chars() {
        match c {
            '0'..='9' | '.' | ',' => body.push(c),
            '-' | '\u{2212}' | '\u{2013}' | '(' => neg = true,
            ')' | '+' | ' ' | '\u{a0}' | '\u{202f}' | '\u{2009}' | '\'' | '’' => {}
            c if c.is_alphabetic() || "€$£¥₹₩₽₺₪₫₴₦₱".contains(c) => {}
            _ => return Err(format!("\"{s}\" isn't an amount")),
        }
    }
    let (dec, group) = if decimal_comma {
        (',', '.')
    } else {
        ('.', ',')
    };
    let body: String = body.chars().filter(|&c| c != group).collect();
    let mut parts = body.split(dec);
    let (int, frac) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if parts.next().is_some() || (int.is_empty() && frac.is_empty()) {
        return Err(format!("\"{s}\" isn't an amount"));
    }
    let frac = frac.trim_end_matches('0');
    if frac.len() > exp as usize {
        return Err(format!("\"{s}\" has more decimals than {currency} allows"));
    }
    let int: i64 = if int.is_empty() {
        0
    } else {
        int.parse().map_err(|_| format!("\"{s}\" is too large"))?
    };
    let frac_v: i64 = if frac.is_empty() {
        0
    } else {
        frac.parse()
            .map_err(|_| format!("\"{s}\" isn't an amount"))?
    };
    let v = int
        .checked_mul(10i64.pow(exp))
        .and_then(|v| v.checked_add(frac_v * 10i64.pow(exp - frac.len() as u32)))
        .ok_or_else(|| format!("\"{s}\" is too large"))?;
    Ok(Some(if neg { -v } else { v }))
}

/// Lower-case, whitespace collapsed: the description as used for dedupe and rules.
pub fn normalise_desc(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// FNV-1a 64. Stable across Rust releases (unlike `DefaultHasher`), which matters because the
/// value is stored. Not a security hash; it only needs to separate one person's transactions.
fn fnv1a64(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Dedupe key: profile + date + amount + currency + description + occurrence index (counted in
/// file order among identical rows, so two real coffees on the same day both import).
pub fn dedupe_hashes(profile: &str, currency: &str, rows: &[ImportRow]) -> Vec<String> {
    let mut seen = std::collections::HashMap::<String, u32>::new();
    rows.iter()
        .map(|r| {
            let base = format!(
                "{}|{}|{}|{}|{}",
                normalise_desc(profile),
                r.local_date,
                r.amount_minor,
                currency,
                normalise_desc(&r.payee)
            );
            let occ = seen.entry(base.clone()).or_insert(0);
            *occ += 1;
            format!("{:016x}", fnv1a64(&format!("{base}|{occ}")))
        })
        .collect()
}

fn find_col(header: &[String], names: &[&str]) -> Option<usize> {
    let h: Vec<String> = header.iter().map(|c| c.to_lowercase()).collect();
    names
        .iter()
        .find_map(|n| h.iter().position(|c| c == n))
        .or_else(|| {
            names
                .iter()
                .find_map(|n| h.iter().position(|c| c.contains(n)))
        })
}

/// Best guess at a mapping, from header names first and cell contents second.
pub fn suggest(rows: &[Vec<String>], delimiter: u8, currency: &str) -> CsvMapping {
    let (width, _) = mode_width(rows);
    let is_date = |c: &str| !date_orders(std::iter::once(c)).is_empty();
    let is_amount = |c: &str| {
        c.chars().any(|ch| ch.is_ascii_digit())
            && (parse_amount(c, false, currency).is_ok() || parse_amount(c, true, currency).is_ok())
    };
    // Header: first full-width row with no date in it whose next row has one.
    let header_row = (0..rows.len().min(20)).find(|&i| {
        rows[i].len() == width
            && !rows[i].iter().any(|c| is_date(c))
            && rows
                .get(i + 1)
                .is_some_and(|n| n.iter().any(|c| is_date(c)))
    });
    let body: Vec<&Vec<String>> = rows
        .iter()
        .skip(header_row.map_or(0, |h| h + 1))
        .filter(|r| r.len() == width)
        .take(50)
        .collect();
    let col_share = |col: usize, f: &dyn Fn(&str) -> bool| {
        let vals: Vec<&str> = body
            .iter()
            .filter_map(|r| r.get(col))
            .map(String::as_str)
            .filter(|c| !c.is_empty())
            .collect();
        if vals.is_empty() {
            0.0
        } else {
            vals.iter().filter(|v| f(v)).count() as f64 / vals.len() as f64
        }
    };
    let header = header_row.map(|h| rows[h].clone()).unwrap_or_default();
    let date_col = find_col(
        &header,
        &[
            "date",
            "datum",
            "booking date",
            "buchungstag",
            "fecha",
            "data",
            "transaction date",
        ],
    )
    .or_else(|| (0..width).find(|&c| col_share(c, &is_date) > 0.8))
    .unwrap_or(0);
    let debit = find_col(
        &header,
        &[
            "debit",
            "withdrawal",
            "paid out",
            "money out",
            "soll",
            "ausgang",
        ],
    );
    let credit = find_col(
        &header,
        &[
            "credit", "deposit", "paid in", "money in", "haben", "eingang",
        ],
    );
    let amount = match (debit, credit) {
        (Some(debit), Some(credit)) if debit != credit => {
            AmountColumns::DebitCredit { debit, credit }
        }
        _ => {
            let col = find_col(
                &header,
                &[
                    "amount", "betrag", "importe", "montant", "value", "bedrag", "kwota", "belopp",
                ],
            )
            .or_else(|| {
                (0..width)
                    .rev()
                    .find(|&c| c != date_col && col_share(c, &is_amount) > 0.8)
            })
            .unwrap_or(width.saturating_sub(1));
            AmountColumns::Signed {
                col,
                negative_is_in: false,
            }
        }
    };
    let amount_col = match amount {
        AmountColumns::Signed { col, .. } => col,
        AmountColumns::DebitCredit { debit, .. } => debit,
    };
    let decimal_comma = body.iter().filter_map(|r| r.get(amount_col)).any(|c| {
        let c = c.trim_end_matches(|ch: char| !ch.is_ascii_digit());
        c.len() > 3 && c.as_bytes()[c.len() - 3] == b',' && !c.contains('.')
            || c.contains('.') && c.contains(',') && c.rfind(',') > c.rfind('.')
    });
    let payee_col = find_col(
        &header,
        &[
            "payee",
            "merchant",
            "beneficiary",
            "counterparty",
            "empfänger",
            "name",
            "description",
            "details",
            "memo",
            "verwendungszweck",
            "text",
            "reference",
        ],
    )
    .filter(|&c| c != date_col && c != amount_col)
    .or_else(|| {
        (0..width)
            .filter(|&c| c != date_col && c != amount_col)
            .max_by_key(|&c| {
                body.iter()
                    .filter_map(|r| r.get(c))
                    .map(|v| v.len())
                    .sum::<usize>()
            })
    });
    let date_order = {
        let orders = date_orders(
            body.iter()
                .filter_map(|r| r.get(date_col))
                .map(String::as_str),
        );
        (orders.len() == 1).then(|| orders[0])
    };
    CsvMapping {
        delimiter: (delimiter as char).to_string(),
        header_row,
        date_col,
        date_order,
        amount,
        decimal_comma,
        payee_col,
        category_col: find_col(
            &header,
            &["category", "kategorie", "categoría", "catégorie"],
        ),
        currency: currency.to_string(),
    }
}

/// Applies a mapping. Every data line yields a [`PreviewRow`]; good ones also yield an
/// [`ImportRow`] (same order). Lines that don't parse are kept with an error, never dropped.
pub fn apply(rows: &[Vec<String>], m: &CsvMapping) -> (Vec<PreviewRow>, Vec<ImportRow>) {
    let mut preview = Vec::new();
    let mut good = Vec::new();
    let start = m.header_row.map_or(0, |h| h + 1);
    for (i, r) in rows.iter().enumerate().skip(start) {
        let cell = |c: Option<usize>| c.and_then(|c| r.get(c)).cloned().unwrap_or_default();
        let payee = cell(m.payee_col);
        let category = Some(cell(m.category_col)).filter(|c| !c.is_empty());
        let date = match m.date_order {
            Some(o) => {
                parse_date(&cell(Some(m.date_col)), o).ok_or("date not recognised".to_string())
            }
            None => Err("choose a date format".to_string()),
        };
        let amount = match &m.amount {
            AmountColumns::Signed {
                col,
                negative_is_in,
            } => parse_amount(&cell(Some(*col)), m.decimal_comma, &m.currency)
                .and_then(|a| a.ok_or("no amount".to_string()))
                .map(|a| if *negative_is_in { -a } else { a }),
            AmountColumns::DebitCredit { debit, credit } => {
                let d = parse_amount(&cell(Some(*debit)), m.decimal_comma, &m.currency);
                let c = parse_amount(&cell(Some(*credit)), m.decimal_comma, &m.currency);
                match (d, c) {
                    (Err(e), _) | (_, Err(e)) => Err(e),
                    (Ok(Some(d)), Ok(None | Some(0))) => Ok(-d.abs()),
                    (Ok(None | Some(0)), Ok(Some(c))) => Ok(c.abs()),
                    (Ok(Some(_)), Ok(Some(_))) => Err("both debit and credit are filled".into()),
                    (Ok(None), Ok(None)) => Err("no amount".into()),
                }
            }
        }
        .and_then(|a| {
            if a == 0 {
                Err("amount is zero".to_string())
            } else {
                Ok(a)
            }
        });
        let error = match (&date, &amount) {
            (Err(e), _) | (_, Err(e)) => Some(e.clone()),
            _ => None,
        };
        if let (Ok(d), Ok(a)) = (&date, &amount) {
            good.push(ImportRow {
                line: i + 1,
                local_date: *d,
                amount_minor: *a,
                payee: payee.clone(),
                category: category.clone(),
            });
        }
        preview.push(PreviewRow {
            line: i + 1,
            local_date: date.ok(),
            amount_minor: amount.ok(),
            payee,
            category,
            error,
            duplicate: false,
            raw: r.clone(),
        });
    }
    (preview, good)
}

/// First rows plus every failed row, for the preview screen.
pub fn preview_subset(rows: Vec<PreviewRow>) -> Vec<PreviewRow> {
    rows.into_iter()
        .enumerate()
        .filter(|(i, r)| *i < PREVIEW_ROWS || r.error.is_some())
        .map(|(_, r)| r)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use DateOrder::*;

    fn d(y: i32, m: u32, day: u32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(y, m, day)
    }

    #[test]
    fn decodes_bom_utf8_and_cp1252() {
        assert_eq!(
            decode(b"\xEF\xBB\xBFdate;caf\xC3\xA9"),
            ("date;café".into(), "UTF-8 (BOM)")
        );
        assert_eq!(decode("Café".as_bytes()), ("Café".into(), "UTF-8"));
        assert_eq!(decode(b"Caf\xE9 \x80"), ("Café €".into(), "Windows-1252"));
        assert_eq!(decode(b"\xFF\xFEa\x00b\x00"), ("ab".into(), "UTF-16LE"));
    }

    #[test]
    fn sniffs_delimiters_with_quotes() {
        assert_eq!(sniff_delimiter("a,b,c\n1,2,3\n4,5,6"), b',');
        assert_eq!(sniff_delimiter("a;b;c\n\"1,5\";2;3\n4;\"5,0\";6"), b';');
        assert_eq!(sniff_delimiter("a\tb\n1,5\t2\n3\t4"), b'\t');
        assert_eq!(sniff_delimiter("x|y\n1|2"), b'|');
    }

    #[test]
    fn dates_in_every_supported_shape() {
        assert_eq!(parse_date("14/12/2026", Dmy), d(2026, 12, 14));
        assert_eq!(parse_date("12/14/2026", Mdy), d(2026, 12, 14));
        assert_eq!(parse_date("14.12.26", Dmy), d(2026, 12, 14));
        assert_eq!(parse_date("2026-12-14", Ymd), d(2026, 12, 14));
        assert_eq!(parse_date("2026-12-14T09:30:00Z", Ymd), d(2026, 12, 14));
        assert_eq!(
            parse_date("14 Dec 2026", Mdy),
            d(2026, 12, 14),
            "month name wins over order"
        );
        assert_eq!(parse_date("December 14, 2026", Dmy), d(2026, 12, 14));
        assert_eq!(parse_date("31/02/2026", Dmy), None);
        assert_eq!(parse_date("14/12/2026", Mdy), None);
        assert_eq!(parse_date("2026-12-14", Dmy), None);
        assert_eq!(parse_date("hello", Dmy), None);
        assert_eq!(parse_date("2026/2026/12", Ymd), None);
    }

    #[test]
    fn date_order_ambiguity() {
        let amb = ["01/02/2026", "03/04/2026"];
        assert_eq!(date_orders(amb.iter().copied()), vec![Dmy, Mdy]);
        let dmy = ["01/02/2026", "13/04/2026"];
        assert_eq!(date_orders(dmy.iter().copied()), vec![Dmy]);
        let mdy = ["12/31/2026", "01/02/2026"];
        assert_eq!(date_orders(mdy.iter().copied()), vec![Mdy]);
        assert_eq!(date_orders(["2026-01-02", ""].iter().copied()), vec![Ymd]);
    }

    #[test]
    fn amounts_without_floats() {
        let p = |s: &str, comma: bool| parse_amount(s, comma, "EUR");
        assert_eq!(p("1,234.56", false), Ok(Some(123456)));
        assert_eq!(p("1.234,56", true), Ok(Some(123456)));
        assert_eq!(p("-12.3", false), Ok(Some(-1230)));
        assert_eq!(p("\u{2212}12,30", true), Ok(Some(-1230)));
        assert_eq!(p("(12.34)", false), Ok(Some(-1234)));
        assert_eq!(p("12.34-", false), Ok(Some(-1234)));
        assert_eq!(p("+5", false), Ok(Some(500)));
        assert_eq!(p("1\u{a0}234,50 €", true), Ok(Some(123450)));
        assert_eq!(p("1\u{202f}234.5", false), Ok(Some(123450)));
        assert_eq!(p("1'234.50", false), Ok(Some(123450)));
        assert_eq!(p("EUR 7.00", false), Ok(Some(700)));
        assert_eq!(p(".5", false), Ok(Some(50)));
        assert_eq!(
            p("0.10", false),
            Ok(Some(10)),
            "0.1 + 0.2 style float traps can't happen"
        );
        assert_eq!(p("", false), Ok(None));
        assert!(p("1.2.3", false).is_err());
        assert!(p("1.234", false).is_err(), "3 decimals in EUR");
        assert_eq!(p("1.230", false), Ok(Some(123)), "trailing zeros are fine");
        assert!(p("abc", false).is_err());
        assert!(p("12#3", false).is_err());
        assert!(p("99999999999999999999", false).is_err());
        assert_eq!(parse_amount("1234", false, "JPY"), Ok(Some(1234)));
        assert_eq!(parse_amount("1.5", false, "BHD"), Ok(Some(1500)));
    }

    fn row(date: &str, amt: i64, payee: &str) -> ImportRow {
        ImportRow {
            line: 0,
            local_date: date.parse().unwrap(),
            amount_minor: amt,
            payee: payee.into(),
            category: None,
        }
    }

    #[test]
    fn dedupe_keys_count_occurrences_and_normalise() {
        let a = dedupe_hashes(
            "Bank",
            "EUR",
            &[
                row("2026-12-01", -350, "Coffee  Shop"),
                row("2026-12-01", -350, "coffee shop"),
            ],
        );
        assert_ne!(
            a[0], a[1],
            "two identical coffees on one day are two transactions"
        );
        let b = dedupe_hashes("bank ", "EUR", &[row("2026-12-01", -350, "COFFEE SHOP")]);
        assert_eq!(a[0], b[0], "same row re-imported gives the same key");
        let other_bank = dedupe_hashes("Other", "EUR", &[row("2026-12-01", -350, "Coffee Shop")]);
        assert_ne!(a[0], other_bank[0]);
        assert_eq!(a[0].len(), 16);
        assert_eq!(
            fnv1a64(""),
            0xcbf2_9ce4_8422_2325,
            "pinned: stored keys must never change"
        );
        assert_eq!(fnv1a64("a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn suggests_mapping_and_skips_metadata_lines() {
        let text = "Account;DE00 1234\nExported;2026-12-14\n\nBuchungstag;Verwendungszweck;Betrag\n01.12.2026;REWE Markt;-23,45\n15.12.2026;Gehalt;2.500,00\n";
        let rows = records(text, sniff_delimiter(text));
        let m = suggest(&rows, b';', "EUR");
        assert_eq!(m.header_row, Some(2));
        assert_eq!(
            (m.date_col, m.payee_col, m.date_order, m.decimal_comma),
            (0, Some(1), Some(Dmy), true)
        );
        assert_eq!(
            m.amount,
            AmountColumns::Signed {
                col: 2,
                negative_is_in: false
            }
        );
        let (preview, good) = apply(&rows, &m);
        assert_eq!(preview.len(), 2);
        assert_eq!(good[0].amount_minor, -2345);
        assert_eq!(good[1].amount_minor, 250000);
    }

    #[test]
    fn debit_credit_columns_and_bad_rows_are_kept() {
        let text = "Date,Description,Paid out,Paid in\n03/12/2026,Rent,800.00,\n04/12/2026,Refund,,12.50\nnot a date,Broken,1.00,\n05/12/2026,Both,1.00,2.00\n06/12/2026,Nothing,,\n";
        let rows = records(text, b',');
        let mut m = suggest(&rows, b',', "GBP");
        assert_eq!(
            m.amount,
            AmountColumns::DebitCredit {
                debit: 2,
                credit: 3
            }
        );
        assert_eq!(
            m.date_order, None,
            "every day is 12 or less: ambiguous, the user must choose"
        );
        m.date_order = Some(Dmy);
        let (preview, good) = apply(&rows, &m);
        assert_eq!(preview.len(), 5, "no line silently dropped");
        assert_eq!(
            good.iter().map(|r| r.amount_minor).collect::<Vec<_>>(),
            vec![-80000, 1250]
        );
        let errs: Vec<_> = preview.iter().filter_map(|r| r.error.as_deref()).collect();
        assert_eq!(
            errs,
            vec![
                "date not recognised",
                "both debit and credit are filled",
                "no amount"
            ]
        );
    }
}
