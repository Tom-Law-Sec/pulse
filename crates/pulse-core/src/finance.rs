//! Finance service API: categories, transactions, monthly summary, import batches with undo,
//! import profiles, and "description contains X → category Y" rules.
//! Money is always `i64` minor units plus a currency code; amounts are stored positive with a
//! direction. Summaries never add different currencies together.

use crate::csv_import::{self, ImportRow};
use crate::db::{Op, Source, log_change, new_id, now_utc};
use crate::{Db, Error};
use chrono::{Datelike, NaiveDate};
use pulse_types::{
    Category, CategoryInput, CategoryRule, CategoryTotal, CsvMapping, Direction, ImportBatch,
    ImportPreview, ImportProfile, ImportResult, MonthSummary, PreviewRow, Transaction, TxInput,
};
use rusqlite::{OptionalExtension, Row, Transaction as SqlTx, params};
use std::collections::HashSet;

const MAX_TEXT: usize = 200;
const MAX_NOTE: usize = 2000;
/// 1e13 minor units: far above any personal transaction, far below i64 overflow when summed.
const MAX_AMOUNT: i64 = 10_000_000_000_000;

/// (name, kind, colour, icon). Seeded once on a fresh database; the user can edit them.
const DEFAULT_CATEGORIES: [(&str, Direction, &str, &str); 11] = [
    ("Groceries", Direction::Out, "#3fb950", "basket"),
    ("Eating out", Direction::Out, "#f0883e", "utensils"),
    ("Transport", Direction::Out, "#58a6ff", "bus"),
    ("Housing", Direction::Out, "#a371f7", "home"),
    ("Bills", Direction::Out, "#d29922", "receipt"),
    ("Shopping", Direction::Out, "#db61a2", "bag"),
    ("Health", Direction::Out, "#f85149", "heart"),
    ("Fun", Direction::Out, "#39c5cf", "sparkles"),
    ("Other", Direction::Out, "#8b949e", "circle"),
    ("Income", Direction::In, "#3fb950", "wallet"),
    ("Other income", Direction::In, "#8b949e", "circle"),
];

/// Where an import comes from. `profile` names the bank or account (part of the dedupe key).
#[derive(Debug, Clone, Copy)]
pub struct ImportMeta<'a> {
    /// Importer kind, stored as the transactions' `source` ("csv").
    pub kind: &'a str,
    pub file_name: &'a str,
    pub profile: &'a str,
    pub currency: &'a str,
    /// For a source re-read in full on a schedule (Ada Finance): a line the user deleted stays
    /// deleted, and a run with nothing new records no batch.
    pub keep_deleted: bool,
}

pub fn valid_currency(c: &str) -> bool {
    c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase())
}

fn clean_text(s: &str, max: usize, what: &str) -> Result<String, Error> {
    let s: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let s = s.trim().to_string();
    if s.chars().count() > max {
        return Err(Error::Invalid(format!(
            "Keep the {what} under {max} characters."
        )));
    }
    Ok(s)
}

/// Trust boundary for every transaction write (UI, import, later Wren).
pub fn validate_tx(t: &TxInput) -> Result<TxInput, Error> {
    if t.amount_minor <= 0 || t.amount_minor > MAX_AMOUNT {
        return Err(Error::Invalid("Enter an amount above zero.".into()));
    }
    if !valid_currency(&t.currency) {
        return Err(Error::Invalid(
            "Currency must be a 3-letter code like EUR.".into(),
        ));
    }
    Ok(TxInput {
        payee: clean_text(&t.payee, MAX_TEXT, "description")?,
        note: clean_text(&t.note, MAX_NOTE, "note")?,
        ..t.clone()
    })
}

fn month_bounds(month: NaiveDate) -> (NaiveDate, NaiveDate) {
    let first = month.with_day(1).unwrap_or(month);
    let next = if first.month() == 12 {
        NaiveDate::from_ymd_opt(first.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1)
    }
    .unwrap_or(first);
    (first, next)
}

fn tx_row(r: &Row) -> rusqlite::Result<Transaction> {
    let dir: String = r.get(4)?;
    Ok(Transaction {
        id: r.get(0)?,
        local_date: r.get(1)?,
        amount_minor: r.get(2)?,
        currency: r.get(3)?,
        direction: Direction::parse(&dir).unwrap_or(Direction::Out),
        category_id: r.get(5)?,
        payee: r.get(6)?,
        note: r.get(7)?,
        source: r.get(8)?,
        import_batch_id: r.get(9)?,
    })
}

const TX_COLS: &str = "id, local_date, amount_minor, currency, direction, category_id, payee, note, source, import_batch_id";

fn category_row(r: &Row) -> rusqlite::Result<Category> {
    let kind: String = r.get(2)?;
    Ok(Category {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: Direction::parse(&kind).unwrap_or(Direction::Out),
        colour: r.get(3)?,
        icon: r.get(4)?,
        budget_minor: r.get(5)?,
    })
}

