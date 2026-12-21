//! `cargo run -p seed-demo -- <out.db> [--filler-notes N] [--tz Europe/London]`
//!
//! Writes a new Pulse database with the app's demo data (pulse-core `load_demo`), plus
//! optional filler notes for timing search. Everything is synthetic. Refuses to touch an
//! existing file, so it can never add demo data to a real database.

use std::path::PathBuf;
use std::time::Instant;

use pulse_core::{Db, Source};
use pulse_types::NoteInput;

fn main() {
    if let Err(e) = run() {
        eprintln!("seed-demo: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let (mut out, mut filler, mut tz) = (None, 0usize, "Europe/London".to_string());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--filler-notes" => {
                filler = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("--filler-notes needs a number")?
            }
            "--tz" => tz = args.next().ok_or("--tz needs a zone name")?,
            _ if out.is_none() => out = Some(PathBuf::from(a)),
            _ => return Err(format!("unexpected argument {a:?}")),
        }
    }
    let out = out.ok_or("usage: seed-demo <out.db> [--filler-notes N] [--tz ZONE]")?;
    if out.exists() {
        return Err(format!("{} exists; choose a new file", out.display()));
    }
    let t0 = Instant::now();
    let mut db = Db::open(&out).map_err(|e| e.to_string())?;
    let today = chrono::Local::now().date_naive();
    db.load_demo(today, chrono::Utc::now(), &tz)
        .map_err(|e| e.to_string())?;
    let words = [
        "squat", "budget", "pasta", "meeting", "travel", "garden", "invoice", "holiday", "recipe",
        "project",
    ];
    for i in 0..filler {
        let w = |k: usize| words[(i * 7 + k * 3) % words.len()];
        let note = NoteInput {
            title: format!("Filler {} {i}", w(3)),
            body_md: format!(
                "Synthetic filler {i}. {} and {} notes, {} on day {i}. Lorem ipsum dolor sit amet.",
                w(0),
                w(1),
                w(2)
            ),
            folder: Some("Filler".into()),
            pinned: false,
            tags: vec!["demo".into()],
        };
        db.create_note(&note, Source::Import)
            .map_err(|e| e.to_string())?;
    }
    println!(
        "wrote {} (demo data + {filler} filler notes) in {} ms",
        out.display(),
        t0.elapsed().as_millis()
    );
    Ok(())
}
