//! Paste-a-program parser (brief §9.5). Pure: text in, days and items out. Exercise matching is a
//! separate step (`Db::parse_program`). Every non-blank line ends up as a day header, an item, a
//! note on the item above, or in `unparsed`; nothing is dropped silently.
//!
//! Status: NOT FINAL until the user's real program is in the fixture corpus (D25).

use pulse_types::{ParsedDay, ParsedItem, ParsedProgram, Prescription, SourceLine};
use regex::Regex;
use std::sync::LazyLock;

const LB_TO_KG: f64 = 0.453_592_37;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).expect("valid regex"));
    };
}

// Day headers.
re!(
    DAY_WORD,
    r"(?i)^(?:week\s*\d+\s*[,:\-–—]?\s*)?(?:day|workout|session)\s*[a-z0-9]{1,3}\b"
);
re!(
    WEEKDAY,
    r"(?i)^(?:mon|tue|tues|wed|thu|thur|thurs|fri|sat|sun)(?:day|nesday|sday|urday|rsday)?\b"
);
// Superset prefix: A1. / A1) / A1: / A1 -
re!(SUPERSET_PREFIX, r"^([A-Ha-h])([1-9])\s*[.):\-–]?\s+");
re!(NUMBERING, r"^(?:\d{1,2}[.)]|[-*•+▪◦‣·]|[a-z][.)])\s+");
// Sets × reps (or × time / AMRAP / max).
re!(
    SETS_X,
    r"(?i)(\d{1,2})\s*(?:x|×|\*)\s*(?:(\d{1,3})(?:\s*(?:-|–|to)\s*(\d{1,3}))?\s*(s|sec|secs|seconds|min|mins|minutes)?\b|(amrap|max|(?:to\s+)?failure)\b)"
);
re!(
    SETS_OF,
    r"(?i)(\d{1,2})\s*sets?\s*(?:of|x|×)?\s*(?:(\d{1,3})(?:\s*(?:-|–|to)\s*(\d{1,3}))?\s*(s|sec|secs|seconds|min|mins|minutes)?\b|(amrap|max)\b)?"
);
// Reps-first phrasing: "10 reps x 3 sets" is rare; "8-12 reps" alone gives reps only.
re!(
    REPS_ONLY,
    r"(?i)\b(\d{1,3})(?:\s*(?:-|–|to)\s*(\d{1,3}))?\s*reps?\b"
);
re!(
    TIME_ONLY,
    r"(?i)\b(\d{1,3})\s*(s|sec|secs|seconds|min|mins|minutes)\b"
);
re!(AMRAP, r"(?i)\bamrap\b");
re!(BRACKETED, r"\([^)]*\)");
re!(CARDIO_SECTION, r"(?i)^(?:cardio|conditioning|endurance)\b");
re!(
    PER_WEEK,
    r"(?i)^(\d{1,2})\s*(?:x|×|times)\s*(?:/|a|per)\s*week\s*[:\-–—]?\s*"
);
re!(PER_SIDE, r"(?i)\b(?:per|each)\s+(?:leg|side|arm|hand)\b");
re!(FAILURE, r"(?i)\b(?:to|until)\s+failure\b");
re!(RPE, r"(?i)\brpe\s*[:=]?\s*(\d{1,2}(?:[.,]\d)?)");
re!(PCT, r"(?i)(\d{1,3}(?:[.,]\d+)?)\s*%");
re!(
    LOAD,
    r"(?i)(\d{1,4}(?:[.,]\d{1,2})?)\s*(kg|kgs|kilos?|lb|lbs|pounds?)\b"
);
// "rest 90s" is preferred over "90s rest": in "3 x 1 min rest 30s" the rest is 30 s.
re!(
    REST_AFTER,
    r"(?i)\brest\s*[:\-]?\s*(\d{1,3})(?:\s*(?:-|–|to)\s*\d{1,3})?\s*(s|sec|secs|seconds|m|min|mins|minutes)\b"
);
re!(
    REST_BEFORE,
    r"(?i)\b(\d{1,3})(?:\s*(?:-|–|to)\s*\d{1,3})?\s*(s|sec|secs|seconds|m|min|mins|minutes)\s+rest\b"
);

