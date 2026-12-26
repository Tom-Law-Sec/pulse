//! Exercise library: seeded from a bundled snapshot of free-exercise-db + wger (D24), plus custom
//! exercises. Fuzzy name matching for pasted programs lives here too.

use crate::db::{Op, log_change, new_id, now_utc};
use crate::{Db, Error, Source};
use pulse_types::{Exercise, ExerciseFilter, ExerciseInput, ExerciseMatch, ExerciseSummary};
use rusqlite::{OptionalExtension, Row, params};
use serde::Deserialize;
use std::collections::BTreeSet;

/// Built by `tools/exercise-seed` (see its header for sources).
const SNAPSHOT: &str = include_str!("../data/exercises.json");
/// Bump when the snapshot changes; seeded rows are then refreshed (custom ones never are).
const SEED_VERSION: &str = "1";
const SEED_KEY: &str = "exercises.seed_version";

#[derive(Deserialize)]
struct SeedRow {
    key: String,
    name: String,
    aliases: Vec<String>,
    primary: Vec<String>,
    secondary: Vec<String>,
    equipment: Option<String>,
    category: String,
    instructions: String,
    images: Vec<String>,
    source: String,
    license: String,
    attribution: String,
}

/// Muscle names used by the library (free-exercise-db's vocabulary).
pub const MUSCLES: &[&str] = &[
    "abdominals",
    "abductors",
    "adductors",
    "biceps",
    "calves",
    "chest",
    "forearms",
    "glutes",
    "hamstrings",
    "lats",
    "lower back",
    "middle back",
    "neck",
    "quadriceps",
    "shoulders",
    "traps",
    "triceps",
];

pub const EQUIPMENT: &[&str] = &[
    "body only",
    "barbell",
    "dumbbell",
    "cable",
    "machine",
    "kettlebells",
    "bands",
    "medicine ball",
    "exercise ball",
    "e-z curl bar",
    "foam roll",
    "other",
];

fn json_vec(s: String) -> Vec<String> {
    serde_json::from_str(&s).unwrap_or_default()
}

fn exercise_row(r: &Row) -> rusqlite::Result<Exercise> {
    Ok(Exercise {
        id: r.get(0)?,
        name: r.get(1)?,
        aliases: json_vec(r.get(2)?),
        primary: json_vec(r.get(3)?),
        secondary: json_vec(r.get(4)?),
        equipment: r.get(5)?,
        category: r.get(6)?,
        instructions: r.get(7)?,
        images: json_vec(r.get(8)?),
        source: r.get(9)?,
        license: r.get(10)?,
        attribution: r.get(11)?,
    })
}

const COLS: &str = "id, name, aliases_json, primary_muscles, secondary_muscles, equipment, category, instructions, media_json, source, license, attribution";

// ------------------------------------------------------------------ fuzzy matching

/// Gym shorthand expanded before matching.
const ABBREVIATIONS: &[(&str, &str)] = &[
    ("ohp", "overhead press"),
    ("rdl", "romanian deadlift"),
    ("db", "dumbbell"),
    ("dbs", "dumbbell"),
    ("bb", "barbell"),
    ("kb", "kettlebell"),
    ("bw", "bodyweight"),
    ("sldl", "stiff legged deadlift"),
    ("ez", "e-z"),
    ("pullup", "pull up"),
    ("pullups", "pull up"),
    ("chinup", "chin up"),
    ("chinups", "chin up"),
    ("pushup", "push up"),
    ("pushups", "push up"),
    ("situp", "sit up"),
    ("situps", "sit up"),
];

/// Common names the libraries spell differently, applied to the whole cleaned name.
const SYNONYMS: &[(&str, &str)] = &[
    ("back squat", "barbell squat"),
    ("barbell row", "bent over barbell row"),
    ("bent over row", "bent over barbell row"),
    ("bench", "bench press"),
    ("military press", "overhead press"),
    ("skull crusher", "skullcrusher"),
    // Plain names go to the free-exercise-db entry, which has photos.
    ("squat", "barbell squat"),
    ("deadlift", "barbell deadlift"),
    ("bicep curl", "dumbbell bicep curl"),
    ("calf raise", "standing calf raise"),
    ("dumbbell row", "one arm dumbbell row"),
    ("hip thrust", "barbell hip thrust"),
    ("rear delt fly", "cable rear delt fly"),
];

