//! Pure expansion of a bounded v1 document. Never execute instructions in an attachment.
use super::{Error, bad, hash};
use chrono::{Datelike, Days, NaiveDate};
use pulse_types::{Prescription, programme::*};
use std::collections::{HashMap, HashSet};

pub(super) struct Day {
    pub id: String,
    pub date: NaiveDate,
    pub week: u32,
    pub name: String,
    pub items: Vec<Item>,
}

pub(super) struct Item {
    pub key: String,
    pub name: String,
    pub comparison: String,
    pub rx: Prescription,
    pub target: String,
    pub detail: String,
    pub group: Option<String>,
}

fn valid_key(k: &str) -> bool {
    (1..=96).contains(&k.len())
        && k.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn name(s: &str) -> bool {
    !s.trim().is_empty()
        && s.trim() == s
        && s.chars().count() <= 120
        && !s.chars().any(char::is_control)
}

fn seconds(n: u32) -> bool {
    (1..=86_400).contains(&n)
}

fn work(w: &Work, group: Option<&Circuit>) -> Result<Option<Item>, Error> {
    let (min, max) = match w.reps {
        Some(Reps::Count(n)) => (Some(n), Some(n)),
        Some(Reps::Range([lo, hi])) => (Some(lo), Some(hi)),
        None => (None, None),
    };
    let rounds = group.map_or(w.sets.unwrap_or(1), |g| g.rounds);
    if !valid_key(&w.id)
        || !name(&w.name)
        || w.notes.chars().count() > 1000
        || w.notes.chars().any(char::is_control)
        || !(1..=50).contains(&rounds)
        || min == Some(0)
        || min > max
        || max > Some(1000)
        || (w.duration_s.is_some() && w.reps.is_some())
        || [w.rest_s, w.duration_s, w.recovery_s]
            .into_iter()
            .flatten()
            .any(|n| !seconds(n))
        || [w.effort, w.rir]
            .into_iter()
            .flatten()
            .any(|x| !(0.0..=10.0).contains(&x))
        || w.load_kg.is_some_and(|x| !(0.0..=1000.0).contains(&x))
        || (w.recovery_s.is_some() && w.duration_s.is_none())
        || (w.include_final_recovery && w.recovery_s.is_none())
        || (group.is_some() && w.sets.is_some())
        || (group.is_none() && !w.omit_rounds.is_empty())
        || w.omit_rounds.iter().any(|n| !(1..=rounds).contains(n))
        || w.omit_rounds.iter().collect::<HashSet<_>>().len() != w.omit_rounds.len()
        || (min.is_none()
            && w.duration_s.is_none()
            && !w.check
            && w.notes.is_empty()
            && w.sets.is_none()
            && group.is_none())
    {
        return Err(bad(
            "Invalid exercise, rounds, interval or target. Check the programme file.",
        ));
    }
    let count = rounds - w.omit_rounds.len() as u32;
    if count == 0 {
        return Ok(None);
    } // a check replaces every round of this movement
    let rx = Prescription {
        sets: Some(count),
        reps_min: min,
        reps_max: max,
        duration_s: w.duration_s,
        load_kg: w.load_kg,
        load_text: w.load_kg.map(|x| format!("{x} kg")),
        rest_s: w.rest_s,
        ..Default::default()
    };
    let mut parts = Vec::new();
    if w.optional || group.is_some_and(|g| g.optional) {
        parts.push("Optional".to_owned());
    }
    if w.check {
        parts.push("Check".to_owned());
    }
    if let Some(c) = group {
        parts.push(format!(
            "{} · {} {}",
            c.name,
            c.rounds,
            if c.rounds == 1 { "round" } else { "rounds" }
        ));
        for n in &w.omit_rounds {
            parts.push(format!("Skip round {n}"));
        }
        if let Some(s) = c.between_moves_s {
            parts.push(format!("{s}s between moves"));
        }
        if let Some(s) = c.between_rounds_s {
            parts.push(format!("{s}s between rounds"));
        }
    }
    let description = rx.describe();
    parts.push(if count == 1 {
        description.replacen("1 sets", "1 set", 1)
    } else {
        description
    });
    if w.per_side {
        parts.push("per side".into());
    }
    if let Some(x) = w.rir {
        parts.push(format!("{x} RIR"));
    }
    if let Some(x) = w.effort {
        parts.push(format!("effort {x}/10"));
    }
    if let Some(s) = w.recovery_s {
        let n = if w.include_final_recovery {
            count
        } else {
            count - 1
        };
        parts.push(format!(
            "{n} × {s}s recovery ({})",
            if w.include_final_recovery {
                "including final"
            } else {
                "between efforts"
            }
        ));
    }
    if !w.notes.is_empty() {
        parts.push(w.notes.clone());
    }
    let detail = serde_json::json!({"work":w,"circuit":group.map(|g|serde_json::json!({
        "id":g.id,"name":g.name,"rounds":g.rounds,"optional":g.optional,
        "between_moves_s":g.between_moves_s,"between_rounds_s":g.between_rounds_s
    }))});
    // Set count may progress while reps, movement, effort and execution stay comparable.
    let comparison = hash(
        &serde_json::json!([
            w.name.to_lowercase(),
            min,
            max,
            w.duration_s,
            w.rir,
            w.effort,
            w.per_side,
            w.check,
            w.recovery_s,
            w.include_final_recovery,
            group.is_some()
        ])
        .to_string(),
    );
    Ok(Some(Item {
        key: group.map_or_else(|| w.id.clone(), |g| format!("{}/{}", g.id, w.id)),
        name: w.name.clone(),
        comparison,
        rx,
        detail: detail.to_string(),
        target: parts.join(" · "),
        group: group.map(|c| c.id.clone()),
    }))
}

struct Expansion<'a> {
    routines: HashMap<&'a str, &'a [Step]>,
    stack: Vec<&'a str>,
    remaining: usize,
    bytes: usize,
}

