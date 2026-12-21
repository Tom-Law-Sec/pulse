//! Lightweight daily to-dos, optionally attached to a habit.

use crate::db::{Op, Source, log_change, new_id, now_utc};
use crate::{Db, Error};
use chrono::NaiveDate;
use pulse_types::{Todo, TodoInput};
use rusqlite::params;

impl Db {
    pub fn add_todo(&mut self, input: &TodoInput, source: Source) -> Result<Todo, Error> {
        let title = input.title.trim();
        if title.is_empty() || title.chars().count() > 200 {
            return Err(Error::Invalid("Write a to-do of 1–200 characters.".into()));
        }
        if let Some(h) = &input.habit_id {
            self.habit(h)?;
        }
        let (id, now) = (new_id(), now_utc());
        let tx = self.conn.transaction()?;
        let sort: i64 = tx.query_row("SELECT COALESCE(MAX(sort), 0) + 1 FROM todos", [], |r| {
            r.get(0)
        })?;
        tx.execute(
            "INSERT INTO todos (id, title, due_local_date, habit_id, sort, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![id, title, input.due.map(|d| d.to_string()), input.habit_id, sort, now],
        )?;
        log_change(&tx, "todos", &id, Op::Insert, source)?;
        tx.commit()?;
        Ok(Todo {
            id,
            title: title.into(),
            due: input.due,
            done: false,
            habit_id: input.habit_id.clone(),
            sort,
        })
    }

    pub fn set_todo_done(
        &mut self,
        id: &str,
        done: bool,
        today: NaiveDate,
        source: Source,
    ) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let n = tx.execute(
            "UPDATE todos SET done_at = ?2, done_local_date = ?4, updated_at = ?3 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, done.then_some(&now), now, done.then(|| today.to_string())],
        )?;
        if n == 0 {
            return Err(Error::NotFound("to-do"));
        }
        log_change(&tx, "todos", id, Op::Update, source)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_todo(&mut self, id: &str, source: Source) -> Result<(), Error> {
        let now = now_utc();
        let tx = self.conn.transaction()?;
        let n = tx.execute("UPDATE todos SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL", params![id, now])?;
        if n == 0 {
            return Err(Error::NotFound("to-do"));
        }
        log_change(&tx, "todos", id, Op::Delete, source)?;
        tx.commit()?;
        Ok(())
    }

    /// Open to-dos due today, overdue or undated, plus those finished today.
    pub fn todos_for(&self, today: NaiveDate) -> Result<Vec<Todo>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, due_local_date, done_at, habit_id, sort FROM todos
             WHERE deleted_at IS NULL
               AND ((done_at IS NULL AND (due_local_date IS NULL OR due_local_date <= ?1))
                    OR done_local_date = ?1)
             ORDER BY done_at IS NOT NULL, sort",
        )?;
        let rows = stmt.query_map([today.to_string()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?;
        rows.map(|r| {
            let (id, title, due, done_at, habit_id, sort) = r?;
            Ok(Todo {
                id,
                title,
                due: due.and_then(|d| d.parse().ok()),
                done: done_at.is_some(),
                habit_id,
                sort,
            })
        })
        .collect()
    }
}
