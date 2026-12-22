//! Watches home-server and media-server (`--monitor`, D51): every 5 minutes a read-only plan looks for
//! failed units, containers that are down or unhealthy, and full filesystems. A new problem becomes a
//! phone message and a turn for Wren, who fixes routine ones and reports. So does a host that
//! cannot be checked, once, and once more when it can be again.

use crate::{Hub, events, ops};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use wren_ops::{Host, Plan, Risk, Step};

const EVERY: Duration = Duration::from_secs(5 * 60);
/// A filesystem this full (percent) is a problem.
const FULL: u32 = 90;
/// Clean checks in a row before a problem counts as over, so a crash loop is one alert, not many.
const CLEAR_AFTER: u8 = 2;
/// Failed checks in a row before a host counts as unreachable.
const DOWN_AFTER: u32 = 2;
/// Problems named in one alert.
const LISTED: usize = 12;

/// What each step of [`plan`] looks for, in order.
const KINDS: [&str; 4] = [
    "failed unit",
    "container down",
    "container unhealthy",
    "disk nearly full",
];

/// The read-only checks. `df` is last: it can hang on a stale mount.
pub fn plan(host: Host) -> Plan {
    let steps = [
        "systemctl list-units --failed --no-legend --no-pager --full",
        "docker ps -a --filter status=exited --filter status=restarting --filter status=dead",
        "docker ps --filter health=unhealthy",
        "df -PTl",
    ];
    Plan {
        id: uuid::Uuid::now_v7().to_string(),
        host,
        summary: "Routine health check".into(),
        steps: steps
            .map(|c| Step::Shell { command: c.into() })
            .into_iter()
            .collect(),
        risk: Risk::High, // the floor for shell steps
        undo: String::new(),
    }
}

/// Known problems by kind, then name, with the clean checks since each was last seen. A kind that
/// is missing was never checked.
type Known = BTreeMap<String, BTreeMap<String, u8>>;

/// A problem: its name and the line about it.
type Found = (String, String);

/// The problems one step found: (name, detail).
struct Seen {
    kind: &'static str,
    items: Vec<(String, String)>,
    /// The output was cut off: a problem that is not in it may still be there.
    partial: bool,
}

fn units(out: &str) -> Vec<(String, String)> {
    out.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace().filter(|w| !"●*×○".contains(w));
            let name = w.next().filter(|n| n.contains('.'))?;
            Some((name.to_string(), w.collect::<Vec<_>>().join(" ")))
        })
        .collect()
}

/// Rows of docker's default table, cut at the header's columns.
fn containers(out: &str) -> Vec<(String, String)> {
    let mut lines = out
        .lines()
        .skip_while(|l| !l.starts_with("CONTAINER ID"))
        .map(|l| l.chars().collect::<Vec<char>>());
    let Some(head) = lines.next() else {
        return vec![];
    };
    let head: String = head.into_iter().collect(); // ASCII: byte offsets are columns
    let (Some(status), Some(ports), Some(name)) =
        (head.find("STATUS"), head.find("PORTS"), head.find("NAMES"))
    else {
        return vec![];
    };
    lines
        .filter_map(|l| {
            let cell = |a: usize, b: usize| {
                let s: String = l.get(a..b.min(l.len()))?.iter().collect();
                Some(s.trim().to_string()).filter(|s| !s.is_empty())
            };
            Some((cell(name, l.len())?, cell(status, ports)?))
        })
        // A job that finished well is not a problem.
        .filter(|(_, status)| !status.starts_with("Exited (0)"))
        .collect()
}

fn disks(out: &str) -> Vec<(String, String)> {
    // Read-only images are always full; the rest are not disks.
    const SKIP: [&str; 7] = [
        "tmpfs", "devtmpfs", "squashfs", "overlay", "iso9660", "udf", "efivarfs",
    ];
    out.lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            let [_, kind, _, _, _, used, mount @ ..] = w.as_slice() else {
                return None;
            };
            let full: u32 = used.strip_suffix('%')?.parse().ok()?;
            (full >= FULL && !SKIP.contains(kind) && !mount.is_empty())
                .then(|| (mount.join(" "), format!("{full}% used")))
        })
        .collect()
}

