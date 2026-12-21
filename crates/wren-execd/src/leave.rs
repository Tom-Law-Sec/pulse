//! What the owner allowed beyond one plan: reading files for a while, and fixes that may run again
//! by themselves. Both are ledger lines written while a plan the owner tapped runs, so nothing
//! automatic can create them.

use crate::{
    Config, Refusal, Run, Runner, append, host_name, lookup_limit, now, probe, read_ledger,
};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;
use wren_ops::{Host, Plan, Step};

/// The ledger's own lines with this top-level key. An unreadable one could be a withdrawal, so it
/// is an error, never skipped.
fn lines(ledger: &Path, keys: &[&str]) -> Result<Vec<Value>, String> {
    let marks: Vec<String> = keys.iter().map(|k| format!("\"{k}\":")).collect();
    read_ledger(ledger)?
        .lines()
        .filter(|l| marks.iter().any(|m| l.contains(m)))
        .map(|l| serde_json::from_str(l).map_err(|_| "the executor ledger is damaged".to_string()))
        .collect()
}

/// Writes what a permission step gives. `id` is the plan the owner approved.
pub(crate) fn give(s: &Step, host: Host, id: &str, cfg: &Config) -> Run {
    let h = host_name(host);
    let (line, said) = match s {
        Step::AllowReading { minutes } => {
            let until = chrono::Utc::now() + chrono::Duration::minutes(i64::from(*minutes));
            (
                json!({ "reading": { "host": h, "until": until.to_rfc3339() }, "approval": id }),
                format!("Reading files on {h} is allowed for {minutes} minutes."),
            )
        }
        Step::AutoFix { target, steps } => (
            json!({ "rule": { "host": h, "target": target, "steps": steps, "saved_at": now() }, "approval": id }),
            format!("Saved: {target} is fixed this way without asking from now on."),
        ),
        _ => return Run::default(),
    };
    match append(&cfg.ledger, &line) {
        Ok(()) => Run {
            exit: Some(0),
            output: said,
            ..Run::default()
        },
        Err(_) => Run {
            exit: Some(1),
            output: "cannot write the ledger".into(),
            ..Run::default()
        },
    }
}

pub(crate) fn check_reading(host: Host, cfg: &Config) -> Result<(), Refusal> {
    let t = chrono::Utc::now();
    let open = lines(&cfg.ledger, &["reading"])?.iter().any(|v| {
        v["reading"]["host"] == host_name(host)
            && v["reading"]["until"]
                .as_str()
                .and_then(|u| chrono::DateTime::parse_from_rfc3339(u).ok())
                .is_some_and(|u| u > t)
    });
    match open {
        true => Ok(()),
        false => Err(Refusal::Owner(format!(
            "reading files on {} needs the owner's permission first",
            host_name(host)
        ))),
    }
}

/// Saved fixes still in force, one for each host and target: the newest.
pub(crate) fn rules(ledger: &Path) -> Result<Vec<Value>, String> {
    let mut out: Vec<Value> = vec![];
    for v in lines(ledger, &["rule", "forget"])? {
        let (new, gone) = (&v["rule"], &v["forget"]);
        let about = if new.is_object() { new } else { gone };
        if about.is_object() {
            out.retain(|r| r["host"] != about["host"] || r["target"] != about["target"]);
        }
        if new.is_object() {
            out.push(new.clone());
        }
    }
    Ok(out)
}

pub(crate) fn forget(host: &str, target: &str, cfg: &Config) -> Result<bool, String> {
    let had = rules(&cfg.ledger)?
        .iter()
        .any(|r| r["host"] == host && r["target"] == target);
    if had {
        let line = json!({ "forget": { "host": host, "target": target }, "at": now() });
        append(&cfg.ledger, &line).map_err(|_| "cannot write the ledger")?;
    }
    Ok(had)
}

