//! Gadgetbridge database import (brief §9.5, D27).
//!
//! The export is a greenDAO SQLite file. Tables differ by device and version, so everything is
//! found by introspection:
//! - activities: `BASE_ACTIVITY_SUMMARY` (START_TIME / END_TIME in **milliseconds**);
//! - samples: any `*_SAMPLE` table with `TIMESTAMP` + `DEVICE_ID` and `STEPS` and/or `HEART_RATE`.
//!   Activity-sample timestamps are **seconds**; newer time-sample tables use milliseconds, so the
//!   unit is detected per table from the values.
//!
//! Steps and heart rate for an activity come from samples inside its window. Impossible heart
//! rates (0, 255, negatives: "no reading" markers) are ignored. The import is idempotent by
//! `external_key` = hashed device identifier + start time; the identifier (a Bluetooth address)
//! is never stored or logged in clear.

use crate::db::{Op, log_change, new_id, now_utc};
use crate::{Db, Error, Source};
use chrono::{DateTime, NaiveDate};
use pulse_types::{GbActivity, GbPreview, GbResult};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";
const MAX_DB_BYTES: u64 = 1024 * 1024 * 1024;
const HR_MIN: i64 = 25;
const HR_MAX: i64 = 230;

/// Gadgetbridge `ActivityKind` codes (model/ActivityKind.java) for the common ones.
fn kind_name(code: i64) -> &'static str {
    match code {
        0x10 => "Run",
        0x20 => "Walk",
        0x40 | 0x400 | 0x0400_000a => "Swim",
        0x80 => "Ride",
        0x100 => "Treadmill",
        0x200 => "Exercise",
        0x800 => "Indoor ride",
        0x1000 => "Elliptical",
        0x2000 => "Jump rope",
        0x4000 => "Yoga",
        0x8000 => "Football",
        0x10000 | 0x0400_0016 => "Rowing",
        0x40000 => "Basketball",
        0x80000 | 0x0400_000d => "Table tennis",
        0x100000 => "Badminton",
        0x200000 => "Strength training",
        0x400000 => "Hike",
        0x800000 => "Climb",
        0x0400_0001 => "Indoor run",
        0x0400_0009 => "Pilates",
        0x0400_000b => "Tennis",
        0x0400_0010 => "Cardio",
        0x0400_0012 => "Indoor walk",
        0x0400_0014 => "Ski",
        _ => "Activity",
    }
}

fn fnv1a64(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
    })
}

/// Turns a picked file (a database or a zip export, already copied to `src`) into a database
/// path. A zip is streamed entry-to-file into `work_dir`, never loaded into memory: real exports
/// can be hundreds of MB.
pub fn prepare(src: &Path, work_dir: &Path) -> Result<std::path::PathBuf, Error> {
    let bad = || Error::Invalid("That file isn't a Gadgetbridge database or export zip.".into());
    let mut head = [0u8; 16];
    let mut f = std::fs::File::open(src).map_err(|_| bad())?;
    let n = f.read(&mut head).map_err(|_| bad())?;
    if looks_like_sqlite(&head[..n]) {
        return Ok(src.to_path_buf());
    }
    if !head[..n].starts_with(b"PK\x03\x04") {
        return Err(bad());
    }
    let unreadable = || Error::Invalid("That zip file can't be read.".into());
    let mut z = zip::ZipArchive::new(std::fs::File::open(src).map_err(|_| bad())?)
        .map_err(|_| unreadable())?;
    let name = z
        .file_names()
        .filter_map(|n| n.ok().map(|n| n.into_owned()))
        .find(|n| {
            n == "Gadgetbridge"
                || n.ends_with("/Gadgetbridge")
                || n.ends_with("database/Gadgetbridge.db")
        })
        .ok_or_else(|| Error::Invalid("No Gadgetbridge database in that zip.".into()))?;
    let entry = z.by_name(&name).map_err(|_| unreadable())?;
    if entry.size() > MAX_DB_BYTES {
        return Err(Error::Invalid("The database is larger than 1 GB.".into()));
    }
    let dest = work_dir.join("gadgetbridge-from-zip.db");
    let mut out = std::fs::File::create(&dest).map_err(|_| unreadable())?;
    std::io::copy(&mut entry.take(MAX_DB_BYTES), &mut out).map_err(|_| unreadable())?;
    Ok(dest)
}