/// Lower-case words with shorthand expanded, simple plurals trimmed and synonyms applied.
pub fn words(s: &str) -> Vec<String> {
    let w = raw_words(s);
    let joined = w.join(" ");
    match SYNONYMS.iter().find(|(a, _)| *a == joined) {
        Some((_, b)) => b.split(' ').map(str::to_string).collect(),
        None => w,
    }
}

fn raw_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in s
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        match ABBREVIATIONS.iter().find(|(a, _)| *a == w) {
            Some((_, full)) => out.extend(
                full.split(|c: char| !c.is_alphanumeric())
                    .filter(|x| !x.is_empty())
                    .map(str::to_string),
            ),
            None if w == "ups" => out.push("up".to_string()),
            None if matches!(w, "flyes" | "flye" | "flies") => out.push("fly".to_string()),
            None => out.push(if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") {
                w[..w.len() - 1].to_string()
            } else {
                w.to_string()
            }),
        }
    }
    out
}

/// Similarity of a pasted name to a library name, 0..=1.
/// Same words in any order = 1. Otherwise word overlap: how many pasted words the candidate has
/// (a word counts when Jaro-Winkler ≥ 0.92, so small typos still match), minus a little for
/// extra words. Whole-string similarity is not used: it rated "Back Squat" ≈ "Hack Squat".
pub fn similarity(query: &str, candidate: &str) -> f64 {
    // Synonyms rewrite the pasted name only, so a library "Squats" doesn't tie with "Barbell Squat".
    let (q, c) = (words(query), raw_words(candidate));
    if q.is_empty() || c.is_empty() {
        return 0.0;
    }
    let (qs, cs): (BTreeSet<_>, BTreeSet<_>) = (q.iter().collect(), c.iter().collect());
    if qs == cs {
        return 1.0;
    }
    let common = qs
        .iter()
        .filter(|w| {
            cs.iter()
                .any(|x| x == *w || strsim::jaro_winkler(w, x) >= 0.92)
        })
        .count() as f64;
    let containment = common / qs.len() as f64;
    let dice = 2.0 * common / (qs.len() + cs.len()) as f64;
    (0.6 * containment + 0.35 * dice).min(0.99)
}

/// Names and aliases of every live exercise, for matching many lines at once.
pub struct MatchIndex {
    entries: Vec<(String, String, String)>, // (id, display name, candidate text)
}

impl MatchIndex {
    /// Prefer the exact written variant or an established training synonym.
    /// Keep a strict threshold for other names to avoid substituting different equipment.
    pub(crate) fn programme_match(&self, query: &str) -> Option<ExerciseMatch> {
        let q = query.to_ascii_lowercase();
        let alias = match q.as_str() {
            "press-up" | "press-ups" | "press-up check" => "Push-Up",
            "pull-up check" | "strict pull-up" | "strict pull-ups" => "Pull-ups",
            "farmer carry" | "farmer's carry" => "Farmer's Walk",
            "double db front squat" => "Dumbbell Front Squat",
            "standing db overhead press" => "Standing Dumbbell Press",
            "air squat" | "air squats" => "Bodyweight Squat",
            "cable pressdowns" => "Triceps Pushdown",
            "warm-up walk" | "slow walk" | "cool-down walk" => "Walking",
            "jog" => "Jogging",
            "easy cycling" | "steady bike" | "easy spin" | "bike intervals" => "Cycling",
            "run intervals" => "Run",
            "90/90 hip switch" => "90/90 Hip Switches",
            "db reverse lunge" => "Reverse lunges",
            _ => query,
        };
        for candidate in [query, alias] {
            if let Some((id, name, _)) = self
                .entries
                .iter()
                .find(|(_, name, _)| name.eq_ignore_ascii_case(candidate))
            {
                return Some(ExerciseMatch {
                    exercise_id: id.clone(),
                    name: name.clone(),
                    score: 1.0,
                });
            }
        }
        self.best(query).filter(|m| m.score >= 0.90)
    }

    pub fn best(&self, query: &str) -> Option<ExerciseMatch> {
        let mut best: Option<(f64, usize, &(String, String, String))> = None;
        for e in &self.entries {
            let s = similarity(query, &e.2);
            // Ties go to the shorter library name (the plainer exercise).
            let better = match best {
                None => true,
                Some((bs, bl, _)) => s > bs + 1e-9 || ((s - bs).abs() < 1e-9 && e.1.len() < bl),
            };
            if better {
                best = Some((s, e.1.len(), e));
            }
        }
        best.filter(|(s, _, _)| *s >= 0.5)
            .map(|(s, _, e)| ExerciseMatch {
                exercise_id: e.0.clone(),
                name: e.1.clone(),
                score: (s * 100.0).round() / 100.0,
            })
    }
}