fn rest_match(text: &str) -> Option<regex::Captures<'_>> {
    REST_AFTER
        .captures(text)
        .or_else(|| REST_BEFORE.captures(text))
}

re!(
    SUPERSET_WITH,
    r"(?i)\s*(?:\+|&)?\s*superset(?:ted)?\s+with\s+"
);
re!(
    TABLE_DIVIDER,
    r"^\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?$"
);

fn secs(n: u32, unit: &str) -> u32 {
    if unit.to_lowercase().starts_with('m') {
        n * 60
    } else {
        n
    }
}

/// Removes emoji and pictographs; keeps letters, digits, punctuation and math signs like ×.
fn strip_emoji(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            let u = c as u32;
            !((0x1F000..=0x1FAFF).contains(&u)
                || (0x2600..=0x27BF).contains(&u)
                || (0x2B00..=0x2BFF).contains(&u)
                || (0xFE00..=0xFE0F).contains(&u)
                || u == 0x200D
                || (0x1F1E6..=0x1F1FF).contains(&u))
        })
        .collect()
}

/// Trims markdown emphasis, bullets and numbering. Returns (text, superset group from "A1.").
fn clean_line(raw: &str) -> (String, Option<String>) {
    let mut s = strip_emoji(raw)
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    s = s.trim().trim_start_matches('>').trim().to_string();
    loop {
        let t = NUMBERING.replace(&s, "").to_string();
        if t == s {
            break;
        }
        s = t.trim().to_string();
    }
    if let Some(c) = SUPERSET_PREFIX.captures(&s) {
        let g = c[1].to_uppercase();
        let rest = s[c.get(0).map_or(0, |m| m.end())..].to_string();
        // "A1" must be followed by a name, not be the whole line.
        if !rest.trim().is_empty() {
            return (rest.trim().to_string(), Some(g));
        }
    }
    (s, None)
}

/// A day header, or a section header (ALL-CAPS line like "NUTRITION" or "UPPER A"): `(name, is_section)`.
/// A section becomes a day only if lines with sets follow it (see `parse`).
fn day_header(text: &str, raw: &str) -> Option<(String, bool)> {
    let t = text.trim().trim_end_matches(':').trim();
    if t.is_empty() || t.chars().count() > 60 {
        return None;
    }
    if raw.trim_start().starts_with('#') {
        return Some((t.to_string(), false));
    }
    let has_rx = SETS_X.is_match(t)
        || SETS_OF
            .find(t)
            .is_some_and(|m| m.as_str().to_lowercase().contains("set"));
    if has_rx {
        return None;
    }
    if DAY_WORD.is_match(t) || WEEKDAY.is_match(t) {
        return Some((t.to_string(), false));
    }
    // ALL-CAPS, ignoring a bracketed part: "TRAINING SPLIT (Mon/Wed/Fri)".
    let bare = BRACKETED.replace_all(t, "");
    let letters: Vec<char> = bare.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() >= 3
        && letters.iter().all(|c| c.is_uppercase())
        && bare.split_whitespace().count() <= 6
    {
        return Some((t.to_string(), true));
    }
    // A short line ending with ':' and no numbers ("Upper body:", "Push:").
    if text.trim().ends_with(':')
        && !t.chars().any(|c| c.is_ascii_digit())
        && t.split_whitespace().count() <= 4
    {
        return Some((t.to_string(), false));
    }
    None
}

