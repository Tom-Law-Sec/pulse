//! Thin wrappers around the pulse-core finance API. A picked CSV stays in Rust (`ImportState`):
//! the webview only sees the sniffed head rows and the preview.

use crate::DbState;
use crate::habits_cmd::with;
use chrono::NaiveDate;
use pulse_core::Source;
use pulse_core::csv_import;
use pulse_types::{
    Category, CategoryRule, CsvMapping, CsvSniff, ImportBatch, ImportPreview, ImportResult,
    MonthSummary, Transaction, TxInput,
};
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};

/// The file being imported: name and decoded text. Cleared after commit.
#[derive(Default)]
pub struct ImportState(Mutex<Option<(String, String)>>);

const HEAD_ROWS: usize = 30;

#[derive(serde::Serialize)]
pub struct FinanceSetup {
    currency: Option<String>,
    categories: Vec<Category>,
    /// Newest transaction, so the screen doesn't open on an empty month.
    latest: Option<NaiveDate>,
}

#[tauri::command(rename_all = "snake_case")]
pub fn finance_setup(db: State<'_, DbState>) -> Result<FinanceSetup, String> {
    with(&db, |d| {
        let currency = d.currency()?;
        let latest = match &currency {
            Some(c) => d.latest_transaction_date(c)?,
            None => None,
        };
        Ok(FinanceSetup {
            currency,
            categories: d.categories()?,
            latest,
        })
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn finance_set_currency(db: State<'_, DbState>, code: String) -> Result<(), String> {
    with(&db, |d| d.set_currency(&code, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn finance_month(
    db: State<'_, DbState>,
    month: NaiveDate,
    currency: String,
) -> Result<MonthSummary, String> {
    with(&db, |d| d.month_summary(month, &currency))
}

/// Ada Finance's views (net worth, investments, ISA...) as the hub last copied them (D47).
#[tauri::command(rename_all = "snake_case")]
pub fn finance_dashboard(db: State<'_, DbState>) -> Result<serde_json::Value, String> {
    with(&db, |d| d.finance_snapshots()).map(|v| {
        v.into_iter()
            .map(|(k, d, at)| (k, serde_json::json!({ "as_of": at, "data": d })))
            .collect::<serde_json::Map<_, _>>()
            .into()
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn tx_get(db: State<'_, DbState>, id: String) -> Result<Transaction, String> {
    with(&db, |d| d.transaction(&id))
}

#[tauri::command(rename_all = "snake_case")]
pub fn tx_save(
    db: State<'_, DbState>,
    id: Option<String>,
    input: TxInput,
) -> Result<Transaction, String> {
    with(&db, |d| match &id {
        Some(id) => d.update_transaction(id, &input, Source::Ui),
        None => d.create_transaction(&input, Source::Ui),
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn tx_delete(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.delete_transaction(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn tx_restore(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.restore_transaction(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn rules_list(db: State<'_, DbState>) -> Result<Vec<CategoryRule>, String> {
    with(&db, |d| d.category_rules())
}

#[tauri::command(rename_all = "snake_case")]
pub fn rule_add(
    db: State<'_, DbState>,
    pattern: String,
    category_id: String,
) -> Result<String, String> {
    with(&db, |d| {
        d.add_category_rule(&pattern, &category_id, Source::Ui)
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn rule_delete(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.delete_category_rule(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn rules_apply(db: State<'_, DbState>) -> Result<usize, String> {
    with(&db, |d| d.apply_rules_to_uncategorised(Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn import_batches(db: State<'_, DbState>) -> Result<Vec<ImportBatch>, String> {
    with(&db, |d| d.import_batches("csv"))
}

#[tauri::command(rename_all = "snake_case")]
pub fn import_undo(db: State<'_, DbState>, batch_id: String) -> Result<usize, String> {
    with(&db, |d| d.undo_import(&batch_id, Source::Ui))
}

/// Best-effort display name from a picker result (`…/document/primary%3ADownload%2Fbank.csv`).
pub(crate) fn display_name(p: &tauri_plugin_dialog::FilePath) -> String {
    let s = match p {
        tauri_plugin_dialog::FilePath::Url(u) => percent_decode(u.path()),
        tauri_plugin_dialog::FilePath::Path(p) => p.to_string_lossy().into_owned(),
    };
    let name = s.rsplit(['/', '\\', ':']).next().unwrap_or("").trim();
    if name.is_empty() {
        "bank.csv".into()
    } else {
        name.chars().filter(|c| !c.is_control()).take(120).collect()
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Opens the system picker, reads the file in Rust (≤ 10 MB), and returns what we guessed.
#[tauri::command(rename_all = "snake_case")]
pub async fn csv_pick(app: AppHandle) -> Result<Option<CsvSniff>, String> {
    use std::io::Read;
    use tauri_plugin_dialog::{DialogExt, FilePath};
    use tauri_plugin_fs::{FsExt, OpenOptions};

    // No type filter: Android maps extensions to MIME types and bank files often have odd ones.
    let Some(path) = app.dialog().file().blocking_pick_file() else {
        return Ok(None);
    };
    if cfg!(target_os = "android") && !matches!(&path, FilePath::Url(u) if u.scheme() == "content")
    {
        return Err("Choose the file in the system file picker.".into());
    }
    let name = display_name(&path);
    let mut opts = OpenOptions::new();
    opts.read(true);
    let mut bytes = Vec::new();
    app.fs()
        .open(path, opts)
        .map_err(|e| format!("Couldn't open the file: {e}"))?
        .take(csv_import::MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Couldn't read the file: {e}"))?;
    if bytes.len() > csv_import::MAX_FILE_BYTES {
        return Err("That file is larger than 10 MB. Export a shorter date range.".into());
    }
    let (text, encoding) = csv_import::decode(&bytes);
    let delim = csv_import::sniff_delimiter(&text);
    let rows = csv_import::records(&text, delim);
    if rows.is_empty() {
        return Err("That file has no rows.".into());
    }
    let db = app.state::<DbState>();
    let (currency, profiles) = with(&db, |d| Ok((d.currency()?, d.import_profiles()?)))?;
    let currency = currency.ok_or("Choose your currency on the Finance screen first.")?;
    let suggested = csv_import::suggest(&rows, delim, &currency);
    log::info!(
        "csv picked: {} bytes, {encoding}, {} rows",
        bytes.len(),
        rows.len()
    );
    let sniff = CsvSniff {
        file_name: name.clone(),
        encoding: encoding.into(),
        row_count: rows.len(),
        head: rows.into_iter().take(HEAD_ROWS).collect(),
        suggested,
        profiles,
    };
    *app.state::<ImportState>()
        .0
        .lock()
        .map_err(|_| "internal error")? = Some((name, text));
    Ok(Some(sniff))
}

/// (file name, preview rows, good rows, date orders that fit the file).
type Parsed = (
    String,
    Vec<pulse_types::PreviewRow>,
    Vec<csv_import::ImportRow>,
    Vec<pulse_types::DateOrder>,
);

fn parse_current(st: &State<'_, ImportState>, mapping: &CsvMapping) -> Result<Parsed, String> {
    let guard = st.0.lock().map_err(|_| "internal error")?;
    let (name, text) = guard.as_ref().ok_or("Pick the file again.")?;
    let delim = match mapping.delimiter.as_bytes() {
        [d] => *d,
        _ => return Err("Unsupported delimiter.".into()),
    };
    let rows = csv_import::records(text, delim);
    let start = mapping.header_row.map_or(0, |h| h + 1);
    let orders = csv_import::date_orders(
        rows.iter()
            .skip(start)
            .filter_map(|r| r.get(mapping.date_col))
            .map(String::as_str),
    );
    let (preview, good) = csv_import::apply(&rows, mapping);
    Ok((name.clone(), preview, good, orders))
}

#[tauri::command(rename_all = "snake_case")]
pub fn csv_preview(
    db: State<'_, DbState>,
    st: State<'_, ImportState>,
    mapping: CsvMapping,
    profile: String,
) -> Result<ImportPreview, String> {
    let (_, preview, good, orders) = parse_current(&st, &mapping)?;
    with(&db, |d| {
        d.import_preview(preview, &good, &profile, &mapping.currency, orders)
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn csv_commit(
    db: State<'_, DbState>,
    st: State<'_, ImportState>,
    mapping: CsvMapping,
    profile: String,
) -> Result<ImportResult, String> {
    let (name, preview, good, _) = parse_current(&st, &mapping)?;
    let errors = preview.iter().filter(|r| r.error.is_some()).count();
    let mut r = with(&db, |d| {
        d.commit_import(
            &pulse_core::ImportMeta {
                kind: "csv",
                file_name: &name,
                profile: &profile,
                currency: &mapping.currency,
                keep_deleted: false,
            },
            Some(&mapping),
            &good,
            Source::Import,
        )
    })?;
    r.errors = errors;
    *st.0.lock().map_err(|_| "internal error")? = None;
    log::info!(
        "csv import: {} added, {} duplicates, {} errors",
        r.added,
        r.duplicates,
        r.errors
    );
    Ok(r)
}

#[cfg(test)]
mod tests {
    #[test]
    fn decodes_picker_names() {
        assert_eq!(
            super::percent_decode("primary%3ADownload%2Fbank%20dec.csv"),
            "primary:Download/bank dec.csv"
        );
        assert_eq!(super::percent_decode("bad%zz"), "bad%zz");
    }
}