/// What an executor reply says. A step that failed or did not run says nothing.
fn parse(reply: &Value) -> Vec<Seen> {
    let steps = reply["steps"].as_array().into_iter().flatten();
    KINDS
        .into_iter()
        .zip(steps)
        .filter(|(_, s)| s["exit"] == 0 && s["timed_out"] != true)
        .map(|(kind, s)| {
            let out = s["output"].as_str().unwrap_or("");
            let items = match kind {
                "failed unit" => units(out),
                "disk nearly full" => disks(out),
                _ => containers(out),
            };
            Seen {
                kind,
                items,
                partial: s["truncated"] == true,
            }
        })
        .collect()
}

/// Updates `known` and returns the lines for new problems, and for those already there the first
/// time their kind was checked.
fn update(known: &mut Known, seen: Vec<Seen>) -> (Vec<Found>, Vec<Found>) {
    let (mut new, mut old) = (vec![], vec![]);
    for s in seen {
        let first = !known.contains_key(s.kind);
        let k = known.entry(s.kind.into()).or_default();
        if !s.partial {
            k.retain(|name, clean| {
                *clean += 1;
                *clean < CLEAR_AFTER || s.items.iter().any(|(n, _)| n == name)
            });
        }
        for (name, detail) in s.items {
            let line = format!("{}: {name} ({detail})", s.kind);
            if k.insert(name.clone(), 0).is_none() {
                if first { &mut old } else { &mut new }.push((name, line));
            }
        }
    }
    (new, old)
}

fn host_key(host: Host) -> &'static str {
    match host {
        Host::HomeServer => "home-server",
        Host::MediaServer => "media-server",
    }
}

/// Why a check failed, or nothing: the executor's error, or the step that did not work.
fn failure(reply: &Result<Value, String>) -> Option<String> {
    let v = match reply {
        Err(e) => return Some(e.clone()),
        Ok(v) if v["ok"] == true => return None,
        Ok(v) => v,
    };
    if let Some(e) = v["error"].as_str() {
        return Some(e.to_string());
    }
    let mut steps = v["steps"].as_array().into_iter().flatten();
    let last = steps.rfind(|s| s["exit"] != 0 || s["timed_out"] == true);
    Some(match last {
        Some(s) => format!(
            "{}: {}",
            s["text"].as_str().unwrap_or("?"),
            s["output"].as_str().unwrap_or("").trim()
        ),
        None => "no reason given".into(),
    })
}

/// Counts failed checks in a row; alerts when a host stays out of reach and when it is back.
async fn record_reach(hub: &Hub, host: Host, failed: Option<String>) -> Result<(), String> {
    let name = host_key(host);
    let key = format!("monitor.{name}.failed");
    let before: u32 = {
        let s = hub.store.lock().unwrap_or_else(|e| e.into_inner());
        let n = s.kv(&key).map_err(|e| e.to_string())?;
        let n = n.and_then(|n| n.parse().ok()).unwrap_or(0);
        let now = if failed.is_some() { n + 1 } else { 0 };
        if now != n {
            s.set_kv(&key, &now.to_string())
                .map_err(|e| e.to_string())?;
        }
        n
    };
    let lead = format!("Server monitor alert for {name}.");
    match failed {
        Some(why) if before + 1 == DOWN_AFTER => {
            let ask = format!(
                "The host, its ssh, docker or the executor may be down, so other problems there go \
                 unseen. {}",
                events::fix_first(name)
            );
            events::alert(hub, name, &lead, "health checks are failing", &why, &ask).await
        }
        None if before >= DOWN_AFTER => {
            let ask = "Nothing to do unless you were working on it.";
            events::alert(hub, name, &lead, "health checks work again", "", ask).await
        }
        _ => Ok(()),
    }
}

