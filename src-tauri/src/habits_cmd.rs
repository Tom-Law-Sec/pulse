//! Thin wrappers around the pulse-core habits/to-dos API. "Today" is the device's local date.

use crate::DbState;
use chrono::NaiveDate;
use pulse_core::{Error, Source};
use pulse_types::{Habit, HabitDetail, HabitInput, Overview, Todo, TodoInput};
use tauri::State;

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// User-facing message; storage errors are logged without data values.
pub(crate) fn msg(e: Error) -> String {
    if let Error::Db(inner) = &e {
        log::error!("db: {inner}");
    }
    e.to_string()
}

pub(crate) fn with<T>(
    db: &State<'_, DbState>,
    f: impl FnOnce(&mut pulse_core::Db) -> Result<T, Error>,
) -> Result<T, String> {
    let mut g = db
        .lock()
        .map_err(|_| "The app hit an internal error. Restart it.".to_string())?;
    f(&mut g).map_err(msg)
}

#[tauri::command(rename_all = "snake_case")]
pub fn habits_overview(db: State<'_, DbState>, days: u64) -> Result<Overview, String> {
    with(&db, |d| d.overview(today(), days.clamp(1, 366)))
}

#[tauri::command(rename_all = "snake_case")]
pub fn habit_detail(db: State<'_, DbState>, id: String) -> Result<HabitDetail, String> {
    with(&db, |d| d.habit_detail(&id, today()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn list_habits(db: State<'_, DbState>, include_archived: bool) -> Result<Vec<Habit>, String> {
    with(&db, |d| d.list_habits(include_archived))
}

#[tauri::command(rename_all = "snake_case")]
pub fn create_habit(db: State<'_, DbState>, input: HabitInput) -> Result<Habit, String> {
    with(&db, |d| d.create_habit(&input, today(), Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn update_habit(
    db: State<'_, DbState>,
    id: String,
    input: HabitInput,
) -> Result<Habit, String> {
    with(&db, |d| d.update_habit(&id, &input, today(), Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn archive_habit(db: State<'_, DbState>, id: String, archived: bool) -> Result<(), String> {
    with(&db, |d| d.set_habit_archived(&id, archived, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn delete_habit(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.delete_habit(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn restore_habit(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.restore_habit(&id, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn reorder_habits(db: State<'_, DbState>, ids: Vec<String>) -> Result<(), String> {
    with(&db, |d| d.reorder_habits(&ids, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_habit_log(
    db: State<'_, DbState>,
    habit_id: String,
    date: NaiveDate,
    value: Option<f64>,
    steps: Vec<bool>,
) -> Result<(), String> {
    with(&db, |d| {
        d.set_log(&habit_id, date, value, &steps, today(), Source::Ui)
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn add_todo(db: State<'_, DbState>, input: TodoInput) -> Result<Todo, String> {
    with(&db, |d| d.add_todo(&input, Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_todo_done(db: State<'_, DbState>, id: String, done: bool) -> Result<(), String> {
    with(&db, |d| d.set_todo_done(&id, done, today(), Source::Ui))
}

#[tauri::command(rename_all = "snake_case")]
pub fn delete_todo(db: State<'_, DbState>, id: String) -> Result<(), String> {
    with(&db, |d| d.delete_todo(&id, Source::Ui))
}