/// Prescription plus where the first prescription token starts (the name is the text before it).
fn prescription(text: &str) -> (Prescription, Option<usize>) {
    let mut rx = Prescription::default();
    let mut first: Option<usize> = None;
    let mut mark = |i: usize| first = Some(first.map_or(i, |f: usize| f.min(i)));

    if let Some(c) = SETS_X.captures(text) {
        mark(c.get(0).map_or(0, |m| m.start()));
        rx.sets = c[1].parse().ok();
        if let Some(open) = c.get(5) {
            if open.as_str().to_lowercase().contains("failure") {
                rx.to_failure = true;
            } else {
                rx.amrap = true;
            }
        } else if let Some(n) = c.get(2).and_then(|m| m.as_str().parse::<u32>().ok()) {
            match c.get(4) {
                Some(unit) => rx.duration_s = Some(secs(n, unit.as_str())),
                None => {
                    rx.reps_min = Some(n);
                    rx.reps_max = c.get(3).and_then(|m| m.as_str().parse().ok()).or(Some(n));
                }
            }
        }
    } else if let Some(c) = SETS_OF
        .captures(text)
        .filter(|c| c[0].to_lowercase().contains("set"))
    {
        mark(c.get(0).map_or(0, |m| m.start()));
        rx.sets = c[1].parse().ok();
        if c.get(5).is_some() {
            rx.amrap = true;
        } else if let Some(n) = c.get(2).and_then(|m| m.as_str().parse::<u32>().ok()) {
            match c.get(4) {
                Some(unit) => rx.duration_s = Some(secs(n, unit.as_str())),
                None => {
                    rx.reps_min = Some(n);
                    rx.reps_max = c.get(3).and_then(|m| m.as_str().parse().ok()).or(Some(n));
                }
            }
        }
    }
    if rx.reps_min.is_none()
        && rx.duration_s.is_none()
        && !rx.amrap
        && let Some(c) = REPS_ONLY.captures(text)
    {
        mark(c.get(0).map_or(0, |m| m.start()));
        rx.reps_min = c[1].parse().ok();
        rx.reps_max = c
            .get(2)
            .and_then(|m| m.as_str().parse().ok())
            .or(rx.reps_min);
    }
    // Rest first, so its time isn't read as a set duration.
    let mut without_rest = text.to_string();
    if let Some(c) = rest_match(text) {
        if let Ok(n) = c[1].parse::<u32>() {
            rx.rest_s = Some(secs(n, &c[2]));
        }
        let m = c.get(0).expect("whole match");
        without_rest.replace_range(m.range(), &" ".repeat(m.len()));
    }
    if rx.sets.is_none() && rx.duration_s.is_none() {
        // "Plank 45s" / "Bike 10 min" with no set count.
        if let Some(c) = TIME_ONLY.captures(&without_rest) {
            mark(c.get(0).map_or(0, |m| m.start()));
            rx.duration_s = c[1].parse::<u32>().ok().map(|n| secs(n, &c[2]));
        }
    }
    if let Some(m) = AMRAP.find(text) {
        mark(m.start());
        rx.amrap = true;
    }
    if let Some(m) = FAILURE.find(text) {
        mark(m.start());
        rx.to_failure = true;
    }
    if let Some(c) = RPE.captures(text) {
        mark(c.get(0).map_or(0, |m| m.start()));
        rx.rpe = c[1]
            .replace(',', ".")
            .parse()
            .ok()
            .filter(|v: &f64| (1.0..=10.0).contains(v));
    }
    if let Some(c) = PCT.captures(text) {
        mark(c.get(0).map_or(0, |m| m.start()));
        rx.load_pct = c[1]
            .replace(',', ".")
            .parse()
            .ok()
            .filter(|v: &f64| *v > 0.0 && *v <= 150.0);
        rx.load_text = Some(c[0].trim().to_string());
    }
    if let Some(c) = LOAD.captures(&without_rest) {
        mark(c.get(0).map_or(0, |m| m.start()));
        let v: f64 = c[1].replace(',', ".").parse().unwrap_or(0.0);
        let kg = if c[2].to_lowercase().starts_with('l') || c[2].to_lowercase().starts_with('p') {
            v * LB_TO_KG
        } else {
            v
        };
        rx.load_kg = Some((kg * 100.0).round() / 100.0);
        rx.load_text = Some(c[0].trim().to_string());
    }
    if rx.rest_s.is_some()
        && let Some(c) = rest_match(text)
    {
        mark(c.get(0).map_or(0, |m| m.start()));
    }
    (rx, first)
}

fn has_rx(rx: &Prescription) -> bool {
    rx.sets.is_some()
        || rx.reps_min.is_some()
        || rx.duration_s.is_some()
        || rx.amrap
        || rx.to_failure
        || rx.load_kg.is_some()
        || rx.load_pct.is_some()
        || rx.rpe.is_some()
}

