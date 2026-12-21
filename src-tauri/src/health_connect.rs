//! Android supplies only the chosen provider's summaries. Reuse the normal
//! workout import, undo, health.day and paired hub sync paths.
use chrono::{DateTime, NaiveDate};
use pulse_core::gadgetbridge::{GbData, GbRaw};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Snapshot {
    pub source: String,
    pub status: String,
    pub grants: usize,
    pub background: String,
    pub checked: i64,
    pub days: Vec<Day>,
    pub sessions: Vec<Session>,
}
#[derive(Deserialize)]
pub(crate) struct Day {
    date: NaiveDate,
    steps: Option<i64>,
    bpm: Option<i64>,
    active: Option<f64>,
}
#[derive(Deserialize)]
pub(crate) struct Session {
    start: i64,
    end: i64,
    date: NaiveDate,
    kind: String,
    avg: Option<i64>,
    peak: Option<i64>,
    kcal: Option<f64>,
}
impl Snapshot {
    pub fn commit(&self, db: &mut pulse_core::Db) -> Result<usize, String> {
        let name = match self.source.as_str() {
            "samsung" => "Samsung Health",
            "garmin" => "Garmin Connect",
            _ => return Err("Choose a health source.".into()),
        };
        let data = self.data();
        if data.activities.is_empty() && data.daily_steps.is_empty() && data.health.is_empty() {
            return Ok(0);
        }
        let r = db
            .gb_commit(&data, name, pulse_core::Source::Import)
            .map_err(|e| e.to_string())?;
        Ok(r.added + r.step_days + r.health_days)
    }

    pub fn data(&self) -> GbData {
        let mut data = GbData {
            devices: 1,
            sample_tables: vec!["Health Connect".into()],
            ..Default::default()
        };
        let hr = |value: &i64| (1..=300).contains(value);
        let energy = |value: &f64| (0.0..=50000.).contains(value);
        for d in &self.days {
            if let Some(n) = d.steps.filter(|n| (0..=300000).contains(n)) {
                data.daily_steps.push((d.date, n));
            }
            if let Some(n) = d.bpm.filter(hr) {
                data.health.push((d.date, "watch_last_hr".into(), n as f64));
            }
            if let Some(n) = d.active.filter(energy) {
                data.health.push((d.date, "active_kcal".into(), n));
            }
        }
        for s in &self.sessions {
            if !matches!(
                s.kind.as_str(),
                "Run" | "Walk" | "Ride" | "Strength training" | "Cardio" | "Exercise"
            ) || DateTime::from_timestamp_millis(s.start).is_none()
                || !(1000..=172800000).contains(&s.end.saturating_sub(s.start))
            {
                continue;
            }
            data.activities.push(GbRaw {
                external_key: format!("hc:{}", s.start),
                sets: vec![],
                start_ms: s.start,
                end_ms: s.end,
                local_date: s.date,
                kind: s.kind.clone(),
                steps: None,
                avg_hr: s.avg.filter(hr),
                max_hr: s.peak.filter(hr),
                kcal: s.kcal.filter(energy),
            });
        }
        data.activities.sort_by_key(|s| s.start_ms);
        data.activities.dedup_by_key(|s| s.start_ms);
        data
    }
}

#[test]
fn health_connect_import_is_repeatable_and_keeps_real_metrics() {
    let v = serde_json::json!({"date":"2026-12-21","start":1797840000000_i64,"end":1797841800000_i64,"kind":"Run","avg":135,"peak":162,"kcal":221});
    let s:Snapshot=serde_json::from_value(serde_json::json!({"days":[{"date":"2026-12-21","steps":3112,"bpm":72,"active":340.0}],"sessions":[v.clone(),v,{"date":"2026-12-21","start":10,"end":0,"kind":"Run"}]})).unwrap();
    let mut db = pulse_core::Db::open_in_memory().unwrap();
    let mut d = s.data();
    assert_eq!(d.activities.len(), 1);
    assert_eq!(d.activities[0].avg_hr, Some(135));
    assert_eq!(d.health.len(), 2);
    let mut import = |d: &GbData| {
        db.gb_commit(d, "Health Connect", pulse_core::Source::Import)
            .unwrap()
    };
    assert_eq!(import(&d).added, 1);
    assert_eq!(import(&d).added, 0);
    d.activities[0].external_key = "fit:1797840000000".into();
    assert_eq!(import(&d).added, 0);
}
