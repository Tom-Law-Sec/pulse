//! Decode one completed Garmin session. All dates in the app use the phone's local day.
use fitparser::{
    FitDataRecord, Value,
    de::{DecodeOption, from_bytes_with_options},
    profile::{FieldDataType, MesgNum, get_field_variant_as_string},
};
use pulse_core::gadgetbridge::{GbData, GbRaw};
use pulse_types::SetInput;

fn field<'a>(r: &'a FitDataRecord, key: &str) -> Option<&'a Value> {
    let value = r.fields().iter().find(|f| f.name() == key)?.value();
    match value {
        Value::Array(values) => values.first(),
        _ => Some(value),
    }
}
fn number(r: &FitDataRecord, key: &str) -> Option<i64> {
    field(r, key)?.to_string().parse().ok()
}
fn time(r: &FitDataRecord, key: &str) -> Option<i64> {
    if let Value::Timestamp(t) = field(r, key)? {
        Some(t.timestamp_millis())
    } else {
        None
    }
}

fn exercise(r: &FitDataRecord) -> Option<(String, SetInput)> {
    if number(r, "set_type")? != 1 {
        return None;
    }
    use FieldDataType::*;
    // Garmin profile categories in wire order. A subtype is meaningful only in its own category.
    let types = [
        BenchPressExerciseName,
        CalfRaiseExerciseName,
        CardioExerciseName,
        CarryExerciseName,
        ChopExerciseName,
        CoreExerciseName,
        CrunchExerciseName,
        CurlExerciseName,
        DeadliftExerciseName,
        FlyeExerciseName,
        HipRaiseExerciseName,
        HipStabilityExerciseName,
        HipSwingExerciseName,
        HyperextensionExerciseName,
        LateralRaiseExerciseName,
        LegCurlExerciseName,
        LegRaiseExerciseName,
        LungeExerciseName,
        OlympicLiftExerciseName,
        PlankExerciseName,
        PlyoExerciseName,
        PullUpExerciseName,
        PushUpExerciseName,
        RowExerciseName,
        ShoulderPressExerciseName,
        ShoulderStabilityExerciseName,
        ShrugExerciseName,
        SitUpExerciseName,
        SquatExerciseName,
    ];
    let ty = types.get(number(r, "category")? as usize)?;
    let subtype = number(r, "category_subtype")?;
    let raw = get_field_variant_as_string(*ty, subtype);
    let name = match raw.as_str() {
        "barbell_back_squat" => "Barbell Squat".to_owned(),
        "barbell_bench_press" => "Barbell Bench Press".to_owned(),
        _ => raw.replace('_', " "),
    };
    let input = SetInput {
        reps: Some(
            u32::try_from(number(r, "repetitions")?)
                .ok()
                .filter(|n| *n > 0)?,
        ),
        weight_kg: field(r, "weight").and_then(|v| v.to_string().parse().ok()),
        done: true,
        ..Default::default()
    };
    pulse_core::workouts::validate_set(&input).ok()?;
    Some((name, input))
}