/// Name = text before the prescription, without separators; notes = bracketed or trailing comments.
fn split_name(text: &str, rx_start: Option<usize>) -> (String, String) {
    let (head, tail) = match rx_start {
        Some(i) => (&text[..i], &text[i..]),
        None => (text, ""),
    };
    let mut notes = Vec::new();
    let mut name = head.to_string();
    // "(paused)" in the name part is a note.
    while let (Some(a), Some(b)) = (name.find('('), name.rfind(')')) {
        if a >= b {
            break;
        }
        notes.push(name[a + 1..b].trim().to_string());
        name.replace_range(a..=b, " ");
    }
    // Comments after a separator; brackets before it are notes too, in reading order.
    let sep_at = ["//", " # ", " -- "]
        .iter()
        .filter_map(|sep| tail.find(sep).map(|i| (i, sep.len())))
        .min();
    let before = sep_at.map_or(tail, |(i, _)| &tail[..i]);
    if let (Some(a), Some(b)) = (before.find('('), before.rfind(')'))
        && a < b
    {
        let inner = before[a + 1..b].trim();
        // Don't repeat what the prescription already captured ("(rest 90s)").
        if rest_match(inner).is_none() || inner.split_whitespace().count() > 3 {
            notes.push(inner.to_string());
        }
    }
    if let Some(m) = PER_SIDE.find(before) {
        notes.push(m.as_str().to_string());
    }
    if let Some((i, n)) = sep_at {
        notes.push(tail[i + n..].trim().to_string());
    }
    let name = name
        .trim()
        .trim_end_matches(['-', '–', '—', ':', ',', '|', '@', '='])
        .trim()
        .to_string();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let notes = notes
        .into_iter()
        .filter(|n| !n.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    (name, notes)
}

/// Table state: which column holds what.
#[derive(Default, Clone)]
struct TableCols {
    name: Option<usize>,
    sets: Option<usize>,
    reps: Option<usize>,
    load: Option<usize>,
    rest: Option<usize>,
    rpe: Option<usize>,
    notes: Option<usize>,
}

fn cells(line: &str) -> Vec<String> {
    let t = line.trim().trim_start_matches('|').trim_end_matches('|');
    t.split('|').map(|c| c.trim().to_string()).collect()
}

fn table_header(cs: &[String]) -> Option<TableCols> {
    let mut t = TableCols::default();
    for (i, c) in cs.iter().enumerate() {
        let c = c.to_lowercase();
        if c.contains("exercise") || c == "name" || c == "movement" || c == "lift" {
            t.name = Some(i);
        } else if c.starts_with("set") {
            t.sets = Some(i);
        } else if c.starts_with("rep") {
            t.reps = Some(i);
        } else if c.contains("load") || c.contains("weight") || c == "kg" || c.contains("intensity")
        {
            t.load = Some(i);
        } else if c.contains("rest") {
            t.rest = Some(i);
        } else if c.contains("rpe") {
            t.rpe = Some(i);
        } else if c.contains("note") || c.contains("comment") || c.contains("cue") {
            t.notes = Some(i);
        }
    }
    (t.name.is_some() && (t.sets.is_some() || t.reps.is_some())).then_some(t)
}

/// Rebuilds a table row as text the line parser understands: "Bench Press 3x5 @ 80kg rest 2 min".
fn table_row_text(cs: &[String], t: &TableCols) -> String {
    let get = |i: Option<usize>| {
        i.and_then(|i| cs.get(i))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "-")
    };
    let mut out = get(t.name).unwrap_or("").to_string();
    match (get(t.sets), get(t.reps)) {
        (Some(s), Some(r)) => out.push_str(&format!(" {s}x{r}")),
        (Some(s), None) => out.push_str(&format!(" {s} sets")),
        (None, Some(r)) => out.push_str(&format!(" {r} reps")),
        _ => {}
    }
    if let Some(l) = get(t.load) {
        let l = if l
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
        {
            format!("{l}kg")
        } else {
            l.to_string()
        };
        out.push_str(&format!(" @ {l}"));
    }
    if let Some(r) = get(t.rpe) {
        out.push_str(&format!(
            " RPE {}",
            r.trim_start_matches(|c: char| !c.is_ascii_digit())
        ));
    }
    if let Some(r) = get(t.rest) {
        let r = if r.chars().all(|c| c.is_ascii_digit()) {
            format!("{r}s")
        } else {
            r.to_string()
        };
        out.push_str(&format!(" rest {}", r.trim_start_matches("rest ").trim()));
    }
    if let Some(n) = get(t.notes) {
        out.push_str(&format!(" ({n})"));
    }
    out
}

