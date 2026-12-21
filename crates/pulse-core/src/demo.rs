//! Synthetic demo data (M6, D33): fills an empty database so a first launch isn't empty.
//!
//! It refuses to run on a database that holds anything the user made, so demo data and real
//! data can't mix by accident. It sets `demo.active`; "Remove demo data" is the same wipe as
//! "Delete all data", so no row-by-row tracking is needed. Everything is tagged
//! `source = import` in change_log. All content is made up here; nothing comes from fixtures.

use chrono::{DateTime, Datelike, Days, NaiveDate, Utc};
use pulse_types::{
    DataState, Direction, EventInput, Feel, FoodData, HabitInput, HabitKind, MealInput, MealSlot,
    NoteInput, Nutrients, NutritionTargets, ProgramInput, Schedule, ScheduleInput, ScheduleMode,
    SetInput, TodoInput, TxInput,
};

use crate::{Db, Error, Source, StartFrom};

pub const DEMO_KEY: &str = "demo.active";

/// Tables that only ever hold what the user made (live or deleted rows both count).
const USER_TABLES: [&str; 14] = [
    "habits",
    "todos",
    "notes",
    "transactions",
    "category_rules",
    "import_batches",
    "foods",
    "meals",
    "nutrition_targets",
    "programs",
    "workouts",
    "daily_activity",
    "calendars",
    "events",
];

const PROGRAM: &str = "# Demo Upper/Lower
## Day A – Upper
1. Bench Press 3x5 @ 60kg
2. Bent Over Barbell Row 3x8 @ 50kg
3. Overhead Press 3x8 @ 35kg
## Day B – Lower
1. Barbell Squat 3x5 @ 80kg
2. Romanian Deadlift 3x8 @ 70kg
3. Plank 3x45s
";

const SRC: Source = Source::Import;

/// Small deterministic generator (xorshift), so the demo looks the same on every device.
struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 % 1000) as f64 / 1000.0
    }
}

impl Db {
    pub fn demo_active(&self) -> Result<bool, Error> {
        Ok(self.setting(DEMO_KEY)?.as_deref() == Some("1"))
    }

