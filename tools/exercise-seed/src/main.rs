//! Builds `crates/pulse-core/data/exercises.json` from two dev-time downloads (D24):
//!
//! - free-exercise-db (public domain): `dist/exercises.json` from github.com/yuhonas/free-exercise-db
//! - wger (per-entry Creative Commons licences): pages of `https://wger.de/api/v2/exerciseinfo/?limit=200&offset=N`
//!
//! Usage: `cargo run -p exercise-seed -- <free-exercise-db.json> <wger_page.json>... > crates/pulse-core/data/exercises.json`
//!
//! The app never contacts wger. Only text data is kept; wger images are skipped (licences vary per image).

use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
struct Out {
    key: String,
    name: String,
    aliases: Vec<String>,
    primary: Vec<String>,
    secondary: Vec<String>,
    equipment: Option<String>,
    category: String,
    instructions: String,
    /// free-exercise-db image paths (relative to its `exercises/` folder). Downloaded only on request.
    images: Vec<String>,
    source: String,
    license: String,
    attribution: String,
}

const FED_LICENSE: &str = "Public domain (Unlicense)";
const FED_ATTR: &str = "free-exercise-db by yuhonas (public domain)";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (fed_path, wger_paths) = args
        .split_first()
        .expect("usage: exercise-seed <fed.json> <wger pages...>");
    let fed: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(fed_path).expect("read fed"))
            .expect("fed json");
    let mut wger = Vec::new();
    for p in wger_paths {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(p).expect("read wger"))
            .expect("wger json");
        wger.extend(v["results"].as_array().cloned().unwrap_or_default());
    }
    let out = build(&fed, &wger);
    eprintln!(
        "{} exercises ({} free-exercise-db, {} wger pages)",
        out.len(),
        fed.len(),
        wger_paths.len()
    );
    println!("{}", serde_json::to_string(&out).expect("serialise"));
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Order-free word key: "Squats (Barbell)" and "Barbell Squat" both give "barbell squat".
pub fn name_key(s: &str) -> String {
    let words: BTreeSet<String> = s
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| {
            if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") {
                w[..w.len() - 1].to_string()
            } else {
                w.to_string()
            }
        })
        .collect();
    words.into_iter().collect::<Vec<_>>().join(" ")
}

fn wger_muscle(name: &str) -> Option<&'static str> {
    Some(match name {
        "Glutes" | "Gluteus maximus" => "glutes",
        "Lats" | "Latissimus dorsi" => "lats",
        "Shoulders" | "Anterior deltoid" => "shoulders",
        "Quads" | "Quadriceps femoris" => "quadriceps",
        "Chest" | "Pectoralis major" => "chest",
        "Abs" | "Rectus abdominis" | "Obliquus externus abdominis" => "abdominals",
        "Biceps" | "Biceps brachii" | "Brachialis" => "biceps",
        "Triceps" | "Triceps brachii" => "triceps",
        "Trapezius" => "traps",
        "Hamstrings" | "Biceps femoris" => "hamstrings",
        "Calves" | "Gastrocnemius" | "Soleus" => "calves",
        "Serratus anterior" => "chest",
        _ => return None,
    })
}

fn wger_equipment(names: &[String]) -> Option<String> {
    let map = |n: &str| -> Option<&'static str> {
        Some(match n {
            "none (bodyweight exercise)" | "Gym mat" | "Pull-up bar" => "body only",
            "Dumbbell" => "dumbbell",
            "Cable machine" => "cable",
            "Barbell" => "barbell",
            "Resistance band" => "bands",
            "Kettlebell" => "kettlebells",
            "SZ-Bar" => "e-z curl bar",
            "Swiss Ball" => "exercise ball",
            _ => return None, // benches are accessories, not the main equipment
        })
    };
    names
        .iter()
        .find_map(|n| map(n))
        .map(str::to_string)
        .or_else(|| (!names.is_empty()).then(|| "other".to_string()))
}

/// wger descriptions are HTML: keep the text, one paragraph per line.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    for c in html.chars() {
        match (in_tag, c) {
            (false, '<') => {
                in_tag = true;
                tag.clear();
            }
            (true, '>') => {
                in_tag = false;
                let t = tag
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                if matches!(t.as_str(), "p" | "br" | "li" | "div" | "ol" | "ul")
                    && !out.ends_with('\n')
                    && !out.is_empty()
                {
                    out.push('\n');
                }
            }
            (true, c) => tag.push(c),
            (false, c) => out.push(c),
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    out.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn license_name(id: i64) -> &'static str {
    match id {
        1 => "CC-BY-SA 3.0",
        2 => "CC-BY-SA 4.0",
        3 => "CC0",
        4 => "CC-BY 4.0",
        5 => "ODbL",
        _ => "see wger.de",
    }
}

