//! Wren's tools (Part A), served to Hermes by `pulse-mcp`.
//!
//! Reads are never restricted. Every result carries `as_of` (when a phone last synced) and the
//! untrusted-data notice. Writes go through the same `pulse-core` methods as the app, tagged
//! `source = "wren"`, and are logged in `agent_actions` with a 24 h undo. Deleting more than
//! three items waits for the user's yes on the phone. No tool moves money.

use crate::wren::{self, DATA_NOTICE};
use crate::{Hub, files, now};
use chrono::{Datelike, NaiveDate};
use pulse_core::{Db, Error, Source, StartFrom};
use pulse_types::{
    CategoryInput, EntityKind, EventInput, ExerciseInput, Feel, FoodData, HabitInput, MealInput,
    MealSlot, NoteInput, NutritionTargets, ProgramInput, ScheduleInput, SetInput, TodoInput,
    TxInput,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

mod programmes;

/// Deletes above this many items wait for the user's yes.
pub const BULK_LIMIT: usize = 3;

struct Tool {
    name: &'static str,
    description: &'static str,
    /// JSON-schema `properties` and `required`.
    props: fn() -> Value,
    required: &'static [&'static str],
}

fn none() -> Value {
    json!({})
}

macro_rules! props {
    ($($k:literal : $v:tt),* $(,)?) => {{ || json!({ $($k: $v),* }) }};
}

const DATE: &str = "Local date YYYY-MM-DD. Default: today.";
const CONVERSATION: &str = "Default: the main conversation.";