pub fn looks_like_sqlite(bytes: &[u8]) -> bool {
    bytes.starts_with(SQLITE_MAGIC)
}

/// GarminWorkoutParser exports only nonempty columns. Never infer an exercise from HR.
/// A missing or unfamiliar table still leaves the rest of the activity usable.
fn garmin_sets(summary: &serde_json::Value) -> Vec<(String, pulse_types::SetInput)> {
    let Some(header) = summary["sets_header"]["columns"].as_array() else {
        return vec![];
    };
    let col = |key: &str| header.iter().position(|v| v["value"] == key);
    let Some(name) = col("activity_type_exercise") else {
        return vec![];
    };
    let reps = col("workout_set_reps");
    let weight = col("menuitem_weight");
    let time = col("activity_detail_duration_label");
    let mut out = vec![];
    for i in 1..=512 {
        let Some(row) = summary.get(format!("set_{i}")) else {
            break;
        };
        let Some(c) = row["columns"]
            .as_array()
            .filter(|v| v.len() == header.len())
        else {
            continue;
        };
        let Some(ex) = c[name]["value"]
            .as_str()
            .map(str::trim)
            .filter(|n| !n.is_empty() && n.len() <= 160)
        else {
            continue;
        };
        let number = |index: Option<usize>| {
            let v = &c[index?]["value"];
            v.as_f64()
                .or_else(|| v.as_str()?.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v >= 0.)
        };
        let reps = number(reps)
            .filter(|r| r.fract() == 0. && *r <= 1000.)
            .map(|r| r as u32);
        let duration_s = number(time).filter(|t| *t <= 86400.).map(|t| t as u32);
        let weight_kg = weight
            .filter(|&j| c[j]["unit"] == "unit_kg")
            .and_then(|_| number(weight));
        let input = pulse_types::SetInput {
            reps,
            duration_s,
            weight_kg,
            done: true,
            ..Default::default()
        };
        if crate::workouts::validate_set(&input).is_ok() && (reps.is_some() || duration_s.is_some())
        {
            out.push((ex.to_string(), input));
        }
    }
    out
}

/// One activity read from the file, before dedupe.
#[derive(Debug, Clone, PartialEq)]
pub struct GbRaw {
    pub external_key: String,
    pub sets: Vec<(String, pulse_types::SetInput)>,
    pub start_ms: i64,
    pub end_ms: i64,
    pub local_date: NaiveDate,
    pub kind: String,
    pub steps: Option<i64>,
    pub avg_hr: Option<i64>,
    pub max_hr: Option<i64>,
    pub kcal: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct GbData {
    pub activities: Vec<GbRaw>,
    pub daily_steps: Vec<(NaiveDate, i64)>,
    pub devices: usize,
    pub sample_tables: Vec<String>,
    pub other_tables: Vec<String>,
    /// (local date, metric, value): daily health figures (D48).
    pub health: Vec<(NaiveDate, String, f64)>,
}

struct SampleTable {
    name: String,
    steps: bool,
    hr: bool,
    /// 1 for seconds, 1000 for milliseconds.
    per_sec: i64,
}

fn columns(c: &Connection, table: &str) -> Result<Vec<String>, Error> {
    let mut st = c.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let v = st
        .query_map([table], |r| r.get::<_, String>(0))?
        .map(|r| r.map(|s| s.to_uppercase()))
        .collect::<Result<_, _>>()?;
    Ok(v)
}

fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Value of a summary entry: `{"steps": {"value": 1234, "unit": "steps"}}` or a bare number.
fn summary_num(v: &serde_json::Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| {
        let x = &v[*k];
        x["value"]
            .as_f64()
            .or_else(|| x.as_f64())
            .filter(|n| n.is_finite() && *n >= 0.0)
    })
}

