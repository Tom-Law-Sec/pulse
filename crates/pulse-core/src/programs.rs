//! Programs: parse + match, save the edited preview, read back.

use crate::db::{Op, log_change, new_id, now_utc};
use crate::exercises::{clean_name, insert_custom};
use crate::program_parse;
use crate::{Db, Error, Source};
use pulse_types::{
    ExerciseInput, ParsedProgram, Prescription, Program, ProgramDay, ProgramInput, ProgramItem,
};
use rusqlite::{OptionalExtension, params};

const MAX_TEXT: usize = 100_000;

impl Db {
    /// Parses pasted text and attaches the best library match to every item.
    pub fn parse_program(&self, text: &str) -> Result<ParsedProgram, Error> {
        if text.len() > MAX_TEXT {
            return Err(Error::Invalid(
                "That's too long for one program (100 KB max).".into(),
            ));
        }
        let mut p = program_parse::parse(text);
        let idx = self.match_index()?;
        for d in p.days.iter_mut().filter(|d| !d.cardio) {
            for it in &mut d.items {
                it.matched = alternatives(&it.name)
                    .iter()
                    .filter_map(|q| idx.best(q))
                    // Strictly better only, so on a tie the first name written wins.
                    .fold(
                        None,
                        |best: Option<pulse_types::ExerciseMatch>, m| match best {
                            Some(b) if b.score >= m.score => Some(b),
                            _ => Some(m),
                        },
                    );
            }
        }
        Ok(p)
    }