/// Whether a saved fix has exactly this plan's steps and its target is broken right now. Returns
/// the target as the attempt cap counts it.
pub(crate) fn rule_for(
    p: &Plan,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Result<Option<String>, Refusal> {
    let (h, steps) = (host_name(p.host), json!(p.steps));
    let all = rules(&cfg.ledger)?;
    let Some(rule) = all.iter().find(|x| x["host"] == h && x["steps"] == steps) else {
        return Ok(None);
    };
    let target = rule["target"].as_str().unwrap_or("");
    if !wren_ops::valid_name(target) || wren_ops::is_protected(target) {
        return Err("the saved fix names something that is not allowed".into());
    }
    if !broken(target, p.host, cfg, r, deadline) {
        return Err(Refusal::No(format!(
            "{target} is not failing now, so its saved fix did not run"
        )));
    }
    let kind = match wren_ops::is_unit(target) {
        true => "unit",
        false => "container",
    };
    Ok(Some(format!("{h}/{kind}/{target}")))
}

fn broken(target: &str, host: Host, cfg: &Config, r: &dyn Runner, deadline: Instant) -> bool {
    let run = |a: &[&str]| probe(a, host, cfg, r, lookup_limit(deadline)).unwrap_or_default();
    if wren_ops::is_unit(target) {
        let out = run(&[
            "systemctl",
            "show",
            "-p",
            "ActiveState",
            "-p",
            "SubState",
            "-p",
            "Result",
            "--",
            target,
        ]);
        return out.lines().any(|l| {
            l == "ActiveState=failed"
                || l == "SubState=auto-restart"
                || l.strip_prefix("Result=")
                    .is_some_and(|x| !["", "success"].contains(&x))
        });
    }
    let out = run(&[
        "docker",
        "inspect",
        "--type",
        "container",
        "--format",
        "{{.State.Status}}|{{.State.ExitCode}}|{{if .State.Health}}{{.State.Health.Status}}{{end}}",
        "--",
        target,
    ]);
    match out.trim().split('|').collect::<Vec<_>>()[..] {
        // Stopped on purpose, or finished: not a crash.
        ["exited", "0" | "137" | "143", _] => false,
        ["exited" | "dead" | "restarting", ..] => true,
        [_, _, health] => health == "unhealthy",
        _ => false,
    }
}

/// Runs a reading step. The path that was really opened is the first line of the output and is
/// checked before anything after it is passed on.
pub(crate) fn look(
    s: &Step,
    host: Host,
    cfg: &Config,
    r: &dyn Runner,
    limit: std::time::Duration,
) -> Run {
    let argv = crate::on_host(wren_ops::argv(s), host, cfg, limit, true);
    let mut out = r.run_long(&argv, limit, wren_ops::MAX_FILE + 8192);
    let text = std::mem::take(&mut out.output);
    let dir = matches!(s, Step::ListDir { .. } | Step::FindFiles { .. });
    let refused = |why: String| Run {
        exit: Some(1),
        output: why,
        ..Run::default()
    };
    if !text.starts_with('/') || out.exit != Some(0) && text.starts_with("/bin/sh: ") {
        // Nothing was opened: at most the shell's own error.
        return match out.exit {
            Some(0) => refused("the file could not be checked".into()),
            _ => Run {
                output: match text.trim() {
                    "" => "not found, or not a file of this kind".into(),
                    t => wren_ops::redact(t),
                },
                ..out
            },
        };
    }
    let (real, rest) = text.split_once('\n').unwrap_or((&text, ""));
    if let Err(e) = wren_ops::allowed(real, dir) {
        return refused(e);
    }
    let text = match rest.contains('\0') {
        true => "not a text file".into(),
        false => pick(s, &wren_ops::redact(rest)).unwrap_or_else(|e| e),
    };
    let mut end = text.len().min(crate::OUTPUT_CAP);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    out.truncated |= end < text.len();
    out.output = match text.trim().is_empty() {
        true => "(nothing found)".into(),
        false => text[..end].into(),
    };
    out
}

/// The part of a file's text, secrets already hidden, that the step asked for. Only hidden text is
/// searched, so no pattern can tell what was there.
fn pick(s: &Step, text: &str) -> Result<String, String> {
    let some = |n: &u32| *n as usize;
    Ok(match s {
        Step::ReadFile { from, lines, .. } => {
            let l = text.lines().skip(some(from).saturating_sub(1));
            l.take(some(lines)).collect::<Vec<_>>().join("\n")
        }
        Step::SearchFile { pattern, .. } => {
            let re = regex::RegexBuilder::new(pattern)
                .size_limit(1 << 18) // keeps a search of the biggest file short
                .build()
                .map_err(|_| "the pattern is not valid")?;
            let hits = text.lines().enumerate().filter(|(_, l)| re.is_match(l));
            let hits = hits.take(100).map(|(i, l)| format!("{}:{l}", i + 1));
            hits.collect::<Vec<_>>().join("\n")
        }
        _ => text.into(),
    })
}