/// Runs the fixes the owner saved for these problems. Returns a line about each.
async fn repair(hub: &Hub, host: Host, new: &[Found]) -> Vec<String> {
    if !hub.auto_approve
        || !hub.access_mode().automatic()
        || new.is_empty()
        || hub.stop_flag.exists()
    {
        return vec![];
    }
    let rules = ops::saved_fixes(hub).await.unwrap_or_default();
    let mut said = vec![];
    for (name, _) in new {
        let Some(steps) = rules
            .iter()
            .find(|r| r["host"] == host_key(host) && r["target"] == name.as_str())
            .and_then(|r| serde_json::from_value(r["steps"].clone()).ok())
        else {
            continue;
        };
        let p = Plan {
            id: uuid::Uuid::now_v7().to_string(),
            host,
            summary: "Saved fix".into(),
            steps,
            risk: Risk::High,
            undo: String::new(),
        };
        let digest = wren_ops::digest(&p);
        let r = {
            let _one = hub.exec_lock.lock().await;
            if !hub.access_mode().automatic() {
                break;
            }
            ops::execute(&hub.execd, &p, &p.id, &digest, true, hub.exec_timeout).await
        };
        said.push(match failure(&r) {
            None => format!("{name}: the fix the owner saved for this ran and finished"),
            Some(e) => format!("{name}: the fix the owner saved for this did not work: {e}"),
        });
    }
    said
}

/// Takes one executor reply for `host`: remembers what it shows and alerts on what is new.
pub async fn record(hub: &Hub, host: Host, reply: &Result<Value, String>) -> Result<(), String> {
    let failed = failure(reply);
    if failed.as_deref() == Some("emergency stop") {
        return Ok(()); // switched on meanwhile: not a fault
    }
    record_reach(hub, host, failed).await?;
    let Ok(reply) = reply else { return Ok(()) };
    let name = host_key(host);
    let key = format!("monitor.{name}");
    let (new, old) = {
        let s = hub.store.lock().unwrap_or_else(|e| e.into_inner());
        let mut known: Known = s
            .kv(&key)
            .map_err(|e| e.to_string())?
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default();
        let r = update(&mut known, parse(reply));
        let j = serde_json::to_string(&known).map_err(|e| e.to_string())?;
        s.set_kv(&key, &j).map_err(|e| e.to_string())?;
        r
    };
    let lead = format!("Server monitor alert for {name}.");
    let repaired = repair(hub, host, &new).await;
    let mut fix = events::fix_first(name);
    if !repaired.is_empty() {
        fix = format!(
            "Where a saved fix ran, only check that it helped, and tell the owner in a line. {fix}"
        );
    }
    for (lines, first, ask) in [
        (
            old,
            true,
            "These may be deliberate. Don't fix them unless the owner asks.".to_string(),
        ),
        (new, false, fix),
    ] {
        if lines.is_empty() {
            continue;
        }
        let n = lines.len();
        let s = if n == 1 { "" } else { "s" };
        let title = match first {
            true => format!("{n} problem{s} already there when monitoring started"),
            false => format!("{n} new problem{s}"),
        };
        let mut detail: String = lines
            .iter()
            .take(LISTED)
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if n > LISTED {
            detail.push_str(&format!("\n+{} more", n - LISTED));
        }
        if !first && !repaired.is_empty() {
            detail = format!("{}\n{detail}", repaired.join("\n"));
        }
        events::alert(hub, name, &lead, &title, &detail, &ask).await?;
    }
    Ok(())
}

/// One check of one host, straight through the executor: no card, no chat entry. `auto` makes
/// execd hold it to the same read-only rules as Wren's own plans.
async fn check(hub: &Hub, host: Host) -> Result<(), String> {
    let p = plan(host);
    let digest = wren_ops::digest(&p);
    let reply = {
        let _one = hub.exec_lock.lock().await;
        ops::execute(&hub.execd, &p, &p.id, &digest, true, hub.exec_timeout).await
    };
    record(hub, host, &reply).await
}