    /// True when nothing in the database was made by the user. Seeded rows (default
    /// categories, the exercise library) don't count; custom exercises and a chosen currency
    /// or calendar account do.
    pub fn is_empty_of_user_data(&self) -> Result<bool, Error> {
        for t in USER_TABLES {
            let n: i64 = self
                .conn
                .query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))?;
            if n > 0 {
                return Ok(false);
            }
        }
        let custom: i64 = self.conn.query_row(
            "SELECT count(*) FROM exercises WHERE seed_key IS NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(custom == 0
            && self
                .setting("finance.currency")?
                .is_none_or(|v| v.is_empty())
            && self.setting("caldav.url")?.is_none_or(|v| v.is_empty()))
    }

    pub fn data_state(&self) -> Result<DataState, Error> {
        Ok(DataState {
            empty: self.is_empty_of_user_data()?,
            demo: self.demo_active()?,
        })
    }

    /// Fills an empty database with about ten months of synthetic data ending `today`.
    /// `tz` is the device's IANA time zone (event times are local).
    pub fn load_demo(
        &mut self,
        today: NaiveDate,
        now: DateTime<Utc>,
        tz: &str,
    ) -> Result<(), Error> {
        if !self.is_empty_of_user_data()? {
            return Err(Error::Invalid(
                "Demo data can only be loaded into an empty app, so it never mixes with your own data.".into(),
            ));
        }
        // Flag first: if anything below fails, the app still knows the data is not real.
        self.set_setting(DEMO_KEY, "1", SRC)?;
        let mut rng = Rng(0x2545_f491);
        self.demo_habits(today, &mut rng)?;
        self.demo_notes()?;
        self.demo_finance(today, &mut rng)?;
        self.demo_snapshots(today)?;
        self.demo_workouts(today, now)?;
        self.demo_nutrition(today, &mut rng)?;
        self.demo_calendar(today, tz)?;
        Ok(())
    }

    /// A made-up finance-app overview, in the shape Ada Finance sends (D47).
    fn demo_snapshots(&mut self, today: NaiveDate) -> Result<(), Error> {
        let at = format!("{today}T06:00:00Z");
        let d = today.to_string();
        for (kind, data) in [
            (
                "net_worth",
                serde_json::json!({"net_worth": {"cash": 412_350, "investments": 1_865_420,
                "liabilities": 23_180, "net": 2_254_590, "complete": true}}),
            ),
            (
                "investments",
                serde_json::json!({"total_latest_value": 1_865_420, "accounts": [
                {"key": "isa", "name": "Stocks and Shares ISA", "latest_value": 1_402_110, "latest_as_of": d, "state": "ok"},
                {"key": "sipp", "name": "Pension (SIPP)", "latest_value": 463_310, "latest_as_of": d, "state": "ok"}]}),
            ),
            (
                "investment_allocation",
                serde_json::json!({"allocation": {
                "asset_pct": {"equity": 88.0, "bonds": 8.0, "cash": 4.0},
                "region_pct": {"Global": 52.0, "US": 31.0, "Emerging markets": 11.0, "Japan": 6.0}}}),
            ),
            (
                "isa_allowance",
                serde_json::json!({"isa_allowance": {"tax_year": "2026/27",
                "allowance": 2_000_000, "used": 850_000, "remaining": 1_150_000, "over_allowance": false}}),
            ),
            (
                "investment_fees",
                serde_json::json!({"fees": {"total": 4_120}}),
            ),
        ] {
            self.put_finance_snapshot(kind, &data, &at, SRC)?;
        }
        Ok(())
    }

    fn demo_habits(&mut self, today: NaiveDate, rng: &mut Rng) -> Result<(), Error> {
        let start = today - Days::new(300);
        let mk =
            |name: &str, kind, schedule, target, unit: Option<&str>, colour: &str, icon: &str| {
                HabitInput {
                    name: name.into(),
                    kind,
                    schedule,
                    target,
                    unit: unit.map(Into::into),
                    colour: colour.into(),
                    icon: icon.into(),
                    steps: vec![],
                }
            };
        let read = self.create_habit(
            &mk(
                "Read 20 pages",
                HabitKind::Check,
                Schedule::Daily,
                1.0,
                None,
                "#2ea043",
                "book",
            ),
            start,
            SRC,
        )?;
        let water = self.create_habit(
            &mk(
                "Water",
                HabitKind::Amount,
                Schedule::Daily,
                8.0,
                Some("glasses"),
                "#5c9dff",
                "droplet",
            ),
            start,
            SRC,
        )?;
        let gym = self.create_habit(
            &mk(
                "Gym",
                HabitKind::Check,
                Schedule::PerWeek { n: 3 },
                1.0,
                None,
                "#a371f7",
                "dumbbell",
            ),
            start,
            SRC,
        )?;
        let scroll = self.create_habit(
            &mk(
                "No doomscrolling",
                HabitKind::Avoid,
                Schedule::Daily,
                1.0,
                None,
                "#f85149",
                "ban",
            ),
            start,
            SRC,
        )?;
        // Today stays open so the user has something to tick.
        for i in 0..300u64 {
            let day = start + Days::new(i);
            let p = 0.5 + 0.45 * (i as f64 / 300.0);
            if rng.next() < p {
                self.set_log(&read.id, day, Some(1.0), &[], today, SRC)?;
            }
            let w = (rng.next() * 10.0).round();
            if w > 0.0 {
                self.set_log(&water.id, day, Some(w), &[], today, SRC)?;
            }
            if rng.next() < 0.45 {
                self.set_log(&gym.id, day, Some(1.0), &[], today, SRC)?;
            }
            if rng.next() < 0.03 {
                self.set_log(&scroll.id, day, Some(1.0), &[], today, SRC)?;
            }
        }
        self.add_todo(
            &TodoInput {
                title: "Book a dentist check-up".into(),
                due: Some(today + Days::new(2)),
                habit_id: None,
            },
            SRC,
        )?;
        self.add_todo(
            &TodoInput {
                title: "Buy a new water bottle".into(),
                due: None,
                habit_id: Some(water.id),
            },
            SRC,
        )?;
        Ok(())
    }

    fn demo_notes(&mut self) -> Result<(), Error> {
        let n = |title: &str, body: &str, folder: Option<&str>, tags: &[&str], pinned: bool| {
            NoteInput {
                title: title.into(),
                body_md: body.into(),
                folder: folder.map(Into::into),
                pinned,
                tags: tags.iter().map(|t| t.to_string()).collect(),
            }
        };
        for note in [
            n(
                "Training notes",
                "## This block\n\n- [x] Squat 3×5\n- [ ] Bench 3×5\n- [ ] Row 3×8\n\nTracked with [[habit:Gym]]. Rest **2–3 min** between heavy sets.\n\nSee also [[Reading list]].",
                Some("Health"),
                &["gym", "plan"],
                true,
            ),
            n(
                "Reading list",
                "1. A novel for the holidays\n2. Something about cooking\n\nLogging pages with [[habit:Read 20 pages]].",
                Some("Personal"),
                &["books"],
                false,
            ),
            n(
                "Water tips",
                "> Keep a bottle on the desk.\n\nLinked to [[habit:Water]].",
                Some("Health"),
                &["habits"],
                false,
            ),
            n(
                "Groceries",
                "- oats\n- bananas\n- coffee\n- rice",
                None,
                &["shopping"],
                false,
            ),
        ] {
            self.create_note(&note, SRC)?;
        }
        Ok(())
    }

    fn demo_finance(&mut self, today: NaiveDate, rng: &mut Rng) -> Result<(), Error> {
        let currency = match self.currency()? {
            Some(c) => c,
            None => {
                self.set_currency("GBP", SRC)?;
                "GBP".into()
            }
        };
        let cats = self.categories()?;
        let cat = |name: &str| cats.iter().find(|c| c.name == name).map(|c| c.id.clone());
        if let Some(g) = cats.iter().find(|c| c.name == "Groceries") {
            let input = pulse_types::CategoryInput {
                name: g.name.clone(),
                kind: g.kind,
                colour: g.colour.clone(),
                icon: g.icon.clone(),
                budget_minor: Some(30_000),
            };
            self.update_category(&g.id, &input, SRC)?;
        }
        let mut tx = |date: NaiveDate,
                      minor: i64,
                      dir: Direction,
                      c: &str,
                      payee: &str|
         -> Result<(), Error> {
            self.create_transaction(
                &TxInput {
                    local_date: date,
                    amount_minor: minor,
                    currency: currency.clone(),
                    direction: dir,
                    category_id: cat(c),
                    payee: payee.into(),
                    note: String::new(),
                },
                SRC,
            )
            .map(|_| ())
        };
        let start = today - Days::new(89);
        for i in 0..90u64 {
            let d = start + Days::new(i);
            if d.day() == 1 {
                tx(d, 250_000, Direction::In, "Income", "Salary")?;
                tx(d, 95_000, Direction::Out, "Housing", "Rent")?;
            }
            if d.day() == 5 {
                tx(d, 4_500, Direction::Out, "Bills", "Phone")?;
            }
            if d.weekday().num_days_from_monday() == 5 {
                tx(
                    d,
                    3_000 + (rng.next() * 6_000.0) as i64,
                    Direction::Out,
                    "Groceries",
                    "Supermarket",
                )?;
            }
            if rng.next() < 0.18 {
                tx(
                    d,
                    800 + (rng.next() * 2_500.0) as i64,
                    Direction::Out,
                    "Eating out",
                    "Café",
                )?;
            }
            if rng.next() < 0.25 {
                tx(d, 280, Direction::Out, "Transport", "Bus")?;
            }
        }
        Ok(())
    }

    fn demo_workouts(&mut self, today: NaiveDate, now: DateTime<Utc>) -> Result<(), Error> {
        let parsed = self.parse_program(PROGRAM)?;
        let pid = self.save_program(
            &ProgramInput {
                name: "Demo Upper/Lower".into(),
                raw_text: PROGRAM.into(),
                days: parsed.days,
            },
            SRC,
        )?;
        let prog = self.program(&pid)?;
        let (a, b) = (prog.days[0].id.clone(), prog.days[1].id.clone());
        // Upper on Monday, lower on Thursday, starting four weeks back.
        let monday = today - Days::new(today.weekday().num_days_from_monday() as u64);
        let start = monday - Days::new(28);
        self.set_schedule(
            &ScheduleInput {
                program_id: pid,
                mode: ScheduleMode::Weekdays {
                    days: vec![(1, a.clone()), (4, b.clone())],
                },
                start_date: start,
                end_date: None,
            },
            SRC,
        )?;
        // Log each past session (not today's: that one is left to start).
        let mut d = start;
        let mut k = 0u32;
        while d < today {
            let wd = d.weekday().num_days_from_monday();
            if wd == 0 || wd == 3 {
                let s = self.sessions_on(d)?.into_iter().next();
                if let Some(s) = s {
                    let at = d.and_hms_opt(17, 30, 0).map(|t| t.and_utc()).unwrap_or(now);
                    let w = self.start_workout(StartFrom::Session(&s), d, at, SRC)?;
                    for ex in self.workout_detail(&w)?.exercises {
                        for st in ex.sets {
                            let input = SetInput {
                                done: true,
                                weight_kg: st.input.weight_kg.map(|kg| kg + 2.5 * f64::from(k / 2)),
                                ..st.input
                            };
                            self.update_set(&st.id, &input, SRC)?;
                        }
                    }
                    let end = at + chrono::Duration::minutes(55);
                    self.finish_workout(
                        &w,
                        &Feel {
                            score: 6 + (k % 4) as u8,
                            note: String::new(),
                        },
                        end,
                        SRC,
                    )?;
                    k += 1;
                }
            }
            d = d + Days::new(1);
        }
        Ok(())
    }

    fn demo_nutrition(&mut self, today: NaiveDate, rng: &mut Rng) -> Result<(), Error> {
        let food = |name: &str, kcal, protein, fat, carbs, serving| FoodData {
            barcode: None,
            name: name.into(),
            brand: None,
            per_100g: Nutrients {
                kcal: Some(kcal),
                protein: Some(protein),
                fat: Some(fat),
                carbs: Some(carbs),
                sugar: None,
                salt: None,
            },
            serving_g: Some(serving),
        };
        let oats =
            self.create_custom_food(&food("Porridge oats", 375.0, 11.0, 8.0, 60.0, 50.0), SRC)?;
        let chicken =
            self.create_custom_food(&food("Chicken breast", 120.0, 23.0, 2.0, 0.0, 150.0), SRC)?;
        let rice =
            self.create_custom_food(&food("Cooked rice", 130.0, 2.7, 0.3, 28.0, 200.0), SRC)?;
        let yog =
            self.create_custom_food(&food("Greek yogurt", 97.0, 9.0, 5.0, 4.0, 150.0), SRC)?;
        self.set_targets(
            today - Days::new(30),
            &NutritionTargets {
                kcal: Some(2200.0),
                protein_g: Some(140.0),
                fat_g: Some(70.0),
                carbs_g: Some(250.0),
            },
            SRC,
        )?;
        for i in 0..7u64 {
            let d = today - Days::new(i);
            let mut meal = |slot, food_id: &str, grams: f64| {
                self.add_meal(
                    &MealInput {
                        local_date: d,
                        slot,
                        food_id: food_id.into(),
                        grams,
                    },
                    SRC,
                )
                .map(|_| ())
            };
            meal(MealSlot::Breakfast, &oats.id, 60.0)?;
            if i > 0 {
                meal(
                    MealSlot::Lunch,
                    &chicken.id,
                    150.0 + (rng.next() * 50.0).round(),
                )?;
                meal(MealSlot::Lunch, &rice.id, 200.0)?;
                meal(MealSlot::Snacks, &yog.id, 150.0)?;
            }
        }
        Ok(())
    }

    /// A local calendar that never syncs (CalDAV is blocked while demo data is loaded).
    fn demo_calendar(&mut self, today: NaiveDate, tz: &str) -> Result<(), Error> {
        self.calendars_replace(&[crate::caldav::RemoteCalendar {
            href: "/demo/calendar/".into(),
            name: "Demo".into(),
            color: Some("#5c9dff".into()),
            ctag: None,
            sync_token: None,
        }])?;
        let cal = self
            .calendars()?
            .into_iter()
            .next()
            .ok_or(Error::NotFound("calendar"))?;
        self.calendar_set(&cal.id, true, true)?;
        let day = |d: NaiveDate| d.format("%Y-%m-%d").to_string();
        let tomorrow = today + Days::new(1);
        for (summary, location, date, start, end) in [
            ("Team standup", "Video call", today, "09:30", "09:45"),
            (
                "Lunch with Alex",
                "Café on the corner",
                today,
                "12:30",
                "13:30",
            ),
            ("Physio", "Clinic", tomorrow, "16:00", "16:45"),
        ] {
            let id = self.event_create(
                &EventInput {
                    calendar_id: cal.id.clone(),
                    summary: summary.into(),
                    location: location.into(),
                    all_day: false,
                    start_date: day(date),
                    start_time: start.into(),
                    end_date: day(date),
                    end_time: end.into(),
                },
                tz,
            )?;
            self.event_mark_synced(&id, None)?;
        }
        Ok(())
    }
}