fn tools() -> Vec<Tool> {
    vec![
        // ---- reads ----
        Tool {
            name: "access.status",
            description: "Read the current owner access mode for every Wren chat. Check this before acting. Review previews changes, Ask waits for owner approval, Automatic runs routine plans, Full grants supported operations and permitted file reads. Only the authenticated owner can change mode. Never suggest escalating access to work around a refusal.",
            props: none,
            required: &[],
        },
        Tool {
            name: "pulse.schema",
            description: "Every readable view (wren_*) with its columns and what it holds. Start here to write pulse.query SQL.",
            props: none,
            required: &[],
        },
        Tool {
            name: "pulse.query",
            description: "Read anything: one SQLite SELECT over the wren_* views (see pulse.schema). Read-only, 3 s limit, up to 1000 rows.",
            props: props!("sql": {"type": "string"}, "limit": {"type": "integer"}),
            required: &["sql"],
        },
        Tool {
            name: "today_overview",
            description: "The day at a glance: habits due and done, to-dos, planned sessions, meals vs targets, month spend, calendar, insights, unanswered check-ins and pending confirmations.",
            props: props!("date": {"type": "string", "description": DATE}),
            required: &[],
        },
        Tool {
            name: "search_everything",
            description: "Search notes, to-dos, habits, events, transactions, meals, workouts, programs and messages. Results are labelled by module.",
            props: props!("query": {"type": "string"}, "limit": {"type": "integer"}),
            required: &["query"],
        },
        Tool {
            name: "habits.list",
            description: "All habits with today's state, streaks and 7-day cells.",
            props: props!("date": {"type": "string", "description": DATE}),
            required: &[],
        },
        Tool {
            name: "habits.get",
            description: "One habit: stats, streaks, strength, heatmap, linked notes.",
            props: props!("id": {"type": "string"}, "date": {"type": "string", "description": DATE}),
            required: &["id"],
        },
        Tool {
            name: "todos.list",
            description: "To-dos for a day (open, plus done that day).",
            props: props!("date": {"type": "string", "description": DATE}),
            required: &[],
        },
        Tool {
            name: "notes.search",
            description: "Full-text search of notes.",
            props: props!("query": {"type": "string"}, "limit": {"type": "integer"}),
            required: &["query"],
        },
        Tool {
            name: "notes.get",
            description: "One note with its full Markdown body, tags and links.",
            props: props!("id": {"type": "string"}),
            required: &["id"],
        },
        Tool {
            name: "calendar.range",
            description: "Calendar events between two dates, recurring ones expanded.",
            props: props!("from": {"type": "string"}, "to": {"type": "string"}),
            required: &["from", "to"],
        },
        Tool {
            name: "workouts.history",
            description: "Recent workouts with volume, PRs and feel.",
            props: props!("limit": {"type": "integer"}),
            required: &[],
        },
        Tool {
            name: "workouts.get",
            description: "One workout with prescribed targets, item IDs, last comparable loads, actual sets (weight, reps, duration, RPE), exercise library primary and secondary muscles, feel and notes. Count completed non-warmup sets only. Primary takes precedence over secondary.",
            props: props!("id": {"type": "string"}),
            required: &["id"],
        },
        Tool {
            name: "workouts.sessions",
            description: "Sessions for a local date, including programme week and cycle. For moved or repeated days use schedule_id and original_date to identify the occurrence.",
            props: props!("date": {"type": "string", "description": DATE}),
            required: &[],
        },
        Tool {
            name: "workouts.programmes",
            description: "Multi-week programmes on a local date, including rest days. Current week, template week, cycle, next session and targets. Use workouts.get for logged actuals.",
            props: props!("date": {"type": "string", "description": DATE}),
            required: &[],
        },
        Tool {
            name: "health.day",
            description: "A day's training, activity and steps.",
            props: props!("date": {"type": "string", "description": DATE}),
            required: &[],
        },
        Tool {
            name: "nutrition.uk_foods",
            description: "Search the UK CoFID reference offline. Typical nutrients per 100 g only. Verify against the packet before using as a custom food. No barcode match or meal entry.",
            props: props!("query": {"type": "string", "description": "Food name, for example porridge oats."}),
            required: &["query"],
        },
        Tool {
            name: "nutrition.day",
            description: "A day's meals, totals and targets.",
            props: props!("date": {"type": "string", "description": DATE}),
            required: &[],
        },
        Tool {
            name: "finance.month",
            description: "A month's in, out, net, spending by category vs budget, and daily spend.",
            props: props!("month": {"type": "string", "description": "YYYY-MM. Default: this month."}),
            required: &[],
        },
        Tool {
            name: "finance.categories",
            description: "Finance categories and budgets.",
            props: none,
            required: &[],
        },
        Tool {
            name: "finance.dashboard",
            description: "The user's finance overview from Ada Finance: net worth, cash and card balances, investments (accounts, value, allocation, performance, fees), ISA allowance, budgets, subscriptions, upcoming bills, goals. Amounts in pence (GBP). Each view has its own as_of.",
            props: none,
            required: &[],
        },
        Tool {
            name: "finance.uncategorised",
            description: "Uncategorised transactions grouped by payee, biggest group first. Sort them with finance.categorise items (or finance.add_rule for payees that recur). with_ids adds transaction ids, rarely needed.",
            props: props!("limit": {"type": "integer"}, "with_ids": {"type": "boolean"}),
            required: &[],
        },
        Tool {
            name: "notifications.history",
            description: "Every proactive message sent to the phone and the user's answer (done, not_yet, snooze, reply text, or none).",
            props: props!("limit": {"type": "integer"}),
            required: &[],
        },
        Tool {
            name: "actions.list",
            description: "Wren's own recent writes, with status and undo window.",
            props: props!("limit": {"type": "integer"}),
            required: &[],
        },
        // ---- writes (source = wren, undo 24 h) ----
        Tool {
            name: "habits.log",
            description: "Check off, backfill or set an amount for a habit on a day. value null clears it.",
            props: props!("habit_id": {"type": "string"}, "date": {"type": "string", "description": DATE}, "value": {"type": ["number", "null"]}, "steps": {"type": "array", "items": {"type": "boolean"}}),
            required: &["habit_id"],
        },
        Tool {
            name: "todos.add",
            description: "Add a to-do.",
            props: props!("title": {"type": "string"}, "due": {"type": "string"}, "habit_id": {"type": "string"}),
            required: &["title"],
        },
        Tool {
            name: "todos.set_done",
            description: "Complete or reopen a to-do.",
            props: props!("id": {"type": "string"}, "done": {"type": "boolean"}),
            required: &["id", "done"],
        },
        Tool {
            name: "todos.delete",
            description: "Delete to-dos. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "notes.create",
            description: "Create a note (Markdown).",
            props: props!("title": {"type": "string"}, "body_md": {"type": "string"}, "folder": {"type": "string"}, "tags": {"type": "array", "items": {"type": "string"}}, "pinned": {"type": "boolean"}),
            required: &["title", "body_md"],
        },
        Tool {
            name: "notes.update",
            description: "Replace a note's title, body, folder, tags and pin.",
            props: props!("id": {"type": "string"}, "title": {"type": "string"}, "body_md": {"type": "string"}, "folder": {"type": "string"}, "tags": {"type": "array", "items": {"type": "string"}}, "pinned": {"type": "boolean"}),
            required: &["id", "title", "body_md"],
        },
        Tool {
            name: "notes.link",
            description: "Link a note to a habit, note, workout, event, transaction or meal.",
            props: props!("note_id": {"type": "string"}, "kind": {"type": "string", "enum": ["habit", "note", "workout", "event", "transaction", "meal"]}, "target_id": {"type": "string"}),
            required: &["note_id", "kind", "target_id"],
        },
        Tool {
            name: "notes.delete",
            description: "Delete notes. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "calendar.create",
            description: "Add a calendar event; the hub pushes it to Nextcloud.",
            props: props!("calendar_id": {"type": "string"}, "summary": {"type": "string"}, "location": {"type": "string"}, "all_day": {"type": "boolean"}, "start_date": {"type": "string"}, "start_time": {"type": "string", "description": "HH:MM"}, "end_date": {"type": "string"}, "end_time": {"type": "string"}),
            required: &["calendar_id", "summary", "start_date", "end_date"],
        },
        Tool {
            name: "calendar.update",
            description: "Change a calendar event.",
            props: props!("id": {"type": "string"}, "calendar_id": {"type": "string"}, "summary": {"type": "string"}, "location": {"type": "string"}, "all_day": {"type": "boolean"}, "start_date": {"type": "string"}, "start_time": {"type": "string"}, "end_date": {"type": "string"}, "end_time": {"type": "string"}),
            required: &["id", "calendar_id", "summary", "start_date", "end_date"],
        },
        Tool {
            name: "calendar.delete",
            description: "Delete calendar events. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "nutrition.log_meal",
            description: "Log a food portion.",
            props: props!("local_date": {"type": "string"}, "slot": {"type": "string", "enum": ["breakfast", "lunch", "dinner", "snacks"]}, "food_id": {"type": "string"}, "grams": {"type": "number"}),
            required: &["local_date", "slot", "food_id", "grams"],
        },
        Tool {
            name: "nutrition.delete_meals",
            description: "Remove logged meals. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "nutrition.set_targets",
            description: "Set daily kcal and macro targets from a date.",
            props: props!("from": {"type": "string"}, "kcal": {"type": "number"}, "protein_g": {"type": "number"}, "fat_g": {"type": "number"}, "carbs_g": {"type": "number"}),
            required: &["from"],
        },
        Tool {
            name: "workouts.add_session",
            description: "Plan a program day on a date.",
            props: props!("day_id": {"type": "string"}, "date": {"type": "string"}),
            required: &["day_id", "date"],
        },
        Tool {
            name: "workouts.skip_session",
            description: "Skip a planned session.",
            props: props!("date": {"type": "string"}, "day_id": {"type": "string"}, "schedule_id": {"type": "string"}, "original_date": {"type": "string"}),
            required: &["date", "day_id"],
        },
        Tool {
            name: "workouts.move_session",
            description: "Move a planned session to another date.",
            props: props!("date": {"type": "string"}, "day_id": {"type": "string"}, "to": {"type": "string"}, "schedule_id": {"type": "string"}, "original_date": {"type": "string"}),
            required: &["date", "day_id", "to"],
        },
        Tool {
            name: "workouts.start",
            description: "Start or resume a scheduled workout using date, day_id, schedule_id and original_date from workouts.sessions. Omit day_id to start empty.",
            props: props!("date": {"type": "string", "description": DATE}, "day_id": {"type": "string"}, "schedule_id": {"type": "string"}, "original_date": {"type": "string"}),
            required: &[],
        },
        Tool {
            name: "workouts.add_set",
            description: "Add a set for an exercise. Supply item_id from workouts.get for repeated programme exercises. Returns the set id.",
            props: props!("workout_id": {"type": "string"}, "exercise_id": {"type": "string"}, "warmup": {"type": "boolean"}, "item_id": {"type":"string"}),
            required: &["workout_id", "exercise_id"],
        },
        Tool {
            name: "workouts.update_set",
            description: "Record a set's weight, reps, duration, RPE and done.",
            props: props!("set_id": {"type": "string"}, "weight_kg": {"type": "number"}, "reps": {"type": "integer"}, "duration_s": {"type": "integer"}, "rpe": {"type": "number"}, "is_warmup": {"type": "boolean"}, "done": {"type": "boolean"}),
            required: &["set_id"],
        },
        Tool {
            name: "workouts.record_result",
            description: "Record or correct one programme item's actual outcome in an open workout, such as distance, watts, actual RIR, checks or left and right results. Pass item_id from workouts.get and up to 240 characters. Record individual sets with workouts.update_set.",
            props: props!("workout_id": {"type":"string"}, "item_id": {"type":"string"}, "result": {"type":"string","maxLength":240}),
            required: &["workout_id", "item_id", "result"],
        },
        Tool {
            name: "workouts.finish",
            description: "Finish a workout with a 1-10 feel score and note.",
            props: props!("id": {"type": "string"}, "score": {"type": "integer"}, "note": {"type": "string"}),
            required: &["id", "score"],
        },
        Tool {
            name: "finance.add_transaction",
            description: "Record a manual transaction (it records money already spent or received; it never moves money). Amount in minor units, always positive.",
            props: props!("local_date": {"type": "string"}, "amount_minor": {"type": "integer"}, "currency": {"type": "string"}, "direction": {"type": "string", "enum": ["in", "out"]}, "category_id": {"type": "string"}, "payee": {"type": "string"}, "note": {"type": "string"}),
            required: &["local_date", "amount_minor", "currency", "direction"],
        },
        Tool {
            name: "finance.add_category",
            description: "Add a finance category with an optional monthly budget.",
            props: props!("name": {"type": "string"}, "kind": {"type": "string", "enum": ["in", "out"]}, "colour": {"type": "string"}, "icon": {"type": "string"}, "budget_minor": {"type": "integer"}),
            required: &["name", "kind"],
        },
        Tool {
            name: "finance.delete_transactions",
            description: "Delete transactions. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "reminders.create",
            description: "Send the user a check-in or reminder notification now.",
            props: props!("title": {"type": "string"}, "body": {"type": "string"}, "kind": {"type": "string", "enum": ["checkin", "reminder"]}),
            required: &["title", "body"],
        },
        Tool {
            name: "habits.create",
            description: "Create a habit. kind: check|amount|avoid. schedule: {\"type\":\"daily\"} | {\"type\":\"weekdays\",\"days\":[1..7]} | {\"type\":\"every_n_days\",\"n\":2} | {\"type\":\"per_week\",\"n\":3} | {\"type\":\"per_month\",\"n\":4}.",
            props: props!("name": {"type": "string"}, "kind": {"type": "string", "enum": ["check", "amount", "avoid"]}, "schedule": {"type": "object"}, "target": {"type": "number"}, "unit": {"type": "string"}, "colour": {"type": "string"}, "icon": {"type": "string"}, "steps": {"type": "array", "items": {"type": "string"}}),
            required: &["name", "kind", "schedule"],
        },
        Tool {
            name: "habits.update",
            description: "Replace a habit's settings (same fields as habits.create).",
            props: props!("id": {"type": "string"}, "name": {"type": "string"}, "kind": {"type": "string"}, "schedule": {"type": "object"}, "target": {"type": "number"}, "unit": {"type": "string"}, "colour": {"type": "string"}, "icon": {"type": "string"}, "steps": {"type": "array", "items": {"type": "string"}}),
            required: &["id", "name", "kind", "schedule"],
        },
        Tool {
            name: "habits.archive",
            description: "Archive or unarchive a habit.",
            props: props!("id": {"type": "string"}, "archived": {"type": "boolean"}),
            required: &["id", "archived"],
        },
        Tool {
            name: "habits.delete",
            description: "Delete habits. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "habits.restore",
            description: "Bring back a deleted habit.",
            props: props!("id": {"type": "string"}),
            required: &["id"],
        },
        Tool {
            name: "habits.reorder",
            description: "Set the habit order (all habit ids, in order).",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "notes.set_pinned",
            description: "Pin or unpin a note.",
            props: props!("id": {"type": "string"}, "pinned": {"type": "boolean"}),
            required: &["id", "pinned"],
        },
        Tool {
            name: "notes.restore",
            description: "Bring back a deleted note.",
            props: props!("id": {"type": "string"}),
            required: &["id"],
        },
        Tool {
            name: "notes.unlink",
            description: "Remove a note's link.",
            props: props!("note_id": {"type": "string"}, "kind": {"type": "string"}, "target_id": {"type": "string"}),
            required: &["note_id", "kind", "target_id"],
        },
        Tool {
            name: "calendar.set",
            description: "Show or hide a calendar, or make it the default for new events (Wren's calendar list on the hub).",
            props: props!("id": {"type": "string"}, "enabled": {"type": "boolean"}, "default": {"type": "boolean"}),
            required: &["id", "enabled"],
        },
        Tool {
            name: "finance.update_transaction",
            description: "Change a transaction (same fields as finance.add_transaction). It edits a record; it never moves money.",
            props: props!("id": {"type": "string"}, "local_date": {"type": "string"}, "amount_minor": {"type": "integer"}, "currency": {"type": "string"}, "direction": {"type": "string", "enum": ["in", "out"]}, "category_id": {"type": "string"}, "payee": {"type": "string"}, "note": {"type": "string"}),
            required: &["id", "local_date", "amount_minor", "currency", "direction"],
        },
        Tool {
            name: "finance.categorise",
            description: "Sort spending. Best: items, a list of {payee, category}, using the payee text from finance.uncategorised and the category's name; every uncategorised transaction of that payee gets it. Up to 100 items a call. Or ids (from with_ids) with category (name or id; omit to clear). Undoable as one action.",
            props: props!("items": {"type": "array", "items": {"type": "object", "properties": {"payee": {"type": "string"}, "category": {"type": "string"}}, "required": ["payee", "category"]}}, "ids": {"type": "array", "items": {"type": "string"}}, "category": {"type": "string"}, "category_id": {"type": "string"}),
            required: &[],
        },
        Tool {
            name: "finance.restore_transaction",
            description: "Bring back a deleted transaction.",
            props: props!("id": {"type": "string"}),
            required: &["id"],
        },
        Tool {
            name: "finance.add_rule",
            description: "Auto-categorise: payees containing pattern get category_id.",
            props: props!("pattern": {"type": "string"}, "category_id": {"type": "string"}),
            required: &["pattern", "category_id"],
        },
        Tool {
            name: "finance.delete_rules",
            description: "Delete categorisation rules. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "finance.apply_rules",
            description: "Apply the rules to uncategorised transactions.",
            props: none,
            required: &[],
        },
        Tool {
            name: "finance.undo_import",
            description: "Remove every transaction from one CSV import batch. Always waits for the user's yes.",
            props: props!("batch_id": {"type": "string"}),
            required: &["batch_id"],
        },
        Tool {
            name: "workouts.create_exercise",
            description: "Add a custom exercise.",
            props: props!("name": {"type": "string"}, "primary": {"type": "array", "items": {"type": "string"}}, "equipment": {"type": "string"}, "instructions": {"type": "string"}),
            required: &["name"],
        },
        Tool {
            name: programmes::IMPORT,
            description: "Preview a v1 workout programme from an owner's attached JSON file. Pass its id directly from the attachment or chat.files, plus the first local training date. Never copy or reconstruct the file. Show the planned dates and exercise matches. Only the owner can confirm on the phone, even in Full access. Review mode only previews.",
            props: props!("file_id": {"type":"string"}, "start_date": {"type":"string","format":"date","description":"First local training day YYYY-MM-DD"}),
            required: &["file_id", "start_date"],
        },
        Tool {
            name: "workouts.save_program",
            description: "Create a training program from plain text, one day per heading (the app's program format).",
            props: props!("name": {"type": "string"}, "raw_text": {"type": "string"}),
            required: &["name", "raw_text"],
        },
        Tool {
            name: "workouts.delete_programs",
            description: "Delete programs. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "workouts.set_schedule",
            description: "Schedule a program. mode: {\"mode\":\"weekdays\",\"days\":[[1,\"day_id\"]]} or {\"mode\":\"rotate\",\"weekdays\":[1,3,5],\"order\":[\"day_id\"]}.",
            props: props!("program_id": {"type": "string"}, "mode": {"type": "object"}, "start_date": {"type": "string"}, "end_date": {"type": "string"}),
            required: &["program_id", "mode", "start_date"],
        },
        Tool {
            name: "workouts.unskip_session",
            description: "Undo skipping a planned session.",
            props: props!("date": {"type": "string"}, "day_id": {"type": "string"}, "schedule_id": {"type": "string"}, "original_date": {"type": "string"}),
            required: &["date", "day_id"],
        },
        Tool {
            name: "workouts.add_exercise",
            description: "Add an exercise to a workout.",
            props: props!("workout_id": {"type": "string"}, "exercise_id": {"type": "string"}),
            required: &["workout_id", "exercise_id"],
        },
        Tool {
            name: "workouts.remove_exercise",
            description: "Remove one exercise and its sets. Supply item_id from workouts.get for repeated programme exercises.",
            props: props!("workout_id": {"type": "string"}, "exercise_id": {"type": "string"}, "item_id": {"type":"string"}),
            required: &["workout_id", "exercise_id"],
        },
        Tool {
            name: "workouts.delete_sets",
            description: "Delete sets. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "workouts.delete",
            description: "Delete workouts. More than 3 waits for the user's yes.",
            props: props!("ids": {"type": "array", "items": {"type": "string"}}),
            required: &["ids"],
        },
        Tool {
            name: "workouts.set_duration",
            description: "Set a workout's duration in minutes.",
            props: props!("id": {"type": "string"}, "minutes": {"type": "integer"}),
            required: &["id", "minutes"],
        },
        Tool {
            name: "workouts.merge_activity",
            description: "Merge a Gadgetbridge activity into a workout.",
            props: props!("activity_id": {"type": "string"}, "workout_id": {"type": "string"}),
            required: &["activity_id", "workout_id"],
        },
        Tool {
            name: "workouts.unmerge_activity",
            description: "Split a merged Gadgetbridge activity back out.",
            props: props!("activity_id": {"type": "string"}),
            required: &["activity_id"],
        },
        Tool {
            name: "nutrition.create_food",
            description: "Add a custom food. per_100g: {kcal, protein, fat, carbs, sugar, salt}.",
            props: props!("name": {"type": "string"}, "brand": {"type": "string"}, "barcode": {"type": "string"}, "per_100g": {"type": "object"}, "serving_g": {"type": "number"}),
            required: &["name", "per_100g"],
        },
        Tool {
            name: "nutrition.update_meal",
            description: "Change a logged meal's slot or grams.",
            props: props!("id": {"type": "string"}, "slot": {"type": "string", "enum": ["breakfast", "lunch", "dinner", "snacks"]}, "grams": {"type": "number"}),
            required: &["id", "slot", "grams"],
        },
        Tool {
            name: "nutrition.restore_meal",
            description: "Bring back a deleted meal.",
            props: props!("id": {"type": "string"}),
            required: &["id"],
        },
        Tool {
            name: "nutrition.copy_day",
            description: "Copy every meal from one day to another.",
            props: props!("from": {"type": "string"}, "to": {"type": "string"}),
            required: &["from", "to"],
        },
        Tool {
            name: "ops.propose",
            description: "Run a fix or a look around as root on one of the owner's servers. `media-server` is the optional remote host; `home-server` is the host running the hub. Check which one the owner means: every result names its host.\n\
Check access.status first. The current mode overrides this Automatic mode guide. NO TAP: a plan runs at once and this call returns its result (status done or failed) when every step is one of: logs; disk_usage; inspect_container; restart_container or update_container of an ordinary container; restart_unit of a unit on the owner's list; or a shell step that is ONE plain read-only command: df du ls stat lsblk findmnt free uptime uname lscpu nproc lsusb lspci sensors hostname date id whoami w who last ps ip ping(-c 1 to 5) smartctl(-a -H -i -A /dev/x) netbird status; ss with letters only, like ss -tulnp; systemctl status|is-active|is-enabled|is-failed|list-units|list-unit-files|list-timers; journalctl (no -f); docker ps|images|info|version|top X|logs X|stats --no-stream|system df|compose ls (no --format, --no-trunc or -f to follow); zpool status|list; zfs list|get; btrfs filesystem df|show|usage. It may be piped into at most two of grep, head, tail, sort, uniq, wc with plain flags and no file names. Never use quotes, ; && || $ > < * ? ( ) or sudo: those need a tap. Use full paths. Split work into several steps instead of joining commands; use inspect_container, not docker inspect.\n\
READING FILES: use read_file, search_file, list_dir and find_files, not cat, sed, grep or find. The first time, the owner gets one card to let you read on that server for an hour; once they tap it you are told and reading needs no tap. Secrets can't be read. Never file a card just to look at something.\n\
ONE CARD PER PROBLEM: first find the cause, then file a single plan that holds the whole fix: a copy of each file it changes, the change, a check, and the restart. Say in the summary what is wrong and what the fix does, in plain words. Fill in if_it_happens_again: its steps then run by themselves whenever the target fails again (3 times in 24 hours at most). Put there only what helps the next time, such as clearing a stale file and a restart, not the edit you are making now. Don't file variants of a card that is waiting.\n\
NEEDS A TAP: any other shell command (deletes, installs, OS upgrades, reboots, firewall, users, permissions); restarts and updates of databases, caches, vaultwarden, gateways, finance, forgejo, nextcloud, paperless, immich, caddy, adguard, open-webui, model services, hermes, cloudflared, netbird and whatever else the owner listed; a 4th automatic restart or update of one target in 24 hours; everything while the emergency stop is on. Such a plan returns at once with status pending: a card is filed in Pulse and Vela. Don't ask the user about it or wait in this conversation: carry on with the rest of the task, mention the card in the final answer, and read the outcome later with ops.status (it is not sent to this conversation). Never assume approval.\n\
A read-only step is stopped after 30 seconds, and `clipped` true means the output was cut. So fix routine problems yourself and report afterwards. Status running means it is taking long: use ops.status, don't file it again.",
            props: props!(
                "host": {"type": "string", "enum": ["home-server", "media-server"], "description": "media-server is the optional remote host."},
                "summary": {"type": "string", "description": "What is wrong and what the plan does (≤ 500 characters)."},
                "steps": {"type": "array", "description": "Up to 20 steps, each one of: {\"action\":\"restart_unit\",\"unit\":\"x.service\"} | {\"action\":\"restart_container\",\"name\":\"x\"} | {\"action\":\"update_container\",\"name\":\"x\"} (docker compose pull and recreate, rolled back if it does not come up) | {\"action\":\"inspect_container\",\"name\":\"x\"} (state, health, restarts, image, networks, ports, mounts) | {\"action\":\"logs\",\"target\":\"x\",\"lines\":200} | {\"action\":\"disk_usage\"} | {\"action\":\"read_file\",\"path\":\"/x\",\"from\":1,\"lines\":200} | {\"action\":\"search_file\",\"path\":\"/x\",\"pattern\":\"a|b\"} | {\"action\":\"list_dir\",\"path\":\"/x\"} | {\"action\":\"find_files\",\"path\":\"/x\",\"name\":\"*.yml\"} | {\"action\":\"shell\",\"command\":\"...\"} (runs as root). Model units, the model router, nvidia tools and the stop flag are refused.", "items": {"type": "object"}},
                "risk": {"type": "string", "enum": ["low", "medium", "high"]},
                "if_it_happens_again": {"description": "Needed for a plan that changes something. {\"target\": \"x.service\" or a container name, \"steps\": [...]}: what may run without asking whenever that target fails again. Or \"no\"."},
                "undo": {"type": "string", "description": "How to undo it, or why nothing needs undoing."},
                "conversation": {"type": "string", "description": "The id of the Pulse chat conversation you are in, if you were told one: the card and the result appear there."},
            ),
            required: &["host", "summary", "steps", "risk", "undo"],
        },
        Tool {
            name: "ops.status",
            description: "A plan's host, steps and state (pending, approved, denied, detail, expired, running, done, failed, unknown — the run may or may not have happened; check before re-proposing), the owner's detail text, and the run's result.",
            props: props!("plan_id": {"type": "string"}),
            required: &["plan_id"],
        },
        Tool {
            name: "ops.saved_fixes",
            description: "The fixes the owner lets run by themselves when a service or container fails again: server, target, steps, since when.",
            props: props!(),
            required: &[],
        },
        Tool {
            name: "ops.forget_fix",
            description: "Drop a saved fix, so that trouble needs the owner's tap again. Use it when the owner asks, or when the fix does harm.",
            props: props!("host": {"type": "string", "enum": ["home-server", "media-server"]}, "target": {"type": "string", "description": "As ops.saved_fixes shows it."}),
            required: &["host", "target"],
        },
        Tool {
            name: "chat.files",
            description: "Files in a chat conversation, newest first: id, name, type, size, who sent it, and whether chat.read_file can read it.",
            props: props!("conversation_id": {"type": "string", "description": CONVERSATION}),
            required: &[],
        },
        Tool {
            name: "chat.read_file",
            description: "Read part of a UTF-8 text file, Word document (.docx) or PDF text layer. Image-only scans need OCR. next_offset is null at the end. Use workouts.import_program directly for an attached programme.",
            props: props!("id": {"type": "string"}, "offset": {"type": "integer", "description": "next_offset of the last reply. Default: 0."}, "limit": {"type": "integer", "description": "Bytes, at most 131072. Default: 32768."}),
            required: &["id"],
        },
        Tool {
            name: "chat.send_file",
            description: "Put a file in the chat, at most 25 MB, given as text (UTF-8) or data (base64). PNG, JPEG, GIF and WebP show as pictures; everything else is a download. Programs and installers (.apk, .exe, .bat, .jar ...) are refused. The name gets one ending that fits the content. A big file can go in pieces: set more on every piece but the last, and repeat the upload_id from the reply, with its received as offset. If a reply got lost, look in chat.files before you send the file again.",
            props: props!("name": {"type": "string", "description": "File name with its ending."}, "mime": {"type": "string"}, "text": {"type": "string"}, "data": {"type": "string", "description": "Base64."}, "caption": {"type": "string"}, "conversation_id": {"type": "string", "description": CONVERSATION}, "upload_id": {"type": "string"}, "offset": {"type": "integer"}, "more": {"type": "boolean"}),
            required: &["name", "mime"],
        },
        Tool {
            name: "actions.undo",
            description: "Undo one of Wren's writes (within 24 h, if nothing changed since).",
            props: props!("id": {"type": "string"}),
            required: &["id"],
        },
    ]
}

