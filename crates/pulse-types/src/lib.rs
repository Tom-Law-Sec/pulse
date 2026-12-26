//! Serde DTOs shared by the UI (WASM) and the backend. No I/O here.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// M0 spike: a value that must survive an app restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counter {
    pub value: i64,
}

/// One heatmap day. Aggregation happens in `pulse-core`; the UI only renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeatCell {
    /// Local date the cell represents.
    pub date: NaiveDate,
    /// 0 = due but nothing done, 1..=4 = intensity. `None` = nothing was due that day.
    pub level: Option<u8>,
    /// Completed count (overall: habits done; per habit: progress units).
    pub done: u32,
    /// Due count (overall: habits due; per habit: daily target).
    pub due: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HabitKind {
    /// Done / not done (or all checklist steps done).
    Check,
    /// Reach a daily amount (`target` in `unit`).
    Amount,
    /// Don't do it; a log means a relapse.
    Avoid,
}

/// When a habit is due. Weekday numbers: 0 = Monday … 6 = Sunday. Weeks start on Monday.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Schedule {
    Daily,
    Weekdays {
        days: Vec<u8>,
    },
    /// Due every `n` days, counted from the day this schedule took effect.
    EveryNDays {
        n: u32,
    },
    PerWeek {
        n: u32,
    },
    PerMonth {
        n: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreakUnit {
    Days,
    Weeks,
    Months,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Streak {
    pub current: u32,
    pub best: u32,
    pub unit: StreakUnit,
}

/// What the user edits. Validated in `pulse-core`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HabitInput {
    pub name: String,
    pub kind: HabitKind,
    pub schedule: Schedule,
    /// Daily goal for amount habits. Ignored for check/avoid.
    pub target: f64,
    pub unit: Option<String>,
    /// `#rrggbb`.
    pub colour: String,
    pub icon: String,
    /// Optional checklist for check habits; done when every step is done.
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Habit {
    pub id: String,
    pub name: String,
    pub kind: HabitKind,
    pub schedule: Schedule,
    pub target: f64,
    pub unit: Option<String>,
    pub colour: String,
    pub icon: String,
    pub steps: Vec<String>,
    /// Local date the habit was created.
    pub start_date: NaiveDate,
    pub archived: bool,
    pub sort: i64,
}

/// One row on Today / the Habits list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HabitToday {
    pub habit: Habit,
    pub due: bool,
    pub value: f64,
    pub steps_done: Vec<bool>,
    pub done: bool,
    pub streak: Streak,
    /// For per-week/per-month habits: (done this period, target).
    pub period: Option<(u32, u32)>,
}

impl HabitToday {
    /// The one rule for every habit count: due (or done) today, and not an avoid habit.
    /// Avoid habits are something to stay clear of, not a task.
    pub fn is_task(&self) -> bool {
        self.habit.kind != HabitKind::Avoid && (self.due || self.done)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HabitStats {
    /// Share of finished units (days or periods) that were met; `None` when there were none.
    pub rate_7: Option<f64>,
    pub rate_30: Option<f64>,
    pub rate_365: Option<f64>,
    /// Completed (avoid: clean) days per weekday over the last 365 days, Monday first.
    pub by_weekday: [u32; 7],
    /// 0–100, see docs/DATA_MODEL.md.
    pub strength: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HabitDetail {
    pub today: HabitToday,
    pub stats: HabitStats,
    /// Last 12 months, oldest first.
    pub heatmap: Vec<HeatCell>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub id: String,
    pub title: String,
    pub due: Option<NaiveDate>,
    pub done: bool,
    pub habit_id: Option<String>,
    pub sort: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoInput {
    pub title: String,
    pub due: Option<NaiveDate>,
    pub habit_id: Option<String>,
}

/// Habits tab / Today header: overall heatmap plus completion over due habit-days.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overview {
    pub today: NaiveDate,
    pub habits: Vec<HabitToday>,
    pub todos: Vec<Todo>,
    pub heatmap: Vec<HeatCell>,
    pub rate_7: Option<f64>,
    pub rate_30: Option<f64>,
    pub rate_365: Option<f64>,
}

// ---------------------------------------------------------------- Notes (M2)

/// Entity kinds a note can link to. All six resolve since M5 (links are stored from the note side).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Habit,
    Note,
    Workout,
    Event,
    Transaction,
    Meal,
}

impl EntityKind {
    pub const ALL: [EntityKind; 6] = [
        EntityKind::Habit,
        EntityKind::Note,
        EntityKind::Workout,
        EntityKind::Event,
        EntityKind::Transaction,
        EntityKind::Meal,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            EntityKind::Habit => "habit",
            EntityKind::Note => "note",
            EntityKind::Workout => "workout",
            EntityKind::Event => "event",
            EntityKind::Transaction => "transaction",
            EntityKind::Meal => "meal",
        }
    }

    pub fn parse(s: &str) -> Option<EntityKind> {
        EntityKind::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteInput {
    pub title: String,
    pub body_md: String,
    pub folder: Option<String>,
    pub pinned: bool,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub body_md: String,
    pub folder: Option<String>,
    pub pinned: bool,
    pub tags: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// List row: no body, a plain-text excerpt instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSummary {
    pub id: String,
    pub title: String,
    pub excerpt: String,
    pub folder: Option<String>,
    pub pinned: bool,
    pub tags: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteSort {
    #[default]
    Updated,
    Created,
    Title,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NoteFilter {
    pub folder: Option<String>,
    pub tag: Option<String>,
    pub sort: NoteSort,
}

/// Search result. `title` and `snippet` mark matches with U+0002 (start) and U+0003 (end);
/// the UI splits on them into text nodes. Never render them as HTML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub snippet: String,
    pub folder: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facet {
    pub name: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteFacets {
    pub folders: Vec<Facet>,
    pub tags: Vec<Facet>,
}

/// A link target as shown in a list. `label` is `None` when the target is gone or its module
/// doesn't exist yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedEntity {
    pub kind: EntityKind,
    pub id: String,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteDetail {
    pub note: Note,
    /// Sanitised HTML (pulldown-cmark → ammonia). The only HTML the UI ever injects.
    pub html: String,
    pub links: Vec<LinkedEntity>,
}

// ---------------------------------------------------------------- Nutrition (M3)

/// Per-100 g values. `None` = unknown (shown as "unknown", never as 0).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Nutrients {
    pub kcal: Option<f64>,
    pub protein: Option<f64>,
    pub fat: Option<f64>,
    pub carbs: Option<f64>,
    pub sugar: Option<f64>,
    pub salt: Option<f64>,
}

/// A food as fetched from Open Food Facts or entered by hand (before it has an id).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FoodData {
    pub barcode: Option<String>,
    pub name: String,
    pub brand: Option<String>,
    pub per_100g: Nutrients,
    pub serving_g: Option<f64>,
}

/// A food stored in the local cache (`foods`), fetched or custom.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Food {
    pub id: String,
    pub data: FoodData,
    /// "off" or "custom".
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MealSlot {
    Breakfast,
    Lunch,
    Dinner,
    Snacks,
}

impl MealSlot {
    pub const ALL: [MealSlot; 4] = [Self::Breakfast, Self::Lunch, Self::Dinner, Self::Snacks];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Breakfast => "breakfast",
            Self::Lunch => "lunch",
            Self::Dinner => "dinner",
            Self::Snacks => "snacks",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Breakfast => "Breakfast",
            Self::Lunch => "Lunch",
            Self::Dinner => "Dinner",
            Self::Snacks => "Snacks",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MealInput {
    pub local_date: NaiveDate,
    pub slot: MealSlot,
    pub food_id: String,
    pub grams: f64,
}

/// One logged portion with its computed nutrients (unknown stays `None`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MealEntry {
    pub id: String,
    pub slot: MealSlot,
    pub food: Food,
    pub grams: f64,
    pub nutrients: Nutrients,
}

/// Daily targets set by the user. `None` = no target.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct NutritionTargets {
    pub kcal: Option<f64>,
    pub protein_g: Option<f64>,
    pub fat_g: Option<f64>,
    pub carbs_g: Option<f64>,
}

/// Sum over a day. `*_missing` counts entries whose food lacks that value, so the UI can say
/// "at least" instead of pretending unknown is 0.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct DayTotals {
    pub kcal: f64,
    pub protein: f64,
    pub fat: f64,
    pub carbs: f64,
    pub kcal_missing: u32,
    pub macros_missing: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NutritionDay {
    pub date: NaiveDate,
    pub entries: Vec<MealEntry>,
    pub totals: DayTotals,
    pub targets: NutritionTargets,
}

/// Result of a barcode lookup: from the local cache, freshly fetched, or unknown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarcodeResult {
    pub food: Option<Food>,
    pub from_cache: bool,
    pub barcode: String,
}

// ---------------------------------------------------------------- Finance (M3)

/// ISO 4217 minor-unit exponent. Unknown codes use 2.
pub fn currency_exponent(code: &str) -> u32 {
    match code {
        "JPY" | "KRW" | "ISK" | "CLP" | "VND" | "HUF" | "XOF" | "XAF" | "UGX" | "PYG" => 0,
        "BHD" | "KWD" | "OMR" | "JOD" | "TND" | "LYD" | "IQD" => 3,
        _ => 2,
    }
}

/// Common currencies offered in the picker (any 3-letter code is accepted).
pub const CURRENCIES: [&str; 12] = [
    "EUR", "USD", "GBP", "CHF", "SEK", "NOK", "DKK", "PLN", "CZK", "CAD", "AUD", "JPY",
];

/// `-123456, "EUR"` → `"-1,234.56 EUR"`. Integer maths only.
pub fn format_minor(amount: i64, currency: &str) -> String {
    let exp = currency_exponent(currency);
    let div = 10i64.pow(exp);
    let (sign, a) = if amount < 0 {
        ("-", amount.unsigned_abs())
    } else {
        ("", amount as u64)
    };
    let (whole, frac) = (a / div as u64, a % div as u64);
    let mut w = whole.to_string();
    let mut grouped = String::new();
    while w.len() > 3 {
        let tail = w.split_off(w.len() - 3);
        grouped = format!(",{tail}{grouped}");
    }
    grouped = format!("{w}{grouped}");
    if exp == 0 {
        format!("{sign}{grouped} {currency}")
    } else {
        format!(
            "{sign}{grouped}.{frac:0width$} {currency}",
            width = exp as usize
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    In,
    Out,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "in" => Some(Self::In),
            "out" => Some(Self::Out),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub kind: Direction,
    pub colour: String,
    pub icon: String,
    pub budget_minor: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryInput {
    pub name: String,
    pub kind: Direction,
    pub colour: String,
    pub icon: String,
    pub budget_minor: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxInput {
    pub local_date: NaiveDate,
    /// Always positive; the direction says in or out.
    pub amount_minor: i64,
    pub currency: String,
    pub direction: Direction,
    pub category_id: Option<String>,
    pub payee: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transaction {
    pub id: String,
    pub local_date: NaiveDate,
    pub amount_minor: i64,
    pub currency: String,
    pub direction: Direction,
    pub category_id: Option<String>,
    pub payee: String,
    pub note: String,
    /// "manual" or the importer kind ("csv").
    pub source: String,
    pub import_batch_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryTotal {
    pub category_id: Option<String>,
    pub name: String,
    pub colour: String,
    pub total_minor: i64,
    pub budget_minor: Option<i64>,
}

/// One month in one currency. Amounts in other currencies are never summed in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthSummary {
    /// First day of the month.
    pub month: NaiveDate,
    pub currency: String,
    pub total_in: i64,
    pub total_out: i64,
    pub net: i64,
    /// Spending by category, largest first.
    pub by_category: Vec<CategoryTotal>,
    /// Spending per day of the month (index 0 = the 1st).
    pub daily_out: Vec<i64>,
    pub transactions: Vec<Transaction>,
    /// Other currencies that have transactions this month (shown, not summed).
    pub other_currencies: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateOrder {
    Dmy,
    Mdy,
    Ymd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum AmountColumns {
    /// One signed column. Negative = money out (unless `negative_is_in`).
    Signed { col: usize, negative_is_in: bool },
    /// Separate columns: debit = out, credit = in.
    DebitCredit { debit: usize, credit: usize },
}

/// How to read one bank's CSV. Saved per bank as an import profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvMapping {
    /// Single character: `,` `;` `\t` or `|`.
    pub delimiter: String,
    /// Row index of the header (rows above it are skipped). `None` = no header row.
    pub header_row: Option<usize>,
    pub date_col: usize,
    pub date_order: Option<DateOrder>,
    pub amount: AmountColumns,
    /// `1.234,56` style amounts.
    pub decimal_comma: bool,
    pub payee_col: Option<usize>,
    pub category_col: Option<usize>,
    pub currency: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProfile {
    pub id: String,
    pub name: String,
    pub mapping: CsvMapping,
}

/// What the app guessed about a picked file. The bytes stay in Rust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvSniff {
    pub file_name: String,
    pub encoding: String,
    pub row_count: usize,
    /// First rows, raw cells (for the mapping screen).
    pub head: Vec<Vec<String>>,
    pub suggested: CsvMapping,
    pub profiles: Vec<ImportProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewRow {
    /// 1-based line in the file.
    pub line: usize,
    pub local_date: Option<NaiveDate>,
    /// Signed: negative = out.
    pub amount_minor: Option<i64>,
    pub payee: String,
    pub category: Option<String>,
    pub error: Option<String>,
    pub duplicate: bool,
    /// Raw cells, shown for rows that didn't parse.
    pub raw: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPreview {
    /// First 20 rows plus every row with an error (never silently dropped).
    pub rows: Vec<PreviewRow>,
    pub total: usize,
    pub ok: usize,
    pub errors: usize,
    pub duplicates: usize,
    /// Date orders under which every date in the file parses.
    pub date_orders: Vec<DateOrder>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportResult {
    pub batch_id: String,
    pub added: usize,
    pub duplicates: usize,
    pub errors: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportBatch {
    pub id: String,
    pub kind: String,
    pub source_filename: String,
    pub profile: String,
    pub created_at: String,
    pub added: usize,
    pub undone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryRule {
    pub id: String,
    /// Case-insensitive "description contains".
    pub pattern: String,
    pub category_id: String,
}

// ---------------------------------------------------------------- workouts (M4)

/// A row in the exercise list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExerciseSummary {
    pub id: String,
    pub name: String,
    pub primary: Vec<String>,
    pub equipment: Option<String>,
    pub custom: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Exercise {
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub primary: Vec<String>,
    pub secondary: Vec<String>,
    pub equipment: Option<String>,
    pub category: String,
    pub instructions: String,
    /// free-exercise-db image paths; downloaded only on request (D24).
    pub images: Vec<String>,
    pub source: String,
    pub license: String,
    pub attribution: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExerciseFilter {
    pub q: String,
    pub muscle: Option<String>,
    pub equipment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExerciseInput {
    pub name: String,
    pub primary: Vec<String>,
    pub equipment: Option<String>,
    pub instructions: String,
}

/// Best library match for a pasted exercise name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExerciseMatch {
    pub exercise_id: String,
    pub name: String,
    /// 0..=1; the UI shows it as a percentage. Below 0.75 the UI asks the user to confirm.
    pub score: f64,
}

/// What a program line prescribes. Every field is optional: programs are free text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Prescription {
    pub sets: Option<u32>,
    pub reps_min: Option<u32>,
    pub reps_max: Option<u32>,
    pub duration_s: Option<u32>,
    pub amrap: bool,
    pub to_failure: bool,
    pub load_text: Option<String>,
    pub load_kg: Option<f64>,
    pub load_pct: Option<f64>,
    pub rpe: Option<f64>,
    pub rest_s: Option<u32>,
}

impl Prescription {
    /// "3 × 8–12 @ 80 kg · RPE 8 · rest 90 s".
    pub fn describe(&self) -> String {
        let rx = self;
        let mut parts = Vec::new();
        let reps = match (rx.reps_min, rx.reps_max) {
            (Some(a), Some(b)) if a != b => Some(format!("{a}–{b}")),
            (Some(a), _) => Some(a.to_string()),
            _ => None,
        };
        let work = match (rx.sets, reps, rx.duration_s) {
            (Some(s), Some(r), _) => Some(format!("{s} × {r}")),
            (Some(s), None, Some(d)) => Some(format!("{s} × {}", fmt_secs(d))),
            (None, None, Some(d)) => Some(fmt_secs(d)),
            (Some(s), None, None) => Some(format!("{s} sets")),
            (None, Some(r), _) => Some(format!("{r} reps")),
            _ => None,
        };
        let mut first = work.unwrap_or_default();
        if rx.amrap {
            first = if first.is_empty() {
                "AMRAP".into()
            } else {
                format!("{first} AMRAP").replace(" sets AMRAP", " × AMRAP")
            };
        }
        if rx.to_failure {
            first = if first.is_empty() {
                "to failure".into()
            } else {
                format!("{first}, to failure").replace(" sets, to failure", " × to failure")
            };
        }
        if let Some(l) = &rx.load_text {
            first = format!("{first} @ {l}").trim().to_string();
        }
        if !first.is_empty() {
            parts.push(first);
        }
        if let Some(r) = rx.rpe {
            parts.push(format!("RPE {r}"));
        }
        if let Some(r) = rx.rest_s {
            parts.push(format!("rest {}", fmt_secs(r)));
        }
        parts.join(" · ")
    }
}

/// 45 s, 2 min, 2:30 min.
pub fn fmt_secs(s: u32) -> String {
    if s >= 60 && s.is_multiple_of(60) {
        format!("{} min", s / 60)
    } else if s > 90 {
        format!("{}:{:02} min", s / 60, s % 60)
    } else {
        format!("{s} s")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedItem {
    /// 1-based line in the pasted text.
    pub line: usize,
    pub raw: String,
    pub name: String,
    pub rx: Prescription,
    pub notes: String,
    /// Items sharing a group letter are a superset (A1/A2, "superset with").
    pub superset_group: Option<String>,
    pub matched: Option<ExerciseMatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceLine {
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedDay {
    pub name: String,
    pub items: Vec<ParsedItem>,
    /// Lines the parser could not read. Never dropped: the preview shows them for fixing.
    pub unparsed: Vec<SourceLine>,
    /// A cardio day (from a CARDIO/CONDITIONING section): items are free text, logged by
    /// duration and feel rather than sets.
    #[serde(default)]
    pub cardio: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedProgram {
    pub name: Option<String>,
    pub days: Vec<ParsedDay>,
}

/// The edited preview, sent back to save. Items without `matched` become custom exercises.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgramInput {
    pub name: String,
    pub raw_text: String,
    pub days: Vec<ParsedDay>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgramItem {
    pub id: String,
    pub exercise_id: Option<String>,
    pub exercise_name: String,
    pub rx: Prescription,
    pub notes: String,
    pub superset_group: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgramDay {
    pub id: String,
    pub name: String,
    pub items: Vec<ProgramItem>,
    #[serde(default)]
    pub cardio: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pub id: String,
    pub name: String,
    pub days: Vec<ProgramDay>,
    pub schedule: Option<WorkoutSchedule>,
}

/// How program days land on the calendar. Weekdays are ISO numbers, Monday = 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ScheduleMode {
    /// Fixed weekdays: (weekday, program day id).
    Weekdays { days: Vec<(u8, String)> },
    /// Ordered training weeks from the local start. The optional tail is one-based.
    Sequence {
        weekdays: Vec<u8>,
        order: Vec<String>,
        repeat_from_week: Option<u32>,
    },
    /// Program days in order, one per training weekday, wrapping round.
    Rotate {
        weekdays: Vec<u8>,
        order: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleInput {
    pub program_id: String,
    pub mode: ScheduleMode,
    pub start_date: NaiveDate,
    pub end_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkoutSchedule {
    pub id: String,
    pub program_id: String,
    pub mode: ScheduleMode,
    pub start_date: NaiveDate,
    pub end_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Scheduled,
    InProgress,
    Done,
    Skipped,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::InProgress => "in_progress",
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "scheduled" => Self::Scheduled,
            "in_progress" => Self::InProgress,
            "done" => Self::Done,
            "skipped" => Self::Skipped,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Scheduled => "Scheduled",
            Self::InProgress => "In progress",
            Self::Done => "Done",
            Self::Skipped => "Skipped",
        }
    }
}

pub mod programme;

/// Machine-readable cues from the target frozen at workout start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgrammeGuidance {
    pub check: bool,
    pub rest_s: Option<u32>,
    pub recovery_s: Option<u32>,
    pub include_final_recovery: bool,
}

/// Weeks count from the local programme start, independently of ISO week numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgrammePosition {
    pub week: u32,
    pub template_week: u32,
    pub cycle: u32,
    pub weeks: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgrammeDayPreview {
    pub week: u32,
    pub date: NaiveDate,
    pub name: String,
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgrammeMatch {
    pub name: String,
    pub matched: Option<ExerciseMatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgrammePreview {
    pub instance_id: String,
    pub name: String,
    pub start_date: NaiveDate,
    pub weeks: u32,
    pub repeat_from_week: Option<u32>,
    pub sessions: Vec<ProgrammeDayPreview>,
    pub matches: Vec<ProgrammeMatch>,
    pub existing: bool,
    /// Binds confirmation to the validated source, date, matches and current revision.
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgrammeStatus {
    pub instance_id: String,
    pub name: String,
    pub start_date: NaiveDate,
    pub position: Option<ProgrammePosition>,
    pub repeat_from_week: Option<u32>,
    pub next: Option<ScheduledSession>,
    pub targets: Vec<String>,
}

/// One session on one day. Derived from a schedule unless `id` is set (a stored override:
/// started, moved, skipped, or a one-off).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduledSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub programme: Option<ProgrammePosition>,
    pub id: Option<String>,
    pub schedule_id: Option<String>,
    pub original_date: Option<NaiveDate>,
    pub local_date: NaiveDate,
    pub program_name: String,
    pub day_id: String,
    pub day_name: String,
    pub exercise_count: usize,
    /// A cardio day: items are text plans, logged by duration and feel.
    #[serde(default)]
    pub cardio: bool,
    pub status: SessionStatus,
    pub workout_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SetInput {
    pub weight_kg: Option<f64>,
    pub reps: Option<u32>,
    pub duration_s: Option<u32>,
    pub rpe: Option<f64>,
    pub is_warmup: bool,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkoutSet {
    pub id: String,
    pub set_index: u32,
    pub input: SetInput,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkoutExercise {
    /// Stable item within this programme occurrence, even for repeated exercises.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guidance: Option<ProgrammeGuidance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default)]
    pub primary: Vec<String>,
    #[serde(default)]
    pub secondary: Vec<String>,
    pub exercise_id: String,
    pub name: String,
    pub order: u32,
    /// The program's prescription as text, e.g. "3 × 5 @ 80 kg".
    pub target: String,
    /// "last time: 80 kg × 5", from the most recent finished workout with this exercise.
    pub last_time: Option<String>,
    pub sets: Vec<WorkoutSet>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Feel {
    /// 1..=10 (the Health add-on replaces the brief's 1-5).
    pub score: u8,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersonalRecord {
    pub exercise: String,
    /// "Heaviest", "Best est. 1RM" or "Most reps".
    pub kind: String,
    pub value: String,
}

/// A card: a logged session or an imported activity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkoutSummary {
    pub id: String,
    pub local_date: NaiveDate,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub title: String,
    pub source: String,
    pub activity_type: String,
    pub duration_s: Option<i64>,
    pub volume_kg: f64,
    pub sets_done: u32,
    pub prs: Vec<PersonalRecord>,
    pub feel: Option<u8>,
    pub avg_hr: Option<i64>,
    pub max_hr: Option<i64>,
    pub steps: Option<i64>,
    pub kcal: Option<f64>,
    /// For an imported activity merged into a logged session.
    pub merged_into: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkoutDetail {
    pub summary: WorkoutSummary,
    pub program_day_id: Option<String>,
    pub exercises: Vec<WorkoutExercise>,
    pub feel: Option<Feel>,
    pub note: String,
    /// Imported activities merged into this session (HR/kcal come from them).
    pub merged: Vec<WorkoutSummary>,
    /// For a cardio day: the planned items as text ("20-30 min zone 2 · 2x/week").
    #[serde(default)]
    pub cardio_plan: Vec<String>,
}

/// An imported activity overlapping a logged session. Merging is always the user's choice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeOffer {
    pub activity_id: String,
    pub workout_id: String,
    pub activity_title: String,
    pub overlap_pct: u8,
}

/// The Health tab for one day (docs/ADDON_HEALTH_TODAY.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthDay {
    pub date: NaiveDate,
    pub nutrition: NutritionDay,
    pub sessions: Vec<ScheduledSession>,
    pub activities: Vec<WorkoutSummary>,
    pub steps: Option<i64>,
    pub merge_offers: Vec<MergeOffer>,
    /// Watch figures for the day (metric, value): resting_hr, sleep_score, stress_avg... (D48).
    #[serde(default)]
    pub metrics: Vec<(String, f64)>,
}

/// Exercise media pack state for Settings (sizes are estimates until downloaded).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaStatus {
    pub total: usize,
    pub downloaded: usize,
    pub est_total_bytes: u64,
    pub est_remaining_bytes: u64,
    pub running: bool,
    pub failed: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GbActivity {
    pub start: String,
    pub end: String,
    pub local_date: NaiveDate,
    pub kind: String,
    pub duration_s: i64,
    pub steps: Option<i64>,
    pub avg_hr: Option<i64>,
    pub max_hr: Option<i64>,
    pub kcal: Option<f64>,
    pub duplicate: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GbPreview {
    pub file_name: String,
    pub devices: usize,
    pub sample_tables: Vec<String>,
    /// Tables Pulse doesn't read. Listed, never an error.
    pub other_tables: Vec<String>,
    pub activities: Vec<GbActivity>,
    pub new: usize,
    pub duplicates: usize,
    pub step_days: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GbResult {
    pub batch_id: String,
    pub added: usize,
    pub duplicates: usize,
    pub step_days: usize,
    pub other_tables: Vec<String>,
    /// Daily health values (sleep, stress, resting HR...) added or changed (D48).
    #[serde(default)]
    pub health_days: usize,
}

#[cfg(test)]
mod money_tests {
    use super::*;

    #[test]
    fn formats_minor_units() {
        assert_eq!(format_minor(123456, "EUR"), "1,234.56 EUR");
        assert_eq!(format_minor(-5, "USD"), "-0.05 USD");
        assert_eq!(format_minor(0, "GBP"), "0.00 GBP");
        assert_eq!(format_minor(1234567, "JPY"), "1,234,567 JPY");
        assert_eq!(format_minor(1500, "BHD"), "1.500 BHD");
        assert_eq!(
            format_minor(i64::MIN, "EUR"),
            "-92,233,720,368,547,758.08 EUR"
        );
    }
}

// ---------------------------------------------------------------- calendar (M5)

/// Nextcloud/CalDAV settings as the UI sees them. The password itself never leaves Rust.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CaldavSettings {
    pub url: String,
    pub username: String,
    pub has_password: bool,
    pub has_ca: bool,
}

/// What the settings form sends. `password: None` keeps the stored one.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CaldavInput {
    pub url: String,
    pub username: String,
    pub password: Option<String>,
    /// `Some("")` removes the custom CA; `None` keeps it.
    pub ca_pem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalendarInfo {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub enabled: bool,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EventItem {
    pub id: String,
    pub calendar_id: String,
    pub calendar_name: String,
    pub color: Option<String>,
    pub summary: String,
    pub location: String,
    pub all_day: bool,
    /// Local dates (inclusive) this occurrence covers.
    pub first_day: String,
    pub last_day: String,
    /// Local wall-clock "HH:MM" (empty for all-day).
    pub start_hm: String,
    pub end_hm: String,
    pub start_utc: String,
    /// Recurring events are read-only in v1.
    pub recurring: bool,
    /// Waiting to be sent to the server.
    pub pending: bool,
}

/// The event editor's fields. Times are local wall-clock "HH:MM"; dates "YYYY-MM-DD".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EventInput {
    pub calendar_id: String,
    pub summary: String,
    pub location: String,
    pub all_day: bool,
    pub start_date: String,
    pub start_time: String,
    pub end_date: String,
    pub end_time: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventDetail {
    pub id: String,
    pub input: EventInput,
    pub recurring: bool,
    pub pending: bool,
    pub calendar_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncConflict {
    pub summary: String,
    /// "phone" or "server": whose version was kept.
    pub kept: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncRun {
    pub id: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    /// running | ok | offline | error | partial
    pub status: String,
    pub error: Option<String>,
    pub pushed: u32,
    pub pulled: u32,
    pub removed: u32,
    pub conflicts: Vec<SyncConflict>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncStatus {
    pub configured: bool,
    /// Server and username are saved but the app password isn't (after a restore, a wipe or
    /// on a new phone). The UI asks for it instead of offering setup.
    #[serde(default)]
    pub needs_password: bool,
    /// Last run that reached the server.
    pub last_ok_at: Option<String>,
    pub last: Option<SyncRun>,
    pub pending: u32,
}

// ---------------------------------------------------------------- insights (M5)

/// A rule-based insight. Structured; the UI words it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Insight {
    /// Workouts finished this week (Mon–Sun) vs sessions planned for it.
    Workouts { done: u32, planned: u32 },
    /// Days in the last 7 (before today) with food logged and protein under target.
    ProteinUnder {
        days_under: u32,
        days_logged: u32,
        target_g: f64,
    },
    /// A category at or over 80% of its monthly budget.
    Budget {
        category: String,
        spent_minor: i64,
        budget_minor: i64,
        currency: String,
        days_left: u32,
    },
    /// The habit with the longest current streak.
    Streak {
        habit: String,
        current: u32,
        unit: StreakUnit,
    },
}

impl Insight {
    /// The sentence shown in the app and on widgets.
    pub fn text(&self) -> String {
        match self {
            Insight::Workouts { done, planned } if *planned > 0 => {
                format!("{done} of {planned} planned workouts done this week.")
            }
            Insight::Workouts { done, .. } => format!(
                "{done} workout{} logged this week.",
                if *done == 1 { "" } else { "s" }
            ),
            Insight::ProteinUnder {
                days_under,
                days_logged,
                target_g,
            } => format!(
                "Protein was under your {target_g:.0} g target on {days_under} of the last {days_logged} days you logged."
            ),
            Insight::Budget {
                category,
                spent_minor,
                budget_minor,
                currency,
                days_left,
            } => format!(
                "{category}: {} of {} spent, {days_left} day{} left this month.",
                format_minor(*spent_minor, currency),
                format_minor(*budget_minor, currency),
                if *days_left == 1 { "" } else { "s" }
            ),
            Insight::Streak {
                habit,
                current,
                unit,
            } => {
                let u = match (unit, *current == 1) {
                    (StreakUnit::Days, true) => "day",
                    (StreakUnit::Days, false) => "days",
                    (StreakUnit::Weeks, true) => "week",
                    (StreakUnit::Weeks, false) => "weeks",
                    (StreakUnit::Months, true) => "month",
                    (StreakUnit::Months, false) => "months",
                };
                format!("{habit}: {current} {u} in a row. Keep it going.")
            }
        }
    }

    /// The same, without amounts, for a widget with privacy on.
    pub fn private_text(&self) -> String {
        match self {
            Insight::Budget { category, .. } => format!("{category} is close to or over budget."),
            _ => self.text(),
        }
    }
}

// ---------------------------------------------------------------- settings and data (M6)

/// What a backup file holds, shown before a restore is confirmed. Counts are live rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInfo {
    pub schema_version: u32,
    /// Time of the newest change in the backup (UTC ISO-8601), if any.
    pub last_change: Option<String>,
    pub habits: u32,
    pub notes: u32,
    pub transactions: u32,
    pub workouts: u32,
    pub events: u32,
}

/// Settings → Data: whether the database is empty, and whether it holds demo data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataState {
    pub empty: bool,
    pub demo: bool,
}

// ---------------------------------------------------------------- Wren chat (phase 2, W1)

/// What Wren is doing, as the chat stream reports it. The UI maps it to a sprite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WrenMood {
    Thinking,
    Reading,
    Searching,
    Remembering,
    Talking,
    Happy,
    Asking,
}

/// A card in the chat with buttons. Tapping a button sends its label as the user's reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionCard {
    pub title: String,
    pub body: String,
    pub actions: Vec<String>,
}

/// One event of a streamed Wren reply, in order: moods and text deltas, then optional
/// card and quick replies, then `Done` (or `Error`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatEvent {
    Mood { mood: WrenMood },
    Delta { text: String },
    Card { card: ActionCard },
    Replies { options: Vec<String> },
    Done,
    Error { message: String },
}

/// One row on the phone ↔ hub sync wire: the row's current state, column by column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncRow {
    pub entity: String,
    pub id: String,
    /// Who made the change (`ui`, `import`, `caldav` or `wren`).
    pub source: String,
    pub row: serde_json::Map<String, serde_json::Value>,
}

/// A batch of local changes after a cursor. `upto` is the next cursor; `more` means call again.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncBatch {
    pub rows: Vec<SyncRow>,
    pub upto: i64,
    pub more: bool,
}

/// What applying a batch did. `kept` are local rows that beat incoming ones, so the sender
/// can take them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ApplyReport {
    pub applied: u32,
    pub merged: u32,
    pub conflicts: u32,
    pub kept: Vec<SyncRow>,
}

/// One entry of the sync conflict log: the same row changed on both sides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncConflictEntry {
    pub id: String,
    pub entity: String,
    pub entity_id: String,
    pub reason: String,
    pub kept: serde_json::Value,
    pub lost: serde_json::Value,
    pub at: String,
}

/// Phone → hub: exchange a one-time pairing code for a device token.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct PairRequest {
    pub code: String,
    pub device_name: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct PairReply {
    pub device_id: String,
    pub token: String,
    pub hub_db_id: String,
}

/// Phone → hub: local rows. `since` is the hub cursor the phone has pulled up to, so the hub can
/// tell which of its own changes the phone hasn't seen (conflicts).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushRequest {
    pub rows: Vec<SyncRow>,
    pub since: i64,
}

/// `kept`: hub rows that beat pushed ones; the phone applies them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushReply {
    pub hub_db_id: String,
    pub kept: Vec<SyncRow>,
    pub conflicts: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullReply {
    pub hub_db_id: String,
    pub batch: SyncBatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubHealth {
    pub hub_db_id: String,
    /// The hub's database schema version. Sync needs both sides on the same one.
    #[serde(default)]
    pub schema: u32,
}

/// Shown in the app: "Wren offline · last synced …".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HubStatus {
    pub paired: bool,
    pub online: bool,
    pub last_ok_at: Option<String>,
    pub last_error: Option<String>,
    pub conflicts: u32,
    /// Items changed on this phone that the hub hasn't had yet.
    #[serde(default)]
    pub queued: u32,
    /// The last error can only be fixed by pairing again.
    #[serde(default)]
    pub needs_pairing: bool,
}

/// A message from Wren to the phone (W4 transport). `kind` picks the notification channel:
/// "checkin" or "reminder". The id is the hub's, and doubles as the notification id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WrenMessage {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub created_at: String,
    /// Only on an approval notification. Additive: old apps ignore these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    /// plan, hermes_approval or hermes_clarify.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    /// The exact text the notification must show, unshortened when `approvable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_text: Option<String>,
    /// SHA-256 (hex) of `card_text`; the answer sends it back and the hub compares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// The hub's verdict: the whole card fits in the notification, so Approve may be offered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approvable: bool,
}

/// The phone's answer to a message: "done", "not_yet", "snooze" or "reply" (with `text`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WrenAnswer {
    pub action: String,
    #[serde(default)]
    pub text: Option<String>,
}

/// What a chat surface shows for an approval: a Wren fix plan, or a question Hermes is asking.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalCard {
    pub id: String,
    /// "plan", "hermes_approval" or "hermes_clarify".
    pub kind: String,
    pub host: Option<String>,
    pub summary: String,
    /// Exact text of each step, as it will run.
    pub steps: Vec<String>,
    /// Parallel to `steps`: true for a free-form command (a plan's Shell step, Hermes's own
    /// command). Missing or the wrong length: treat every step as free-form.
    #[serde(default)]
    pub shell_steps: Vec<bool>,
    pub risk: Option<String>,
    pub undo: Option<String>,
    /// pending, approved, denied, detail, expired, running, done or failed.
    pub state: String,
    pub answer_text: Option<String>,
    pub result: Option<String>,
    /// The hub ran this plan itself (routine, read-only), no owner tap: `answered_by` was "auto".
    #[serde(default)]
    pub auto: bool,
}

/// The conversation every older client means: the one Pulse and Vela have always shared.
pub const MAIN: &str = "main";

fn main_id() -> String {
    MAIN.into()
}

/// One thread with Wren. `kind`: chat, cron or background (the hub makes the last two).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    /// UUIDv7, or [`MAIN`].
    pub id: String,
    /// Empty until someone names it. Untrusted text.
    pub title: String,
    pub kind: String,
    /// None: Wren's default.
    pub model: Option<String>,
    pub provider: Option<String>,
    pub effort: Option<String>,
    pub pinned_at: Option<String>,
    pub last_entry_at: Option<String>,
    pub created_at: String,
}

/// `POST /v1/conversations`. Everything is optional.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConversationNew {
    pub title: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub effort: Option<String>,
}

/// `PATCH /v1/conversations/{id}`: a missing field stays as it is; an empty `model`, `provider`
/// or `effort` goes back to Wren's default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConversationPatch {
    pub title: Option<String>,
    pub pinned: Option<bool>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub effort: Option<String>,
}

/// Something Wren did while answering. `state`: running, done or failed. All text is untrusted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    /// What it was called with, short.
    pub preview: String,
    pub state: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    /// What came back, short.
    pub result: Option<String>,
}

/// A file in the chat. `direction`: in (from the owner) or out (from Wren). The bytes are at
/// `GET /v1/chat/files/{id}`. `name` and `mime` are untrusted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatFile {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub bytes: i64,
    pub direction: String,
}

/// `POST /v1/chat/send`. The old body `{"text": ...}` is a plain message to [`MAIN`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SendRequest {
    #[serde(default = "main_id")]
    pub conversation_id: String,
    pub text: String,
    /// Files uploaded before, see `POST /v1/chat/files`.
    #[serde(default)]
    pub file_ids: Vec<String>,
    /// None: the conversation's own.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Tools the owner switched on for this message, e.g. `web_search`.
    #[serde(default)]
    pub tool_hints: Vec<String>,
}

impl SendRequest {
    /// Just text, with the conversation's own settings.
    pub fn new(conversation_id: &str, text: &str) -> Self {
        Self {
            conversation_id: conversation_id.into(),
            text: text.into(),
            file_ids: vec![],
            model: None,
            provider: None,
            effort: None,
            tool_hints: vec![],
        }
    }
}

/// `POST /v1/chat/regenerate`: answers the owner's last message again. With `text`, that message
/// is replaced first (edit).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegenerateRequest {
    #[serde(default = "main_id")]
    pub conversation_id: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// A model Wren can answer with, from `GET /v1/chat/models`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatModel {
    pub id: String,
    pub name: String,
    pub provider: String,
    /// Effort levels it takes; empty if none.
    #[serde(default)]
    pub efforts: Vec<String>,
    /// Used when nothing is picked.
    #[serde(default)]
    pub default: bool,
}

/// An AI provider connected to the hub. `key` only travels towards the hub; an empty `model`
/// removes the provider. No Debug: it holds a secret.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct CloudProvider {
    /// "openai", "claude", "gemini" or "custom" (any OpenAI-compatible server).
    pub vendor: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub key: String,
    /// Custom servers only.
    #[serde(default)]
    pub url: String,
}

/// One search result. `entry_id` is None when the conversation's title matched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatHit {
    pub conversation_id: String,
    pub title: String,
    pub entry_id: Option<i64>,
    pub role: Option<String>,
    /// Plain text around the match. Untrusted.
    pub snippet: String,
    pub created_at: String,
}

/// What the phone's voice input reports while it listens (`voice_listen`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VoiceEvent {
    /// Loudness 0 to 1.
    Level {
        value: f32,
    },
    /// Recording ended; waiting for the words.
    Transcribing,
    Text {
        text: String,
    },
    Error {
        message: String,
    },
    /// Nothing more comes.
    Done,
}

/// One line of a Wren conversation. `role`: owner, wren, card, error or system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatEntry {
    pub id: i64,
    pub role: String,
    pub text: String,
    pub done: bool,
    pub card: Option<ApprovalCard>,
    pub created_at: String,
    #[serde(default = "main_id")]
    pub conversation_id: String,
    /// In the order they started.
    #[serde(default)]
    pub tools: Vec<ToolCall>,
    #[serde(default)]
    pub files: Vec<ChatFile>,
    /// The model that wrote this reply, if known.
    #[serde(default)]
    pub model: Option<String>,
}

/// Live chat feed item: a whole entry, more text for a streaming one, or (stream v2) a change
/// to a tool call, a conversation, or what exists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // shortcut: unboxed so Entry(entry) stays simple; box if deltas get hot
pub enum ChatLive {
    Entry(ChatEntry),
    Delta {
        id: i64,
        text: String,
        #[serde(default = "main_id")]
        conversation_id: String,
    },
    /// A tool call of entry `entry_id` started or changed; replace it by `call_id`.
    Tool {
        conversation_id: String,
        entry_id: i64,
        tool: ToolCall,
    },
    /// A conversation was made or changed. Not a tuple: its own `kind` would clash with the tag.
    Conversation {
        conversation: Conversation,
    },
    /// These entries are gone; no ids means the whole conversation is.
    Removed {
        conversation_id: String,
        ids: Vec<i64>,
    },
}

#[cfg(test)]
mod chat_tests {
    use super::*;

    #[test]
    fn old_shapes_still_read_and_new_events_round_trip() {
        let r: SendRequest = serde_json::from_str(r#"{"text":"hi"}"#).unwrap();
        assert_eq!(r, SendRequest::new(MAIN, "hi"));
        let e: ChatEntry = serde_json::from_str(
            r#"{"id":1,"role":"owner","text":"hi","done":true,"card":null,"created_at":"t"}"#,
        )
        .unwrap();
        assert_eq!((e.conversation_id.as_str(), e.tools.len()), (MAIN, 0));
        // The conversation has a `kind` of its own next to the enum's tag.
        let ev = ChatLive::Conversation {
            conversation: Conversation {
                id: "c".into(),
                title: "Jobs".into(),
                kind: "cron".into(),
                model: None,
                provider: None,
                effort: None,
                pinned_at: None,
                last_entry_at: None,
                created_at: "t".into(),
            },
        };
        let j = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<ChatLive>(&j).unwrap(), ev);
    }
}

/// One headline of the daily briefing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsItem {
    pub topic: String,
    pub title: String,
    pub link: String,
    pub published: Option<String>,
}

/// The finance server the hub imports from. The token only ever travels to the hub.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinanceServer {
    /// Empty: the hub's own default.
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
    /// The last import's one-line result (counts only).
    #[serde(default)]
    pub status: String,
}

// These types cross IPC and HTTP boundaries. Retain Debug for callers and
// assertions without accidentally logging credentials or private endpoints.
macro_rules! private_debug {
    ($($name:ident),+ $(,)?) => {$(
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }
    )+};
}
private_debug!(CaldavInput, FinanceServer, PairRequest, PairReply);

#[test]
fn credential_debug_output_is_redacted() {
    let secret = "test-only-private-value";
    let cal = CaldavInput {
        password: Some(secret.into()),
        ..Default::default()
    };
    let server = FinanceServer {
        token: secret.into(),
        ..Default::default()
    };
    let request = PairRequest {
        code: secret.into(),
        device_name: secret.into(),
    };
    let reply = PairReply {
        token: secret.into(),
        device_id: secret.into(),
        hub_db_id: secret.into(),
    };
    let printed = format!("{cal:?}{server:#?}{request:?}{reply:#?}");
    assert!(!printed.contains(secret));
    assert_eq!(serde_json::to_value(&reply).unwrap()["token"], secret);
}