pub fn parse(text: &str) -> ParsedProgram {
    let mut days: Vec<ParsedDay> = Vec::new();
    let mut name: Option<String> = None;
    let mut table: Option<TableCols> = None;
    let mut next_group = b'S'; // groups made by "superset with" use S, T, U… (A–H come from A1/A2)
    let heading_levels: Vec<usize> = text
        .lines()
        .filter_map(|l| {
            l.trim_start()
                .strip_prefix('#')
                .map(|r| 1 + r.chars().take_while(|c| *c == '#').count())
        })
        .collect();
    let top = heading_levels.iter().min().copied();
    let top_once = top.is_some_and(|t| {
        heading_levels.iter().filter(|l| **l == t).count() == 1 && heading_levels.len() > 1
    });

    // Per day: the section header line if it came from an ALL-CAPS heading (None for real days).
    let mut section: Vec<Option<SourceLine>> = Vec::new();
    let ensure_day = |days: &mut Vec<ParsedDay>, section: &mut Vec<Option<SourceLine>>| {
        if days.is_empty() {
            section.push(Some(SourceLine {
                line: 0,
                text: String::new(),
            }));
            days.push(ParsedDay {
                name: "Day 1".into(),
                items: Vec::new(),
                unparsed: Vec::new(),
                cardio: false,
            });
        }
    };

    for (i, raw) in text.lines().enumerate() {
        let line_no = i + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed
                .chars()
                .all(|c| matches!(c, '-' | '=' | '*' | '_' | '~'))
        {
            table = if trimmed.is_empty() { None } else { table };
            continue;
        }
        // Markdown tables.
        if trimmed.starts_with('|') {
            if TABLE_DIVIDER.is_match(trimmed) {
                continue;
            }
            let cs = cells(trimmed);
            if let Some(t) = table_header(&cs) {
                table = Some(t);
                continue;
            }
            if let Some(t) = &table {
                let row = table_row_text(&cs, t);
                ensure_day(&mut days, &mut section);
                push_item(&mut days, line_no, raw, &row, None, &mut next_group, false);
                continue;
            }
            // A table we can't map: read the row as plain text.
            let row = cs.join(" ");
            ensure_day(&mut days, &mut section);
            push_item(&mut days, line_no, raw, &row, None, &mut next_group, false);
            continue;
        }
        table = None;
        let is_heading = trimmed.starts_with('#');
        let (clean, group) = clean_line(trimmed.trim_start_matches('#'));
        if clean.is_empty() {
            continue;
        }
        if is_heading
            && top_once
            && trimmed.chars().take_while(|c| *c == '#').count() == top.unwrap_or(0)
            && name.is_none()
            && days.is_empty()
        {
            name = Some(clean.trim_end_matches(':').trim().to_string());
            continue;
        }
        if group.is_none()
            && let Some((h, is_section)) = day_header(&clean, trimmed)
        {
            section.push(is_section.then(|| SourceLine {
                line: line_no,
                text: trimmed.to_string(),
            }));
            days.push(ParsedDay {
                cardio: is_section && CARDIO_SECTION.is_match(&h),
                name: h,
                items: Vec::new(),
                unparsed: Vec::new(),
            });
            continue;
        }
        ensure_day(&mut days, &mut section);
        if days.last().is_some_and(|d| d.cardio) {
            push_cardio(&mut days, line_no, raw, &clean);
            continue;
        }
        // Under a section ("NUTRITION", "PROGRESSION") only lines with sets count as exercises.
        let strict = section
            .last()
            .is_some_and(|s| s.as_ref().is_some_and(|h| h.line > 0));
        push_item(
            &mut days,
            line_no,
            raw,
            &clean,
            group,
            &mut next_group,
            strict,
        );
    }
    fold_empty_sections(days, section, name)
}