fn insert_category(
    tx: &SqlTx,
    c: &CategoryInput,
    sort: i64,
    source: Source,
) -> Result<String, Error> {
    let (id, now) = (new_id(), now_utc());
    tx.execute(
        "INSERT INTO categories (id, name, kind, colour, icon, monthly_budget_minor, sort, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
        params![id, c.name, c.kind.as_str(), c.colour, c.icon, c.budget_minor, sort, now],
    )?;
    log_change(tx, "categories", &id, Op::Insert, source)?;
    Ok(id)
}

fn validate_category(c: &CategoryInput) -> Result<CategoryInput, Error> {
    let name = clean_text(&c.name, 40, "name")?;
    if name.is_empty() {
        return Err(Error::Invalid("Give the category a name.".into()));
    }
    if c.budget_minor
        .is_some_and(|b| !(0..=MAX_AMOUNT).contains(&b))
    {
        return Err(Error::Invalid("Budget must be zero or more.".into()));
    }
    let colour = if c.colour.len() == 7
        && c.colour.starts_with('#')
        && c.colour[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        c.colour.clone()
    } else {
        "#8b949e".into()
    };
    let icon: String = c
        .icon
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(30)
        .collect();
    Ok(CategoryInput {
        name,
        colour,
        icon,
        ..c.clone()
    })
}

impl Db {
    // ------------------------------------------------------------ settings

