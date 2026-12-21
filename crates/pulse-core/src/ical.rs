//! Minimal iCalendar (RFC 5545) handling for CalDAV events.
//!
//! - Parses VEVENTs from a calendar object: unfolds lines, reads parameters, unescapes text.
//!   VTIMEZONE blocks are skipped: TZIDs are looked up in the IANA database (chrono-tz).
//! - Edits keep the original text: only the properties Pulse changes are rewritten, so alarms,
//!   attendees and unknown properties survive a round-trip.
//! - Recurrence is expanded with the `rrule` crate. Overridden instances (RECURRENCE-ID) replace
//!   the master's occurrence; EXDATEs are removed.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;

/// A DTSTART/DTEND value.
#[derive(Debug, Clone, PartialEq)]
pub enum When {
    /// All-day (`VALUE=DATE`).
    Date(NaiveDate),
    /// `...Z`
    Utc(DateTime<Utc>),
    /// Wall-clock time in a zone. `tzid: None` = floating (read in the device's zone).
    Local {
        dt: NaiveDateTime,
        tzid: Option<String>,
    },
}

impl When {
    /// UTC instant; all-day values are midnight in `local`.
    pub fn to_utc(&self, local: Tz) -> DateTime<Utc> {
        match self {
            When::Utc(d) => *d,
            When::Date(d) => wall_to_utc(d.and_hms_opt(0, 0, 0).expect("midnight"), local),
            When::Local { dt, tzid } => {
                let zone = tzid
                    .as_deref()
                    .and_then(|t| t.parse::<Tz>().ok())
                    // shortcut: non-IANA TZIDs (Outlook names) read as the device zone; map them
                    // through the VTIMEZONE block if such calendars show up.
                    .unwrap_or(local);
                wall_to_utc(*dt, zone)
            }
        }
    }

    pub fn is_date(&self) -> bool {
        matches!(self, When::Date(_))
    }
}