impl<'a> Expansion<'a> {
    fn expand(&mut self, steps: &'a [Step], out: &mut Vec<Item>) -> Result<(), Error> {
        if steps.is_empty() || self.stack.len() > 16 {
            return Err(bad("An empty or deeply nested routine cannot be imported."));
        }
        for step in steps {
            self.remaining = self
                .remaining
                .checked_sub(1)
                .ok_or_else(|| bad("Too many expanded steps."))?;
            match step {
                Step::Reference { routine } => {
                    let children = *self
                        .routines
                        .get(routine.as_str())
                        .ok_or_else(|| bad("Unknown routine reference."))?;
                    if self.stack.contains(&routine.as_str()) {
                        return Err(bad("Circular routine reference."));
                    }
                    self.stack.push(routine);
                    self.expand(children, out)?;
                    self.stack.pop();
                }
                Step::Circuit(c) => {
                    if !valid_key(&c.id)
                        || !name(&c.name)
                        || c.items.is_empty()
                        || c.items.len() > 100
                        || [c.between_moves_s, c.between_rounds_s]
                            .into_iter()
                            .flatten()
                            .any(|s| !seconds(s))
                    {
                        return Err(bad("Invalid circuit."));
                    }
                    let mut keys = HashSet::new();
                    for w in &c.items {
                        if !keys.insert(&w.id) {
                            return Err(bad("Duplicate circuit item ID."));
                        }
                        self.add(w, Some(c), out)?;
                    }
                }
                Step::Work(w) => self.add(w, None, out)?,
            }
        }
        Ok(())
    }

    fn add(&mut self, w: &Work, group: Option<&Circuit>, out: &mut Vec<Item>) -> Result<(), Error> {
        if let Some(i) = work(w, group)? {
            self.bytes = self
                .bytes
                .checked_sub(i.detail.len() + i.target.len())
                .ok_or_else(|| bad("Expanded programme exceeds 8 MiB."))?;
            if out.len() >= 200 {
                return Err(bad("Too many exercises in a session."));
            }
            out.push(i);
        }
        Ok(())
    }
}

pub(super) fn resolve(
    file: &ProgrammeFile,
    start: NaiveDate,
    instance: &str,
) -> Result<Vec<Day>, Error> {
    if file.version != 1
        || !valid_key(&file.id)
        || !name(&file.name)
        || file.weeks.is_empty()
        || file
            .repeat_from_week
            .is_some_and(|w| w < 1 || w as usize > file.weeks.len())
    {
        return Err(bad(
            "Expected a v1 programme with an ID, a name, ordered weeks and a valid repeat boundary.",
        ));
    }
    let wd = start.weekday().number_from_monday() as u8;
    if file.weekdays.is_empty() || file.weekdays.iter().any(|w| !(1..=7).contains(w)) {
        return Err(bad("Use weekdays 1 (Monday) to 7 (Sunday)."));
    }
    let first = file.weekdays[0];
    if first != wd {
        let days = [
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ];
        return Err(bad(&format!(
            "Choose a {} to start this programme.",
            days[usize::from(first - 1)]
        )));
    }
    let offsets: Vec<_> = file.weekdays.iter().map(|w| (w + 7 - wd) % 7).collect();
    if offsets.windows(2).any(|p| p[0] >= p[1]) {
        return Err(bad(
            "Training weekdays must be distinct and in order from the start.",
        ));
    }
    let mut ex = Expansion {
        routines: HashMap::new(),
        stack: vec![],
        remaining: 32_768,
        bytes: 8 << 20,
    };
    for r in &file.routines {
        if !valid_key(&r.id) || ex.routines.insert(&r.id, &r.items).is_some() {
            return Err(bad("Invalid or duplicate routine ID."));
        }
    }
    // Validate unreferenced definitions too. The same budgets cover nested expansion.
    for r in &file.routines {
        ex.expand(&r.items, &mut Vec::new())?;
    }
    let mut days = Vec::new();
    let mut session_ids = HashSet::new();
    for (n, week) in file.weeks.iter().enumerate() {
        if week.week as usize != n + 1 || week.sessions.len() != offsets.len() {
            return Err(bad(
                "Number weeks from 1 without gaps. Include one session per training weekday.",
            ));
        }
        for (s, offset) in week.sessions.iter().zip(&offsets) {
            if !valid_key(&s.id) || !name(&s.name) || !session_ids.insert(&s.id) {
                return Err(bad("Invalid or duplicate session ID or name."));
            }
            let date = start
                .checked_add_days(Days::new(n as u64 * 7 + u64::from(*offset)))
                .ok_or_else(|| bad("Programme exceeds the calendar."))?;
            let mut items = Vec::new();
            ex.expand(&s.items, &mut items)?;
            let mut ids = HashSet::new();
            if items.is_empty() || items.iter().any(|i| !ids.insert(&i.key)) {
                return Err(bad(
                    "Each session needs work with distinct item IDs after expanding routines.",
                ));
            }
            days.push(Day {
                id: format!("day-{}", hash(&format!("{instance}/{}", s.id))),
                date,
                week: week.week,
                name: s.name.clone(),
                items,
            });
        }
    }
    Ok(days)
}
