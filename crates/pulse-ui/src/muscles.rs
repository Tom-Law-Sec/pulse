//! Exercise-library estimates. Missing set records never imply a muscle was worked.
use leptos::prelude::*;
use pulse_types::WorkoutExercise;
use std::collections::BTreeSet;

#[derive(Default)]
struct Load<'a> {
    primary: BTreeSet<&'a str>,
    secondary: BTreeSet<&'a str>,
    sets: usize,
    reps: u64,
}
fn load(rows: &[WorkoutExercise]) -> Load<'_> {
    let mut l = Load::default();
    for e in rows {
        for s in e.sets.iter().filter(|s| s.input.done && !s.input.is_warmup) {
            l.primary.extend(e.primary.iter().map(String::as_str));
            l.secondary.extend(e.secondary.iter().map(String::as_str));
            l.sets += 1;
            l.reps += s.input.reps.unwrap_or_default() as u64;
        }
    }
    l.secondary.retain(|m| !l.primary.contains(m));
    l
}

// One half of the anatomy, mirrored at x=50. Each region has a text equivalent.
const FRONT: &[(&str, &str)] = &[
    ("chest", "M49 34Q38 30 30 38L32 51Q41 55 49 50Z"),
    ("biceps", "M29 49Q19 50 18 70L25 66Z"),
    ("abdominals", "M49 54L39 55L40 81L49 90Z"),
    ("quadriceps", "M32 91Q26 103 34 134L42 138L47 106Z"),
    ("adductors", "M36 87L48 94L46 110Z"),
    ("abductors", "M31 85L35 88L31 105L28 104Z"),
    ("neck", "M44 21L42 29L49 34L49 26Z"),
];
const BACK: &[(&str, &str)] = &[
    ("traps", "M44 25L31 32L49 55L49 27Z"),
    ("middle back", "M32 38L48 56L48 64L34 54Z"),
    ("lats", "M32 55L45 64L39 78L35 69Z"),
    ("lower back", "M49 64L41 78L48 84Z"),
    ("triceps", "M28 48L19 52L19 68L25 65Z"),
    ("glutes", "M49 84Q31 75 29 99Q38 107 49 101Z"),
    ("hamstrings", "M30 102L48 104L43 136L34 132Z"),
];
const BOTH: &[(&str, &str)] = &[
    ("shoulders", "M30 33Q19 34 20 52L28 47Z"),
    ("forearms", "M18 71L24 68L14 95L10 94Z"),
    ("calves", "M34 144Q27 154 36 176L41 174L43 150Z"),
];

fn figure(l: &Load<'_>, back: bool) -> impl IntoView + use<> {
    let half = || {
        let regions = BOTH
            .iter()
            .chain(if back { BACK } else { FRONT })
            .map(|&(name, path)| {
                let class = if l.primary.contains(name) {
                    "target"
                } else if l.secondary.contains(name) {
                    "assist"
                } else {
                    "rest"
                };
                view! { <path class=class d=path/> }
            })
            .collect_view();
        view! {
            <path class="rest" d="M50 20H44L42 27L27 32Q19 34 18 49L16 67Q12 71 8 94L4 108L8 111L15 100L16 94L25 72L31 55L36 74Q23 95 31 130L32 142Q27 154 35 177L30 188L42 188L43 169L46 144L50 105Z"/>
            {regions}
        }
    };
    view! {
        <figure><svg viewBox="0 0 100 195" aria-hidden="true">
            <ellipse cx="50" cy="14" rx="10" ry="13" class="rest"/>
            {half()}<g transform="translate(100 0) scale(-1 1)">{half()}</g>
        </svg><figcaption>{if back {"Back"}else{"Front"}}</figcaption></figure>
    }
}

pub fn report(rows: &[WorkoutExercise]) -> Option<impl IntoView + use<>> {
    let l = load(rows);
    if l.primary.is_empty() && l.secondary.is_empty() {
        return None;
    }
    let names = |v: &BTreeSet<&str>| {
        if v.is_empty() {
            "None recorded".to_string()
        } else {
            v.iter().copied().collect::<Vec<_>>().join(", ")
        }
    };
    Some(view! {
        <section class="card muscle-report">
            <h3>"Muscles worked"</h3>
            <p class="mono">{format!("{} working sets · {} recorded reps",l.sets,l.reps)}</p>
            <div class="anatomy">{figure(&l,false)}{figure(&l,true)}</div>
            <p><b class="target">"Primary "</b>{names(&l.primary)}</p>
            <p><b class="assist">"Secondary "</b>{names(&l.secondary)}</p>
            <p class="muted t-sm">"Estimated from logged exercises. Warm-ups excluded."</p>
        </section>
    })
}

#[test]
fn secondary_yields_to_primary_and_warmups_do_not_count() {
    let mut e = WorkoutExercise {
        item_id: None,
        guidance: None,
        result: None,
        exercise_id: "a".into(),
        name: String::new(),
        order: 0,
        target: String::new(),
        last_time: None,
        primary: vec!["chest".into()],
        secondary: vec!["shoulders".into(), "triceps".into()],
        sets: vec![pulse_types::WorkoutSet {
            id: "s".into(),
            set_index: 0,
            input: pulse_types::SetInput {
                done: true,
                reps: Some(8),
                ..Default::default()
            },
        }],
    };
    let mut rows = vec![e.clone()];
    e.primary = vec!["shoulders".into()];
    rows.push(e.clone());
    e.primary = vec!["glutes".into()];
    e.sets[0].input.is_warmup = true;
    rows.push(e.clone());
    e.sets[0].input.is_warmup = false;
    e.sets[0].input.done = false;
    rows.push(e);
    let l = load(&rows);
    assert_eq!((l.sets, l.reps), (2, 16));
    assert_eq!(l.primary, BTreeSet::from(["chest", "shoulders"]));
    assert_eq!(l.secondary, BTreeSet::from(["triceps"]));
}