    /// Saves the (possibly edited) preview. Items with no match become custom exercises, reused
    /// when two items share the same unknown name. Unparsed lines stay only in `raw_text`.
    pub fn save_program(&mut self, input: &ProgramInput, source: Source) -> Result<String, Error> {
        let name = clean_name(&input.name);
        if name.is_empty() {
            return Err(Error::Invalid("Give the program a name.".into()));
        }
        if input.raw_text.len() > MAX_TEXT {
            return Err(Error::Invalid(
                "That's too long for one program (100 KB max).".into(),
            ));
        }
        let days: Vec<_> = input.days.iter().filter(|d| !d.items.is_empty()).collect();
        if days.is_empty() {
            return Err(Error::Invalid("The program has no exercises yet.".into()));
        }
        for d in &days {
            for it in &d.items {
                if clean_name(&it.name).is_empty() {
                    return Err(Error::Invalid("Every exercise needs a name.".into()));
                }
                if it.rx.sets.is_some_and(|s| s == 0 || s > 50) {
                    return Err(Error::Invalid(format!("{}: sets must be 1-50.", it.name)));
                }
            }
        }
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let pid = new_id();
        tx.execute(
            "INSERT INTO programs (id, name, raw_text, parsed_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![pid, name, input.raw_text, serde_json::to_string(&input.days).unwrap_or_default(), now],
        )?;
        log_change(&tx, "programs", &pid, Op::Insert, source)?;
        let mut custom: Vec<(String, String)> = Vec::new();
        for (di, d) in days.iter().enumerate() {
            let did = new_id();
            let dname = clean_name(&d.name);
            tx.execute(
                "INSERT INTO program_days (id, program_id, name, sort, kind, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![
                    did,
                    pid,
                    if dname.is_empty() { format!("Day {}", di + 1) } else { dname },
                    di as i64,
                    if d.cardio { "cardio" } else { "strength" },
                    now
                ],
            )?;
            log_change(&tx, "program_days", &did, Op::Insert, source)?;
            for (ii, it) in d.items.iter().enumerate() {
                let iname = clean_name(&it.name);
                let ex_id = match &it.matched {
                    // Cardio items are plans in words, not library exercises.
                    _ if d.cardio => None,
                    Some(m) => {
                        let live: Option<String> = tx
                            .query_row(
                                "SELECT id FROM exercises WHERE id = ?1 AND deleted_at IS NULL",
                                [&m.exercise_id],
                                |r| r.get(0),
                            )
                            .optional()?;
                        Some(live.ok_or(Error::NotFound("exercise"))?)
                    }
                    None => match custom.iter().find(|(n, _)| n.eq_ignore_ascii_case(&iname)) {
                        Some((_, id)) => Some(id.clone()),
                        None => {
                            let e = ExerciseInput {
                                name: iname.clone(),
                                primary: vec![],
                                equipment: None,
                                instructions: String::new(),
                            };
                            let id = insert_custom(&tx, &iname, &e, source)?;
                            custom.push((iname.clone(), id.clone()));
                            Some(id)
                        }
                    },
                };
                let r = &it.rx;
                let iid = new_id();
                tx.execute(
                    "INSERT INTO program_items (id, day_id, exercise_id, exercise_name, sets, reps_min, reps_max, duration_s, amrap,
                     to_failure, load_text, load_kg, load_pct, rpe, rest_s, notes, sort, superset_group, created_at, updated_at)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?19)",
                    params![
                        iid, did, ex_id, iname, r.sets, r.reps_min, r.reps_max, r.duration_s, r.amrap, r.to_failure, r.load_text, r.load_kg,
                        r.load_pct, r.rpe, r.rest_s, it.notes.chars().take(1000).collect::<String>(), ii as i64, it.superset_group, now
                    ],
                )?;
                log_change(&tx, "program_items", &iid, Op::Insert, source)?;
            }
        }
        tx.commit()?;
        Ok(pid)
    }

    pub fn programs(&self) -> Result<Vec<Program>, Error> {
        let ids: Vec<String> = self
            .conn
            .prepare("SELECT id FROM programs WHERE deleted_at IS NULL ORDER BY created_at DESC")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        ids.iter().map(|id| self.program(id)).collect()
    }

    pub fn program(&self, id: &str) -> Result<Program, Error> {
        let name: String = self
            .conn
            .query_row(
                "SELECT name FROM programs WHERE id = ?1 AND deleted_at IS NULL",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound("program"))?;
        let day_rows: Vec<(String, String, String)> = self
            .conn
            .prepare("SELECT id, name, kind FROM program_days WHERE program_id = ?1 AND deleted_at IS NULL ORDER BY sort")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut days = Vec::new();
        for (did, dname, kind) in day_rows {
            days.push(ProgramDay {
                items: self.program_items(&did)?,
                id: did,
                name: dname,
                cardio: kind == "cardio",
            });
        }
        Ok(Program {
            id: id.to_string(),
            name,
            days,
            schedule: self.schedule_for(id)?,
        })
    }

    pub(crate) fn program_items(&self, day_id: &str) -> Result<Vec<ProgramItem>, Error> {
        let mut st = self.conn.prepare(
            "SELECT id, exercise_id, exercise_name, sets, reps_min, reps_max, duration_s, amrap, to_failure, load_text, load_kg,
             load_pct, rpe, rest_s, notes, superset_group FROM program_items WHERE day_id = ?1 AND deleted_at IS NULL ORDER BY sort",
        )?;
        let v = st
            .query_map([day_id], |r| {
                Ok(ProgramItem {
                    id: r.get(0)?,
                    exercise_id: r.get(1)?,
                    exercise_name: r.get(2)?,
                    rx: Prescription {
                        sets: r.get(3)?,
                        reps_min: r.get(4)?,
                        reps_max: r.get(5)?,
                        duration_s: r.get(6)?,
                        amrap: r.get(7)?,
                        to_failure: r.get(8)?,
                        load_text: r.get(9)?,
                        load_kg: r.get(10)?,
                        load_pct: r.get(11)?,
                        rpe: r.get(12)?,
                        rest_s: r.get(13)?,
                    },
                    notes: r.get(14)?,
                    superset_group: r.get(15)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    /// Soft-deletes the program and its schedule. Logged workouts keep their sets.
    pub fn delete_program(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        if tx.execute("UPDATE programs SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL", params![id, now])? == 0 {
            return Err(Error::NotFound("program"));
        }
        log_change(&tx, "programs", id, Op::Delete, source)?;
        let sids: Vec<String> = tx
            .prepare(
                "SELECT id FROM workout_schedule WHERE program_id = ?1 AND deleted_at IS NULL",
            )?
            .query_map([id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for s in sids {
            tx.execute(
                "UPDATE workout_schedule SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![s, now],
            )?;
            log_change(&tx, "workout_schedule", &s, Op::Delete, source)?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// "Pull-ups or lat pulldown" → both names; "Goblet or front squat" → "Goblet squat" too.
fn alternatives(name: &str) -> Vec<String> {
    let parts: Vec<&str> = name.split(" or ").map(str::trim).collect();
    let mut out = vec![name.to_string()];
    if parts.len() > 1 {
        let last_noun = parts[parts.len() - 1]
            .split_whitespace()
            .last()
            .unwrap_or("");
        // In written order, so the first alternative wins a tie. A lone word is tried as is
        // ("Pull-ups") and with the last noun ("Goblet" → "Goblet squat").
        for p in parts {
            out.push(p.to_string());
            if p.split_whitespace().count() == 1 {
                out.push(format!("{p} {last_noun}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn alternatives_split_and_share_the_noun() {
        let a = super::alternatives("Goblet or front squat");
        assert!(a.contains(&"Goblet squat".to_string()) && a.contains(&"front squat".to_string()));
        assert_eq!(
            super::alternatives("Bench press"),
            vec!["Bench press".to_string()]
        );
    }
}