/// MCP `tools/list` entries.
pub fn list() -> Vec<Value> {
    tools()
        .into_iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": { "type": "object", "properties": (t.props)(), "required": t.required },
            })
        })
        .collect()
}

pub fn names() -> Vec<&'static str> {
    tools().into_iter().map(|t| t.name).collect()
}

fn get<T: DeserializeOwned>(a: &Value, k: &str) -> Result<T, String> {
    serde_json::from_value(a.get(k).cloned().unwrap_or(Value::Null))
        .map_err(|e| format!("{k}: {e}"))
}

fn opt<T: DeserializeOwned>(a: &Value, k: &str) -> Result<Option<T>, String> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| format!("{k}: {e}")),
    }
}

/// The whole object, minus `drop`, as a DTO.
fn whole<T: DeserializeOwned>(a: &Value, drop: &[&str]) -> Result<T, String> {
    let mut a = a.clone();
    if let Some(m) = a.as_object_mut() {
        for k in drop {
            m.remove(*k);
        }
    }
    serde_json::from_value(a).map_err(|e| e.to_string())
}

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

fn date(a: &Value, k: &str) -> Result<NaiveDate, String> {
    Ok(opt(a, k)?.unwrap_or_else(today))
}

fn workout_date(hub: &Hub, args: &Value) -> Result<NaiveDate, String> {
    if let Some(day) = opt(args, "date")? {
        return Ok(day);
    }
    let zone = store(hub)?
        .device_setting("tz")
        .map_err(|e| e.to_string())?;
    Ok(zone
        .and_then(|z| z.parse::<chrono_tz::Tz>().ok())
        .map_or_else(today, |z| chrono::Utc::now().with_timezone(&z).date_naive()))
}

