//! Rule-based insights (brief §9.8). Each rule is a pure function over values the read API
//! already returns; `Db::insights` gathers them and keeps the three most useful.
//!
//! Order: budget warnings, then protein, then workouts, then streaks.

use crate::{Db, Error};
use chrono::{Datelike, Duration, NaiveDate};
use pulse_types::{CategoryTotal, Insight, StreakUnit};

pub const MAX_INSIGHTS: usize = 3;

/// Shown when anything was planned or done this week.
pub fn workouts(done: u32, planned: u32) -> Option<Insight> {
    (done > 0 || planned > 0).then_some(Insight::Workouts { done, planned })
}

/// `days`: per earlier day, protein eaten when food was logged (`None` = nothing logged).
/// Fires at 3+ days under target; days with nothing logged don't count either way.
pub fn protein_under(days: &[Option<f64>], target_g: Option<f64>) -> Option<Insight> {
    let target = target_g.filter(|t| *t > 0.0)?;
    let logged: Vec<f64> = days.iter().flatten().copied().collect();
    let under = logged.iter().filter(|p| **p < target).count() as u32;
    (under >= 3).then_some(Insight::ProteinUnder {
        days_under: under,
        days_logged: logged.len() as u32,
        target_g: target,
    })
}

/// Categories at ≥ 80% of budget, the highest share first.
pub fn budgets(cats: &[CategoryTotal], currency: &str, today: NaiveDate) -> Vec<Insight> {
    let next_month = NaiveDate::from_ymd_opt(
        today.year() + i32::from(today.month() == 12),
        today.month() % 12 + 1,
        1,
    )
    .expect("valid date");
    let days_left = (next_month - today).num_days().max(1) as u32 - 1;
    let mut hits: Vec<(f64, Insight)> = cats
        .iter()
        .filter_map(|c| {
            let b = c.budget_minor.filter(|b| *b > 0)?;
            // Integer maths: spent * 5 >= budget * 4  ⇔  spent ≥ 80% of budget.
            (c.total_minor * 5 >= b * 4).then(|| {
                (
                    c.total_minor as f64 / b as f64,
                    Insight::Budget {
                        category: c.name.clone(),
                        spent_minor: c.total_minor,
                        budget_minor: b,
                        currency: currency.to_string(),
                        days_left,
                    },
                )
            })
        })
        .collect();
    hits.sort_by(|a, b| b.0.total_cmp(&a.0));
    hits.into_iter().map(|(_, i)| i).collect()
}

/// The longest current streak, if it's at least 3 days (or 2 weeks/months).
pub fn streak(habits: &[(String, u32, StreakUnit)]) -> Option<Insight> {
    habits
        .iter()
        .filter(|(_, n, u)| *n >= if *u == StreakUnit::Days { 3 } else { 2 })
        .max_by_key(|(name, n, u)| {
            let days = n * match u {
                StreakUnit::Days => 1,
                StreakUnit::Weeks => 7,
                StreakUnit::Months => 30,
            };
            (days, std::cmp::Reverse(name.clone()))
        })
        .map(|(name, n, u)| Insight::Streak {
            habit: name.clone(),
            current: *n,
            unit: *u,
        })
}

impl Db {
    pub fn insights(&self, today: NaiveDate) -> Result<Vec<Insight>, Error> {
        let mut out = Vec::new();
        if let Some(cur) = self.currency()? {
            let month = today.with_day(1).expect("day 1");
            out.extend(budgets(
                &self.month_summary(month, &cur)?.by_category,
                &cur,
                today,
            ));
        }
        let days: Vec<Option<f64>> = (1..=7)
            .map(|i| {
                self.nutrition_day(today - Duration::days(i))
                    .map(|d| (!d.entries.is_empty()).then_some(d.totals.protein))
            })
            .collect::<Result<_, _>>()?;
        out.extend(protein_under(&days, self.targets_on(today)?.protein_g));
        let monday = today - Duration::days(today.weekday().num_days_from_monday() as i64);
        let week = |d: NaiveDate| d >= monday && d < monday + Duration::days(7);
        let done = self
            .workout_history(100)?
            .iter()
            .filter(|w| w.source == "manual" && w.ended_at.is_some() && week(w.local_date))
            .count() as u32;
        let mut planned = 0;
        for i in 0..7 {
            planned += self
                .sessions_on(monday + Duration::days(i))?
                .iter()
                .filter(|s| s.status != pulse_types::SessionStatus::Skipped)
                .count() as u32;
        }
        out.extend(workouts(done, planned));
        let habits: Vec<(String, u32, StreakUnit)> = self
            .overview(today, 1)?
            .habits
            .into_iter()
            .map(|h| (h.habit.name, h.streak.current, h.streak.unit))
            .collect();
        out.extend(streak(&habits));
        out.truncate(MAX_INSIGHTS);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(name: &str, spent: i64, budget: Option<i64>) -> CategoryTotal {
        CategoryTotal {
            category_id: None,
            name: name.into(),
            colour: String::new(),
            total_minor: spent,
            budget_minor: budget,
        }
    }

    #[test]
    fn workouts_rule() {
        assert_eq!(workouts(0, 0), None);
        assert_eq!(
            workouts(3, 4),
            Some(Insight::Workouts {
                done: 3,
                planned: 4
            })
        );
    }

    #[test]
    fn protein_rule_ignores_unlogged_days_and_needs_a_target() {
        let days = [
            Some(90.0),
            None,
            Some(120.0),
            Some(100.0),
            Some(160.0),
            None,
            Some(80.0),
        ];
        assert_eq!(
            protein_under(&days, Some(150.0)),
            Some(Insight::ProteinUnder {
                days_under: 4,
                days_logged: 5,
                target_g: 150.0
            })
        );
        assert_eq!(protein_under(&days, None), None);
        assert_eq!(
            protein_under(&[Some(90.0), Some(90.0), None], Some(150.0)),
            None
        );
    }

    #[test]
    fn budget_rule_uses_integer_80_percent_and_days_left() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let cats = [
            cat("Groceries", 32_000, Some(40_000)),  // exactly 80%
            cat("Eating out", 31_999, Some(40_000)), // just under
            cat("Fun", 9_000, Some(5_000)),          // over
            cat("Other", 99_999, None),
        ];
        let got = budgets(&cats, "GBP", d);
        assert_eq!(got.len(), 2);
        assert!(matches!(&got[0], Insight::Budget { category, .. } if category == "Fun"));
        assert!(
            matches!(&got[1], Insight::Budget { category, days_left: 10, .. } if category == "Groceries")
        );
        // Last day of the month: 0 days left after today.
        let last = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        assert!(matches!(
            &budgets(&cats, "GBP", last)[0],
            Insight::Budget { days_left: 0, .. }
        ));
    }

    #[test]
    fn streak_rule_compares_units() {
        let h = [
            ("Reading".to_string(), 21, StreakUnit::Days),
            ("Gym".to_string(), 4, StreakUnit::Weeks),
            ("New".to_string(), 2, StreakUnit::Days),
        ];
        assert_eq!(
            streak(&h),
            Some(Insight::Streak {
                habit: "Gym".into(),
                current: 4,
                unit: StreakUnit::Weeks
            })
        );
        assert_eq!(streak(&h[2..]), None);
    }
}
