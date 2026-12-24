//! Pure habit maths: streaks, heatmap levels, stats. No clock, no I/O.
//! `today` is always passed in as a local date, so DST and timezone changes
//! reduce to plain date arithmetic (logs are keyed by the local date at entry).
//! Rules are documented in docs/DATA_MODEL.md and DECISIONS.md (D16).

use chrono::{Datelike, Days, NaiveDate};
use pulse_types::{HabitKind, HeatCell, Schedule, Streak, StreakUnit};
use std::collections::BTreeMap;

/// Everything the engine needs about one habit.
#[derive(Debug, Clone)]
pub struct History {
    pub kind: HabitKind,
    /// Amount that completes a day: amount habits = daily goal, check habits = max(1, steps).
    pub target: f64,
    pub start: NaiveDate,
    /// (effective_from, schedule), sorted ascending, never empty.
    pub schedules: Vec<(NaiveDate, Schedule)>,
    /// local_date → logged value (avoid habits: > 0 means a relapse).
    pub logs: BTreeMap<NaiveDate, f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Met,
    Missed,
    InProgress,
}

#[derive(Debug, Clone, Copy)]
struct Unit {
    last: NaiveDate,
    status: Status,
}

const EPS: f64 = 1e-9;

fn day_offset(d: NaiveDate, n: i64) -> NaiveDate {
    if n >= 0 {
        d + Days::new(n as u64)
    } else {
        d - Days::new((-n) as u64)
    }
}

fn week_start(d: NaiveDate) -> NaiveDate {
    day_offset(d, -(d.weekday().num_days_from_monday() as i64))
}