/// Reads activities and daily steps. `utc_offset_s` turns timestamps into local dates.
/// shortcut: one UTC offset (today's) for every sample, so a date can be off near midnight across a
/// DST change; upgrade to per-timestamp zone rules if that shows up in practice.
pub fn read(path: &Path, utc_offset_s: i32) -> Result<GbData, Error> {
    // `immutable=1`: the file is a private copy, and a WAL-mode copy without its -wal/-shm files
    // would otherwise fail to open read-only.
    let uri = format!(
        "file:{}?immutable=1",
        path.to_string_lossy()
            .replace('\\', "/")
            .replace('?', "%3f")
            .replace('#', "%23")
    );
    let c = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|_| Error::Invalid("That file isn't a database Pulse can open.".into()))?;
    // The file comes from another app's folder: its schema may hold views or triggers, so none
    // of them may run functions with side effects.
    c.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA,
        false,
    )?;
    c.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
        .map_err(|_| Error::Invalid("That file isn't a database Pulse can open.".into()))?;
    let mut data = GbData::default();
    let mut used = vec!["DEVICE".to_string(), "BASE_ACTIVITY_SUMMARY".to_string()];

    // Devices: _id → hashed identifier.
    let mut device_key: BTreeMap<i64, String> = BTreeMap::new();
    if tables.iter().any(|t| t == "DEVICE")
        && columns(&c, "DEVICE")?.iter().any(|x| x == "IDENTIFIER")
    {
        let mut st = c.prepare("SELECT _id, IDENTIFIER FROM DEVICE")?;
        for row in st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (id, ident) = row?;
            device_key.insert(id, format!("{:016x}", fnv1a64(&ident.to_uppercase())));
        }
    }
    data.devices = device_key.len();

    // Sample tables, by columns.
    let mut samples = Vec::new();
    for t in tables
        .iter()
        .filter(|t| t.to_uppercase().ends_with("SAMPLE"))
    {
        let cols = columns(&c, t)?;
        let has = |n: &str| cols.iter().any(|x| x == n);
        if !(has("TIMESTAMP") && has("DEVICE_ID") && (has("STEPS") || has("HEART_RATE"))) {
            continue;
        }
        let max_ts: Option<i64> = c.query_row(
            &format!("SELECT max(TIMESTAMP) FROM {}", ident(t)),
            [],
            |r| r.get(0),
        )?;
        let per_sec = if max_ts.is_some_and(|m| m > 100_000_000_000) {
            1000
        } else {
            1
        };
        // Resting and sleep tables hold heart rates too; they would skew workout averages.
        let up = t.to_uppercase();
        let hr = has("HEART_RATE") && !up.contains("RESTING") && !up.contains("SLEEP");
        if !has("STEPS") && !hr {
            continue;
        }
        samples.push(SampleTable {
            name: t.clone(),
            steps: has("STEPS"),
            hr,
            per_sec,
        });
        used.push(t.clone());
    }
    data.sample_tables = samples.iter().map(|s| s.name.clone()).collect();
    data.other_tables = tables
        .iter()
        .filter(|t| !used.contains(t) && !t.starts_with("android_"))
        .cloned()
        .collect();

    let local_date = |ms: i64| -> NaiveDate {
        DateTime::from_timestamp((ms / 1000) + utc_offset_s as i64, 0)
            .map_or(NaiveDate::MIN, |d| d.date_naive())
    };

    // Activities.
    if tables.iter().any(|t| t == "BASE_ACTIVITY_SUMMARY") {
        let cols = columns(&c, "BASE_ACTIVITY_SUMMARY")?;
        let has = |n: &str| cols.iter().any(|x| x == n);
        if has("START_TIME") && has("END_TIME") {
            let sql = format!(
                "SELECT START_TIME, END_TIME, {}, {}, {} FROM BASE_ACTIVITY_SUMMARY ORDER BY START_TIME",
                if has("ACTIVITY_KIND") {
                    "ACTIVITY_KIND"
                } else {
                    "0"
                },
                if has("DEVICE_ID") { "DEVICE_ID" } else { "0" },
                if has("SUMMARY_DATA") {
                    "SUMMARY_DATA"
                } else {
                    "NULL"
                },
            );
            let rows: Vec<(i64, i64, i64, i64, Option<String>)> = c
                .prepare(&sql)?
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<Result<_, _>>()?;
            for (start_ms, end_ms, kind, dev, summary) in rows {
                if end_ms <= start_ms {
                    continue;
                }
                let dev_key = device_key
                    .get(&dev)
                    .cloned()
                    .unwrap_or_else(|| format!("{:016x}", fnv1a64(&format!("device-{dev}"))));
                let (mut steps, mut hr_sum, mut hr_n, mut hr_max) =
                    (None::<i64>, 0i64, 0i64, None::<i64>);
                for s in &samples {
                    let (a, b) = (start_ms / 1000 * s.per_sec, end_ms / 1000 * s.per_sec);
                    let t = ident(&s.name);
                    if s.steps {
                        let v: Option<i64> = c.query_row(
                            &format!("SELECT sum(STEPS) FROM {t} WHERE DEVICE_ID = ?1 AND TIMESTAMP >= ?2 AND TIMESTAMP < ?3 AND STEPS > 0"),
                            params![dev, a, b],
                            |r| r.get(0),
                        )?;
                        if let Some(v) = v {
                            steps = Some(steps.map_or(v, |x| x.max(v)));
                        }
                    }
                    if s.hr {
                        let (sum, n, mx): (Option<i64>, i64, Option<i64>) = c.query_row(
                            &format!(
                                "SELECT sum(HEART_RATE), count(HEART_RATE), max(HEART_RATE) FROM {t}
                                 WHERE DEVICE_ID = ?1 AND TIMESTAMP >= ?2 AND TIMESTAMP < ?3 AND HEART_RATE BETWEEN ?4 AND ?5"
                            ),
                            params![dev, a, b, HR_MIN, HR_MAX],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )?;
                        hr_sum += sum.unwrap_or(0);
                        hr_n += n;
                        hr_max = hr_max.max(mx);
                    }
                }
                let json: serde_json::Value = summary
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                let kcal = summary_num(&json, &["caloriesBurnt", "active_calories", "calories"]);
                let avg_hr = if hr_n > 0 {
                    Some((hr_sum as f64 / hr_n as f64).round() as i64)
                } else {
                    summary_num(&json, &["averageHR"]).map(|v| v.round() as i64)
                };
                let max_hr =
                    hr_max.or_else(|| summary_num(&json, &["maxHR"]).map(|v| v.round() as i64));
                let steps =
                    steps.or_else(|| summary_num(&json, &["steps"]).map(|v| v.round() as i64));
                data.activities.push(GbRaw {
                    sets: garmin_sets(&json),
                    external_key: format!("gb:{dev_key}:{start_ms}"),
                    start_ms,
                    end_ms,
                    local_date: local_date(start_ms),
                    kind: kind_name(kind).to_string(),
                    steps,
                    avg_hr,
                    max_hr,
                    kcal,
                });
            }
        }
    }

    // Daily steps: per table, then the larger total per day (tables can overlap for one device).
    let mut days: BTreeMap<NaiveDate, i64> = BTreeMap::new();
    for s in samples.iter().filter(|s| s.steps) {
        let sql = format!(
            "SELECT (TIMESTAMP / ?1 + ?2) / 86400 AS d, sum(STEPS) FROM {} WHERE STEPS > 0 GROUP BY d",
            ident(&s.name)
        );
        let rows: Vec<(i64, i64)> = c
            .prepare(&sql)?
            .query_map(params![s.per_sec, utc_offset_s], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        for (d, n) in rows {
            if let Some(date) = DateTime::from_timestamp(d * 86400, 0).map(|x| x.date_naive()) {
                let e = days.entry(date).or_insert(0);
                *e = (*e).max(n);
            }
        }
    }
    data.daily_steps = days.into_iter().collect();
    data.health = health(&c, &tables, utc_offset_s)?;
    for t in HEALTH_TABLES
        .iter()
        .map(|h| h.0)
        .chain(["GARMIN_SLEEP_STAGE_SAMPLE"])
    {
        if tables.iter().any(|x| x == t) && !used.iter().any(|u| u == t) {
            used.push(t.to_string());
        }
    }
    data.other_tables.retain(|t| !used.contains(t));
    Ok(data)
}