fn build(fed: &[Value], wger: &[Value]) -> Vec<Out> {
    let mut out: Vec<Out> = fed
        .iter()
        .filter_map(|e| {
            let name = e["name"].as_str()?.trim().to_string();
            Some(Out {
                key: format!("fed:{}", e["id"].as_str()?),
                aliases: Vec::new(),
                primary: strs(&e["primaryMuscles"]),
                secondary: strs(&e["secondaryMuscles"]),
                equipment: e["equipment"].as_str().map(str::to_string),
                category: e["category"].as_str().unwrap_or("strength").to_string(),
                instructions: strs(&e["instructions"]).join("\n"),
                images: strs(&e["images"]),
                source: "free-exercise-db".into(),
                license: FED_LICENSE.into(),
                attribution: FED_ATTR.into(),
                name,
            })
        })
        .collect();
    let mut by_key: BTreeMap<String, usize> = out
        .iter()
        .enumerate()
        .map(|(i, o)| (name_key(&o.name), i))
        .collect();

    for w in wger {
        let Some(t) = w["translations"]
            .as_array()
            .and_then(|ts| ts.iter().find(|t| t["language"] == 2))
        else {
            continue;
        };
        let Some(name) = t["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) else {
            continue;
        };
        let aliases: Vec<String> = t["aliases"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        x["alias"]
                            .as_str()
                            .or(x.as_str())
                            .map(|s| s.trim().to_string())
                    })
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let author = t["license_author"].as_str().unwrap_or("").trim();
        let lic = license_name(t["license"].as_i64().unwrap_or(0));
        let attr = if author.is_empty() {
            format!("wger.de exercise text, {lic}")
        } else {
            format!("wger.de exercise text by {author}, {lic}")
        };
        let hit = std::iter::once(name)
            .chain(aliases.iter().map(String::as_str))
            .find_map(|n| by_key.get(&name_key(n)).copied());
        if let Some(i) = hit {
            // Same exercise: keep the public-domain text, add wger's names as aliases and credit them.
            let o = &mut out[i];
            for a in std::iter::once(name.to_string()).chain(aliases) {
                if name_key(&a) != name_key(&o.name) && !o.aliases.contains(&a) {
                    o.aliases.push(a);
                }
            }
            if o.source == "free-exercise-db" {
                o.source = "free-exercise-db+wger".into();
                o.attribution = format!("{FED_ATTR}; names from {attr}");
                o.license = format!("{FED_LICENSE}; names {lic}");
            }
            continue;
        }
        let muscle_names = |k: &str| -> Vec<String> {
            let mut v: Vec<String> = w[k]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|m| {
                            m["name_en"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .or(m["name"].as_str())
                        })
                        .filter_map(wger_muscle)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            v.dedup();
            v
        };
        let equipment: Vec<String> = w["equipment"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|e| e["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let category = match w["category"]["name"].as_str() {
            Some("Cardio") => "cardio",
            _ => "strength",
        };
        by_key.insert(name_key(name), out.len());
        out.push(Out {
            key: format!("wger:{}", w["uuid"].as_str().unwrap_or_default()),
            name: name.to_string(),
            aliases,
            primary: muscle_names("muscles"),
            secondary: muscle_names("muscles_secondary"),
            equipment: wger_equipment(&equipment),
            category: category.into(),
            instructions: html_to_text(t["description"].as_str().unwrap_or("")),
            images: Vec::new(),
            source: "wger".into(),
            license: lic.into(),
            attribution: attr,
        });
    }
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.key.cmp(&b.key))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_keys_ignore_order_case_and_plurals() {
        assert_eq!(name_key("Squats (Barbell)"), name_key("Barbell Squat"));
        assert_eq!(name_key("Bench Press"), "bench press");
        assert_ne!(name_key("Press"), name_key("Bench Press"));
    }

    #[test]
    fn html_becomes_lines() {
        assert_eq!(
            html_to_text("<p>Stand up.</p><ul><li>Push&nbsp;hard</li><li>Go</li></ul>"),
            "Stand up.\nPush hard\nGo"
        );
    }
}