fn month_bounds(d: NaiveDate) -> (NaiveDate, NaiveDate) {
    let first = d.with_day(1).expect("day 1 exists");
    let next = if d.month() == 12 {
        NaiveDate::from_ymd_opt(d.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(d.year(), d.month() + 1, 1)
    }
    .expect("valid month");
    (first, day_offset(next, -1))
}

fn is_period(s: &Schedule) -> bool {
    matches!(s, Schedule::PerWeek { .. } | Schedule::PerMonth { .. })
}

impl History {
    /// First day the habit exists: creation day, or an earlier backfilled log.
    pub fn first_day(&self) -> NaiveDate {
        self.logs
            .keys()
            .next()
            .map_or(self.start, |&d| d.min(self.start))
    }

    /// Schedule in force on `d`; days before the first change use the first schedule.
    fn schedule_at(&self, d: NaiveDate) -> &(NaiveDate, Schedule) {
        self.schedules
            .iter()
            .rev()
            .find(|(eff, _)| *eff <= d)
            .unwrap_or(&self.schedules[0])
    }

    fn value(&self, d: NaiveDate) -> f64 {
        self.logs.get(&d).copied().unwrap_or(0.0)
    }

    /// Check/amount: target reached. Avoid: no relapse.
    pub fn done(&self, d: NaiveDate) -> bool {
        match self.kind {
            HabitKind::Avoid => self.value(d) <= EPS,
            _ => self.value(d) + EPS >= self.target,
        }
    }

    fn period_of(&self, d: NaiveDate) -> Option<(NaiveDate, NaiveDate, u32)> {
        match &self.schedule_at(d).1 {
            Schedule::PerWeek { n } => {
                let s = week_start(d);
                Some((s, day_offset(s, 6), *n))
            }
            Schedule::PerMonth { n } => {
                let (s, e) = month_bounds(d);
                Some((s, e, *n))
            }
            _ => None,
        }
    }

    fn done_between(&self, from: NaiveDate, to: NaiveDate) -> u32 {
        self.logs
            .range(from..=to)
            .filter(|(d, _)| self.done(**d))
            .count() as u32
    }

    /// Due on `d`? Day schedules: scheduled that day. Period schedules: due each day
    /// of the period until the target was reached on earlier days. Avoid: every day.
    pub fn is_due(&self, d: NaiveDate) -> bool {
        if d < self.first_day() {
            return false;
        }
        if self.kind == HabitKind::Avoid {
            return true;
        }
        let (eff, s) = self.schedule_at(d);
        match s {
            Schedule::Daily => true,
            Schedule::Weekdays { days } => {
                days.contains(&(d.weekday().num_days_from_monday() as u8))
            }
            Schedule::EveryNDays { n } => (d - *eff).num_days().rem_euclid((*n).max(1) as i64) == 0,
            Schedule::PerWeek { .. } | Schedule::PerMonth { .. } => {
                let (ps, _, n) = self.period_of(d).expect("period schedule");
                ps >= d || self.done_between(ps, day_offset(d, -1)) < n
            }
        }
    }

    /// Streak units in order: scheduled days, or periods (each period once, judged by the
    /// schedule in force on its first day inside the history).
    fn units(&self, today: NaiveDate) -> Vec<Unit> {
        let mut out: Vec<Unit> = Vec::new();
        let mut d = self.first_day();
        while d <= today {
            if is_period(&self.schedule_at(d).1) {
                let (ps, pe, n) = self.period_of(d).expect("period");
                let done = self.done_between(ps, pe.min(today));
                let status = if done >= n {
                    Status::Met
                } else if pe >= today {
                    Status::InProgress
                } else {
                    Status::Missed
                };
                out.push(Unit { last: pe, status });
                d = day_offset(pe, 1);
                continue;
            }
            if self.is_due(d) {
                let status = if self.done(d) {
                    Status::Met
                } else if d == today {
                    Status::InProgress
                } else {
                    Status::Missed
                };
                out.push(Unit { last: d, status });
            }
            d = day_offset(d, 1);
        }
        out
    }

    pub fn streak_unit(&self, today: NaiveDate) -> StreakUnit {
        match (self.kind, &self.schedule_at(today).1) {
            (HabitKind::Avoid, _) => StreakUnit::Days,
            (_, Schedule::PerWeek { .. }) => StreakUnit::Weeks,
            (_, Schedule::PerMonth { .. }) => StreakUnit::Months,
            _ => StreakUnit::Days,
        }
    }

    pub fn streak(&self, today: NaiveDate) -> Streak {
        let unit = self.streak_unit(today);
        if self.kind == HabitKind::Avoid {
            return self.avoid_streak(today, unit);
        }
        let (mut run, mut best) = (0u32, 0u32);
        for u in self.units(today) {
            match u.status {
                Status::Met => {
                    run += 1;
                    best = best.max(run);
                }
                Status::Missed => run = 0,
                Status::InProgress => {}
            }
        }
        Streak {
            current: run,
            best,
            unit,
        }
    }

    /// Days since the last relapse (or since the first day). Best = longest clean gap.
    fn avoid_streak(&self, today: NaiveDate, unit: StreakUnit) -> Streak {
        let relapses: Vec<NaiveDate> = self
            .logs
            .range(..=today)
            .filter(|(_, v)| **v > EPS)
            .map(|(d, _)| *d)
            .collect();
        let start = self
            .start
            .min(relapses.first().copied().unwrap_or(self.start));
        let mut best = 0i64;
        let mut prev: Option<NaiveDate> = None;
        for &r in &relapses {
            let gap = match prev {
                None => (r - start).num_days(),
                Some(p) => (r - p).num_days() - 1,
            };
            best = best.max(gap);
            prev = Some(r);
        }
        let current = (today - prev.unwrap_or(start)).num_days().max(0);
        best = best.max(current);
        Streak {
            current: current as u32,
            best: best as u32,
            unit,
        }
    }

    /// (done this period, target) for period schedules.
    pub fn period_progress(&self, today: NaiveDate) -> Option<(u32, u32)> {
        if self.kind == HabitKind::Avoid {
            return None;
        }
        self.period_of(today)
            .map(|(ps, _, n)| (self.done_between(ps, today), n))
    }

    /// Per-habit cell: progress toward the daily target, or clean/relapse for avoid.
    pub fn cell(&self, d: NaiveDate) -> HeatCell {
        let target = self.target.max(EPS);
        if d < self.first_day() {
            return HeatCell {
                date: d,
                level: None,
                done: 0,
                due: 0,
            };
        }
        if self.kind == HabitKind::Avoid {
            let clean = self.done(d);
            return HeatCell {
                date: d,
                level: Some(if clean { 4 } else { 0 }),
                done: clean as u32,
                due: 1,
            };
        }
        let v = self.value(d);
        let due_units = target.ceil() as u32;
        let level = if v > EPS {
            Some(quantise(v / target))
        } else if self.is_due(d) {
            Some(0)
        } else {
            None
        };
        HeatCell {
            date: d,
            level,
            done: v.round() as u32,
            due: due_units,
        }
    }

    /// Finished-unit completion rate over the `days` ending today, plus EMA strength.
    pub fn rate(&self, today: NaiveDate, days: u64) -> Option<f64> {
        let from = today - Days::new(days.saturating_sub(1));
        if self.kind == HabitKind::Avoid {
            let first = self.first_day().max(from);
            if first > today {
                return None;
            }
            let total = (today - first).num_days() + 1;
            let clean = (0..total)
                .filter(|&i| self.done(day_offset(first, i)))
                .count();
            return Some(clean as f64 / total as f64);
        }
        let (mut met, mut all) = (0u32, 0u32);
        for u in self.units(today) {
            if u.last < from || u.status == Status::InProgress {
                continue;
            }
            all += 1;
            met += (u.status == Status::Met) as u32;
        }
        (all > 0).then(|| met as f64 / all as f64)
    }

    pub fn by_weekday(&self, today: NaiveDate) -> [u32; 7] {
        let mut out = [0u32; 7];
        let from = (today - Days::new(364)).max(self.first_day());
        let mut d = from;
        while d <= today {
            let counts = match self.kind {
                HabitKind::Avoid => self.done(d),
                _ => self.value(d) > EPS && self.done(d),
            };
            if counts {
                out[d.weekday().num_days_from_monday() as usize] += 1;
            }
            d = day_offset(d, 1);
        }
        out
    }

    /// Habit strength 0–100: exponential moving average of finished units
    /// (1 = met, 0 = missed), alpha = 1 − 0.5^(1/14), i.e. a unit's weight halves
    /// after 14 more units. Avoid habits use days (1 = clean).
    pub fn strength(&self, today: NaiveDate) -> u8 {
        let alpha = 1.0 - 0.5f64.powf(1.0 / 14.0);
        let mut s = 0.0;
        let mut step = |met: bool| s = s * (1.0 - alpha) + alpha * (met as u8 as f64);
        if self.kind == HabitKind::Avoid {
            let mut d = self.first_day();
            while d < today {
                step(self.done(d));
                d = day_offset(d, 1);
            }
        } else {
            for u in self.units(today) {
                if u.status != Status::InProgress {
                    step(u.status == Status::Met);
                }
            }
        }
        (s * 100.0).round().clamp(0.0, 100.0) as u8
    }
}

/// Ratio → 1..=4. Anything above zero shows; only a full day reaches 4.
pub fn quantise(ratio: f64) -> u8 {
    if ratio + EPS >= 1.0 {
        4
    } else {
        ((ratio * 4.0).ceil() as u8).clamp(1, 3)
    }
}

/// Overall cell: share of habits due that day that were completed.
pub fn overall_cell(habits: &[History], d: NaiveDate) -> HeatCell {
    let (mut due, mut done) = (0u32, 0u32);
    for h in habits {
        // Same rule as `HabitToday::is_task`: avoid habits are not counted.
        if h.kind != HabitKind::Avoid && h.is_due(d) {
            due += 1;
            done += h.done(d) as u32;
        }
    }
    let level = match (due, done) {
        (0, _) => None,
        (_, 0) => Some(0),
        _ => Some(quantise(done as f64 / due as f64)),
    };
    HeatCell {
        date: d,
        level,
        done,
        due,
    }
}

/// Overall completion over due habit-days in the window, excluding today
/// unless done (today is still in progress).
pub fn overall_rate(habits: &[History], today: NaiveDate, days: u64) -> Option<f64> {
    rate_of(
        (0..days).map(|i| overall_cell(habits, today - Days::new(i))),
        today,
    )
}

/// `overall_rate` over cells already counted.
pub fn rate_of(cells: impl Iterator<Item = HeatCell>, today: NaiveDate) -> Option<f64> {
    let (mut due, mut done) = (0u32, 0u32);
    for c in cells {
        if c.date == today {
            due += c.done;
        } else {
            due += c.due;
        }
        done += c.done;
    }
    (due > 0).then(|| done as f64 / due as f64)
}

/// Inclusive date range ending today, oldest first.
pub fn days_back(today: NaiveDate, days: u64) -> impl Iterator<Item = NaiveDate> {
    (0..days).rev().map(move |i| today - Days::new(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn h(kind: HabitKind, start: &str, s: Schedule, done: &[&str]) -> History {
        History {
            kind,
            target: 1.0,
            start: d(start),
            schedules: vec![(d(start), s)],
            logs: done.iter().map(|x| (d(x), 1.0)).collect(),
        }
    }

    fn streak(hist: &History, today: &str) -> (u32, u32) {
        let s = hist.streak(d(today));
        (s.current, s.best)
    }

    #[test]
    fn daily_unfinished_today_does_not_break() {
        let x = h(
            HabitKind::Check,
            "2026-12-01",
            Schedule::Daily,
            &["2026-12-10", "2026-12-11", "2026-12-12", "2026-12-13"],
        );
        assert_eq!(
            streak(&x, "2026-12-14"),
            (4, 4),
            "today open, streak ends yesterday"
        );
        let mut y = x.clone();
        y.logs.insert(d("2026-12-14"), 1.0);
        assert_eq!(streak(&y, "2026-12-14"), (5, 5));
        assert_eq!(
            streak(&x, "2026-12-15"),
            (0, 4),
            "yesterday missed breaks it"
        );
    }

    #[test]
    fn weekdays_skip_unscheduled_days() {
        // Mon/Wed/Fri. 2026-12-07 is a Monday.
        let x = h(
            HabitKind::Check,
            "2026-12-01",
            Schedule::Weekdays {
                days: vec![0, 2, 4],
            },
            &["2026-12-07", "2026-12-09", "2026-12-11", "2026-12-14"],
        );
        assert_eq!(
            streak(&x, "2026-12-14"),
            (4, 4),
            "weekend neither counts nor breaks"
        );
        assert_eq!(streak(&x, "2026-12-15"), (4, 4), "Tuesday not scheduled");
        assert_eq!(streak(&x, "2026-12-17"), (0, 4), "Wednesday missed");
    }

    #[test]
    fn every_n_days_anchored_at_schedule_start() {
        let x = h(
            HabitKind::Check,
            "2026-12-01",
            Schedule::EveryNDays { n: 3 },
            &["2026-12-01", "2026-12-04", "2026-12-07"],
        );
        assert_eq!(streak(&x, "2026-12-09"), (3, 3));
        assert_eq!(streak(&x, "2026-12-10"), (3, 3), "due today, still open");
        assert_eq!(streak(&x, "2026-12-11"), (0, 3));
        assert!(x.is_due(d("2026-12-10")) && !x.is_due(d("2026-12-11")));
    }

    #[test]
    fn per_week_counts_weeks_and_current_week_in_progress() {
        // 3 per week. Weeks: Nov 30–Dec 6, Dec 7–13, current Dec 14–20.
        let x = h(
            HabitKind::Check,
            "2026-11-30",
            Schedule::PerWeek { n: 3 },
            &[
                "2026-11-30",
                "2026-12-02",
                "2026-12-04",
                "2026-12-08",
                "2026-12-10",
                "2026-12-13",
                "2026-12-14",
            ],
        );
        let s = x.streak(d("2026-12-15"));
        assert_eq!((s.current, s.best, s.unit), (2, 2, StreakUnit::Weeks));
        assert_eq!(x.period_progress(d("2026-12-15")), Some((1, 3)));
        let mut y = x.clone();
        for k in ["2026-12-15", "2026-12-16"] {
            y.logs.insert(d(k), 1.0);
        }
        assert_eq!(
            streak(&y, "2026-12-16"),
            (3, 3),
            "current week counts once met"
        );
        assert_eq!(streak(&x, "2026-12-21"), (0, 2), "last week missed");
    }

    #[test]
    fn per_week_across_year_boundary() {
        // Week Mon 2026-12-28 .. Sun 2027-01-03 is one unit.
        let x = h(
            HabitKind::Check,
            "2026-12-21",
            Schedule::PerWeek { n: 2 },
            &["2026-12-22", "2026-12-23", "2026-12-31", "2027-01-02"],
        );
        assert_eq!(streak(&x, "2027-01-04"), (2, 2));
    }

    #[test]
    fn per_month_uses_calendar_months_and_leap_february() {
        let x = h(
            HabitKind::Check,
            "2028-01-01",
            Schedule::PerMonth { n: 2 },
            &["2028-01-05", "2028-01-31", "2028-02-01", "2028-02-29"],
        );
        let s = x.streak(d("2028-03-01"));
        assert_eq!((s.current, s.best, s.unit), (2, 2, StreakUnit::Months));
    }

    #[test]
    fn leap_day_in_daily_streak() {
        let x = h(
            HabitKind::Check,
            "2028-02-27",
            Schedule::Daily,
            &["2028-02-27", "2028-02-28", "2028-02-29", "2028-03-01"],
        );
        assert_eq!(streak(&x, "2028-03-01"), (4, 4));
    }

    #[test]
    fn dst_weekends_are_plain_days() {
        // EU spring forward 2026-03-29 (23 h day), fall back 2026-10-25 (25 h day).
        let x = h(
            HabitKind::Check,
            "2026-03-27",
            Schedule::Daily,
            &["2026-03-27", "2026-03-28", "2026-03-29", "2026-03-30"],
        );
        assert_eq!(streak(&x, "2026-03-30"), (4, 4));
        let y = h(
            HabitKind::Check,
            "2026-10-24",
            Schedule::Daily,
            &["2026-10-24", "2026-10-25", "2026-10-26"],
        );
        assert_eq!(streak(&y, "2026-10-26"), (3, 3));
    }

    #[test]
    fn timezone_change_keeps_local_dates() {
        // Logged at 23:30 in UTC+1 on 12-13 (= 22:30 UTC) and at 00:30 in UTC-5 on 12-14
        // (= 05:30 UTC). Logs are keyed by local date at entry, so both days count once.
        let x = h(
            HabitKind::Check,
            "2026-12-12",
            Schedule::Daily,
            &["2026-12-12", "2026-12-13", "2026-12-14"],
        );
        assert_eq!(streak(&x, "2026-12-14"), (3, 3));
        // Flying west makes "today" an earlier date than the newest log: no panic, no double count.
        assert_eq!(streak(&x, "2026-12-13"), (2, 2));
    }

    #[test]
    fn amount_needs_target() {
        let mut x = h(HabitKind::Amount, "2026-12-10", Schedule::Daily, &[]);
        x.target = 8.0;
        x.logs.insert(d("2026-12-10"), 8.0);
        x.logs.insert(d("2026-12-11"), 5.0);
        x.logs.insert(d("2026-12-12"), 9.5);
        assert_eq!(streak(&x, "2026-12-12"), (1, 1));
        assert_eq!(x.cell(d("2026-12-11")).level, Some(3));
        assert_eq!(x.cell(d("2026-12-12")).level, Some(4));
    }

    #[test]
    fn avoid_counts_days_since_relapse() {
        let x = h(
            HabitKind::Avoid,
            "2026-12-01",
            Schedule::Daily,
            &["2026-12-05", "2026-12-12"],
        );
        // clean 12-01..04 (4 days), 12-06..11 (6 days), since 12-12: 2 days by 12-14.
        assert_eq!(streak(&x, "2026-12-14"), (2, 6));
        let clean = h(HabitKind::Avoid, "2026-12-01", Schedule::Daily, &[]);
        assert_eq!(streak(&clean, "2026-12-14"), (13, 13));
        assert_eq!(streak(&clean, "2026-12-01"), (0, 0));
    }

    #[test]
    fn backfill_and_delete_recompute() {
        let mut x = h(
            HabitKind::Check,
            "2026-12-01",
            Schedule::Daily,
            &["2026-12-10", "2026-12-12", "2026-12-13"],
        );
        assert_eq!(streak(&x, "2026-12-14"), (2, 2));
        x.logs.insert(d("2026-12-11"), 1.0); // backfill the gap
        assert_eq!(streak(&x, "2026-12-14"), (4, 4));
        x.logs.remove(&d("2026-12-12")); // delete one
        assert_eq!(streak(&x, "2026-12-14"), (1, 2));
    }

    #[test]
    fn backfill_before_creation_extends_history() {
        let x = h(
            HabitKind::Check,
            "2026-12-10",
            Schedule::Daily,
            &["2026-12-08", "2026-12-09", "2026-12-10"],
        );
        assert_eq!(x.first_day(), d("2026-12-08"));
        assert_eq!(streak(&x, "2026-12-10"), (3, 3));
    }

    #[test]
    fn schedule_change_applies_rule_in_force() {
        // Daily until 12-07, then Mon/Wed/Fri from Mon 12-07.
        let mut x = h(HabitKind::Check, "2026-12-01", Schedule::Daily, &[]);
        x.schedules.push((
            d("2026-12-07"),
            Schedule::Weekdays {
                days: vec![0, 2, 4],
            },
        ));
        for k in [
            "2026-12-04",
            "2026-12-05",
            "2026-12-06",
            "2026-12-07",
            "2026-12-09",
            "2026-12-11",
        ] {
            x.logs.insert(d(k), 1.0);
        }
        // 12-04..06 daily (3), then Mon/Wed/Fri (3); Tue/Thu/weekend no longer due.
        assert_eq!(streak(&x, "2026-12-13"), (6, 6));
        // Under the old daily rule 12-08 would have broken it.
        assert!(!x.is_due(d("2026-12-08")) && x.is_due(d("2026-12-03")));
    }

    #[test]
    fn schedule_change_daily_to_weekly() {
        // Daily through Sun 12-06, then 2 per week from Mon 12-07.
        let mut x = h(
            HabitKind::Check,
            "2026-12-04",
            Schedule::Daily,
            &[
                "2026-12-04",
                "2026-12-05",
                "2026-12-06",
                "2026-12-08",
                "2026-12-10",
            ],
        );
        x.schedules
            .push((d("2026-12-07"), Schedule::PerWeek { n: 2 }));
        let s = x.streak(d("2026-12-14"));
        assert_eq!(
            (s.current, s.best, s.unit),
            (4, 4, StreakUnit::Weeks),
            "3 days + 1 week, counted in units"
        );
    }

    #[test]
    fn heatmap_levels_none_vs_zero() {
        let x = h(
            HabitKind::Check,
            "2026-12-07",
            Schedule::Weekdays { days: vec![0] },
            &["2026-12-07"],
        );
        assert_eq!(x.cell(d("2026-12-06")).level, None, "before start");
        assert_eq!(x.cell(d("2026-12-07")).level, Some(4));
        assert_eq!(x.cell(d("2026-12-08")).level, None, "not due");
        assert_eq!(x.cell(d("2026-12-14")).level, Some(0), "due, not done");
    }

    #[test]
    fn overall_quantises_share_of_due() {
        let a = h(
            HabitKind::Check,
            "2026-12-01",
            Schedule::Daily,
            &["2026-12-10"],
        );
        let b = h(HabitKind::Check, "2026-12-01", Schedule::Daily, &[]);
        let c = h(
            HabitKind::Check,
            "2026-12-01",
            Schedule::Daily,
            &["2026-12-10"],
        );
        let e = h(
            HabitKind::Check,
            "2026-12-01",
            Schedule::Weekdays { days: vec![6] },
            &[],
        );
        let all = [a, b, c, e];
        let cell = overall_cell(&all, d("2026-12-10")); // Thursday: e not due
        assert_eq!((cell.done, cell.due, cell.level), (2, 3, Some(3)));
        assert_eq!(overall_cell(&all, d("2026-12-11")).level, Some(0));
        assert_eq!(
            overall_cell(&all, d("2026-11-30")).level,
            None,
            "nothing existed yet"
        );
        assert_eq!(quantise(0.1), 1);
        assert_eq!(quantise(0.5), 2);
        assert_eq!(quantise(0.74), 3);
        assert_eq!(quantise(0.99), 3);
        assert_eq!(quantise(1.0), 4);
    }

    #[test]
    fn per_week_is_due_until_met() {
        let x = h(
            HabitKind::Check,
            "2026-12-07",
            Schedule::PerWeek { n: 2 },
            &["2026-12-07", "2026-12-08"],
        );
        assert!(x.is_due(d("2026-12-07")) && x.is_due(d("2026-12-08")));
        assert!(!x.is_due(d("2026-12-09")), "target met earlier this week");
        assert!(x.is_due(d("2026-12-14")), "new week");
    }

    #[test]
    fn rates_weekday_and_strength() {
        let x = h(
            HabitKind::Check,
            "2026-12-01",
            Schedule::Daily,
            &[
                "2026-12-08",
                "2026-12-09",
                "2026-12-10",
                "2026-12-11",
                "2026-12-12",
            ],
        );
        // last 7 days 12-08..14, today open: 5 met of 6 finished (12-13 missed).
        assert_eq!(x.rate(d("2026-12-14"), 7), Some(5.0 / 6.0));
        assert_eq!(x.by_weekday(d("2026-12-14")), [0, 1, 1, 1, 1, 1, 0]);
        let perfect = h(HabitKind::Check, "2026-01-01", Schedule::Daily, &[]);
        let mut p = perfect.clone();
        for k in days_back(d("2026-12-14"), 348) {
            p.logs.insert(k, 1.0);
        }
        assert!(p.strength(d("2026-12-14")) >= 99);
        assert_eq!(perfect.strength(d("2026-12-14")), 0);
    }

    #[test]
    fn avoid_habits_are_not_counted_in_the_overall_cell() {
        let check = h(HabitKind::Check, "2026-12-01", Schedule::Daily, &[]);
        let avoid = h(HabitKind::Avoid, "2026-12-01", Schedule::Daily, &[]);
        let cell = overall_cell(&[check, avoid], d("2026-12-14"));
        assert_eq!((cell.done, cell.due), (0, 1));
    }
}