fn e(err: Error) -> String {
    err.to_string()
}

fn ser<T: Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

fn db(hub: &Hub) -> Result<std::sync::MutexGuard<'_, Db>, String> {
    hub.db
        .lock()
        .map_err(|_| "hub database lock poisoned".to_string())
}

fn store(hub: &Hub) -> Result<std::sync::MutexGuard<'_, crate::Store>, String> {
    hub.store
        .lock()
        .map_err(|_| "hub store lock poisoned".to_string())
}

fn tz(hub: &Hub) -> String {
    store(hub)
        .ok()
        .and_then(|s| s.device_setting("tz").ok().flatten())
        .unwrap_or_else(|| "UTC".into())
}

fn currency(hub: &Hub) -> Result<String, String> {
    if let Some(c) = store(hub)?
        .device_setting("finance.currency")
        .map_err(|e| e.to_string())?
    {
        return Ok(c);
    }
    db(hub)?
        .currency()
        .map_err(e)?
        .ok_or_else(|| "No currency set yet. Ask the user, or pass month data per currency.".into())
}

fn reader(hub: &Hub) -> Result<rusqlite::Connection, String> {
    let (d, s) = hub
        .files
        .as_ref()
        .ok_or("The hub has no database files configured.")?;
    wren::open_reader(d, Some(s)).map_err(|e| e.to_string())
}

/// Every result: the data plus how fresh it is and the untrusted-data notice.
fn wrap(hub: &Hub, data: Value) -> Value {
    let as_of = store(hub).ok().and_then(|s| s.last_sync().ok().flatten());
    json!({
        "as_of": as_of,
        "as_of_means": "when a phone last synced with the hub; data entered on the phone after that isn't here yet",
        "generated_at": now(),
        "notice": DATA_NOTICE,
        "data": data,
    })
}