/// Daily figures from Garmin tables (Gadgetbridge schema): (table, column, aggregate, metric,
/// valid range). Values outside the range are "no reading" markers and skipped.
/// (table, column, aggregate, metric, valid range).
type HealthSource = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    (f64, f64),
);
const HEALTH_TABLES: &[HealthSource] = &[
    (
        "GARMIN_HEART_RATE_RESTING_SAMPLE",
        "HEART_RATE",
        "avg",
        "resting_hr",
        (25.0, 150.0),
    ),
    (
        "GARMIN_STRESS_SAMPLE",
        "STRESS",
        "avg",
        "stress_avg",
        (0.0, 100.0),
    ),
    (
        "GARMIN_BODY_ENERGY_SAMPLE",
        "ENERGY",
        "max",
        "body_battery_high",
        (0.0, 100.0),
    ),
    (
        "GARMIN_BODY_ENERGY_SAMPLE",
        "ENERGY",
        "min",
        "body_battery_low",
        (0.0, 100.0),
    ),
    (
        "GARMIN_SPO2_SAMPLE",
        "SPO2",
        "avg",
        "spo2_avg",
        (60.0, 100.0),
    ),
    (
        "GARMIN_RESPIRATORY_RATE_SAMPLE",
        "RESPIRATORY_RATE",
        "avg",
        "respiratory_rate",
        (4.0, 60.0),
    ),
    (
        "GARMIN_HRV_SUMMARY_SAMPLE",
        "LAST_NIGHT_AVERAGE",
        "max",
        "hrv_last_night",
        (1.0, 300.0),
    ),
    (
        "GARMIN_SLEEP_STATS_SAMPLE",
        "SLEEP_SCORE",
        "max",
        "sleep_score",
        (1.0, 100.0),
    ),
    (
        "GARMIN_INTENSITY_MINUTES_SAMPLE",
        "MODERATE",
        "sum",
        "intensity_moderate_min",
        (0.0, 1440.0),
    ),
    (
        "GARMIN_INTENSITY_MINUTES_SAMPLE",
        "VIGOROUS",
        "sum",
        "intensity_vigorous_min",
        (0.0, 1440.0),
    ),
    (
        "GARMIN_RESTING_METABOLIC_RATE_SAMPLE",
        "RESTING_METABOLIC_RATE",
        "max",
        "resting_kcal",
        (500.0, 6000.0),
    ),
];