    /// Every device-local setting (secrets are never here: they live in Keystore).
    pub fn settings_all(&self) -> Result<Vec<(String, String)>, Error> {
        let mut st = self
            .conn
            .prepare("SELECT key, value FROM settings ORDER BY key")?;
        let v = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>, Error> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Non-secret settings only (CLAUDE.md: secrets live in the Keystore plugin).
    pub fn set_setting(&mut self, key: &str, value: &str, source: Source) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        log_change(&tx, "settings", key, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    /// The user's main currency: the chosen one, else the one their transactions are mostly in
    /// (the choice is per device, so a newly synced phone has none). Never guessed from nothing.
    pub fn currency(&self) -> Result<Option<String>, Error> {
        if let Some(c) = self
            .setting("finance.currency")?
            .filter(|c| valid_currency(c))
        {
            return Ok(Some(c));
        }
        Ok(self
            .conn
            .query_row(
                "SELECT currency FROM transactions WHERE deleted_at IS NULL
                 GROUP BY currency ORDER BY count(*) DESC, currency LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The date of the newest transaction in this currency.
    pub fn latest_transaction_date(&self, currency: &str) -> Result<Option<NaiveDate>, Error> {
        Ok(self.conn.query_row(
            "SELECT max(local_date) FROM transactions WHERE deleted_at IS NULL AND currency = ?1",
            [currency],
            |r| r.get(0),
        )?)
    }

    pub fn set_currency(&mut self, code: &str, source: Source) -> Result<(), Error> {
        let code = code.trim().to_ascii_uppercase();
        if !valid_currency(&code) {
            return Err(Error::Invalid(
                "Currency must be a 3-letter code like EUR.".into(),
            ));
        }
        self.set_setting("finance.currency", &code, source)
    }

    // ------------------------------------------------------------ categories

    /// Seeds the default categories once, on a database that has never had any.
    pub(crate) fn ensure_default_categories(&mut self) -> Result<(), Error> {
        let any: i64 = self
            .conn
            .query_row("SELECT count(*) FROM categories", [], |r| r.get(0))?;
        if any > 0 {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        for (i, (name, kind, colour, icon)) in DEFAULT_CATEGORIES.iter().enumerate() {
            let c = CategoryInput {
                name: (*name).into(),
                kind: *kind,
                colour: (*colour).into(),
                icon: (*icon).into(),
                budget_minor: None,
            };
            insert_category(&tx, &c, i as i64, Source::Import)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn categories(&self) -> Result<Vec<Category>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, name, kind, colour, icon, monthly_budget_minor FROM categories
             WHERE deleted_at IS NULL ORDER BY kind DESC, sort, name",
        )?;
        let v = st.query_map([], category_row)?.collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn create_category(
        &mut self,
        input: &CategoryInput,
        source: Source,
    ) -> Result<String, Error> {
        let c = validate_category(input)?;
        let tx = self.conn.transaction()?;
        let sort: i64 = tx.query_row(
            "SELECT coalesce(max(sort), 0) + 1 FROM categories",
            [],
            |r| r.get(0),
        )?;
        let id = insert_category(&tx, &c, sort, source).map_err(|e| match e {
            Error::Db(rusqlite::Error::SqliteFailure(f, _))
                if f.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Error::Invalid("A category with that name already exists.".into())
            }
            e => e,
        })?;
        tx.commit()?;
        Ok(id)
    }

    pub fn update_category(
        &mut self,
        id: &str,
        input: &CategoryInput,
        source: Source,
    ) -> Result<(), Error> {
        let c = validate_category(input)?;
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE categories SET name = ?2, kind = ?3, colour = ?4, icon = ?5, monthly_budget_minor = ?6, updated_at = ?7
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, c.name, c.kind.as_str(), c.colour, c.icon, c.budget_minor, now_utc()],
        )?;
        if n == 0 {
            return Err(Error::NotFound("category"));
        }
        log_change(&tx, "categories", id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    /// Soft delete. Its transactions become uncategorised; its rules are removed.
    pub fn delete_category(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE categories SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now],
        )?;
        if n == 0 {
            return Err(Error::NotFound("category"));
        }
        log_change(&tx, "categories", id, Op::Delete, source)?;
        let ids: Vec<String> = tx
            .prepare("SELECT id FROM transactions WHERE category_id = ?1 AND deleted_at IS NULL")?
            .query_map([id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for t in &ids {
            tx.execute(
                "UPDATE transactions SET category_id = NULL, updated_at = ?2 WHERE id = ?1",
                params![t, now],
            )?;
            log_change(&tx, "transactions", t, Op::Update, source)?;
        }
        let rules: Vec<String> = tx
            .prepare("SELECT id FROM category_rules WHERE category_id = ?1 AND deleted_at IS NULL")?
            .query_map([id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for r in &rules {
            tx.execute(
                "UPDATE category_rules SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![r, now],
            )?;
            log_change(&tx, "category_rules", r, Op::Delete, source)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn check_category(&self, id: Option<&str>) -> Result<(), Error> {
        if let Some(id) = id {
            let ok: bool = self.conn.query_row(
                "SELECT count(*) > 0 FROM categories WHERE id = ?1 AND deleted_at IS NULL",
                [id],
                |r| r.get(0),
            )?;
            if !ok {
                return Err(Error::NotFound("category"));
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ transactions

    pub fn create_transaction(
        &mut self,
        input: &TxInput,
        source: Source,
    ) -> Result<Transaction, Error> {
        let t = validate_tx(input)?;
        self.check_category(t.category_id.as_deref())?;
        let (id, now) = (new_id(), now_utc());
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO transactions (id, local_date, amount_minor, currency, direction, category_id, payee, note, source, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'manual', ?9, ?9)",
            params![id, t.local_date, t.amount_minor, t.currency, t.direction.as_str(), t.category_id, t.payee, t.note, now],
        )?;
        log_change(&tx, "transactions", &id, Op::Insert, source)?;
        tx.commit()?;
        self.transaction(&id)
    }

    /// Editing keeps the import link and dedupe key, so a re-import still skips the row.
    pub fn update_transaction(
        &mut self,
        id: &str,
        input: &TxInput,
        source: Source,
    ) -> Result<Transaction, Error> {
        let t = validate_tx(input)?;
        self.check_category(t.category_id.as_deref())?;
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE transactions SET local_date = ?2, amount_minor = ?3, currency = ?4, direction = ?5, category_id = ?6,
             payee = ?7, note = ?8, updated_at = ?9 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, t.local_date, t.amount_minor, t.currency, t.direction.as_str(), t.category_id, t.payee, t.note, now_utc()],
        )?;
        if n == 0 {
            return Err(Error::NotFound("transaction"));
        }
        log_change(&tx, "transactions", id, Op::Update, source)?;
        tx.commit()?;
        self.transaction(id)
    }

    pub fn delete_transaction(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE transactions SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now_utc()],
        )?;
        if n == 0 {
            return Err(Error::NotFound("transaction"));
        }
        log_change(&tx, "transactions", id, Op::Delete, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn restore_transaction(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        let hash: Option<Option<String>> = tx
            .query_row(
                "SELECT dedupe_hash FROM transactions WHERE id = ?1 AND deleted_at IS NOT NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let hash = hash.ok_or(Error::NotFound("transaction"))?;
        if let Some(h) = hash {
            let taken: bool = tx.query_row(
                "SELECT count(*) > 0 FROM transactions WHERE dedupe_hash = ?1 AND deleted_at IS NULL",
                [h],
                |r| r.get(0),
            )?;
            if taken {
                return Err(Error::Invalid(
                    "That transaction was imported again since; nothing to restore.".into(),
                ));
            }
        }
        tx.execute(
            "UPDATE transactions SET deleted_at = NULL, updated_at = ?2 WHERE id = ?1",
            params![id, now_utc()],
        )?;
        log_change(&tx, "transactions", id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn transaction(&self, id: &str) -> Result<Transaction, Error> {
        self.conn
            .query_row(
                &format!("SELECT {TX_COLS} FROM transactions WHERE id = ?1 AND deleted_at IS NULL"),
                [id],
                tx_row,
            )
            .optional()?
            .ok_or(Error::NotFound("transaction"))
    }

    /// One month in one currency: totals, spending by category (with budgets), daily spending.
    pub fn month_summary(&self, month: NaiveDate, currency: &str) -> Result<MonthSummary, Error> {
        let (first, next) = month_bounds(month);
        let mut st = self.conn.prepare(&format!(
            "SELECT {TX_COLS} FROM transactions WHERE deleted_at IS NULL AND local_date >= ?1 AND local_date < ?2
             ORDER BY local_date DESC, created_at DESC"
        ))?;
        let all: Vec<Transaction> = st
            .query_map(params![first, next], tx_row)?
            .collect::<Result<_, _>>()?;
        let mut other: Vec<String> = all
            .iter()
            .map(|t| t.currency.clone())
            .filter(|c| c != currency)
            .collect();
        other.sort();
        other.dedup();
        let txs: Vec<Transaction> = all.into_iter().filter(|t| t.currency == currency).collect();
        let sum = |d: Direction| {
            txs.iter()
                .filter(|t| t.direction == d)
                .map(|t| t.amount_minor)
                .sum::<i64>()
        };
        let (total_in, total_out) = (sum(Direction::In), sum(Direction::Out));
        let mut daily_out = vec![0i64; (next - first).num_days() as usize];
        for t in txs.iter().filter(|t| t.direction == Direction::Out) {
            daily_out[(t.local_date - first).num_days() as usize] += t.amount_minor;
        }
        let cats = self.categories()?;
        let mut by_category: Vec<CategoryTotal> = cats
            .iter()
            .filter(|c| c.kind == Direction::Out)
            .map(|c| CategoryTotal {
                category_id: Some(c.id.clone()),
                name: c.name.clone(),
                colour: c.colour.clone(),
                total_minor: txs
                    .iter()
                    .filter(|t| {
                        t.direction == Direction::Out && t.category_id.as_deref() == Some(&c.id)
                    })
                    .map(|t| t.amount_minor)
                    .sum(),
                budget_minor: c.budget_minor,
            })
            .filter(|c| c.total_minor > 0 || c.budget_minor.is_some())
            .collect();
        let known: HashSet<&str> = cats
            .iter()
            .filter(|c| c.kind == Direction::Out)
            .map(|c| c.id.as_str())
            .collect();
        let uncategorised: i64 = txs
            .iter()
            .filter(|t| {
                t.direction == Direction::Out
                    && !t.category_id.as_deref().is_some_and(|c| known.contains(c))
            })
            .map(|t| t.amount_minor)
            .sum();
        if uncategorised > 0 {
            by_category.push(CategoryTotal {
                category_id: None,
                name: "Uncategorised".into(),
                colour: "#6e7681".into(),
                total_minor: uncategorised,
                budget_minor: None,
            });
        }
        by_category.sort_by(|a, b| b.total_minor.cmp(&a.total_minor).then(a.name.cmp(&b.name)));
        Ok(MonthSummary {
            month: first,
            currency: currency.to_string(),
            total_in,
            total_out,
            net: total_in - total_out,
            by_category,
            daily_out,
            transactions: txs,
            other_currencies: other,
        })
    }

    // ------------------------------------------------------------ rules

    pub fn category_rules(&self) -> Result<Vec<CategoryRule>, Error> {
        let mut st = self.conn.prepare(
            "SELECT r.id, r.pattern, r.category_id FROM category_rules r JOIN categories c ON c.id = r.category_id
             WHERE r.deleted_at IS NULL AND c.deleted_at IS NULL ORDER BY r.sort, r.created_at",
        )?;
        let v = st
            .query_map([], |r| {
                Ok(CategoryRule {
                    id: r.get(0)?,
                    pattern: r.get(1)?,
                    category_id: r.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn add_category_rule(
        &mut self,
        pattern: &str,
        category_id: &str,
        source: Source,
    ) -> Result<String, Error> {
        let pattern = clean_text(pattern, 80, "pattern")?;
        if pattern.is_empty() {
            return Err(Error::Invalid("Enter the text to look for.".into()));
        }
        self.check_category(Some(category_id))?;
        let (id, now) = (new_id(), now_utc());
        let tx = self.conn.transaction()?;
        let sort: i64 = tx.query_row(
            "SELECT coalesce(max(sort), 0) + 1 FROM category_rules",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO category_rules (id, pattern, category_id, sort, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![id, pattern, category_id, sort, now],
        )?;
        log_change(&tx, "category_rules", &id, Op::Insert, source)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn delete_category_rule(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE category_rules SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now_utc()],
        )?;
        if n == 0 {
            return Err(Error::NotFound("rule"));
        }
        log_change(&tx, "category_rules", id, Op::Delete, source)?;
        tx.commit()?;
        Ok(())
    }

    /// Category for a description: first matching rule wins (case-insensitive "contains").
    fn rule_match(rules: &[CategoryRule], payee: &str) -> Option<String> {
        let p = csv_import::normalise_desc(payee);
        rules
            .iter()
            .find(|r| p.contains(&csv_import::normalise_desc(&r.pattern)))
            .map(|r| r.category_id.clone())
    }

    /// Applies the rules to uncategorised transactions. Returns how many changed.
    pub fn apply_rules_to_uncategorised(&mut self, source: Source) -> Result<usize, Error> {
        let rules = self.category_rules()?;
        let tx = self.conn.transaction()?;
        let rows: Vec<(String, String, String)> = tx
            .prepare("SELECT id, payee, direction FROM transactions WHERE deleted_at IS NULL AND category_id IS NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let now = now_utc();
        let mut n = 0;
        for (id, payee, _) in rows {
            if let Some(c) = Self::rule_match(&rules, &payee) {
                tx.execute(
                    "UPDATE transactions SET category_id = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, c, now],
                )?;
                log_change(&tx, "transactions", &id, Op::Update, source)?;
                n += 1;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// Sets (or clears) the category of up to 500 transactions in one go. Returns how many
    /// changed. Only the category changes, so dedupe and the import link stay.
    pub fn set_transactions_category(
        &mut self,
        ids: &[String],
        category_id: Option<&str>,
        source: Source,
    ) -> Result<usize, Error> {
        if ids.is_empty() || ids.len() > 500 {
            return Err(Error::Invalid("Give 1-500 transactions.".into()));
        }
        self.check_category(category_id)?;
        let (tx, now) = (self.conn.transaction()?, now_utc());
        let mut n = 0;
        for id in ids {
            if tx.execute(
                "UPDATE transactions SET category_id = ?2, updated_at = ?3
                 WHERE id = ?1 AND deleted_at IS NULL AND category_id IS NOT ?2",
                params![id, category_id, now],
            )? == 1
            {
                log_change(&tx, "transactions", id, Op::Update, source)?;
                n += 1;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// Uncategorised transactions grouped by payee, biggest group first, so they can be sorted
    /// a payee at a time. Each group lists up to 100 ids.
    pub fn uncategorised_groups(&self, limit: usize) -> Result<Vec<serde_json::Value>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, payee, direction, amount_minor, currency, local_date FROM transactions
             WHERE deleted_at IS NULL AND category_id IS NULL ORDER BY local_date DESC",
        )?;
        let mut groups: Vec<(String, serde_json::Value)> = Vec::new();
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (id, payee, dir, amount, cur, date) = row?;
            let key = format!("{dir}|{}", csv_import::normalise_desc(&payee));
            let i = match groups.iter().position(|(k, _)| *k == key) {
                Some(i) => i,
                None => {
                    groups.push((
                        key,
                        serde_json::json!({"payee": payee, "direction": dir, "currency": cur,
                        "count": 0, "total_minor": 0, "latest": date, "ids": []}),
                    ));
                    groups.len() - 1
                }
            };
            let g = &mut groups[i].1;
            g["count"] = (g["count"].as_i64().unwrap_or(0) + 1).into();
            g["total_minor"] = (g["total_minor"].as_i64().unwrap_or(0) + amount).into();
            if let Some(a) = g["ids"].as_array_mut().filter(|a| a.len() < 100) {
                a.push(id.into());
            }
        }
        let mut out: Vec<serde_json::Value> = groups.into_iter().map(|g| g.1).collect();
        out.sort_by_key(|g| std::cmp::Reverse(g["count"].as_i64().unwrap_or(0)));
        out.truncate(limit);
        Ok(out)
    }

    /// The uncategorised transactions of one payee, matched as `uncategorised_groups` groups them.
    pub fn uncategorised_ids(&self, payee: &str, direction: &str) -> Result<Vec<String>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, payee FROM transactions
             WHERE deleted_at IS NULL AND category_id IS NULL AND direction = ?1",
        )?;
        let want = csv_import::normalise_desc(payee);
        let mut ids = Vec::new();
        for row in st.query_map([direction], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (id, p) = row?;
            if csv_import::normalise_desc(&p) == want {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    // ------------------------------------------------------------ snapshots (D47)

    /// Stores the latest copy of one finance-app view. Returns false when nothing changed.
    pub fn put_finance_snapshot(
        &mut self,
        kind: &str,
        data: &serde_json::Value,
        source_at: &str,
        source: Source,
    ) -> Result<bool, Error> {
        if kind.is_empty()
            || kind.len() > 40
            || !kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        {
            return Err(Error::Invalid("snapshot kind".into()));
        }
        let json = data.to_string();
        if json.len() > 1_000_000 {
            return Err(Error::Invalid("snapshot too large".into()));
        }
        let tx = self.conn.transaction()?;
        let old: Option<(String, String)> = tx
            .query_row(
                "SELECT id, data_json FROM finance_snapshots WHERE kind = ?1 AND deleted_at IS NULL",
                [kind],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let now = now_utc();
        let changed = match old {
            Some((_, d)) if d == json => false,
            Some((id, _)) => {
                tx.execute(
                    "UPDATE finance_snapshots SET data_json = ?2, source_at = ?3, updated_at = ?4 WHERE id = ?1",
                    params![id, json, source_at, now],
                )?;
                log_change(&tx, "finance_snapshots", &id, Op::Update, source)?;
                true
            }
            None => {
                let id = new_id();
                tx.execute(
                    "INSERT INTO finance_snapshots (id, kind, data_json, source_at, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params![id, kind, json, source_at, now],
                )?;
                log_change(&tx, "finance_snapshots", &id, Op::Insert, source)?;
                true
            }
        };
        tx.commit()?;
        Ok(changed)
    }

    /// Every live snapshot: kind, data, when the finance app made it.
    pub fn finance_snapshots(&self) -> Result<Vec<(String, serde_json::Value, String)>, Error> {
        let mut st = self.conn.prepare(
            "SELECT kind, data_json, source_at FROM finance_snapshots WHERE deleted_at IS NULL ORDER BY kind",
        )?;
        let v = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(v.into_iter()
            .map(|(k, d, s)| {
                (
                    k,
                    serde_json::from_str(&d).unwrap_or(serde_json::Value::Null),
                    s,
                )
            })
            .collect())
    }

    // ------------------------------------------------------------ import

    pub fn import_profiles(&self) -> Result<Vec<ImportProfile>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, name, mapping_json FROM import_profiles WHERE deleted_at IS NULL ORDER BY updated_at DESC",
        )?;
        let rows: Vec<(String, String, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, name, json)| {
                serde_json::from_str(&json)
                    .ok()
                    .map(|mapping| ImportProfile { id, name, mapping })
            })
            .collect())
    }

    fn save_profile(
        tx: &SqlTx,
        name: &str,
        mapping: &CsvMapping,
        source: Source,
    ) -> Result<(), Error> {
        let json = serde_json::to_string(mapping).map_err(|e| Error::Corrupt(e.to_string()))?;
        let now = now_utc();
        let existing: Option<String> = tx
            .query_row(
                "SELECT id FROM import_profiles WHERE name = ?1 COLLATE NOCASE AND deleted_at IS NULL",
                [name],
                |r| r.get(0),
            )
            .optional()?;
        match existing {
            Some(id) => {
                tx.execute(
                    "UPDATE import_profiles SET mapping_json = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, json, now],
                )?;
                log_change(tx, "import_profiles", &id, Op::Update, source)?;
            }
            None => {
                let id = new_id();
                tx.execute(
                    "INSERT INTO import_profiles (id, name, mapping_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![id, name, json, now],
                )?;
                log_change(tx, "import_profiles", &id, Op::Insert, source)?;
            }
        }
        Ok(())
    }

    fn existing_hashes(
        &self,
        hashes: &[String],
        with_deleted: bool,
    ) -> Result<HashSet<String>, Error> {
        let mut st = self.conn.prepare(
            "SELECT 1 FROM transactions WHERE dedupe_hash = ?1 AND (?2 OR deleted_at IS NULL)",
        )?;
        let mut out = HashSet::new();
        for h in hashes {
            if st.exists(params![h, with_deleted])? {
                out.insert(h.clone());
            }
        }
        Ok(out)
    }

    /// Marks rows that are already stored. `preview` and `good` come from `csv_import::apply`.
    pub fn import_preview(
        &self,
        preview: Vec<PreviewRow>,
        good: &[ImportRow],
        profile: &str,
        currency: &str,
        date_orders: Vec<pulse_types::DateOrder>,
    ) -> Result<ImportPreview, Error> {
        let hashes = csv_import::dedupe_hashes(profile, currency, good);
        let existing = self.existing_hashes(&hashes, false)?;
        let dup_lines: HashSet<usize> = good
            .iter()
            .zip(&hashes)
            .filter(|(_, h)| existing.contains(*h))
            .map(|(r, _)| r.line)
            .collect();
        let total = preview.len();
        let errors = preview.iter().filter(|r| r.error.is_some()).count();
        let rows: Vec<PreviewRow> = preview
            .into_iter()
            .map(|mut r| {
                r.duplicate = dup_lines.contains(&r.line);
                r
            })
            .collect();
        Ok(ImportPreview {
            rows: csv_import::preview_subset(rows),
            total,
            ok: good.len() - dup_lines.len(),
            errors,
            duplicates: dup_lines.len(),
            date_orders,
        })
    }

    /// Stores new rows as one batch (undo = `undo_import`) and saves the profile under `profile`.
    /// Rows already stored are skipped by dedupe key. Category: the file's own category column
    /// when it names an existing category, else the first matching rule.
    pub fn commit_import(
        &mut self,
        meta: &ImportMeta,
        mapping: Option<&CsvMapping>,
        rows: &[ImportRow],
        source: Source,
    ) -> Result<ImportResult, Error> {
        let ImportMeta {
            kind,
            file_name,
            profile,
            currency,
            keep_deleted,
        } = *meta;
        let profile = clean_text(profile, 60, "bank name")?;
        if profile.is_empty() {
            return Err(Error::Invalid(
                "Name the bank so its settings are saved for next time.".into(),
            ));
        }
        if !valid_currency(currency) {
            return Err(Error::Invalid(
                "Currency must be a 3-letter code like EUR.".into(),
            ));
        }
        let hashes = csv_import::dedupe_hashes(&profile, currency, rows);
        let existing = self.existing_hashes(&hashes, keep_deleted)?;
        let cats = self.categories()?;
        if keep_deleted {
            self.fill_missing_categories(rows, &hashes, &cats, source)?;
        }
        if keep_deleted && hashes.iter().all(|h| existing.contains(h)) {
            return Ok(ImportResult {
                batch_id: String::new(),
                added: 0,
                duplicates: rows.len(),
                errors: 0,
            });
        }
        let rules = self.category_rules()?;
        let (batch, now) = (new_id(), now_utc());
        let file_name: String = file_name
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO import_batches (id, kind, source_filename, profile, stats_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, '{}', ?5, ?5)",
            params![batch, kind, file_name, profile, now],
        )?;
        log_change(&tx, "import_batches", &batch, Op::Insert, source)?;
        let mut added = 0;
        for (r, h) in rows.iter().zip(&hashes) {
            if existing.contains(h) || r.amount_minor == 0 || r.amount_minor.abs() > MAX_AMOUNT {
                continue;
            }
            let direction = if r.amount_minor < 0 {
                Direction::Out
            } else {
                Direction::In
            };
            let category = r
                .category
                .as_deref()
                .and_then(|name| {
                    cats.iter()
                        .find(|c| c.kind == direction && c.name.eq_ignore_ascii_case(name.trim()))
                })
                .map(|c| c.id.clone())
                .or_else(|| Self::rule_match(&rules, &r.payee));
            let id = new_id();
            tx.execute(
                "INSERT INTO transactions (id, local_date, amount_minor, currency, direction, category_id, payee, note, source,
                 import_batch_id, dedupe_hash, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', ?8, ?9, ?10, ?11, ?11)",
                params![
                    id, r.local_date, r.amount_minor.abs(), currency, direction.as_str(), category,
                    clean_text(&r.payee, MAX_TEXT, "description").unwrap_or_else(|_| r.payee.chars().take(MAX_TEXT).collect()),
                    kind, batch, h, now
                ],
            )?;
            log_change(&tx, "transactions", &id, Op::Insert, source)?;
            added += 1;
        }
        let dups = rows.len() - added;
        let stats = serde_json::json!({ "added": added, "duplicates": dups, "rows": rows.len() })
            .to_string();
        tx.execute(
            "UPDATE import_batches SET stats_json = ?2 WHERE id = ?1",
            params![batch, stats],
        )?;
        if let Some(m) = mapping {
            Self::save_profile(&tx, &profile, m, source)?;
        }
        tx.commit()?;
        Ok(ImportResult {
            batch_id: batch,
            added,
            duplicates: dups,
            errors: 0,
        })
    }

    /// For a re-read source: a stored line with no category gets the one its source now names.
    /// A category the user or Wren set is never replaced.
    fn fill_missing_categories(
        &mut self,
        rows: &[ImportRow],
        hashes: &[String],
        cats: &[Category],
        source: Source,
    ) -> Result<(), Error> {
        let (tx, now) = (self.conn.transaction()?, now_utc());
        for (r, h) in rows.iter().zip(hashes) {
            let dir = if r.amount_minor < 0 {
                Direction::Out
            } else {
                Direction::In
            };
            let Some(c) = r.category.as_deref().and_then(|n| {
                cats.iter()
                    .find(|c| c.kind == dir && c.name.eq_ignore_ascii_case(n.trim()))
            }) else {
                continue;
            };
            let id: Option<String> = tx
                .query_row(
                    "SELECT id FROM transactions WHERE dedupe_hash = ?1 AND deleted_at IS NULL AND category_id IS NULL",
                    [h],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = id {
                tx.execute(
                    "UPDATE transactions SET category_id = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, c.id, now],
                )?;
                log_change(&tx, "transactions", &id, Op::Update, source)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Recent imports of one kind ("csv", "gadgetbridge").
    pub fn import_batches(&self, kind: &str) -> Result<Vec<ImportBatch>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, kind, source_filename, profile, created_at, stats_json, deleted_at IS NOT NULL
             FROM import_batches WHERE kind = ?1 ORDER BY created_at DESC LIMIT 50",
        )?;
        let v = st
            .query_map([kind], |r| {
                let stats: String = r.get(5)?;
                let added = serde_json::from_str::<serde_json::Value>(&stats)
                    .ok()
                    .and_then(|v| v["added"].as_u64())
                    .unwrap_or(0) as usize;
                Ok(ImportBatch {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    source_filename: r.get(2)?,
                    profile: r.get(3)?,
                    created_at: r.get(4)?,
                    added,
                    undone: r.get(6)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// Soft-deletes every transaction of a batch (and the batch). Returns how many.
    pub fn undo_import(&mut self, batch_id: &str, source: Source) -> Result<usize, Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE import_batches SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![batch_id, now],
        )?;
        if n == 0 {
            return Err(Error::NotFound("import"));
        }
        log_change(&tx, "import_batches", batch_id, Op::Delete, source)?;
        let ids: Vec<String> = tx
            .prepare(
                "SELECT id FROM transactions WHERE import_batch_id = ?1 AND deleted_at IS NULL",
            )?
            .query_map([batch_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in &ids {
            tx.execute(
                "UPDATE transactions SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
            log_change(&tx, "transactions", id, Op::Delete, source)?;
        }
        // Imported Garmin working sets belong to their activities, including on undo.
        let sets:Vec<String>=tx.prepare("SELECT id FROM workout_sets WHERE deleted_at IS NULL AND workout_id IN (SELECT id FROM workouts WHERE import_batch_id=?1 AND deleted_at IS NULL)")?
            .query_map([batch_id],|r|r.get(0))?.collect::<Result<_,_>>()?;
        for id in sets {
            tx.execute(
                "UPDATE workout_sets SET deleted_at=?2, updated_at=?2 WHERE id=?1",
                params![id, now],
            )?;
            log_change(&tx, "workout_sets", &id, Op::Delete, source)?;
        }
        // Gadgetbridge batches hold activities and daily steps instead.
        let mut n = ids.len();
        for table in ["workouts", "daily_activity", "health_metrics"] {
            let ids: Vec<String> = tx
                .prepare(&format!(
                    "SELECT id FROM {table} WHERE import_batch_id = ?1 AND deleted_at IS NULL"
                ))?
                .query_map([batch_id], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for id in &ids {
                tx.execute(
                    &format!("UPDATE {table} SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1"),
                    params![id, now],
                )?;
                log_change(&tx, table, id, Op::Delete, source)?;
            }
            if table == "workouts" {
                n += ids.len();
            }
        }
        tx.commit()?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_bounds_cover_december_and_leap_february() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        assert_eq!(
            month_bounds(d("2026-12-14")),
            (d("2026-12-01"), d("2027-01-01"))
        );
        assert_eq!(
            month_bounds(d("2028-02-29")),
            (d("2028-02-01"), d("2028-03-01"))
        );
    }

    #[test]
    fn validates_transactions() {
        let ok = TxInput {
            local_date: "2026-12-14".parse().unwrap(),
            amount_minor: 1,
            currency: "EUR".into(),
            direction: Direction::Out,
            category_id: None,
            payee: "  Shop\u{7}  ".into(),
            note: String::new(),
        };
        assert_eq!(validate_tx(&ok).unwrap().payee, "Shop");
        for bad in [
            TxInput {
                amount_minor: 0,
                ..ok.clone()
            },
            TxInput {
                amount_minor: -5,
                ..ok.clone()
            },
            TxInput {
                amount_minor: MAX_AMOUNT + 1,
                ..ok.clone()
            },
            TxInput {
                currency: "eur".into(),
                ..ok.clone()
            },
            TxInput {
                currency: "EURO".into(),
                ..ok.clone()
            },
            TxInput {
                payee: "x".repeat(201),
                ..ok.clone()
            },
        ] {
            assert!(validate_tx(&bad).is_err(), "{bad:?}");
        }
    }
}

#[cfg(test)]
mod visible_tests {
    use crate::{Db, Source};
    use pulse_types::{Direction, TxInput};

    #[test]
    fn a_synced_phone_shows_its_money_without_being_asked_a_currency() {
        let mut db = Db::open_in_memory().unwrap();
        assert_eq!(db.currency().unwrap(), None, "nothing to go on");
        for (date, currency) in [
            ("2026-11-23", "GBP"),
            ("2026-10-01", "GBP"),
            ("2026-12-01", "EUR"),
        ] {
            let t = TxInput {
                local_date: date.parse().unwrap(),
                amount_minor: 100,
                currency: currency.into(),
                direction: Direction::Out,
                category_id: None,
                payee: "Shop".into(),
                note: String::new(),
            };
            db.create_transaction(&t, Source::Ui).unwrap();
        }
        assert_eq!(db.currency().unwrap().as_deref(), Some("GBP"));
        assert_eq!(
            db.latest_transaction_date("GBP").unwrap(),
            "2026-11-23".parse().ok()
        );
        db.set_currency("EUR", Source::Ui).unwrap();
        assert_eq!(
            db.currency().unwrap().as_deref(),
            Some("EUR"),
            "a choice wins"
        );
    }
}