pub fn decode(bytes: &[u8], offset: i32) -> Result<GbData, String> {
    if bytes.len() > 4 * 1024 * 1024 || bytes.get(8..12) != Some(b".FIT") {
        return Err("Expected a Garmin FIT activity up to 4 MiB.".into());
    }
    let records = from_bytes_with_options(bytes, &[DecodeOption::ReturnNumericEnumValues].into())
        .map_err(|_| "Invalid or incomplete FIT activity.")?;
    let mut oxygen = std::collections::BTreeMap::new();
    for r in records.iter().filter(|r| r.kind() == MesgNum::MaxMetData) {
        if let Some(t) = time(r, "update_time")
            && let Some(date) =
                chrono::DateTime::from_timestamp_millis(t + i64::from(offset) * 1000)
            && let Some(value) = field(r, "vo2_max").and_then(|v| v.to_string().parse::<f64>().ok())
            && (1.0..=120.0).contains(&value)
        {
            oxygen.insert(date.date_naive(), value);
        }
    }
    let health: Vec<_> = oxygen
        .into_iter()
        .map(|(day, v)| (day, "vo2_max".to_string(), v))
        .collect();
    let mut sessions = records.iter().filter(|r| r.kind() == MesgNum::Session);
    let Some(r) = sessions.next() else {
        if !records.iter().any(|r| r.kind() == MesgNum::MaxMetData) {
            return Err("No session in this FIT file.".into());
        }
        return Ok(GbData {
            devices: 1,
            health,
            sample_tables: vec!["Garmin FIT".into()],
            ..Default::default()
        });
    };
    if sessions.next().is_some() {
        return Err("Multi-sport files are not supported.".into());
    }
    let start_ms = time(r, "start_time").ok_or("Missing FIT start.")?;
    let end_ms = time(r, "timestamp").ok_or("Missing FIT finish.")?;
    if !(1000..=172800000).contains(&(end_ms - start_ms)) {
        return Err("Invalid FIT duration.".into());
    }
    let local_date = chrono::DateTime::from_timestamp_millis(start_ms + i64::from(offset) * 1000)
        .ok_or("Invalid watch date.")?
        .date_naive();
    let kind = match (number(r, "sport"), number(r, "sub_sport")) {
        (_, Some(20)) => "Strength training",
        (_, Some(26)) => "Cardio",
        (Some(1), _) => "Run",
        (Some(11), _) => "Walk",
        (Some(2), _) => "Ride",
        (Some(4 | 10), _) => "Cardio",
        _ => "Exercise",
    };
    let sets = records
        .iter()
        .filter(|s| s.kind() == MesgNum::Set)
        .filter_map(exercise)
        .collect();
    let hr = |key| number(r, key).filter(|n| (1..=254).contains(n));
    Ok(GbData {
        devices: 1,
        sample_tables: vec!["Garmin FIT".into()],
        health,
        activities: vec![GbRaw {
            external_key: format!("fit:{start_ms}"),
            start_ms,
            end_ms,
            local_date,
            kind: kind.into(),
            sets,
            steps: number(r, "total_steps"),
            avg_hr: hr("avg_heart_rate"),
            max_hr: hr("max_heart_rate"),
            kcal: number(r, "total_calories").map(|n| n as f64),
        }],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn activity(sport: u8, sub: u8) -> Vec<u8> {
        let mut data = vec![
            0x40, 0, 0, 18, 0, 7, 2, 4, 0x86, 253, 4, 0x86, 5, 1, 0, 6, 1, 0, 16, 1, 2, 17, 1, 2,
            11, 2, 0x84, 0,
        ];
        data.extend(1160000000u32.to_le_bytes());
        data.extend(1160003600u32.to_le_bytes());
        data.extend([sport, sub, 120, 168, 54, 1]);
        data.extend([0x42, 0, 0, 229, 0, 2, 0, 4, 0x86, 2, 2, 0x84, 2]);
        data.extend(1160003600u32.to_le_bytes());
        data.extend(475u16.to_le_bytes());
        if sub == 20 {
            data.extend([
                0x41, 0, 0, 225, 0, 5, 3, 2, 0x84, 4, 2, 0x84, 5, 1, 0, 7, 2, 0x84, 8, 2, 0x84,
            ]);
            for active in [0, 1] {
                data.extend([1, 8, 0, 96, 4, active, 28, 0, 6, 0]);
            }
        }
        let mut bytes = vec![12, 0x10, 0, 0];
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(b".FIT");
        bytes.extend(data);
        let mut crc = 0u16;
        for b in &bytes {
            crc ^= u16::from(*b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ if crc & 1 == 1 { 0xa001 } else { 0 }
            }
        }
        bytes.extend(crc.to_le_bytes());
        bytes
    }
    #[test]
    fn fit_activity_import() {
        for (sport, sub, name) in [
            (1, 0, "Run"),
            (10, 26, "Cardio"),
            (10, 20, "Strength training"),
        ] {
            let mut file = activity(sport, sub);
            let d = decode(&file, 0).unwrap();
            let a = &d.activities[0];
            assert_eq!(a.kind, name);
            assert_eq!(d.health[0].2, 47.5);
            assert_eq!(
                (a.avg_hr, a.max_hr, a.kcal),
                (Some(120), Some(168), Some(310.))
            );
            if sub == 20 {
                assert_eq!(a.sets.len(), 1);
                assert_eq!(a.sets[0].0, "Barbell Squat");
                assert_eq!(a.sets[0].1.weight_kg, Some(70.));
                let mut db = pulse_core::Db::open_in_memory().unwrap();
                for expected in [1, 0] {
                    assert_eq!(
                        db.gb_commit(&d, "Garmin FIT", pulse_core::Source::Import)
                            .unwrap()
                            .added,
                        expected
                    );
                }
                assert_eq!(db.workout_history(1).unwrap()[0].volume_kg, 560.);
            }
            file[30] ^= 1;
            assert!(decode(&file, 0).is_err());
        }
    }
}