/// Wall-clock to UTC. A time skipped by DST moves forward an hour; an ambiguous one takes the
/// earlier instant.
fn wall_to_utc(dt: NaiveDateTime, zone: Tz) -> DateTime<Utc> {
    match zone.from_local_datetime(&dt) {
        chrono::LocalResult::Single(d) => d.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(a, _) => a.with_timezone(&Utc),
        chrono::LocalResult::None => zone
            .from_local_datetime(&(dt + Duration::hours(1)))
            .earliest()
            .map_or_else(|| Utc.from_utc_datetime(&dt), |d| d.with_timezone(&Utc)),
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VEvent {
    pub uid: String,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: Option<When>,
    pub end: Option<When>,
    pub duration: Option<Duration>,
    pub rrule: Option<String>,
    /// Raw `EXDATE`/`RDATE` content lines, passed to the rrule parser as they are.
    pub ex_rdates: Vec<String>,
    pub recurrence_id: Option<When>,
    pub last_modified: Option<DateTime<Utc>>,
    pub dtstamp: Option<DateTime<Utc>>,
    pub sequence: i64,
    /// The raw DTSTART line (with parameters), for the rrule parser.
    dtstart_line: String,
}

impl VEvent {
    /// End, from DTEND, DURATION, or the RFC 5545 defaults (all-day: 1 day, timed: 0).
    pub fn end_or_default(&self) -> Option<When> {
        let start = self.start.clone()?;
        if let Some(e) = &self.end {
            return Some(e.clone());
        }
        let d = self.duration.unwrap_or_else(|| {
            if start.is_date() {
                Duration::days(1)
            } else {
                Duration::zero()
            }
        });
        Some(match start {
            When::Date(x) => When::Date(x + Duration::days(d.num_days().max(1))),
            When::Utc(x) => When::Utc(x + d),
            When::Local { dt, tzid } => When::Local { dt: dt + d, tzid },
        })
    }

    /// When this version was last changed, for last-write-wins: LAST-MODIFIED, else DTSTAMP.
    pub fn changed_at(&self) -> Option<DateTime<Utc>> {
        self.last_modified.or(self.dtstamp)
    }
}

/// Unfolds content lines (a line starting with space or tab continues the previous one).
pub fn unfold(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        match line.chars().next() {
            Some(' ' | '\t') if !out.is_empty() => {
                out.last_mut().expect("non-empty").push_str(&line[1..])
            }
            _ if line.is_empty() => {}
            _ => out.push(line.to_string()),
        }
    }
    out
}

/// Splits a calendar export (one VCALENDAR with many events) into one CalDAV object per UID:
/// a recurring event travels with its overrides, and every object carries the file's time
/// zones. Returns (uid, object) in file order, and how many events had no UID (skipped).
/// shortcut: lines are re-emitted unfolded; CalDAV servers accept long lines, refold if one
/// refuses them.
pub fn split_objects(text: &str) -> (Vec<(String, String)>, usize) {
    let lines = unfold(text);
    let (mut tz, mut order, mut no_uid) = (Vec::new(), Vec::<(String, Vec<String>)>::new(), 0);
    let mut i = 0;
    while i < lines.len() {
        let kind = match lines[i].as_str() {
            "BEGIN:VTIMEZONE" => "VTIMEZONE",
            "BEGIN:VEVENT" => "VEVENT",
            _ => {
                i += 1;
                continue;
            }
        };
        let end = format!("END:{kind}");
        let start = i;
        while i < lines.len() && lines[i] != end {
            i += 1;
        }
        let block = &lines[start..(i + 1).min(lines.len())];
        i += 1;
        if kind == "VTIMEZONE" {
            tz.extend_from_slice(block);
            continue;
        }
        let uid = block
            .iter()
            .find_map(|l| l.strip_prefix("UID:").map(|u| u.trim().to_string()))
            .filter(|u| !u.is_empty());
        let Some(uid) = uid else {
            no_uid += 1;
            continue;
        };
        match order.iter_mut().find(|(u, _)| *u == uid) {
            Some((_, b)) => b.extend_from_slice(block),
            None => order.push((uid, block.to_vec())),
        }
    }
    let objects = order
        .into_iter()
        .map(|(uid, ev)| {
            let mut out = vec![
                "BEGIN:VCALENDAR".to_string(),
                "VERSION:2.0".to_string(),
                "PRODID:-//Pulse//ics import//EN".to_string(),
            ];
            out.extend(tz.iter().cloned());
            out.extend(ev);
            out.push("END:VCALENDAR".to_string());
            (uid, out.join("\r\n") + "\r\n")
        })
        .collect();
    (objects, no_uid)
}

/// `NAME;P1=a;P2="b:c":value` → (NAME upper-cased, params, value).
pub fn split_prop(line: &str) -> (String, Vec<(String, String)>, String) {
    let mut in_quotes = false;
    let mut colon = line.len();
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon = i;
                break;
            }
            _ => {}
        }
    }
    let head = &line[..colon];
    let value = line.get(colon + 1..).unwrap_or("").to_string();
    let mut parts = head.split(';');
    let name = parts.next().unwrap_or("").to_ascii_uppercase();
    let params = parts
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_ascii_uppercase(), v.trim_matches('"').to_string()))
        .collect();
    (name, params, value)
}

pub fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(x) => out.push(x),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn escape(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

pub fn parse_when(params: &[(String, String)], value: &str) -> Option<When> {
    let v = value.trim();
    if param(params, "VALUE") == Some("DATE") || (v.len() == 8 && !v.contains('T')) {
        return NaiveDate::parse_from_str(v, "%Y%m%d").ok().map(When::Date);
    }
    if let Some(z) = v.strip_suffix('Z') {
        return NaiveDateTime::parse_from_str(z, "%Y%m%dT%H%M%S")
            .ok()
            .map(|d| When::Utc(Utc.from_utc_datetime(&d)));
    }
    let dt = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()?;
    let tzid = param(params, "TZID").map(|t| t.trim_start_matches('/').to_string());
    Some(match tzid.as_deref() {
        Some("UTC" | "Etc/UTC" | "GMT") => When::Utc(Utc.from_utc_datetime(&dt)),
        _ => When::Local { dt, tzid },
    })
}

fn utc_stamp(params: &[(String, String)], value: &str) -> Option<DateTime<Utc>> {
    match parse_when(params, value)? {
        When::Utc(d) => Some(d),
        w => Some(w.to_utc(chrono_tz::UTC)),
    }
}

/// `P1DT2H30M`, `PT45M`, `P2W` (sign allowed).
pub fn parse_duration(v: &str) -> Option<Duration> {
    let (neg, rest) = match v.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, v.strip_prefix('+').unwrap_or(v)),
    };
    let rest = rest.strip_prefix('P')?;
    let (mut total, mut num, mut in_time) = (0i64, String::new(), false);
    for c in rest.chars() {
        match c {
            '0'..='9' => num.push(c),
            'T' => in_time = true,
            'W' | 'D' | 'H' | 'M' | 'S' => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += n * match (c, in_time) {
                    ('W', _) => 7 * 86400,
                    ('D', _) => 86400,
                    ('H', true) => 3600,
                    ('M', true) => 60,
                    ('S', true) => 1,
                    _ => return None,
                };
            }
            _ => return None,
        }
    }
    Some(Duration::seconds(if neg { -total } else { total }))
}