/// Longest gap between two sleep-stage rows still counted as one stretch of sleep.
const STAGE_MAX_S: i64 = 4 * 3600;

fn health(
    c: &Connection,
    tables: &[String],
    utc_offset_s: i32,
) -> Result<Vec<(NaiveDate, String, f64)>, Error> {
    let has_table = |t: &str| tables.iter().any(|x| x == t);
    let day =
        |secs: i64| DateTime::from_timestamp(secs + utc_offset_s as i64, 0).map(|d| d.date_naive());
    let mut out = Vec::new();
    for (t, col, agg, metric, (lo, hi)) in HEALTH_TABLES {
        if !has_table(t) {
            continue;
        }
        let cols = columns(c, t)?;
        if !cols.iter().any(|x| x == "TIMESTAMP") || !cols.iter().any(|x| x == col) {
            continue;
        }
        let per_sec = time_unit(c, t)?;
        let sql = format!(
            "SELECT (TIMESTAMP / ?1 + ?2) / 86400 AS d, {agg}({col}) FROM {} WHERE {col} BETWEEN ?3 AND ?4 GROUP BY d",
            ident(t)
        );
        let rows: Vec<(i64, f64)> = c
            .prepare(&sql)?
            .query_map(params![per_sec, utc_offset_s, lo, hi], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        for (d, v) in rows {
            if let Some(date) = DateTime::from_timestamp(d * 86400, 0).map(|x| x.date_naive()) {
                out.push((date, metric.to_string(), (v * 10.0).round() / 10.0));
            }
        }
    }
    // Sleep stages: each row starts a stretch lasting until the next row (same device). Minutes
    // per raw stage code, on the day the stretch ends (the wake-up date).
    // shortcut: stage codes are kept raw (`sleep_stage_<code>_min`): Gadgetbridge's meaning of
    // each code isn't confirmed yet; name them once a real export shows which code is which.
    let t = "GARMIN_SLEEP_STAGE_SAMPLE";
    if has_table(t) && columns(c, t)?.iter().any(|x| x == "STAGE") {
        let per_sec = time_unit(c, t)?;
        let rows: Vec<(i64, i64, i64)> = c
            .prepare(&format!(
                "SELECT DEVICE_ID, TIMESTAMP / ?1, STAGE FROM {} ORDER BY DEVICE_ID, TIMESTAMP",
                ident(t)
            ))?
            .query_map([per_sec], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut mins: BTreeMap<(NaiveDate, i64), i64> = BTreeMap::new();
        for w in rows.windows(2) {
            let ((d0, t0, stage), (d1, t1, _)) = (w[0], w[1]);
            let len = t1 - t0;
            if d0 != d1 || len <= 0 || len > STAGE_MAX_S || !(0..=9).contains(&stage) {
                continue;
            }
            if let Some(date) = day(t1) {
                *mins.entry((date, stage)).or_insert(0) += len;
            }
        }
        for ((date, stage), secs) in mins {
            out.push((
                date,
                format!("sleep_stage_{stage}_min"),
                (secs as f64 / 60.0).round(),
            ));
        }
    }
    Ok(out)
}

/// 1000 when a table's TIMESTAMP is in milliseconds, else 1.
fn time_unit(c: &Connection, t: &str) -> Result<i64, Error> {
    let max_ts: Option<i64> = c.query_row(
        &format!("SELECT max(TIMESTAMP) FROM {}", ident(t)),
        [],
        |r| r.get(0),
    )?;
    Ok(if max_ts.is_some_and(|m| m > 100_000_000_000) {
        1000
    } else {
        1
    })
}

fn iso(ms: i64) -> String {
    DateTime::from_timestamp(ms / 1000, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

impl Db {
    fn existing_keys(&self, keys: &[&str]) -> Result<Vec<String>, Error> {
        let mut st = self
            .conn
            .prepare("SELECT 1 FROM workouts WHERE external_key = ?1 AND deleted_at IS NULL")?;
        let mut v = Vec::new();
        for k in keys {
            // FIT and a later bridge export of the same watch session use different keys.
            let same_session = k.rsplit_once(':').and_then(|(_, t)| t.parse::<i64>().ok());
            let mut matched = st.exists([k])?;
            if !matched && let Some(ms) = same_session {
                matched=self.conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workouts WHERE source='gadgetbridge' AND started_at=?1
                     AND (?2 OR external_key LIKE 'fit:%' OR external_key LIKE 'hc:%') AND (deleted_at IS NULL OR external_key LIKE 'fit:%' OR external_key LIKE 'hc:%'))",
                    params![iso(ms),k.starts_with("fit:") || k.starts_with("hc:")], |row|row.get(0))?;
            }
            if matched {
                v.push(k.to_string());
            }
        }
        Ok(v)
    }

    pub fn gb_preview(&self, data: &GbData, file_name: &str) -> Result<GbPreview, Error> {
        let keys: Vec<&str> = data
            .activities
            .iter()
            .map(|a| a.external_key.as_str())
            .collect();
        let dup = self.existing_keys(&keys)?;
        let activities: Vec<GbActivity> = data
            .activities
            .iter()
            .map(|a| GbActivity {
                start: iso(a.start_ms),
                end: iso(a.end_ms),
                local_date: a.local_date,
                kind: a.kind.clone(),
                duration_s: (a.end_ms - a.start_ms) / 1000,
                steps: a.steps,
                avg_hr: a.avg_hr,
                max_hr: a.max_hr,
                kcal: a.kcal,
                duplicate: dup.contains(&a.external_key),
            })
            .collect();
        Ok(GbPreview {
            file_name: file_name.to_string(),
            devices: data.devices,
            sample_tables: data.sample_tables.clone(),
            other_tables: data.other_tables.clone(),
            new: activities.iter().filter(|a| !a.duplicate).count(),
            duplicates: activities.iter().filter(|a| a.duplicate).count(),
            activities,
            step_days: data.daily_steps.len(),
        })
    }

    /// Imports new activities and daily step totals in one batch. Re-importing adds nothing.
    pub fn gb_commit(
        &mut self,
        data: &GbData,
        file_name: &str,
        source: Source,
    ) -> Result<GbResult, Error> {
        let keys: Vec<&str> = data
            .activities
            .iter()
            .map(|a| a.external_key.as_str())
            .collect();
        let dup = self.existing_keys(&keys)?;
        let mut library = BTreeMap::new();
        let mut exact = BTreeMap::new();
        if data
            .activities
            .iter()
            .any(|a| !a.sets.is_empty() && !dup.contains(&a.external_key))
        {
            let mut query = self
                .conn
                .prepare("SELECT id,name,aliases_json FROM exercises WHERE deleted_at IS NULL")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let aliases: Vec<String> =
                    serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or_default();
                for name in std::iter::once(row.get::<_, String>(1)?).chain(aliases) {
                    let literal = exact
                        .entry(name.trim().to_lowercase())
                        .or_insert(Some(id.clone()));
                    if literal.as_ref() != Some(&id) {
                        *literal = None
                    }
                    let key = crate::exercises::words(&name);
                    let entry = library.entry(key).or_insert(Some(id.clone()));
                    if entry.as_ref() != Some(&id) {
                        *entry = None
                    }
                }
            }
        }
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let batch = new_id();
        tx.execute(
            "INSERT INTO import_batches (id, kind, source_filename, profile, stats_json, created_at, updated_at)
             VALUES (?1, 'gadgetbridge', ?2, ?4, '{}', ?3, ?3)",
            params![batch, file_name.chars().take(200).collect::<String>(), now, if data.sample_tables.iter().any(|t|t=="Health Connect") {"Health Connect"} else if data.sample_tables.iter().any(|t|t=="Garmin FIT") {"Garmin FIT"} else {"Gadgetbridge"}],
        )?;
        log_change(&tx, "import_batches", &batch, Op::Insert, source)?;
        let mut added = 0;
        for a in data
            .activities
            .iter()
            .filter(|a| !dup.contains(&a.external_key))
        {
            let id = new_id();
            tx.execute(
                "INSERT INTO workouts (id, local_date, started_at, ended_at, source, activity_type, duration_s, avg_hr, max_hr, steps, kcal,
                 external_key, import_batch_id, note, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'gadgetbridge', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, '', ?13, ?13)",
                params![
                    id, a.local_date, iso(a.start_ms), iso(a.end_ms), a.kind, (a.end_ms - a.start_ms) / 1000, a.avg_hr, a.max_hr, a.steps, a.kcal,
                    a.external_key, batch, now
                ],
            )?;
            log_change(&tx, "workouts", &id, Op::Insert, source)?;
            let mut order = 0;
            let mut index = 0;
            let mut previous = None;
            for (name, input) in &a.sets {
                let Some(Some(ex)) = exact
                    .get(&name.to_lowercase())
                    .or_else(|| library.get(&crate::exercises::words(name)))
                else {
                    continue;
                };
                if previous != Some(ex) {
                    previous = Some(ex);
                    order += 1;
                    index = 0;
                }
                index += 1;
                crate::workouts::insert_set(&tx, &id, ex, order, index, "", input, source)?;
            }
            added += 1;
        }
        let mut step_days = 0;
        for (date, steps) in &data.daily_steps {
            let cur: Option<(String, i64)> = tx
                .query_row(
                    "SELECT id, steps FROM daily_activity WHERE local_date = ?1 AND source = 'gadgetbridge' AND deleted_at IS NULL",
                    [date],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match cur {
                Some((_, s)) if s >= *steps => {}
                Some((id, _)) => {
                    tx.execute("UPDATE daily_activity SET steps = ?2, import_batch_id = ?3, updated_at = ?4 WHERE id = ?1", params![id, steps, batch, now])?;
                    log_change(&tx, "daily_activity", &id, Op::Update, source)?;
                    step_days += 1;
                }
                None => {
                    let id = new_id();
                    tx.execute(
                        "INSERT INTO daily_activity (id, local_date, steps, source, import_batch_id, created_at, updated_at)
                         VALUES (?1, ?2, ?3, 'gadgetbridge', ?4, ?5, ?5)",
                        params![id, date, steps, batch, now],
                    )?;
                    log_change(&tx, "daily_activity", &id, Op::Insert, source)?;
                    step_days += 1;
                }
            }
        }
        let mut health_days = 0;
        for (date, metric, value) in &data.health {
            let cur: Option<(String, f64)> = tx
                .query_row(
                    "SELECT id, value FROM health_metrics WHERE local_date = ?1 AND metric = ?2 AND source = 'gadgetbridge' AND deleted_at IS NULL",
                    params![date, metric],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match cur {
                Some((_, v)) if (v - value).abs() < 1e-9 => {}
                Some((id, _)) => {
                    tx.execute("UPDATE health_metrics SET value = ?2, import_batch_id = ?3, updated_at = ?4 WHERE id = ?1", params![id, value, batch, now])?;
                    log_change(&tx, "health_metrics", &id, Op::Update, source)?;
                    health_days += 1;
                }
                None => {
                    let id = new_id();
                    tx.execute(
                        "INSERT INTO health_metrics (id, local_date, metric, value, source, import_batch_id, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 'gadgetbridge', ?5, ?6, ?6)",
                        params![id, date, metric, value, batch, now],
                    )?;
                    log_change(&tx, "health_metrics", &id, Op::Insert, source)?;
                    health_days += 1;
                }
            }
        }
        if added == 0 && step_days == 0 && health_days == 0 {
            // Nothing new (an automatic re-read): no empty batch.
            drop(tx);
            return Ok(GbResult {
                batch_id: String::new(),
                added: 0,
                duplicates: dup.len(),
                step_days: 0,
                other_tables: data.other_tables.clone(),
                health_days: 0,
            });
        }
        let stats = serde_json::json!({ "added": added, "duplicates": dup.len(), "step_days": step_days, "health_days": health_days });
        tx.execute(
            "UPDATE import_batches SET stats_json = ?2 WHERE id = ?1",
            params![batch, stats.to_string()],
        )?;
        tx.commit()?;
        Ok(GbResult {
            batch_id: batch,
            added,
            duplicates: dup.len(),
            step_days,
            other_tables: data.other_tables.clone(),
            health_days,
        })
    }

    /// Daily health values between two dates (inclusive), by date then metric.
    pub fn health_metrics(
        &self,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Vec<(NaiveDate, String, f64)>, Error> {
        let mut st = self.conn.prepare(
            "SELECT local_date, metric, value FROM health_metrics
             WHERE deleted_at IS NULL AND local_date BETWEEN ?1 AND ?2 ORDER BY local_date, metric",
        )?;
        let v = st
            .query_map(params![from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_summary_values() {
        assert_eq!(kind_name(0x10), "Run");
        assert_eq!(kind_name(0x200000), "Strength training");
        assert_eq!(kind_name(12345), "Activity");
        let j: serde_json::Value = serde_json::from_str(
            r#"{"caloriesBurnt":{"value":310,"unit":"calories_unit"},"steps":42}"#,
        )
        .unwrap();
        assert_eq!(summary_num(&j, &["caloriesBurnt"]), Some(310.0));
        assert_eq!(summary_num(&j, &["steps"]), Some(42.0));
        assert_eq!(summary_num(&j, &["averageHR"]), None);
    }

    #[test]
    fn magic_check() {
        assert!(looks_like_sqlite(b"SQLite format 3\0rest"));
        assert!(!looks_like_sqlite(b"PK\x03\x04"));
    }
}