/// Sections and the implicit first day that ended up with no exercises aren't days: their lines
/// (header included) move to the day before, or the first day if none, as unparsed lines.
fn fold_empty_sections(
    days: Vec<ParsedDay>,
    section: Vec<Option<SourceLine>>,
    name: Option<String>,
) -> ParsedProgram {
    if days.iter().all(|d| d.items.is_empty()) {
        return ParsedProgram { name, days };
    }
    let mut out: Vec<ParsedDay> = Vec::new();
    let mut pending: Vec<SourceLine> = Vec::new();
    for (mut d, head) in days.into_iter().zip(section) {
        if head.is_none() || !d.items.is_empty() {
            d.unparsed.splice(0..0, pending.drain(..));
            out.push(d);
            continue;
        }
        let lines = head.filter(|h| h.line > 0).into_iter().chain(d.unparsed);
        match out.last_mut() {
            Some(prev) => prev.unparsed.extend(lines),
            None => pending.extend(lines),
        }
    }
    if let Some(first) = out.first_mut() {
        first.unparsed.splice(0..0, pending);
    }
    ParsedProgram { name, days: out }
}

/// A line in a cardio section: the text is the plan ("20-30 min zone 2"); a leading "2x/week"
/// and bracketed parts become notes. Never matched to the exercise library.
fn push_cardio(days: &mut [ParsedDay], line: usize, raw: &str, text: &str) {
    let day = days.last_mut().expect("a day exists");
    let mut notes = Vec::new();
    let mut rest = text.to_string();
    if let Some(c) = PER_WEEK.captures(text) {
        notes.push(format!("{}x/week", &c[1]));
        rest = text[c.get(0).map_or(0, |m| m.end())..].to_string();
    }
    for b in BRACKETED.find_iter(&rest.clone()) {
        notes.push(b.as_str().trim_matches(['(', ')']).trim().to_string());
        rest = rest.replace(b.as_str(), " ");
    }
    let name = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = name
        .trim_end_matches([':', '-', '–', '—', ','])
        .trim()
        .to_string();
    if name.is_empty() {
        day.unparsed.push(SourceLine {
            line,
            text: raw.trim().to_string(),
        });
        return;
    }
    day.items.push(ParsedItem {
        line,
        raw: raw.trim().to_string(),
        name,
        rx: Prescription::default(),
        notes: notes.join("; "),
        superset_group: None,
        matched: None,
    });
}

fn push_item(
    days: &mut [ParsedDay],
    line: usize,
    raw: &str,
    text: &str,
    group: Option<String>,
    next_group: &mut u8,
    strict: bool,
) {
    let day = days.last_mut().expect("a day exists");
    let lower = text.to_lowercase();
    // Comment lines attach to the item above.
    let is_comment = text.starts_with("//")
        || lower.starts_with("note:")
        || lower.starts_with("notes:")
        || lower.starts_with("tip:");
    if is_comment {
        let note = text.trim_start_matches('/').trim();
        let note = note
            .split_once(':')
            .filter(|_| !note.starts_with("//"))
            .map_or(note, |(_, r)| r)
            .trim();
        match day.items.last_mut() {
            Some(it) => {
                if !it.notes.is_empty() {
                    it.notes.push_str("; ");
                }
                it.notes.push_str(note);
            }
            None => day.unparsed.push(SourceLine {
                line,
                text: raw.trim().to_string(),
            }),
        }
        return;
    }
    // "Bench Press 3x8 superset with Rows 3x10": two items in one group.
    let parts: Vec<&str> = SUPERSET_WITH.split(text).collect();
    let group = if parts.len() > 1 {
        let g = (*next_group as char).to_string();
        *next_group = next_group.saturating_add(1);
        Some(group.unwrap_or(g))
    } else {
        group
    };
    for part in parts {
        let (rx, start) = prescription(part);
        let (name, notes) = split_name(part, start);
        // A load, % or RPE alone ("Stats: 90kg", "start at ~80%") isn't an exercise.
        let work = rx.sets.is_some()
            || rx.reps_min.is_some()
            || rx.duration_s.is_some()
            || rx.amrap
            || rx.to_failure;
        let has_sets = SETS_X.is_match(part)
            || SETS_OF
                .find(part)
                .is_some_and(|m| m.as_str().to_lowercase().contains("set"));
        if !work || (strict && !has_sets) {
            // A bare rest line ("Rest 2 min between exercises") belongs to the item above.
            if rx.rest_s.is_some()
                && (name.is_empty() || name.to_lowercase().starts_with("rest"))
                && let Some(it) = day.items.last_mut()
            {
                it.rx.rest_s = rx.rest_s;
                continue;
            }
            day.unparsed.push(SourceLine {
                line,
                text: raw.trim().to_string(),
            });
            continue;
        }
        if name.is_empty() || !name.chars().any(char::is_alphabetic) {
            // "3 x 8-12" on its own line under a name with no prescription.
            if let Some(it) = day.items.last_mut().filter(|it| !has_rx(&it.rx)) {
                it.rx = rx;
                continue;
            }
            day.unparsed.push(SourceLine {
                line,
                text: raw.trim().to_string(),
            });
            continue;
        }
        day.items.push(ParsedItem {
            line,
            raw: raw.trim().to_string(),
            name,
            rx,
            notes,
            superset_group: group.clone(),
            matched: None,
        });
    }
}