/// Every VEVENT in a calendar object (master first if present, then overrides, as written).
pub fn parse_events(text: &str) -> Vec<VEvent> {
    let mut out = Vec::new();
    let mut cur: Option<VEvent> = None;
    let mut depth_other = 0usize; // inside VALARM etc. within a VEVENT
    for line in unfold(text) {
        let (name, params, value) = split_prop(&line);
        match (name.as_str(), value.to_ascii_uppercase().as_str()) {
            ("BEGIN", "VEVENT") if cur.is_none() => cur = Some(VEvent::default()),
            ("BEGIN", _) if cur.is_some() => depth_other += 1,
            ("END", "VEVENT") if depth_other == 0 => {
                if let Some(e) = cur.take() {
                    out.push(e);
                }
            }
            ("END", _) if cur.is_some() => depth_other = depth_other.saturating_sub(1),
            _ => {
                let Some(e) = cur.as_mut().filter(|_| depth_other == 0) else {
                    continue;
                };
                match name.as_str() {
                    "UID" => e.uid = value.trim().to_string(),
                    "SUMMARY" => e.summary = unescape(&value),
                    "LOCATION" => e.location = unescape(&value),
                    "DESCRIPTION" => e.description = unescape(&value),
                    "DTSTART" => {
                        e.start = parse_when(&params, &value);
                        e.dtstart_line = line.clone();
                    }
                    "DTEND" => e.end = parse_when(&params, &value),
                    "DURATION" => e.duration = parse_duration(value.trim()),
                    "RRULE" => e.rrule = Some(value.trim().to_string()),
                    "EXDATE" | "RDATE" => e.ex_rdates.push(line.clone()),
                    "RECURRENCE-ID" => e.recurrence_id = parse_when(&params, &value),
                    "LAST-MODIFIED" => e.last_modified = utc_stamp(&params, &value),
                    "DTSTAMP" => e.dtstamp = utc_stamp(&params, &value),
                    "SEQUENCE" => e.sequence = value.trim().parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
    }
    out
}

/// The event a single-resource view edits: the one without RECURRENCE-ID.
pub fn master(text: &str) -> Option<VEvent> {
    let evs = parse_events(text);
    evs.iter()
        .find(|e| e.recurrence_id.is_none())
        .or(evs.first())
        .cloned()
}

/// One displayed occurrence.
#[derive(Debug, Clone, PartialEq)]
pub struct Occurrence {
    pub start_utc: DateTime<Utc>,
    pub end_utc: DateTime<Utc>,
    pub all_day: bool,
    /// All-day: first and last day (inclusive). Timed: local dates of start and end.
    pub first_day: NaiveDate,
    pub last_day: NaiveDate,
    pub summary: String,
    pub location: String,
    pub recurring: bool,
}

fn occurrence(e: &VEvent, start: When, end: When, local: Tz, recurring: bool) -> Occurrence {
    let (s, en) = (start.to_utc(local), end.to_utc(local));
    let en = en.max(s);
    let (first_day, last_day) = match (&start, &end) {
        (When::Date(a), When::Date(b)) => (*a, (*b - Duration::days(1)).max(*a)),
        _ => {
            let last = if en > s {
                en - Duration::seconds(1)
            } else {
                en
            };
            (
                s.with_timezone(&local).date_naive(),
                last.with_timezone(&local).date_naive(),
            )
        }
    };
    Occurrence {
        start_utc: s,
        end_utc: en,
        all_day: start.is_date(),
        first_day,
        last_day,
        summary: e.summary.clone(),
        location: e.location.clone(),
        recurring,
    }
}

/// Max occurrences returned per recurring event in one window.
const MAX_INSTANCES: u16 = 400;

/// Occurrences of a calendar object that overlap the local-date range `from..=to`.
pub fn occurrences(text: &str, from: NaiveDate, to: NaiveDate, local: Tz) -> Vec<Occurrence> {
    let evs = parse_events(text);
    let Some(m) = evs.iter().find(|e| e.recurrence_id.is_none()) else {
        // Only overrides (an invitation to one instance): show them as single events.
        return evs
            .iter()
            .filter_map(|e| single(e, local, true))
            .filter(|o| o.last_day >= from && o.first_day <= to)
            .collect();
    };
    let overrides: Vec<&VEvent> = evs.iter().filter(|e| e.recurrence_id.is_some()).collect();
    let mut out: Vec<Occurrence> = Vec::new();
    if m.rrule.is_none() && m.ex_rdates.iter().all(|l| !l.starts_with("RDATE")) {
        out.extend(single(m, local, false));
    } else if let (Some(start), Some(end)) = (m.start.clone(), m.end_or_default()) {
        let len = end.to_utc(local) - start.to_utc(local);
        let window_start = from.and_hms_opt(0, 0, 0).expect("midnight") - Duration::days(1);
        let window_end = to.and_hms_opt(23, 59, 59).expect("valid") + Duration::days(1);
        let override_utc: Vec<DateTime<Utc>> = overrides
            .iter()
            .filter_map(|o| o.recurrence_id.as_ref().map(|r| r.to_utc(local)))
            .collect();
        for dt in expand(m, local, window_start - len, window_end) {
            let start_i = match &start {
                When::Date(_) => When::Date(dt.date_naive()),
                _ => When::Utc(dt.with_timezone(&Utc)),
            };
            if override_utc.contains(&start_i.to_utc(local)) {
                continue;
            }
            let end_i = match &start_i {
                When::Date(d) => When::Date(*d + Duration::days(len.num_days().max(1))),
                When::Utc(u) => When::Utc(*u + len),
                l => l.clone(),
            };
            out.push(occurrence(m, start_i, end_i, local, true));
        }
    }
    out.extend(overrides.iter().filter_map(|o| single(o, local, true)));
    out.retain(|o| o.last_day >= from && o.first_day <= to);
    out.sort_by_key(|o| (o.first_day, !o.all_day, o.start_utc));
    out
}

fn single(e: &VEvent, local: Tz, recurring: bool) -> Option<Occurrence> {
    let start = e.start.clone()?;
    let end = e.end_or_default()?;
    Some(occurrence(e, start, end, local, recurring))
}

/// Recurrence instants between `after` and `before` (wall-clock bounds in `local`).
fn expand(m: &VEvent, local: Tz, after: NaiveDateTime, before: NaiveDateTime) -> Vec<DateTime<Tz>> {
    // Floating times have no zone: pin them to the device zone so rrule doesn't read the host's.
    let pin = |line: &str| -> String {
        let (name, params, value) = split_prop(line);
        let floating = param(&params, "TZID").is_none()
            && !value.ends_with('Z')
            && param(&params, "VALUE") != Some("DATE")
            && value.contains('T');
        if floating {
            format!("{name};TZID={}:{value}", local.name())
        } else {
            line.to_string()
        }
    };
    let mut text = pin(&m.dtstart_line);
    if let Some(r) = &m.rrule {
        text.push_str("\nRRULE:");
        text.push_str(r);
    }
    for l in &m.ex_rdates {
        text.push('\n');
        text.push_str(&pin(l));
    }
    let Ok(set) = text.parse::<rrule::RRuleSet>() else {
        return Vec::new();
    };
    let z = rrule::Tz::Tz(local);
    let (Some(a), Some(b)) = (
        local.from_local_datetime(&after).earliest(),
        local.from_local_datetime(&before).latest(),
    ) else {
        return Vec::new();
    };
    set.after(a.with_timezone(&z))
        .before(b.with_timezone(&z))
        .all(MAX_INSTANCES)
        .dates
        .into_iter()
        .map(|d| d.with_timezone(&local))
        .collect()
}

/// What the event editor sets.
#[derive(Debug, Clone, PartialEq)]
pub struct EventFields {
    pub summary: String,
    pub location: String,
    pub start: When,
    pub end: When,
}

fn fmt_when(name: &str, w: &When) -> String {
    match w {
        When::Date(d) => format!("{name};VALUE=DATE:{}", d.format("%Y%m%d")),
        When::Utc(d) => format!("{name}:{}", d.format("%Y%m%dT%H%M%SZ")),
        When::Local { dt, tzid: Some(t) } => {
            format!("{name};TZID={t}:{}", dt.format("%Y%m%dT%H%M%S"))
        }
        When::Local { dt, tzid: None } => format!("{name}:{}", dt.format("%Y%m%dT%H%M%S")),
    }
}

/// Folds at 75 octets, on character boundaries.
fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut n = 0;
    for c in line.chars() {
        if n + c.len_utf8() > 75 {
            out.push_str("\r\n ");
            n = 1;
        }
        out.push(c);
        n += c.len_utf8();
    }
    out
}

fn stamp(now: DateTime<Utc>) -> String {
    now.format("%Y%m%dT%H%M%SZ").to_string()
}

/// A new calendar object with one event.
pub fn new_event(uid: &str, f: &EventFields, now: DateTime<Utc>) -> String {
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".into(),
        "PRODID:-//Pulse//Pulse personal tracker//EN".into(),
        "BEGIN:VEVENT".into(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", stamp(now)),
        format!("CREATED:{}", stamp(now)),
        format!("LAST-MODIFIED:{}", stamp(now)),
        fmt_when("DTSTART", &f.start),
        fmt_when("DTEND", &f.end),
        format!("SUMMARY:{}", escape(&f.summary)),
    ];
    if !f.location.is_empty() {
        lines.push(format!("LOCATION:{}", escape(&f.location)));
    }
    lines.extend(["END:VEVENT".into(), "END:VCALENDAR".into()]);
    lines
        .iter()
        .map(|l| fold(l))
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n"
}

/// Rewrites the master VEVENT's summary, location and times; keeps every other line.
/// Bumps SEQUENCE and sets LAST-MODIFIED/DTSTAMP to `now`.
pub fn edit_event(text: &str, f: &EventFields, now: DateTime<Utc>) -> String {
    const REPLACED: [&str; 8] = [
        "SUMMARY",
        "LOCATION",
        "DTSTART",
        "DTEND",
        "DURATION",
        "LAST-MODIFIED",
        "DTSTAMP",
        "SEQUENCE",
    ];
    let seq = master(text).map_or(0, |m| m.sequence) + 1;
    let (mut out, mut in_ev, mut is_override, mut nested) = (Vec::new(), false, false, 0usize);
    let mut ev_lines: Vec<String> = Vec::new();
    for line in unfold(text) {
        let (name, _, value) = split_prop(&line);
        let v = value.to_ascii_uppercase();
        if !in_ev {
            if name == "BEGIN" && v == "VEVENT" {
                (in_ev, is_override, nested) = (true, false, 0);
                ev_lines = vec![line];
            } else {
                out.push(line);
            }
            continue;
        }
        match (name.as_str(), v.as_str()) {
            ("BEGIN", _) => nested += 1,
            ("END", "VEVENT") if nested == 0 => {
                if !is_override {
                    // Drop replaced props of the master, then add the new values before END.
                    ev_lines.retain(|l| {
                        let n = split_prop(l).0;
                        !REPLACED.contains(&n.as_str())
                    });
                    ev_lines.extend([
                        format!("DTSTAMP:{}", stamp(now)),
                        format!("LAST-MODIFIED:{}", stamp(now)),
                        format!("SEQUENCE:{seq}"),
                        fmt_when("DTSTART", &f.start),
                        fmt_when("DTEND", &f.end),
                        format!("SUMMARY:{}", escape(&f.summary)),
                    ]);
                    if !f.location.is_empty() {
                        ev_lines.push(format!("LOCATION:{}", escape(&f.location)));
                    }
                }
                ev_lines.push(line);
                out.append(&mut ev_lines);
                in_ev = false;
                continue;
            }
            ("END", _) => nested = nested.saturating_sub(1),
            ("RECURRENCE-ID", _) if nested == 0 => is_override = true,
            _ => {}
        }
        // Lines inside VALARM etc. are marked with NUL so the master's retain never drops them.
        if nested > 0 {
            ev_lines.push(format!("\u{0}{line}"));
            continue;
        }
        ev_lines.push(line);
    }
    out.extend(ev_lines);
    out.iter()
        .map(|l| fold(l.trim_start_matches('\u{0}')))
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n"
}

#[cfg(test)]
mod tests {
    #[test]
    fn split_objects_groups_by_uid_with_time_zones() {
        let text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/London\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nUID:r\r\nRRULE:FREQ=WEEKLY\r\nSUMMARY:Standup\r\nBEGIN:VALARM\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:a\r\nSUMMARY:Long sum\r\n mary\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:r\r\nRECURRENCE-ID:20260330T090000\r\nSUMMARY:Late\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nSUMMARY:No uid\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (objs, skipped) = split_objects(text);
        assert_eq!(skipped, 1);
        assert_eq!(
            objs.iter().map(|(u, _)| u.as_str()).collect::<Vec<_>>(),
            ["r", "a"]
        );
        let r = &objs[0].1;
        assert_eq!(
            r.matches("BEGIN:VEVENT").count(),
            2,
            "override travels with its series"
        );
        assert!(r.contains("TZID:Europe/London") && r.contains("END:VALARM"));
        assert!(r.starts_with("BEGIN:VCALENDAR\r\n") && r.ends_with("END:VCALENDAR\r\n"));
        assert!(objs[1].1.contains("SUMMARY:Long summary"));
        assert_eq!(parse_events(r).len(), 2);
        assert!(master(r).is_some(), "the series still parses");
    }

    use super::*;
    use chrono_tz::Europe::London;

    const SAMPLE: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/London\r\nBEGIN:STANDARD\r\nDTSTART:19701025T020000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:abc@example\r\nDTSTAMP:20261201T100000Z\r\nLAST-MODIFIED:20261202T100000Z\r\nDTSTART;TZID=Europe/London:20261214T090000\r\nDTEND;TZID=Europe/London:20261214T100000\r\nSUMMARY:Team sync\\, weekly\r\nDESCRIPTION:Line one\\nline two that is long enough to be folded by a careful\r\n  writer\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nDESCRIPTION:Reminder\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn parses_unfolds_and_unescapes() {
        let e = master(SAMPLE).unwrap();
        assert_eq!(e.uid, "abc@example");
        assert_eq!(e.summary, "Team sync, weekly");
        assert!(
            e.description.ends_with("careful writer"),
            "{}",
            e.description
        );
        assert_eq!(
            e.start.as_ref().unwrap().to_utc(London).to_rfc3339(),
            "2026-12-14T09:00:00+00:00"
        );
        assert_eq!(
            e.changed_at().unwrap().to_rfc3339(),
            "2026-12-02T10:00:00+00:00"
        );
    }

    #[test]
    fn edit_round_trip_keeps_alarm_and_unknown_lines() {
        let now = Utc.with_ymd_and_hms(2026, 12, 14, 12, 0, 0).unwrap();
        let f = EventFields {
            summary: "Moved; with comma, and \\ slash".into(),
            location: "Room 1".into(),
            start: When::Local {
                dt: NaiveDate::from_ymd_opt(2026, 12, 15)
                    .unwrap()
                    .and_hms_opt(11, 0, 0)
                    .unwrap(),
                tzid: Some("Europe/London".into()),
            },
            end: When::Local {
                dt: NaiveDate::from_ymd_opt(2026, 12, 15)
                    .unwrap()
                    .and_hms_opt(12, 0, 0)
                    .unwrap(),
                tzid: Some("Europe/London".into()),
            },
        };
        let out = edit_event(SAMPLE, &f, now);
        let e = master(&out).unwrap();
        assert_eq!(e.summary, f.summary);
        assert_eq!(e.location, "Room 1");
        assert_eq!(e.sequence, 1);
        assert_eq!(e.last_modified, Some(now));
        assert_eq!(e.start, Some(f.start.clone()));
        assert!(out.contains("BEGIN:VALARM") && out.contains("TRIGGER:-PT10M"));
        assert!(
            out.contains("DESCRIPTION:Reminder"),
            "alarm description kept:\n{out}"
        );
        assert!(out.contains("BEGIN:VTIMEZONE"));
        assert_eq!(out.matches("SUMMARY:").count(), 1);
        assert!(out.lines().all(|l| l.len() <= 76), "folded");
        // A second edit parses the first one's output the same way.
        let again = edit_event(&out, &f, now);
        assert_eq!(master(&again).unwrap().sequence, 2);
    }

    #[test]
    fn new_event_parses_back() {
        let now = Utc.with_ymd_and_hms(2026, 12, 14, 12, 0, 0).unwrap();
        let d = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let f = EventFields {
            summary: "Christmas Eve".into(),
            location: String::new(),
            start: When::Date(d),
            end: When::Date(d + Duration::days(1)),
        };
        let text = new_event("u1", &f, now);
        let o = occurrences(&text, d, d, London);
        assert_eq!(o.len(), 1);
        assert!(o[0].all_day);
        assert_eq!((o[0].first_day, o[0].last_day), (d, d));
    }

    #[test]
    fn all_day_never_shifts_with_the_offset() {
        let text = "BEGIN:VEVENT\nUID:x\nDTSTART;VALUE=DATE:20261224\nDTEND;VALUE=DATE:20261226\nSUMMARY:Holiday\nEND:VEVENT\n";
        let d = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        for tz in [
            chrono_tz::Pacific::Auckland,
            chrono_tz::America::Los_Angeles,
            London,
        ] {
            let o = occurrences(text, d(1), d(31), tz);
            assert_eq!((o[0].first_day, o[0].last_day), (d(24), d(25)), "{tz}");
        }
    }

    #[test]
    fn weekly_rule_keeps_wall_time_across_dst_and_honours_exdate_and_override() {
        let text = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:r\nDTSTART;TZID=Europe/London:20260316T090000\nDTEND;TZID=Europe/London:20260316T093000\nRRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=4\nEXDATE;TZID=Europe/London:20260323T090000\nSUMMARY:Standup\nEND:VEVENT\nBEGIN:VEVENT\nUID:r\nRECURRENCE-ID;TZID=Europe/London:20260330T090000\nDTSTART;TZID=Europe/London:20260330T110000\nDTEND;TZID=Europe/London:20260330T113000\nSUMMARY:Standup (late)\nEND:VEVENT\nEND:VCALENDAR\n";
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        let o = occurrences(text, d(3, 1), d(4, 30), London);
        let got: Vec<_> = o
            .iter()
            .map(|x| {
                (
                    x.start_utc
                        .with_timezone(&London)
                        .format("%m-%d %H:%M")
                        .to_string(),
                    x.summary.as_str(),
                )
            })
            .collect();
        // 16 Mar (GMT), 23 Mar excluded, 30 Mar moved to 11:00 (BST), 6 Apr 09:00 BST.
        assert_eq!(
            got,
            [
                ("03-16 09:00".to_string(), "Standup"),
                ("03-30 11:00".to_string(), "Standup (late)"),
                ("04-06 09:00".to_string(), "Standup"),
            ]
        );
        assert!(o.iter().all(|x| x.recurring));
    }

    #[test]
    fn floating_times_use_the_device_zone_and_durations_work() {
        let text = "BEGIN:VEVENT\nUID:f\nDTSTART:20260701T080000\nDURATION:PT1H30M\nRRULE:FREQ=DAILY;COUNT=2\nSUMMARY:Run\nEND:VEVENT\n";
        let d = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
        let o = occurrences(text, d, d + Duration::days(5), London);
        assert_eq!(o.len(), 2);
        assert_eq!(o[0].start_utc.to_rfc3339(), "2026-07-01T07:00:00+00:00");
        assert_eq!(o[0].end_utc - o[0].start_utc, Duration::minutes(90));
        assert_eq!(parse_duration("-P1W"), Some(Duration::days(-7)));
        assert_eq!(parse_duration("PT"), Some(Duration::zero()));
        assert_eq!(parse_duration("1H"), None);
    }

    #[test]
    fn escape_round_trip() {
        let s = "a, b; c\\d\nnew";
        assert_eq!(unescape(&escape(s)), s);
    }
}