/// Runs until the hub stops. The emergency stop pauses it.
pub async fn run(hub: Arc<Hub>) {
    let mut t = tokio::time::interval(EVERY);
    t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        t.tick().await;
        for host in [Host::HomeServer, Host::MediaServer] {
            if hub.stop_flag.exists() {
                continue;
            }
            if let Err(e) = check(&hub, host).await {
                eprintln!("pulse-hub: monitor: {}: {e}", host_key(host));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PS: &str = "\
CONTAINER ID   IMAGE           COMMAND      CREATED       STATUS                      PORTS     NAMES
0123456789ab   sonarr:latest   \"/init…\"     2 days ago    Exited (1) 5 minutes ago              sonarr
1123456789ab   job             \"run\"        2 days ago    Exited (0) 3 hours ago                backup
2123456789ab   radarr          \"/init\"      2 days ago    Restarting (1) 4 seconds ago          radarr
";

    fn reply(outs: [&str; 4]) -> Value {
        let steps: Vec<Value> = outs
            .iter()
            .map(|o| json!({"text": "x", "exit": 0, "output": o, "truncated": false, "timed_out": false}))
            .collect();
        json!({ "ok": true, "steps": steps })
    }

    #[test]
    fn every_check_is_routine() {
        for h in [Host::HomeServer, Host::MediaServer] {
            let p = plan(h);
            assert_eq!(wren_ops::validate(&p).unwrap(), p, "in validated form");
            assert!(wren_ops::auto_ok(&p));
            assert_eq!(p.steps.len(), KINDS.len());
        }
    }

    #[test]
    fn finds_problems_in_real_output() {
        let df = "Filesystem     Type  1024-blocks  Used Available Capacity Mounted on\n\
                  /dev/sda1      ext4  100 95 5 95% /\n\
                  /dev/sdb1      ext4  100 89 11 89% /srv\n\
                  /dev/loop0     squashfs 10 10 0 100% /snap/x\n\
                  /dev/sdc1      xfs 100 90 10 90% /mnt/my disk\n";
        let seen = parse(&reply([
            "● foo.service loaded failed failed Foo daemon\nbar.mount loaded failed failed Bar\n",
            PS,
            "CONTAINER ID   IMAGE     COMMAND   CREATED   STATUS    PORTS     NAMES\n",
            df,
        ]));
        let names =
            |i: usize| -> Vec<&str> { seen[i].items.iter().map(|x| x.0.as_str()).collect() };
        assert_eq!(names(0), ["foo.service", "bar.mount"]);
        assert_eq!(names(1), ["sonarr", "radarr"]);
        assert_eq!(seen[1].items[0].1, "Exited (1) 5 minutes ago");
        assert!(seen[2].items.is_empty());
        assert_eq!(names(3), ["/", "/mnt/my disk"]);
        // A failed step, and the ones after it, say nothing.
        let mut r = reply(["", "", "", df]);
        r["steps"][1]["exit"] = json!(1);
        r["steps"].as_array_mut().unwrap().truncate(2);
        assert_eq!(parse(&r).len(), 1);
    }

    #[test]
    fn one_alert_per_problem() {
        let mut known = Known::new();
        let mut step = |units: &str, ok: bool| {
            let mut r = reply([units, "", "", ""]);
            if !ok {
                r["steps"][0]["exit"] = json!(1);
            }
            let (new, old) = update(&mut known, parse(&r));
            (new.len(), old.len())
        };
        let (a, ab) = ("a.service x", "a.service x\nb.service y");
        assert_eq!(step(a, true), (0, 1), "there at the start: known");
        assert_eq!(step(ab, true), (1, 0));
        assert_eq!(step(ab, true), (0, 0), "told once");
        assert_eq!(step(a, true), (0, 0));
        assert_eq!(step(ab, true), (0, 0), "one clean check is not a recovery");
        assert_eq!(step("", false), (0, 0), "a failed check clears nothing");
        assert_eq!(step(a, true), (0, 0));
        assert_eq!(step(a, true), (0, 0));
        assert_eq!(step(ab, true), (1, 0), "recovered, then broke again");
    }
}