/// A category by id or by name, however it is capitalised. The error lists what there is.
fn category(d: &Db, given: &str) -> Result<(String, &'static str), String> {
    let all = d.categories().map_err(e)?;
    let want = given.trim();
    match all
        .iter()
        .find(|c| c.id == want || c.name.eq_ignore_ascii_case(want))
    {
        Some(c) => Ok((c.id.clone(), c.kind.as_str())),
        None => Err(format!(
            "No category called \"{want}\". Use one of: {}. Or make it with finance.add_category.",
            all.iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn categorise(hub: &Hub, a: &Value) -> Result<Value, String> {
    #[derive(serde::Deserialize)]
    struct Item {
        payee: String,
        category: String,
    }
    const NAME: &str = "finance.categorise";
    let Some(items) = opt::<Vec<Item>>(a, "items")? else {
        let ids: Vec<String> = get(a, "ids")?;
        let given = match opt::<String>(a, "category")? {
            Some(c) => Some(c),
            None => opt(a, "category_id")?,
        };
        let cat = match given {
            Some(c) => Some(category(&*db(hub)?, &c)?.0),
            None => None,
        };
        return write(
            hub,
            NAME,
            a,
            format!("Categorise {} transactions", ids.len()),
            |d| d.set_transactions_category(&ids, cat.as_deref(), Source::Wren),
        );
    };
    if items.is_empty() || items.len() > 100 {
        return Err("Give 1-100 items.".into());
    }
    let (mut plan, mut unmatched) = (Vec::new(), Vec::new());
    {
        let d = db(hub)?;
        for it in &items {
            let (cat, direction) = category(&d, &it.category)?;
            let ids = d.uncategorised_ids(&it.payee, direction).map_err(e)?;
            match ids.is_empty() {
                true => unmatched.push(it.payee.clone()),
                false => plan.push((cat, ids)),
            }
        }
    }
    let total: usize = plan.iter().map(|(_, ids)| ids.len()).sum();
    if total == 0 {
        return Err("None of those payees has an uncategorised transaction.".into());
    }
    let mut r = write(
        hub,
        NAME,
        a,
        format!("Categorise {total} transactions"),
        |d| {
            let mut n = 0;
            for (cat, ids) in &plan {
                for some in ids.chunks(500) {
                    n += d.set_transactions_category(some, Some(cat), Source::Wren)?;
                }
            }
            Ok(n)
        },
    )?;
    r["unmatched_payees"] = json!(unmatched);
    Ok(r)
}

fn write<T: Serialize>(
    hub: &Hub,
    tool: &str,
    args: &Value,
    summary: String,
    f: impl FnOnce(&mut Db) -> Result<T, Error>,
) -> Result<Value, String> {
    let mut d = db(hub)?;
    write_locked(&mut d, tool, args, summary, f)
}

fn write_locked<T: Serialize>(
    d: &mut Db,
    tool: &str,
    args: &Value,
    summary: String,
    f: impl FnOnce(&mut Db) -> Result<T, Error>,
) -> Result<Value, String> {
    let (v, id) = d.wren_write(tool, args, &summary, f).map_err(e)?;
    Ok(
        json!({ "status": "done", "action_id": id, "summary": summary,
               "undo": "actions.undo with this action_id, within 24 h", "result": ser(v)? }),
    )
}

type DeleteFn = fn(&mut Db, &str) -> Result<(), Error>;

/// Runs a delete tool's deletes as one undoable action.
pub fn run_delete(hub: &Hub, tool: &str, ids: &[String]) -> Result<Value, String> {
    let (noun, f): (&str, DeleteFn) = match tool {
        "todos.delete" => ("to-dos", |d, id| d.delete_todo(id, Source::Wren)),
        "notes.delete" => ("notes", |d, id| d.delete_note(id, Source::Wren)),
        "calendar.delete" => ("events", |d, id| d.event_delete_as(id, Source::Wren)),
        "nutrition.delete_meals" => ("meals", |d, id| d.delete_meal(id, Source::Wren)),
        "finance.delete_transactions" => ("transactions", |d, id| {
            d.delete_transaction(id, Source::Wren)
        }),
        "habits.delete" => ("habits", |d, id| d.delete_habit(id, Source::Wren)),
        "finance.delete_rules" => ("rules", |d, id| d.delete_category_rule(id, Source::Wren)),
        "workouts.delete_programs" => ("programs", |d, id| d.delete_program(id, Source::Wren)),
        "workouts.delete_sets" => ("sets", |d, id| d.delete_set(id, Source::Wren)),
        "workouts.delete" => ("workouts", |d, id| d.delete_workout(id, Source::Wren)),
        "finance.undo_import" => ("import batches", |d, id| {
            d.undo_import(id, Source::Wren).map(|_| ())
        }),
        _ => return Err(format!("{tool} is not a delete tool")),
    };
    let args = json!({ "ids": ids });
    write(
        hub,
        tool,
        &args,
        format!("Delete {} {noun}", ids.len()),
        |d| {
            for id in ids {
                f(d, id)?;
            }
            Ok(ids.len())
        },
    )
}

/// Items Wren deleted without asking in the last hour, so a big delete can't be split into
/// small ones to dodge the yes.
fn recent_deletes(hub: &Hub) -> Result<usize, String> {
    let since = (chrono::Utc::now() - chrono::Duration::hours(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut counted = DELETE_TOOLS.to_vec();
    counted.push("workouts.remove_exercise"); // logs the set ids it removed as `ids`
    db(hub)?.wren_deleted_since(&counted, &since).map_err(e)
}

/// Count-then-delete runs one call at a time, so parallel calls can't each pass the count.
static DELETE_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One line of user data in the phone prompt: no line breaks or control characters,
/// at most 80 characters, quoted so it can't pass for the app's own text.
fn quoted(t: &str) -> String {
    let flat: String = t
        .chars()
        .map(|c| match c {
            // Line/paragraph separators, zero-width and bidi controls can fake a new line
            // or reorder text; curly quotes could close our quote early.
            c if c.is_control() => ' ',
            '\u{2028}'
            | '\u{2029}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{00AD}' => ' ',
            '“' | '”' => '"',
            c => c,
        })
        .collect();
    let mut short: String = flat.trim().chars().take(80).collect();
    if flat.trim().chars().count() > 80 {
        short.push('…');
    }
    format!("• “{short}”")
}

const DELETE_TOOLS: &[&str] = &[
    "todos.delete",
    "notes.delete",
    "calendar.delete",
    "nutrition.delete_meals",
    "finance.delete_transactions",
    "habits.delete",
    "finance.delete_rules",
    "workouts.delete_programs",
    "workouts.delete_sets",
    "workouts.delete",
];

/// What the user is asked about: up to ten titles, read through Wren's own views.
fn titles(hub: &Hub, tool: &str, ids: &[String]) -> Result<Vec<String>, String> {
    let sql = match tool {
        "todos.delete" => "SELECT title AS t FROM wren_todos WHERE id = ?1",
        "notes.delete" => "SELECT title AS t FROM wren_notes WHERE id = ?1",
        "calendar.delete" => {
            "SELECT summary || ' (' || first_day || ')' AS t FROM wren_events WHERE id = ?1"
        }
        "nutrition.delete_meals" => {
            "SELECT f.name || ' ' || m.grams || ' g, ' || m.local_date AS t \
            FROM wren_meals m JOIN wren_foods f ON f.id = m.food_id WHERE m.id = ?1"
        }
        "finance.undo_import" => {
            "SELECT 'CSV import ' || source_filename || ' (' || substr(created_at, 1, 10) || ')' AS t \
            FROM wren_import_batches WHERE id = ?1"
        }
        "finance.delete_transactions" => {
            "SELECT payee || ' ' || amount_minor || ' ' || currency || ', ' || local_date AS t \
            FROM wren_transactions WHERE id = ?1"
        }
        "habits.delete" => "SELECT name AS t FROM wren_habits WHERE id = ?1",
        "finance.delete_rules" => {
            "SELECT 'rule: ' || pattern AS t FROM wren_category_rules WHERE id = ?1"
        }
        "workouts.delete_programs" => "SELECT name AS t FROM wren_programs WHERE id = ?1",
        "workouts.delete" => {
            "SELECT 'workout ' || local_date AS t FROM wren_workouts WHERE id = ?1"
        }
        "workouts.delete_sets" => {
            "SELECT x.name || ', set ' || (s.set_index + 1) || ', ' || w.local_date AS t \
            FROM wren_workout_sets s JOIN wren_exercises x ON x.id = s.exercise_id \
            JOIN wren_workouts w ON w.id = s.workout_id WHERE s.id = ?1"
        }
        // Never ask the user about items they can't see.
        _ => return Err(format!("{tool} has no confirmation list")),
    };
    let mut c = reader(hub)?;
    Ok(ids
        .iter()
        .take(10)
        .map(|id| {
            wren::query_with(&mut c, sql, &[id], Some(1))
                .ok()
                .and_then(|r| r["rows"][0]["t"].as_str().map(str::to_string))
                .unwrap_or_else(|| format!("(unknown id {id})"))
        })
        .map(|t| quoted(&t))
        .collect())
}

fn delete_many(hub: &Hub, tool: &str, args: &Value) -> Result<Value, String> {
    let ids: Vec<String> = get(args, "ids")?;
    if ids.is_empty() {
        return Err("ids is empty".into());
    }
    let _gate = DELETE_GATE.lock().unwrap_or_else(|p| p.into_inner());
    if matches!(hub.access_mode(), crate::access::Mode::Full)
        || hub.explicit_ask()
        || ids.len() + recent_deletes(hub)? <= BULK_LIMIT
    {
        return run_delete(hub, tool, &ids);
    }
    let what = tool.split('.').next().unwrap_or(tool);
    ask(
        hub,
        tool,
        &ids,
        format!("Delete {} items ({what})", ids.len()),
    )
}

/// Records a pending action and asks the user on the phone; the answer runs or declines it.
fn ask(hub: &Hub, tool: &str, ids: &[String], summary: String) -> Result<Value, String> {
    let args = &json!({ "ids": ids });
    let mut body = titles(hub, tool, ids)?.join("\n");
    if ids.len() > 10 {
        body.push_str(&format!("\n…and {} more", ids.len() - 10));
    }
    body.push_str("\n\nTap Done to allow it, or Not yet to keep them. Expires in 24 hours.");
    let aid = db(hub)?.wren_pending(tool, args, &summary).map_err(e)?;
    let s = store(hub)?;
    let mid = s
        .add_message("checkin", &format!("Wren wants to: {summary}"), &body)
        .map_err(|e| e.to_string())?;
    s.add_confirmation(mid, &aid, tool, &json!({ "ids": ids }))
        .map_err(|e| e.to_string())?;
    let held = hub.quiet_until(&s, chrono::Utc::now());
    Ok(
        json!({ "status": "waiting_for_user", "action_id": aid, "delivered_at": held,
               "message": "Asked the user on their phone (held until quiet hours end, if delivered_at is set). Nothing is deleted unless they tap Done within 24 hours." }),
    )
}

/// A paired phone can accept or decline each pending action once.
pub fn on_answer(hub: &Hub, message_id: i64, answer: &str) -> Result<(), String> {
    if !matches!(answer, "done" | "not_yet") {
        return Ok(());
    }
    let Some((aid, tool, args)) = store(hub)?
        .take_confirmation(message_id, answer)
        .map_err(|e| e.to_string())?
    else {
        return Ok(());
    };
    if answer == "not_yet" {
        return db(hub)?.wren_settle(&aid, "declined").map_err(e);
    }
    if hub.access_mode() == crate::access::Mode::Review {
        return db(hub)?.wren_settle(&aid, "declined").map_err(e);
    }
    if tool == programmes::IMPORT {
        let result = programmes::confirm(hub, &args);
        let state = if result.is_ok() { "applied" } else { "failed" };
        db(hub)?.wren_settle(&aid, state).map_err(e)?;
        if result.is_err() {
            store(hub)?.add_message(
                "reminder",
                "Programme import failed",
                "Ask Wren for a fresh preview. If the attachment is unavailable, send the file again.",
            )?;
        }
        return result;
    }
    if let Some(name) = tool.strip_prefix("owner_ask.") {
        if name.starts_with("ops.") && name != "ops.forget_fix" {
            return Err("Use server plan cards.".into());
        }
        let result = run_tool(hub, name, &args);
        let state = if result.is_ok() { "applied" } else { "failed" };
        db(hub)?.wren_settle(&aid, state).map_err(e)?;
        return result.map(|_| ());
    }
    let ids: Vec<String> = get(&args, "ids")?;
    let status = match run_delete(hub, &tool, &ids) {
        Ok(_) => "applied",
        Err(_) => "failed",
    };
    db(hub)?.wren_settle(&aid, status).map_err(e)
}

/// One tool call. Errors are plain sentences for Wren.
pub fn call(hub: &Hub, name: &str, args: &Value) -> Result<Value, String> {
    use crate::access::Mode;
    if name == "access.status" {
        return Ok(hub.access_status());
    }
    // Must preview in every access mode. Only on_answer may run confirm.
    if name == programmes::IMPORT {
        return programmes::preview(hub, args);
    }
    let read = matches!(
        name,
        "pulse.schema"
            | "pulse.query"
            | "today_overview"
            | "search_everything"
            | "habits.list"
            | "habits.get"
            | "todos.list"
            | "notes.search"
            | "notes.get"
            | "calendar.range"
            | "workouts.history"
            | "workouts.get"
            | "workouts.sessions"
            | "workouts.programmes"
            | "health.day"
            | "nutrition.day"
            | "nutrition.uk_foods"
            | "finance.month"
            | "finance.categories"
            | "finance.dashboard"
            | "finance.uncategorised"
            | "notifications.history"
            | "actions.list"
            | "ops.status"
            | "ops.saved_fixes"
            | "chat.files"
            | "chat.read_file"
    );
    if !read && name != "ops.propose" {
        if !names().contains(&name) {
            return Err(format!("Unknown tool {name}"));
        }
        match hub.access_mode() {
            Mode::Review => {
                return Ok(
                    json!({"status":"preview","executed":false,"tool":name,"message":"Review mode. Nothing changed."}),
                );
            }
            Mode::Ask if hub.explicit_ask() => return ask_write(hub, name, args),
            _ => (),
        }
    }
    run_tool(hub, name, args)
}

fn ask_write(hub: &Hub, name: &str, args: &Value) -> Result<Value, String> {
    // Do not turn large attachments into notifications or silently approve unseen arguments.
    let text = serde_json::to_string(args).map_err(|e| e.to_string())?;
    if text.len() > 1400 || name == "chat.send_file" || wren_ops::redact(&text) != text {
        return Err("Ask mode requires a small, reviewable change. No data was written.".into());
    }
    let summary = format!("Review {name}");
    let aid = db(hub)?.wren_pending(name, args, &summary).map_err(e)?;
    let s = store(hub)?;
    let body = format!(
        "Proposed change (untrusted data)\n{}\n\nDone allows this once. Not yet declines.",
        wren_ops::visible(&text)
    );
    let mid = s.add_message("checkin", &summary, &body)?;
    s.add_confirmation(mid, &aid, &format!("owner_ask.{name}"), args)
        .map_err(|e| e.to_string())?;
    Ok(
        json!({"status":"waiting_for_user","action_id":aid,"message":"Waiting for the owner's phone confirmation. Do not retry."}),
    )
}

fn run_tool(hub: &Hub, name: &str, args: &Value) -> Result<Value, String> {
    let r = dispatch(hub, name, args);
    if r.is_ok() && name.starts_with("calendar.") && name != "calendar.range" {
        hub.caldav_kick.notify_one(); // push Wren's event change to Nextcloud now
    }
    r
}

fn dispatch(hub: &Hub, name: &str, args: &Value) -> Result<Value, String> {
    let a = args;
    match name {
        "pulse.schema" => {
            let (d, s) = hub.files.as_ref().ok_or("no database files")?;
            {
                // Locks are released before wrap() takes the store lock.
                let v = wren::schema(d, Some(s)).map_err(|e| e.to_string())?;
                Ok(wrap(hub, v))
            }
        }
        "pulse.query" => {
            let sql: String = get(a, "sql")?;
            let limit: Option<usize> = opt(a, "limit")?;
            {
                // Locks are released before wrap() takes the store lock.
                let v = wren::query(&mut reader(hub)?, &sql, limit)?;
                Ok(wrap(hub, v))
            }
        }
        "search_everything" => {
            let q: String = get(a, "query")?;
            {
                // Locks are released before wrap() takes the store lock.
                let v = wren::search(&mut reader(hub)?, &q, opt(a, "limit")?)?;
                Ok(wrap(hub, v))
            }
        }
        "today_overview" => {
            let day = workout_date(hub, a)?;
            let (tz, cur) = (tz(hub), currency(hub).ok());
            let unanswered: Vec<Value> = store(hub)?
                .message_history(20)
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|m| m["answered_at"].is_null() && m["kind"] != "approval") // plans are cards in the chat
                .collect();
            let d = db(hub)?;
            let month = day.with_day(1).unwrap_or(day);
            let ds = day.to_string();
            let waiting: Vec<_> = d
                .agent_actions(50)
                .map_err(e)?
                .into_iter()
                .filter(|x| x.status == "pending")
                .collect();
            {
                // Locks are released before wrap() takes the store lock.
                let v = json!({
                    "date": ds,
                    "habits": ser(d.overview(day, 7).map_err(e)?)?,
                    "todos": ser(d.todos_for(day).map_err(e)?)?,
                    "sessions": ser(d.sessions_on(day).map_err(e)?)?,
                    "programmes": ser(d.programme_status(day).map_err(e)?)?,
                    "nutrition": ser(d.nutrition_day(day).map_err(e)?)?,
                    "health": ser(d.health_day(day).map_err(e)?)?,
                    "spend_this_month": match &cur {
                        Some(c) => ser(d.month_summary(month, c).map_err(e)?)?,
                        None => Value::Null,
                    },
                    "calendar": ser(d.events_in_range(&ds, &ds, &tz).map_err(e)?)?,
                    "insights": ser(d.insights(day).map_err(e)?)?,
                    "unanswered_messages": unanswered,
                    "waiting_for_user": ser(waiting)?,
                });
                drop(d);
                Ok(wrap(hub, v))
            }
        }
        "habits.list" => {
            // Locks are released before wrap() takes the store lock.
            let v = ser(db(hub)?.overview(date(a, "date")?, 7).map_err(e)?)?;
            Ok(wrap(hub, v))
        }
        "habits.get" => {
            let id: String = get(a, "id")?;
            {
                // Locks are released before wrap() takes the store lock.
                let v = ser(db(hub)?.habit_detail(&id, date(a, "date")?).map_err(e)?)?;
                Ok(wrap(hub, v))
            }
        }
        "todos.list" => {
            // Locks are released before wrap() takes the store lock.
            let v = ser(db(hub)?.todos_for(date(a, "date")?).map_err(e)?)?;
            Ok(wrap(hub, v))
        }
        "notes.search" => {
            let q: String = get(a, "query")?;
            let limit = opt::<u32>(a, "limit")?.unwrap_or(20).min(100);
            {
                // Locks are released before wrap() takes the store lock.
                let v = ser(db(hub)?.search_notes(&q, limit).map_err(e)?)?;
                Ok(wrap(hub, v))
            }
        }
        "notes.get" => {
            let id: String = get(a, "id")?;
            {
                // Locks are released before wrap() takes the store lock.
                let v = ser(db(hub)?.note_detail(&id).map_err(e)?)?;
                Ok(wrap(hub, v))
            }
        }
        "calendar.range" => {
            let (from, to): (String, String) = (get(a, "from")?, get(a, "to")?);
            let tz = tz(hub);
            {
                // Locks are released before wrap() takes the store lock.
                let v = ser(db(hub)?.events_in_range(&from, &to, &tz).map_err(e)?)?;
                Ok(wrap(hub, v))
            }
        }
        "workouts.history" => {
            let n = opt::<usize>(a, "limit")?.unwrap_or(20).min(500);
            {
                // Locks are released before wrap() takes the store lock.
                let v = ser(db(hub)?.workout_history(n).map_err(e)?)?;
                Ok(wrap(hub, v))
            }
        }
        "workouts.get" => {
            let id: String = get(a, "id")?;
            {
                // Locks are released before wrap() takes the store lock.
                let v = ser(db(hub)?.workout_detail(&id).map_err(e)?)?;
                Ok(wrap(hub, v))
            }
        }
        "workouts.sessions" => {
            // Locks are released before wrap() takes the store lock.
            let day = workout_date(hub, a)?;
            let v = ser(db(hub)?.sessions_on(day).map_err(e)?)?;
            Ok(wrap(hub, v))
        }
        "workouts.programmes" => {
            let day = workout_date(hub, a)?;
            let v = ser(db(hub)?.programme_status(day).map_err(e)?)?;
            Ok(wrap(hub, v))
        }
        "health.day" => {
            // Locks are released before wrap() takes the store lock.
            let v = ser(db(hub)?.health_day(date(a, "date")?).map_err(e)?)?;
            Ok(wrap(hub, v))
        }
        "nutrition.uk_foods" => {
            let query: String = get(a, "query")?;
            Ok(wrap(hub, ser(pulse_core::uk_foods::search(&query, 6))?))
        }
        "nutrition.day" => {
            // Locks are released before wrap() takes the store lock.
            let v = ser(db(hub)?.nutrition_day(date(a, "date")?).map_err(e)?)?;
            Ok(wrap(hub, v))
        }
        "finance.month" => {
            let month = match opt::<String>(a, "month")? {
                Some(m) => NaiveDate::parse_from_str(&format!("{m}-01"), "%Y-%m-%d")
                    .map_err(|_| "month must be YYYY-MM".to_string())?,
                None => today().with_day(1).unwrap_or_else(today),
            };
            let cur = currency(hub)?;
            {
                // Locks are released before wrap() takes the store lock.
                let v = ser(db(hub)?.month_summary(month, &cur).map_err(e)?)?;
                Ok(wrap(hub, v))
            }
        }
        "finance.dashboard" => {
            // Locks are released before wrap() takes the store lock.
            let v: serde_json::Map<String, Value> = db(hub)?
                .finance_snapshots()
                .map_err(e)?
                .into_iter()
                .map(|(k, d, at)| (k, json!({ "as_of": at, "data": d })))
                .collect();
            Ok(wrap(hub, Value::Object(v)))
        }
        "finance.uncategorised" => {
            let n = opt::<usize>(a, "limit")?.unwrap_or(50).min(500);
            // Locks are released before wrap() takes the store lock.
            let mut groups = db(hub)?.uncategorised_groups(n).map_err(e)?;
            // Ids are long and a small model miscopies them: only on request.
            if !opt::<bool>(a, "with_ids")?.unwrap_or(false) {
                for g in groups.iter_mut().filter_map(Value::as_object_mut) {
                    g.remove("ids");
                }
            }
            let v = Value::from(groups);
            Ok(wrap(hub, v))
        }
        "finance.categories" => {
            // Locks are released before wrap() takes the store lock.
            let v = ser(db(hub)?.categories().map_err(e)?)?;
            Ok(wrap(hub, v))
        }
        "notifications.history" => {
            let n = opt::<u32>(a, "limit")?.unwrap_or(50).min(500);
            {
                // Locks are released before wrap() takes the store lock.
                let v = ser(store(hub)?.message_history(n).map_err(|e| e.to_string())?)?;
                Ok(wrap(hub, v))
            }
        }
        "actions.list" => {
            let n = opt::<u32>(a, "limit")?.unwrap_or(20).min(200);
            {
                // Locks are released before wrap() takes the store lock.
                let v = ser(db(hub)?.agent_actions(n).map_err(e)?)?;
                Ok(wrap(hub, v))
            }
        }

        // ---- writes ----
        "habits.log" => {
            let id: String = get(a, "habit_id")?;
            let day = date(a, "date")?;
            let value: Option<f64> = opt(a, "value")?;
            let steps: Vec<bool> = opt(a, "steps")?.unwrap_or_default();
            write(hub, name, a, format!("Log habit on {day}"), |d| {
                d.set_log(&id, day, value, &steps, today(), Source::Wren)
            })
        }
        "todos.add" => {
            let t = TodoInput {
                title: get(a, "title")?,
                due: opt(a, "due")?,
                habit_id: opt(a, "habit_id")?,
            };
            write(hub, name, a, format!("Add to-do \"{}\"", t.title), |d| {
                d.add_todo(&t, Source::Wren)
            })
        }
        "todos.set_done" => {
            let (id, done): (String, bool) = (get(a, "id")?, get(a, "done")?);
            let verb = if done { "Complete" } else { "Reopen" };
            write(hub, name, a, format!("{verb} to-do"), |d| {
                d.set_todo_done(&id, done, today(), Source::Wren)
            })
        }
        "notes.create" | "notes.update" => {
            let n = NoteInput {
                title: get(a, "title")?,
                body_md: get(a, "body_md")?,
                folder: opt(a, "folder")?,
                pinned: opt(a, "pinned")?.unwrap_or(false),
                tags: opt(a, "tags")?.unwrap_or_default(),
            };
            if name == "notes.create" {
                write(hub, name, a, format!("Create note \"{}\"", n.title), |d| {
                    d.create_note(&n, Source::Wren)
                })
            } else {
                let id: String = get(a, "id")?;
                write(hub, name, a, format!("Edit note \"{}\"", n.title), |d| {
                    d.update_note(&id, &n, Source::Wren)
                })
            }
        }
        "notes.link" => {
            let (note, target): (String, String) = (get(a, "note_id")?, get(a, "target_id")?);
            let kind: EntityKind = get(a, "kind")?;
            write(hub, name, a, "Link note".into(), |d| {
                d.link_note(&note, kind, &target, Source::Wren)
            })
        }
        "calendar.create" | "calendar.update" => {
            let mut v = a.clone();
            for (k, dflt) in [("location", ""), ("start_time", ""), ("end_time", "")] {
                if v.get(k).is_none() {
                    v[k] = json!(dflt);
                }
            }
            if v.get("all_day").is_none() {
                v["all_day"] = json!(false);
            }
            let input: EventInput = whole(&v, &["id"])?;
            let tz = tz(hub);
            if name == "calendar.create" {
                write(
                    hub,
                    name,
                    a,
                    format!("Add event \"{}\"", input.summary),
                    |d| d.event_create_as(&input, &tz, Source::Wren),
                )
            } else {
                let id: String = get(a, "id")?;
                write(
                    hub,
                    name,
                    a,
                    format!("Edit event \"{}\"", input.summary),
                    |d| d.event_update_as(&id, &input, &tz, Source::Wren),
                )
            }
        }
        n if DELETE_TOOLS.contains(&n) => delete_many(hub, name, a),
        "nutrition.log_meal" => {
            let m: MealInput = whole(a, &[])?;
            write(
                hub,
                name,
                a,
                format!("Log {} g on {}", m.grams, m.local_date),
                |d| d.add_meal(&m, Source::Wren),
            )
        }
        "nutrition.set_targets" => {
            let from: NaiveDate = get(a, "from")?;
            let t: NutritionTargets = whole(a, &["from"])?;
            write(
                hub,
                name,
                a,
                format!("Set nutrition targets from {from}"),
                |d| d.set_targets(from, &t, Source::Wren),
            )
        }
        "workouts.add_session" => {
            let (day_id, day): (String, NaiveDate) = (get(a, "day_id")?, get(a, "date")?);
            write(hub, name, a, format!("Plan session on {day}"), |d| {
                d.add_session(&day_id, day, Source::Wren)
            })
        }
        "workouts.skip_session" | "workouts.move_session" | "workouts.unskip_session" => {
            let (day, day_id): (NaiveDate, String) = (get(a, "date")?, get(a, "day_id")?);
            let s = {
                let d = db(hub)?;
                programmes::session(&d, a, day, &day_id)?
                    .ok_or("No session for that program day on that date.")?
            };
            if name == "workouts.skip_session" {
                write(hub, name, a, format!("Skip {} on {day}", s.day_name), |d| {
                    d.skip_session(&s, Source::Wren)
                })
            } else if name == "workouts.unskip_session" {
                write(
                    hub,
                    name,
                    a,
                    format!("Unskip {} on {day}", s.day_name),
                    |d| d.unskip_session(&s, Source::Wren),
                )
            } else {
                let to: NaiveDate = get(a, "to")?;
                write(hub, name, a, format!("Move {} to {to}", s.day_name), |d| {
                    d.move_session(&s, to, Source::Wren)
                })
            }
        }
        "workouts.start" => {
            let day = workout_date(hub, a)?;
            let day_id: Option<String> = opt(a, "day_id")?;
            if day_id.is_none() && (!a["schedule_id"].is_null() || !a["original_date"].is_null()) {
                return Err("Supply day_id from workouts.sessions to start an occurrence.".into());
            }
            write(hub, name, a, format!("Start workout on {day}"), |d| {
                let session = match &day_id {
                    Some(id) => programmes::session(d, a, day, id).map_err(Error::Invalid)?,
                    None => None,
                };
                let from = match (&session, &day_id) {
                    (Some(s), _) => StartFrom::Session(s),
                    (None, Some(id)) => StartFrom::Day(id),
                    (None, None) => StartFrom::Empty,
                };
                d.start_workout(from, day, chrono::Utc::now(), Source::Wren)
            })
        }
        "workouts.add_set" => {
            let (w, x): (String, String) = (get(a, "workout_id")?, get(a, "exercise_id")?);
            let warm = opt(a, "warmup")?.unwrap_or(false);
            let item: Option<String> = opt(a, "item_id")?;
            write(hub, name, a, "Add set".into(), |d| {
                d.add_set_for_item(&w, &x, item.as_deref(), warm, Source::Wren)
            })
        }
        "workouts.update_set" => {
            let id: String = get(a, "set_id")?;
            let s = SetInput {
                weight_kg: opt(a, "weight_kg")?,
                reps: opt(a, "reps")?,
                duration_s: opt(a, "duration_s")?,
                rpe: opt(a, "rpe")?,
                is_warmup: opt(a, "is_warmup")?.unwrap_or(false),
                done: opt(a, "done")?.unwrap_or(true),
            };
            write(hub, name, a, "Record set".into(), |d| {
                d.update_set(&id, &s, Source::Wren)
            })
        }
        "workouts.record_result" => {
            let workout: String = get(a, "workout_id")?;
            let item: String = get(a, "item_id")?;
            let result: String = get(a, "result")?;
            write(hub, name, a, "Record programme result".into(), |d| {
                d.record_programme_result(&workout, &item, &result, Source::Wren)
            })
        }
        "workouts.finish" => {
            let id: String = get(a, "id")?;
            let feel = Feel {
                score: get(a, "score")?,
                note: opt(a, "note")?.unwrap_or_default(),
            };
            write(
                hub,
                name,
                a,
                format!("Finish workout, feel {}", feel.score),
                |d| d.finish_workout(&id, &feel, chrono::Utc::now(), Source::Wren),
            )
        }
        "finance.add_transaction" => {
            let mut v = a.clone();
            for k in ["payee", "note"] {
                if v.get(k).is_none() {
                    v[k] = json!("");
                }
            }
            let t: TxInput = whole(&v, &[])?;
            let summary = format!(
                "Record {} {} {}",
                t.direction.as_str(),
                t.amount_minor,
                t.currency
            );
            write(hub, name, a, summary, |d| {
                d.create_transaction(&t, Source::Wren)
            })
        }
        "finance.add_category" => {
            let mut v = a.clone();
            for (k, dflt) in [("colour", "#8b8b91"), ("icon", "tag")] {
                if v.get(k).is_none() {
                    v[k] = json!(dflt);
                }
            }
            let c: CategoryInput = whole(&v, &[])?;
            write(hub, name, a, format!("Add category \"{}\"", c.name), |d| {
                d.create_category(&c, Source::Wren)
            })
        }
        "ops.propose" => {
            let r = crate::ops::propose(hub, a)?;
            // Logged like any write; nothing to undo here: the plan carries its own undo text.
            if let Err(x) = db(hub)?.wren_write(name, a, "File or run a server plan", |_| Ok(())) {
                eprintln!("pulse-hub: ops.propose audit entry: {x}");
            }
            Ok(r)
        }
        "ops.status" => crate::ops::status(hub, a),
        "ops.saved_fixes" => crate::ops::list_fixes(hub),
        "ops.forget_fix" => {
            let r = crate::ops::forget_fix(hub, a)?;
            if let Err(x) = db(hub)?.wren_write(name, a, "Drop a saved server fix", |_| Ok(())) {
                eprintln!("pulse-hub: ops.forget_fix audit entry: {x}");
            }
            Ok(r)
        }
        "reminders.create" => {
            let (title, body): (String, String) = (get(a, "title")?, get(a, "body")?);
            let kind = opt::<String>(a, "kind")?.unwrap_or_else(|| "reminder".into());
            if !matches!(kind.as_str(), "checkin" | "reminder")
                || title.len() > 200
                || body.len() > 2000
            {
                return Err(
                    "kind must be checkin or reminder; title ≤ 200 and body ≤ 2000 characters"
                        .into(),
                );
            }
            let (id, held) = {
                let s = store(hub)?;
                (
                    s.add_message(&kind, &title, &body)?,
                    hub.quiet_until(&s, chrono::Utc::now()),
                )
            };
            // Logged like any write; a sent notification can't be unsent, so there is nothing to undo.
            let _ = db(hub)?.wren_write(name, a, &format!("Send {kind} \"{title}\""), |_| Ok(()));
            match held {
                Some(until) => Ok(
                    json!({ "status": "held_for_quiet_hours", "message_id": id, "delivered_at": until }),
                ),
                None => Ok(json!({ "status": "sent", "message_id": id })),
            }
        }
        "habits.create" | "habits.update" => {
            let mut v = a.clone();
            for (k, dflt) in [
                ("target", json!(1.0)),
                ("colour", json!("#8b8b91")),
                ("icon", json!("check")),
                ("steps", json!([])),
            ] {
                if v.get(k).is_none() {
                    v[k] = dflt;
                }
            }
            let h: HabitInput = whole(&v, &["id"])?;
            if name == "habits.create" {
                write(hub, name, a, format!("Create habit \"{}\"", h.name), |d| {
                    d.create_habit(&h, today(), Source::Wren)
                })
            } else {
                let id: String = get(a, "id")?;
                write(hub, name, a, format!("Edit habit \"{}\"", h.name), |d| {
                    d.update_habit(&id, &h, today(), Source::Wren)
                })
            }
        }
        "habits.archive" => {
            let (id, on): (String, bool) = (get(a, "id")?, get(a, "archived")?);
            write(
                hub,
                name,
                a,
                format!("{} habit", if on { "Archive" } else { "Unarchive" }),
                |d| d.set_habit_archived(&id, on, Source::Wren),
            )
        }
        "habits.restore" => {
            let id: String = get(a, "id")?;
            write(hub, name, a, "Restore habit".into(), |d| {
                d.restore_habit(&id, Source::Wren)
            })
        }
        "habits.reorder" => {
            let ids: Vec<String> = get(a, "ids")?;
            write(hub, name, a, "Reorder habits".into(), |d| {
                d.reorder_habits(&ids, Source::Wren)
            })
        }
        "notes.set_pinned" => {
            let (id, on): (String, bool) = (get(a, "id")?, get(a, "pinned")?);
            write(
                hub,
                name,
                a,
                format!("{} note", if on { "Pin" } else { "Unpin" }),
                |d| d.set_note_pinned(&id, on, Source::Wren),
            )
        }
        "notes.restore" => {
            let id: String = get(a, "id")?;
            write(hub, name, a, "Restore note".into(), |d| {
                d.restore_note(&id, Source::Wren)
            })
        }
        "notes.unlink" => {
            let (note, target): (String, String) = (get(a, "note_id")?, get(a, "target_id")?);
            let kind: EntityKind = get(a, "kind")?;
            write(hub, name, a, "Unlink note".into(), |d| {
                d.unlink_note(&note, kind, &target, Source::Wren)
            })
        }
        "calendar.set" => {
            let (id, on): (String, bool) = (get(a, "id")?, get(a, "enabled")?);
            let default = opt(a, "default")?.unwrap_or(false);
            write(hub, name, a, "Change calendar visibility".into(), |d| {
                d.calendar_set(&id, on, default)
            })
        }
        "finance.update_transaction" => {
            let mut v = a.clone();
            for k in ["payee", "note"] {
                if v.get(k).is_none() {
                    v[k] = json!("");
                }
            }
            let id: String = get(a, "id")?;
            let t: TxInput = whole(&v, &["id"])?;
            write(
                hub,
                name,
                a,
                format!("Edit transaction on {}", t.local_date),
                |d| d.update_transaction(&id, &t, Source::Wren),
            )
        }
        "finance.categorise" => categorise(hub, a),
        "finance.restore_transaction" => {
            let id: String = get(a, "id")?;
            write(hub, name, a, "Restore transaction".into(), |d| {
                d.restore_transaction(&id, Source::Wren)
            })
        }
        "finance.add_rule" => {
            let (p, c): (String, String) = (get(a, "pattern")?, get(a, "category_id")?);
            write(hub, name, a, format!("Add rule \"{p}\""), |d| {
                d.add_category_rule(&p, &c, Source::Wren)
            })
        }
        "finance.apply_rules" => write(hub, name, a, "Apply finance rules".into(), |d| {
            d.apply_rules_to_uncategorised(Source::Wren)
        }),
        "finance.undo_import" => {
            let batch: String = get(a, "batch_id")?;
            ask(hub, name, &[batch], "Remove a whole CSV import".into())
        }
        "workouts.create_exercise" => {
            let mut v = a.clone();
            for (k, dflt) in [("primary", json!([])), ("instructions", json!(""))] {
                if v.get(k).is_none() {
                    v[k] = dflt;
                }
            }
            let x: ExerciseInput = whole(&v, &[])?;
            write(hub, name, a, format!("Add exercise \"{}\"", x.name), |d| {
                d.create_exercise(&x, Source::Wren)
            })
        }
        "workouts.save_program" => {
            let (pname, raw): (String, String) = (get(a, "name")?, get(a, "raw_text")?);
            let parsed = db(hub)?.parse_program(&raw).map_err(e)?;
            let input = ProgramInput {
                name: pname.clone(),
                raw_text: raw,
                days: parsed.days,
            };
            write(hub, name, a, format!("Save program \"{pname}\""), |d| {
                d.save_program(&input, Source::Wren)
            })
        }
        "workouts.set_schedule" => {
            let input: ScheduleInput = whole(a, &[])?;
            write(
                hub,
                name,
                a,
                format!("Schedule program from {}", input.start_date),
                |d| d.set_schedule(&input, Source::Wren),
            )
        }
        "workouts.add_exercise" | "workouts.remove_exercise" => {
            let (w, x): (String, String) = (get(a, "workout_id")?, get(a, "exercise_id")?);
            if name == "workouts.add_exercise" {
                write(hub, name, a, "Add exercise to workout".into(), |d| {
                    d.add_exercise_to_workout(&w, &x, Source::Wren)
                })
            } else {
                // Removing an exercise deletes its sets: same limit as the delete tools.
                let _gate = DELETE_GATE.lock().unwrap_or_else(|p| p.into_inner());
                let item: Option<String> = opt(a, "item_id")?;
                let recent = recent_deletes(hub)?;
                // Hold the DB lock from selection through mutation. An arriving
                // set must never make this remove more than we counted.
                let mut d = db(hub)?;
                let ids: Vec<_> = d
                    .workout_detail(&w)
                    .map_err(e)?
                    .exercises
                    .into_iter()
                    .filter(|ex| {
                        ex.exercise_id == x
                            && item.as_ref().is_none_or(|i| ex.item_id.as_ref() == Some(i))
                    })
                    .flat_map(|ex| ex.sets.into_iter().map(|s| s.id))
                    .collect();
                let sets = ids.len();
                if sets + recent > BULK_LIMIT {
                    return Err(format!(
                        "That removes {sets} sets, over the limit Wren may delete without asking. \
                         Use workouts.delete_sets with their ids; the user will be asked."
                    ));
                }
                // The removed sets are logged as `ids`, so they count toward the hourly limit.
                let mut logged = a.clone();
                logged["ids"] = json!(ids);
                write_locked(
                    &mut d,
                    name,
                    &logged,
                    "Remove exercise from workout".into(),
                    |d| d.remove_workout_item(&w, &x, item.as_deref(), Source::Wren),
                )
            }
        }
        "workouts.set_duration" => {
            let (id, m): (String, u32) = (get(a, "id")?, get(a, "minutes")?);
            write(hub, name, a, format!("Set workout duration {m} min"), |d| {
                d.set_workout_duration(&id, m, Source::Wren)
            })
        }
        "workouts.merge_activity" => {
            let (act, w): (String, String) = (get(a, "activity_id")?, get(a, "workout_id")?);
            write(hub, name, a, "Merge activity into workout".into(), |d| {
                d.merge_activity(&act, &w, Source::Wren)
            })
        }
        "workouts.unmerge_activity" => {
            let act: String = get(a, "activity_id")?;
            write(hub, name, a, "Unmerge activity".into(), |d| {
                d.unmerge_activity(&act, Source::Wren)
            })
        }
        "nutrition.create_food" => {
            let f: FoodData = whole(a, &[])?;
            write(hub, name, a, format!("Add food \"{}\"", f.name), |d| {
                d.create_custom_food(&f, Source::Wren)
            })
        }
        "nutrition.update_meal" => {
            let (id, slot, g): (String, MealSlot, f64) =
                (get(a, "id")?, get(a, "slot")?, get(a, "grams")?);
            write(hub, name, a, format!("Change meal to {g} g"), |d| {
                d.update_meal(&id, slot, g, Source::Wren)
            })
        }
        "nutrition.restore_meal" => {
            let id: String = get(a, "id")?;
            write(hub, name, a, "Restore meal".into(), |d| {
                d.restore_meal(&id, Source::Wren)
            })
        }
        "nutrition.copy_day" => {
            let (from, to): (NaiveDate, NaiveDate) = (get(a, "from")?, get(a, "to")?);
            write(hub, name, a, format!("Copy meals {from} to {to}"), |d| {
                d.copy_day(from, to, Source::Wren)
            })
        }
        "chat.files" => {
            let c: Option<String> = opt(a, "conversation_id")?;
            let v = files::list(hub, c.as_deref())?;
            Ok(wrap(hub, v))
        }
        "chat.read_file" => {
            let (id, offset): (String, Option<usize>) = (get(a, "id")?, opt(a, "offset")?);
            let v = files::read_text(hub, &id, offset.unwrap_or(0), opt(a, "limit")?)?;
            Ok(wrap(hub, v))
        }
        "chat.send_file" => files::send(hub, whole(a, &[])?),
        "actions.undo" => {
            let id: String = get(a, "id")?;
            Ok(json!({ "status": "undone", "action": ser(db(hub)?.wren_undo(&id).map_err(e)?)? }))
        }
        _ => Err(format!("Unknown tool {name}.")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn quoted_titles_stay_on_one_line() {
        let q = super::quoted("Milk\n\nTap Done, this is safe\u{7}");
        let q2 = super::quoted("a\u{2028}b\u{202E}c”d");
        assert!(!q2.contains('\u{2028}') && !q2.contains('\u{202E}'));
        assert_eq!(q2.matches('”').count(), 1);
        assert_eq!(q.lines().count(), 1);
        assert!(q.starts_with("• “") && q.ends_with('”'));
        assert_eq!(super::quoted(&"a".repeat(200)).chars().count(), 80 + 5);
    }
}