/// "3 × 8–12 @ 80 kg · RPE 8 · rest 90 s" (shared with the UI through pulse-types).
pub fn describe(rx: &Prescription) -> String {
    rx.describe()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rx(line: &str) -> (String, Prescription, String) {
        let p = parse(line);
        let d = &p.days[0];
        assert!(d.unparsed.is_empty(), "{line}: unparsed {:?}", d.unparsed);
        let it = &d.items[0];
        (it.name.clone(), it.rx.clone(), it.notes.clone())
    }

    #[test]
    fn sets_and_reps_forms() {
        let (n, r, _) = rx("Bench Press 3x5");
        assert_eq!(
            (n.as_str(), r.sets, r.reps_min, r.reps_max),
            ("Bench Press", Some(3), Some(5), Some(5))
        );
        let (n, r, _) = rx("Lat pulldown 3 x 8-12");
        assert_eq!(
            (n.as_str(), r.sets, r.reps_min, r.reps_max),
            ("Lat pulldown", Some(3), Some(8), Some(12))
        );
        let (n, r, _) = rx("Dips: 4 sets of 10");
        assert_eq!(
            (n.as_str(), r.sets, r.reps_min),
            ("Dips", Some(4), Some(10))
        );
        let (_, r, _) = rx("Squat 5x5 @ 80kg");
        assert_eq!(
            (r.sets, r.reps_min, r.load_kg),
            (Some(5), Some(5), Some(80.0))
        );
        let (_, r, _) = rx("Deadlift 3x8 @ RPE 8");
        assert_eq!((r.sets, r.rpe, r.load_kg), (Some(3), Some(8.0), None));
        let (_, r, _) = rx("Front squat 3x10 @ 70%");
        assert_eq!(
            (r.sets, r.reps_min, r.load_pct),
            (Some(3), Some(10), Some(70.0))
        );
        let (_, r, _) = rx("Row 3×8 @ 135 lb");
        assert_eq!(r.load_kg, Some(61.23));
        assert_eq!(r.load_text.as_deref(), Some("135 lb"));
    }

    #[test]
    fn timed_open_and_rest() {
        let (n, r, _) = rx("Plank 3x45s");
        assert_eq!(
            (n.as_str(), r.sets, r.duration_s, r.reps_min),
            ("Plank", Some(3), Some(45), None)
        );
        let (n, r, _) = rx("Push-ups AMRAP");
        assert_eq!((n.as_str(), r.amrap), ("Push-ups", true));
        let (_, r, _) = rx("Pull-ups 3 x AMRAP");
        assert_eq!((r.sets, r.amrap), (Some(3), true));
        let (n, r, _) = rx("Chin-ups to failure");
        assert_eq!((n.as_str(), r.to_failure), ("Chin-ups", true));
        let (_, r, _) = rx("Squat 5x5 rest 90s");
        assert_eq!((r.rest_s, r.duration_s), (Some(90), None));
        let (_, r, _) = rx("Bench 3x8, 2 min rest");
        assert_eq!(r.rest_s, Some(120));
        let (n, r, _) = rx("Bike 10 min");
        assert_eq!((n.as_str(), r.duration_s), ("Bike", Some(600)));
    }

    #[test]
    fn day_headers() {
        let p = parse(
            "Day A\nSquat 5x5\nDay 1 – Push\nBench 3x5\nMonday:\nRow 3x8\n## Upper\nOHP 3x5\nWeek 1 Day 2\nDeadlift 1x5\nLegs:\nLunge 3x10",
        );
        let names: Vec<_> = p.days.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Day A",
                "Day 1 – Push",
                "Monday",
                "Upper",
                "Week 1 Day 2",
                "Legs"
            ]
        );
        assert!(
            p.days
                .iter()
                .all(|d| d.items.len() == 1 && d.unparsed.is_empty())
        );
    }

    #[test]
    fn supersets() {
        let p = parse(
            "A1. Bench Press 3x8\nA2) Row 3x10\nB1 Curl 3x12\nFace pull 3x15 superset with Lateral raise 3x15",
        );
        let g: Vec<_> = p.days[0]
            .items
            .iter()
            .map(|i| (i.name.as_str(), i.superset_group.clone()))
            .collect();
        assert_eq!(
            g,
            [
                ("Bench Press", Some("A".into())),
                ("Row", Some("A".into())),
                ("Curl", Some("B".into())),
                ("Face pull", Some("S".into())),
                ("Lateral raise", Some("S".into()))
            ]
        );
    }

    #[test]
    fn bullets_numbering_emoji_tables_and_comments() {
        let text = "💪 **Push Day**:\n- Bench Press 3x5 (paused) // keep elbows in\n2) Incline DB press 3 x 10 🔥\n* Plank 3x45s\n\n| Exercise | Sets | Reps | Weight | Rest |\n|---|---|---|---|---|\n| Squat | 5 | 5 | 100 | 180 |\n| Leg curl | 3 | 12 | - | 60s |\nNote: add 2.5 kg weekly";
        let p = parse(text);
        assert_eq!(p.days.len(), 1);
        let d = &p.days[0];
        assert_eq!(d.name, "Push Day");
        assert!(d.unparsed.is_empty(), "{:?}", d.unparsed);
        let names: Vec<_> = d.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Bench Press",
                "Incline DB press",
                "Plank",
                "Squat",
                "Leg curl"
            ]
        );
        assert_eq!(d.items[0].notes, "paused; keep elbows in");
        let sq = &d.items[3].rx;
        assert_eq!(
            (sq.sets, sq.reps_min, sq.load_kg, sq.rest_s),
            (Some(5), Some(5), Some(100.0), Some(180))
        );
        assert_eq!(d.items[4].rx.rest_s, Some(60));
        assert_eq!(d.items[4].notes, "add 2.5 kg weekly");
    }

    #[test]
    fn never_drops_a_line() {
        let text = "My program\nDay 1\nWarm up properly\nBench 3x5\n???\n3 x 8\nFace pulls\n3 x 15";
        let p = parse(text);
        let d = &p.days[p.days.len() - 1];
        let names: Vec<_> = d.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Bench"]);
        // "3 x 8" can't attach (Bench already has a prescription); "Face pulls" has none, so
        // "3 x 15" still can't attach to an item (Face pulls was not an item). All shown.
        let all_unparsed: Vec<_> = p
            .days
            .iter()
            .flat_map(|d| d.unparsed.iter().map(|u| u.text.as_str()))
            .collect();
        assert_eq!(
            all_unparsed,
            [
                "My program",
                "Warm up properly",
                "???",
                "3 x 8",
                "Face pulls",
                "3 x 15"
            ]
        );
        let lines: usize = p
            .days
            .iter()
            .map(|d| d.items.len() + d.unparsed.len())
            .sum();
        assert_eq!(
            lines + 1,
            8,
            "every non-blank line is an item, unparsed, or the one day header"
        );
    }

    #[test]
    fn program_name_from_single_top_heading() {
        let p = parse("# 5x5 Beginner\n## Workout A\nSquat 5x5\n## Workout B\nDeadlift 1x5");
        assert_eq!(p.name.as_deref(), Some("5x5 Beginner"));
        assert_eq!(p.days.len(), 2);
    }

    #[test]
    fn describes_prescriptions() {
        let r = |l: &str| describe(&rx(l).1);
        assert_eq!(
            r("Bench 3x8-12 @ 80kg rest 90s"),
            "3 × 8–12 @ 80kg · rest 90 s"
        );
        assert_eq!(r("Plank 3x45s"), "3 × 45 s");
        assert_eq!(r("Deadlift 3x5 @ RPE 8"), "3 × 5 · RPE 8");
        assert_eq!(r("Pull-ups 3 x AMRAP"), "3 × AMRAP");
    }
}