pub(crate) fn clean_name(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn validate_exercise(e: &ExerciseInput) -> Result<(), Error> {
    let n = clean_name(&e.name);
    if n.is_empty() {
        return Err(Error::Invalid("Give the exercise a name.".into()));
    }
    if n.chars().count() > 120 {
        return Err(Error::Invalid("Keep the name under 120 characters.".into()));
    }
    if e.instructions.chars().count() > 10_000 {
        return Err(Error::Invalid("Instructions are too long.".into()));
    }
    if e.primary.iter().any(|m| !MUSCLES.contains(&m.as_str())) {
        return Err(Error::Invalid("Unknown muscle group.".into()));
    }
    if e.equipment
        .as_deref()
        .is_some_and(|q| !EQUIPMENT.contains(&q))
    {
        return Err(Error::Invalid("Unknown equipment.".into()));
    }
    Ok(())
}

impl Db {
    /// Seeds or refreshes the bundled library. Cheap when already current (one settings read).
    pub(crate) fn ensure_exercise_library(&mut self) -> Result<(), Error> {
        if self.setting(SEED_KEY)?.as_deref() == Some(SEED_VERSION) {
            return Ok(());
        }
        let rows: Vec<SeedRow> = serde_json::from_str(SNAPSHOT)
            .map_err(|e| Error::Corrupt(format!("exercise snapshot: {e}")))?;
        let now = now_utc();
        let tx = self.conn.transaction()?;
        {
            let mut find = tx.prepare("SELECT id FROM exercises WHERE seed_key = ?1")?;
            for r in &rows {
                let j = |v: &Vec<String>| serde_json::to_string(v).unwrap_or_else(|_| "[]".into());
                let existing: Option<String> = find.query_row([&r.key], |x| x.get(0)).optional()?;
                let (id, op) = match existing {
                    Some(id) => {
                        tx.execute(
                            "UPDATE exercises SET name=?2, aliases_json=?3, primary_muscles=?4, secondary_muscles=?5, equipment=?6,
                             category=?7, instructions=?8, media_json=?9, source=?10, license=?11, attribution=?12, updated_at=?13
                             WHERE id=?1",
                            params![id, r.name, j(&r.aliases), j(&r.primary), j(&r.secondary), r.equipment, r.category, r.instructions, j(&r.images), r.source, r.license, r.attribution, now],
                        )?;
                        (id, Op::Update)
                    }
                    None => {
                        let id = new_id();
                        tx.execute(
                            "INSERT INTO exercises (id, seed_key, name, aliases_json, primary_muscles, secondary_muscles, equipment, category,
                             instructions, media_json, source, license, attribution, created_at, updated_at)
                             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?14)",
                            params![id, r.key, r.name, j(&r.aliases), j(&r.primary), j(&r.secondary), r.equipment, r.category, r.instructions, j(&r.images), r.source, r.license, r.attribution, now],
                        )?;
                        (id, Op::Insert)
                    }
                };
                log_change(&tx, "exercises", &id, op, Source::Import)?;
            }
        }
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![SEED_KEY, SEED_VERSION],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn exercise(&self, id: &str) -> Result<Exercise, Error> {
        self.conn
            .query_row(
                &format!("SELECT {COLS} FROM exercises WHERE id = ?1 AND deleted_at IS NULL"),
                [id],
                exercise_row,
            )
            .optional()?
            .ok_or(Error::NotFound("exercise"))
    }

    /// Search by name or alias (every word must appear), optionally filtered. At most 100 rows.
    pub fn exercises(&self, f: &ExerciseFilter) -> Result<Vec<ExerciseSummary>, Error> {
        let mut sql = String::from(
            "SELECT id, name, primary_muscles, equipment, seed_key IS NULL FROM exercises WHERE deleted_at IS NULL",
        );
        let mut args: Vec<String> = Vec::new();
        for w in f.q.split_whitespace().take(8) {
            let esc = w
                .to_lowercase()
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            args.push(format!("%{esc}%"));
            let n = args.len();
            sql.push_str(&format!(" AND (lower(name) LIKE ?{n} ESCAPE '\\' OR lower(aliases_json) LIKE ?{n} ESCAPE '\\')"));
        }
        if let Some(m) = &f.muscle {
            args.push(format!("%\"{}\"%", m.replace('"', "")));
            sql.push_str(&format!(" AND primary_muscles LIKE ?{}", args.len()));
        }
        if let Some(e) = &f.equipment {
            args.push(e.clone());
            sql.push_str(&format!(" AND equipment = ?{}", args.len()));
        }
        // Names starting with the query first, then shorter names.
        args.push(format!("{}%", f.q.trim().to_lowercase()));
        sql.push_str(&format!(
            " ORDER BY lower(name) LIKE ?{} DESC, length(name), name LIMIT 100",
            args.len()
        ));
        let mut st = self.conn.prepare(&sql)?;
        let v = st
            .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                Ok(ExerciseSummary {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    primary: json_vec(r.get(2)?),
                    equipment: r.get(3)?,
                    custom: r.get(4)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub fn create_exercise(
        &mut self,
        e: &ExerciseInput,
        source: Source,
    ) -> Result<Exercise, Error> {
        validate_exercise(e)?;
        let tx = self.conn.transaction()?;
        let id = insert_custom(&tx, &clean_name(&e.name), e, source)?;
        tx.commit()?;
        self.exercise(&id)
    }

    pub fn match_index(&self) -> Result<MatchIndex, Error> {
        let mut st = self
            .conn
            .prepare("SELECT id, name, aliases_json FROM exercises WHERE deleted_at IS NULL")?;
        let mut entries = Vec::new();
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (id, name, aliases) = row?;
            for a in json_vec(aliases) {
                entries.push((id.clone(), name.clone(), a));
            }
            entries.push((id, name.clone(), name));
        }
        Ok(MatchIndex { entries })
    }
}

pub(crate) fn insert_custom(
    tx: &rusqlite::Transaction,
    name: &str,
    e: &ExerciseInput,
    source: Source,
) -> Result<String, Error> {
    let id = new_id();
    let now = now_utc();
    tx.execute(
        "INSERT INTO exercises (id, name, primary_muscles, equipment, category, instructions, source, license, attribution, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'strength', ?5, 'custom', 'Your own', 'Created by you', ?6, ?6)",
        params![id, name, serde_json::to_string(&e.primary).unwrap_or_else(|_| "[]".into()), e.equipment, e.instructions, now],
    )?;
    log_change(tx, "exercises", &id, Op::Insert, source)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_handles_order_plurals_and_shorthand() {
        assert_eq!(similarity("Squats (Barbell)", "Barbell Squat"), 1.0);
        assert_eq!(similarity("OHP", "Overhead Press"), 1.0);
        assert_eq!(similarity("DB Shrug", "Dumbbell Shrug"), 1.0);
        // Plain names map to the photo-backed library entry.
        assert_eq!(similarity("DB Row", "One-Arm Dumbbell Row"), 1.0);
        assert_eq!(similarity("Rear delt flyes", "Cable Rear Delt Fly"), 1.0);
        assert!(similarity("Bench Press", "Barbell Bench Press - Medium Grip") > 0.75);
        assert!(
            similarity("Bench Press", "Leg Press")
                < similarity("Bench Press", "Barbell Bench Press - Medium Grip")
        );
        assert!(similarity("Zxqv", "Bench Press") < 0.5);
        assert!(similarity("Back Squat", "Barbell Squat") > similarity("Back Squat", "Hack Squat"));
        assert_eq!(similarity("Push-ups", "Pushups"), 1.0);
        assert_eq!(similarity("Skullcrushers", "Skullcrusher"), 1.0);
        assert!(
            similarity("Benchpres", "Bench Press") >= 0.5,
            "a typo still finds it"
        );
    }

    #[test]
    fn snapshot_parses_and_has_licences() {
        let rows: Vec<SeedRow> = serde_json::from_str(SNAPSHOT).unwrap();
        assert!(rows.len() > 1500, "{}", rows.len());
        assert!(
            rows.iter()
                .all(|r| !r.license.is_empty() && !r.attribution.is_empty())
        );
        let keys: BTreeSet<_> = rows.iter().map(|r| &r.key).collect();
        assert_eq!(keys.len(), rows.len(), "seed keys are unique");
    }
}
