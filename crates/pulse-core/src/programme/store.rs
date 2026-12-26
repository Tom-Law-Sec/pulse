//! Write parents before their children. Never replace a schedule or log in order to edit a target.
use super::{Ready, hash};
use crate::{
    Error, Source,
    db::{Op, log_change, now_utc},
};
use rusqlite::{Transaction, params};
use std::collections::{HashMap, HashSet};

fn change(tx: &Transaction, table: &str, id: &str, source: Source) -> Result<(), Error> {
    // "created_at" cannot distinguish an insert from an update in the same millisecond.
    // change_log only feeds sync, which reads the current complete row.
    let known: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM change_log WHERE entity=?1 AND entity_id=?2)",
        params![table, id],
        |r| r.get(0),
    )?;
    log_change(
        tx,
        table,
        id,
        if known { Op::Update } else { Op::Insert },
        source,
    )
}

fn retire(tx: &Transaction, table: &str, id: &str, now: &str, source: Source) -> Result<(), Error> {
    if tx.execute(
        &format!(
            "UPDATE {table} SET updated_at=?2,deleted_at=?2 WHERE id=?1 AND deleted_at IS NULL"
        ),
        params![id, now],
    )? > 0
    {
        log_change(tx, table, id, Op::Delete, source)?;
    }
    Ok(())
}

pub(super) fn persist(tx: &Transaction, r: &Ready, source: Source) -> Result<(), Error> {
    let p = &r.preview;
    let pid = &p.instance_id;
    let now = now_utc();
    tx.execute("INSERT INTO programs(id,name,raw_text,parsed_json,created_at,updated_at)
        VALUES(?1,?2,'',?3,?4,?4) ON CONFLICT(id) DO UPDATE SET name=?2,parsed_json=?3,updated_at=?4,deleted_at=NULL",
        params![pid,p.name,r.revision,now])?;
    change(tx, "programs", pid, source)?;

    let mut matched = HashMap::new();
    for m in &p.matches {
        let id = if let Some(ex) = &m.matched {
            ex.exercise_id.clone()
        } else {
            // The same file confirmed independently on two peers creates the same custom IDs.
            let id = format!("custom-{}", hash(&m.name.to_lowercase()));
            if tx.execute("INSERT INTO exercises(id,name,category,source,license,attribution,created_at,updated_at)
                VALUES(?1,?2,'strength','custom','Your own','Created by you',?3,?3)
                ON CONFLICT(id) DO UPDATE SET deleted_at=NULL, updated_at=?3 WHERE deleted_at IS NOT NULL",params![id,m.name,now])?>0 {
                change(tx,"exercises",&id,source)?;
            }
            id
        };
        matched.insert(&m.name, id);
    }
    let mut keep_days = HashSet::new();
    let mut keep_items = HashSet::new();
    let mut save_item=tx.prepare(
        "INSERT INTO program_items(id,day_id,exercise_id,exercise_name,sets,reps_min,reps_max,duration_s,load_text,load_kg,rest_s,notes,sort,superset_group,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?15)
         ON CONFLICT(id) DO UPDATE SET exercise_id=?3, exercise_name=?4, sets=?5,reps_min=?6,reps_max=?7,duration_s=?8,load_text=?9,load_kg=?10,rest_s=?11,notes=?12,sort=?13,superset_group=?14,updated_at=?15,deleted_at=NULL")?;
    let mut save_meta=tx.prepare(
        "INSERT INTO programme_items(id,stable_id,comparison,target,detail_json,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?6)
         ON CONFLICT(id) DO UPDATE SET comparison=?3,target=?4,detail_json=?5,updated_at=?6,deleted_at=NULL")?;
    for (di, d) in r.days.iter().enumerate() {
        keep_days.insert(&d.id);
        tx.execute("INSERT INTO program_days(id,program_id,name,sort,created_at,updated_at)
            VALUES(?1,?2,?3,?4,?5,?5) ON CONFLICT(id) DO UPDATE SET name=?3,sort=?4,updated_at=?5,deleted_at=NULL",params![d.id,pid,d.name,di as i64,now])?;
        change(tx, "program_days", &d.id, source)?;
        for (i, it) in d.items.iter().enumerate() {
            let id = format!("item-{}", hash(&format!("{}/{}", d.id, it.key)));
            let ex_id = matched
                .get(&it.name)
                .ok_or(Error::NotFound("matched exercise"))?;
            let rx = &it.rx;
            save_item.execute(params![
                id,
                d.id,
                ex_id,
                it.name,
                rx.sets,
                rx.reps_min,
                rx.reps_max,
                rx.duration_s,
                rx.load_text,
                rx.load_kg,
                rx.rest_s,
                it.target,
                i as i64,
                it.group,
                now
            ])?;
            change(tx, "program_items", &id, source)?;
            save_meta.execute(params![
                id,
                it.key,
                it.comparison,
                it.target,
                it.detail,
                now
            ])?;
            change(tx, "programme_items", &id, source)?;
            keep_items.insert(id);
        }
    }
    // Tombstone obsolete templates only. Overrides and historical targets live independently.
    let old:Vec<(String,Option<String>)>=tx.prepare("SELECT d.id,i.id FROM program_days d LEFT JOIN program_items i ON i.day_id=d.id AND i.deleted_at IS NULL WHERE d.program_id=?1 AND d.deleted_at IS NULL")?
        .query_map([pid],|row|Ok((row.get(0)?,row.get(1)?)))?.collect::<Result<_,_>>()?;
    for (day, item) in old {
        if let Some(item) = item
            && !keep_items.contains(&item)
        {
            retire(tx, "programme_items", &item, &now, source)?;
            retire(tx, "program_items", &item, &now, source)?;
        }
        if !keep_days.contains(&day) {
            retire(tx, "program_days", &day, &now, source)?;
        }
    }
    let s = &r.schedule;
    let mode =
        serde_json::to_string(&s.mode).map_err(|_| Error::Invalid("Invalid schedule.".into()))?;
    tx.execute("INSERT INTO workout_schedule(id,program_id,mode,mapping_json,start_date,end_date,created_at,updated_at)
        VALUES(?1,?2,'rotate',?3,?4,?5,?6,?6) ON CONFLICT(id) DO UPDATE SET mapping_json=?3,end_date=?5,updated_at=?6,deleted_at=NULL",
        params![s.id,pid,mode,s.start_date,s.end_date,now])?;
    change(tx, "workout_schedule", &s.id, source)
}
