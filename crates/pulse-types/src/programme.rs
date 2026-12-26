//! Strict interchange types. No generated database IDs, absolute dates or actuals in a file.
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgrammeFile {
    pub version: u32,
    pub id: String,
    pub name: String,
    /// ISO weekdays in training order, beginning with the start weekday.
    pub weekdays: Vec<u8>,
    pub repeat_from_week: Option<u32>,
    #[serde(default)]
    pub routines: Vec<Routine>,
    pub weeks: Vec<Week>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Week {
    pub week: u32,
    pub sessions: Vec<Session>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub id: String,
    pub name: String,
    pub items: Vec<Step>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Routine {
    pub id: String,
    pub items: Vec<Step>,
}

/// References expand in place, including between two work blocks.
#[derive(Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Step {
    Reference { routine: String },
    Circuit(Circuit),
    Work(Box<Work>),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Circuit {
    pub id: String,
    pub name: String,
    pub rounds: u32,
    #[serde(default)]
    pub optional: bool,
    pub between_moves_s: Option<u32>,
    pub between_rounds_s: Option<u32>,
    pub items: Vec<Work>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Reps {
    Count(u32),
    Range([u32; 2]),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Work {
    pub id: String,
    pub name: String,
    pub sets: Option<u32>,
    pub reps: Option<Reps>,
    pub duration_s: Option<u32>,
    pub rir: Option<f64>,
    pub effort: Option<f64>,
    pub rest_s: Option<u32>,
    pub load_kg: Option<f64>,
    pub recovery_s: Option<u32>,
    #[serde(default)]
    pub include_final_recovery: bool,
    #[serde(default)]
    pub per_side: bool,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub check: bool,
    #[serde(default)]
    pub omit_rounds: Vec<u32>,
    #[serde(default)]
    pub notes: String,
}
