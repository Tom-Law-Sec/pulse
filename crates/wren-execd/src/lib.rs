//! wren-execd: runs one owner-approved or routine plan per request, once, as root. pulse-hub is its only
//! client. It is the last line of defence, so it re-checks everything the hub already checked
//! and trusts nothing in the request except as data to verify.
//!
//! Protocol: one JSON line `{approval_id, plan, digest, auto}` in, one JSON line
//! `{ok, steps: [{text, exit, output, truncated, timed_out}], error?, needs_owner?, proto}` out.
//! `{"rules":true}` lists the saved fixes, `{"forget":{host,target}}` drops one (see `leave`).
//! `{"hello":true}` gets `{ok, proto}`: the hub asks before it sends an automatic plan.
//!
//! `auto` says nobody tapped Approve. Then every step must pass the stricter rules here (see
//! `preflight`) before anything runs; a plan that needs a tap is answered with `needs_owner` and
//! leaves no ledger line, so the same approval id can run once the owner approves it.

mod leave;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use wren_ops::{Host, Plan, Step};

/// Output kept per step (stdout and stderr together).
pub const OUTPUT_CAP: usize = 16 * 1024;
const STOPPED: &str = "emergency stop";
/// Limit for the lookups that resolve a container or unit before a step.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(30);
/// Unit types a plan may read logs of but never restart.
const NO_RESTART_TYPES: &[&str] = &[
    ".target",
    ".slice",
    ".scope",
    ".mount",
    ".device",
    ".swap",
    ".automount",
    ".socket",
];
/// Automatic restarts and updates of one target in 24 h; after that the owner decides.
const MAX_AUTO: usize = 3;
/// Limit for an automatic step that only reads: the executor serves one plan at a time.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Limit for `docker compose up`, which stops the old container and starts the new one.
const UP_TIMEOUT: Duration = Duration::from_secs(180);
/// Longest wait for a container to come up, whatever start period its image asks for.
const MAX_WAIT: Duration = Duration::from_secs(300);
/// Units whose restart would cut off the host, Docker, the hub or this executor.
const CORE_UNITS: &[&str] = &[
    "docker.service",
    "containerd.service",
    "ssh.service",
    "sshd.service",
    "dbus.service",
    "pulse-hub.service",
    "networking.service",
    "networkmanager.service",
    "netbird.service",
    "docker.socket",
    "ssh.socket",
    "containerd.socket",
    "dbus.socket",
];

pub struct Config {
    /// Append-only: a "started" line per approval before anything runs, then a result line.
    pub ledger: PathBuf,
    pub stop_flag: PathBuf,
    /// Prefix for media-server steps; the step itself is appended as one `sudo -n -- …` string.
    pub media_ssh: Vec<String>,
    pub step_timeout: Duration,
    /// Whole plan; no step starts after it, and each step's limit is cut to the time left.
    pub plan_timeout: Duration,
    /// Allowlist of restartable units, read fresh on every request.
    pub restartable: PathBuf,
    /// Containers that need a tap besides `wren_ops::needs_tap`, same format. May be missing.
    pub tap: PathBuf,
    /// Required owner of `restartable` and `tap`; `None` skips the check (tests, non-unix).
    pub restartable_uid: Option<u32>,
    /// Uids and gids, besides root, trusted to write the compose files an automatic update runs.
    /// Per host: the same number is another account on the other machine.
    pub trusted_ids: Vec<u32>,
    pub media_trusted_ids: Vec<u32>,
    /// How long an updated container may take to come up after its healthcheck's start period (both
    /// together at most `MAX_WAIT`), and the pause between looks.
    pub verify_timeout: Duration,
    pub poll: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            ledger: "/var/lib/wren-execd/ledger.jsonl".into(),
            stop_flag: wren_ops::STOP_FLAG.into(),
            media_ssh: [
                "ssh",
                "-i",
                "/etc/wren-execd/media_ed25519",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "UserKnownHostsFile=/etc/wren-execd/known_hosts",
                "-o",
                "StrictHostKeyChecking=yes",
                "wren-exec@media-host.invalid",
            ]
            .map(String::from)
            .into(),
            step_timeout: Duration::from_secs(300),
            plan_timeout: Duration::from_secs(20 * 60),
            restartable: "/etc/wren-execd/restartable".into(),
            tap: "/etc/wren-execd/tap".into(),
            restartable_uid: Some(0),
            trusted_ids: vec![],
            media_trusted_ids: vec![],
            verify_timeout: Duration::from_secs(90),
            poll: Duration::from_secs(5),
        }
    }
}

/// What one command did. `exit` is `None` when it was killed by a signal or never started.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Run {
    pub exit: Option<i32>,
    pub output: String,
    pub truncated: bool,
    pub timed_out: bool,
}

/// Runs one argv with a time limit. The real one is `System`; tests use a fake.
pub trait Runner {
    fn run(&self, argv: &[String], limit: Duration) -> Run;
    /// The same, keeping up to `cap` bytes of output instead of `OUTPUT_CAP`.
    fn run_long(&self, argv: &[String], limit: Duration, cap: usize) -> Run {
        let _ = cap;
        self.run(argv, limit)
    }
    /// The same, with `input` on its standard input.
    fn run_with(&self, argv: &[String], limit: Duration, input: String) -> Run {
        let _ = input;
        self.run(argv, limit)
    }
}

#[derive(Deserialize)]
struct Request {
    approval_id: String,
    plan: Plan,
    digest: String,
    /// Owner policy from the authenticated hub only, never from a model's Plan.
    #[serde(default)]
    owner_read_grant: bool,
    /// Required: a hub that does not say whether the owner tapped is refused.
    auto: bool,
}

/// Why a plan or step does not run.
#[derive(Debug)]
enum Refusal {
    No(String),
    /// Only because it was automatic: the owner may still approve it.
    Owner(String),
}
impl<T: Into<String>> From<T> for Refusal {
    fn from(e: T) -> Self {
        Refusal::No(e.into())
    }
}
impl Refusal {
    fn text(&self) -> &str {
        match self {
            Refusal::No(e) | Refusal::Owner(e) => e,
        }
    }
}

/// POSIX single quotes: nothing inside is special except `'`, which becomes `'\''`.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Only the hub's user may talk to the executor; the socket's group is not enough.
pub fn peer_allowed(peer_uid: u32, allow_uid: u32) -> bool {
    peer_uid == allow_uid
}

/// The reply for a request that was refused before anything ran.
pub fn refused(why: &str) -> String {
    json!({ "ok": false, "steps": [], "error": why, "proto": wren_ops::PROTO }).to_string()
}

fn stopped(cfg: &Config) -> bool {
    cfg.stop_flag.try_exists().unwrap_or(true) // can't tell: treat as stopped
}

/// Short and plain, so it is safe in the journal and the ledger.
fn id_ok(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn append(ledger: &Path, line: &Value) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let new = !ledger.try_exists()?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(ledger)?;
    // A crash can leave half a line: never glue this one to it.
    let mut last = *b"\n";
    if f.metadata()?.len() > 0 {
        f.seek(SeekFrom::End(-1))?;
        f.read_exact(&mut last)?;
    }
    let sep = if last == *b"\n" { "" } else { "\n" };
    f.write_all(format!("{sep}{line}\n").as_bytes())?;
    f.sync_all()?;
    // A new file's directory entry must reach the disk too, or a crash can lose the whole ledger.
    if cfg!(unix)
        && new
        && let Some(d) = ledger.parent().filter(|d| !d.as_os_str().is_empty())
    {
        std::fs::File::open(d)?.sync_all()?;
    }
    Ok(())
}

// shortcut: reads the whole ledger on every request; rotate it when it passes ~100 MB, carrying
// the saved fixes over
fn read_ledger(ledger: &Path) -> Result<String, String> {
    match std::fs::read_to_string(ledger) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(_) => Err("cannot read the ledger".into()),
    }
}

/// Raw substring match, so a damaged line still counts (fails closed). Both values are plain
/// ASCII: the id passed `id_ok`, the digest matched a hex digest.
fn in_ledger(ledger: &Path, q: &Request) -> Result<bool, String> {
    let text = read_ledger(ledger)?;
    let (id, dg) = (
        format!("\"{}\"", q.approval_id),
        format!("\"{}\"", q.digest),
    );
    Ok(text.lines().any(|l| l.contains(&id) || l.contains(&dg)))
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// More than `MAX_AUTO` automatic attempts on a target in 24 h, `targets` included: the owner's.
fn check_cap(ledger: &Path, targets: &[String]) -> Result<(), Refusal> {
    if targets.is_empty() {
        return Ok(());
    }
    let text = read_ledger(ledger)?;
    let since = chrono::Utc::now() - chrono::Duration::hours(24);
    let mut all: Vec<String> = vec![];
    for (i, l) in text.lines().enumerate() {
        if !l.contains("\"targets\":[\"") {
            continue;
        }
        // A line that can't be counted could be the attempt that reaches the cap.
        let v: Option<Value> = serde_json::from_str(l).ok();
        let named = v
            .as_ref()
            .and_then(|v| serde_json::from_value::<Vec<String>>(v["targets"].clone()).ok());
        let (Some(v), Some(named)) = (v, named) else {
            return Err(Refusal::Owner(format!(
                "line {} of the executor ledger is damaged, so automatic attempts can't be counted",
                i + 1
            )));
        };
        let t = v["started_at"].as_str().unwrap_or("");
        if chrono::DateTime::parse_from_rfc3339(t).map_or(true, |t| t > since) {
            all.extend(named);
        }
    }
    all.extend_from_slice(targets);
    match targets
        .iter()
        .find(|t| all.iter().filter(|x| x == t).count() > MAX_AUTO)
    {
        Some(t) => Err(Refusal::Owner(format!(
            "{t} already had {MAX_AUTO} automatic restarts or updates in 24 hours"
        ))),
        None => Ok(()),
    }
}

/// Every rule an automatic plan must pass, checked for all steps before the first one runs.
/// Returns what it restarts or updates, by resolved name.
fn preflight(
    p: &Plan,
    owner_read_grant: bool,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Result<Vec<String>, Refusal> {
    if !wren_ops::auto_ok(p) {
        return Err(Refusal::Owner(
            "the plan has a step that is not routine".into(),
        ));
    }
    if !owner_read_grant && p.steps.iter().any(Step::reads) {
        leave::check_reading(p.host, cfg)?;
    }
    let h = host_name(p.host);
    let mut targets = vec![];
    for s in &p.steps {
        match s {
            Step::RestartUnit { unit } => {
                let id = resolve_unit(unit, true, true, p.host, cfg, r, deadline)?;
                targets.push(format!("{h}/unit/{id}"));
            }
            Step::RestartContainer { name } => {
                let (name, _) = resolve_restart(name, p.host, true, cfg, r, deadline)?;
                targets.push(format!("{h}/container/{name}"));
            }
            Step::UpdateContainer { name } => {
                let u = prepare_update(name, p.host, true, cfg, r, deadline)?;
                targets.push(format!("{h}/container/{}", u.name));
            }
            _ => {} // reads only: `auto_ok` said so
        }
    }
    check_cap(&cfg.ledger, &targets)?;
    Ok(targets)
}

/// All checks, in order, then the "started" ledger line. Nothing has run if this fails. The flag
/// is whether the steps are held to the automatic rules: not those the owner tapped, now or in a
/// saved fix.
fn admit(
    req: &str,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Result<(Request, bool), Refusal> {
    if stopped(cfg) {
        return Err(STOPPED.into());
    }
    let q: Request = serde_json::from_str(req).map_err(|_| "the request is not valid JSON")?;
    if !id_ok(&q.approval_id) {
        return Err("invalid approval id".into());
    }
    match wren_ops::validate(&q.plan) {
        Ok(v) if v == q.plan => {}
        Ok(_) => return Err("the plan is not in validated form".into()),
        Err(e) => return Err(format!("plan refused: {e}").into()),
    }
    if q.plan.steps.is_empty() {
        return Err("the plan has no steps".into());
    }
    if wren_ops::digest(&q.plan) != q.digest {
        return Err("digest mismatch".into());
    }
    if in_ledger(&cfg.ledger, &q)? {
        return Err("this approval was already used".into());
    }
    let mut strict = q.auto;
    let targets = match q.auto {
        false => vec![],
        true => match preflight(&q.plan, q.owner_read_grant, cfg, r, deadline) {
            Err(Refusal::Owner(why)) => {
                let Some(target) = leave::rule_for(&q.plan, cfg, r, deadline)? else {
                    return Err(Refusal::Owner(why));
                };
                let targets = vec![target];
                check_cap(&cfg.ledger, &targets)?;
                strict = false;
                targets
            }
            other => other?,
        },
    };
    let started = json!({
        "approval_id": q.approval_id, "digest": q.digest, "started_at": now(),
        "auto": q.auto, "targets": targets, "owner_read_grant":q.owner_read_grant,
    });
    append(&cfg.ledger, &started).map_err(|_| "cannot write the ledger")?;
    Ok((q, strict))
}

fn host_name(h: Host) -> &'static str {
    match h {
        Host::HomeServer => "home-server",
        Host::MediaServer => "media-server",
    }
}

fn lookup_limit(deadline: Instant) -> Duration {
    RESOLVE_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()))
}

/// The argv to run for `host`: as is on home-server, through ssh, `sudo -n` and `timeout` on the
/// media server. Killing the local ssh at `limit` does not stop the remote command, so the remote
/// `timeout` ends it 5 s earlier. `quiet` silences ssh's own stderr (lookups parse the output).
fn on_host(
    argv: Vec<String>,
    host: Host,
    cfg: &Config,
    limit: Duration,
    quiet: bool,
) -> Vec<String> {
    match host {
        Host::HomeServer => argv,
        Host::MediaServer => {
            let secs = limit.as_secs().saturating_sub(5).max(1);
            let quoted: Vec<String> = argv.iter().map(|a| shell_quote(a)).collect();
            let mut v = cfg.media_ssh.clone();
            if quiet {
                v.splice(1..1, ["-o".to_string(), "LogLevel=QUIET".to_string()]);
            }
            v.push(format!(
                "sudo -n -- timeout -k 5 {secs} {}",
                quoted.join(" ")
            ));
            v
        }
    }
}

/// Runs a lookup on the plan's host; its output if it exited 0 in time.
fn probe(
    argv: &[&str],
    host: Host,
    cfg: &Config,
    r: &dyn Runner,
    limit: Duration,
) -> Option<String> {
    let argv = argv.iter().map(|a| a.to_string()).collect();
    let out = r.run(&on_host(argv, host, cfg, limit, true), limit);
    (out.exit == Some(0) && !out.timed_out).then_some(out.output)
}

/// `systemctl` adds `.service` itself when no unit type is given.
fn unit_name(name: &str) -> String {
    const SUFFIXES: [&str; 8] = [
        ".service", ".socket", ".timer", ".target", ".mount", ".path", ".slice", ".scope",
    ];
    let n = name.to_ascii_lowercase();
    if SUFFIXES.iter().any(|x| n.ends_with(x)) {
        name.to_string()
    } else {
        format!("{name}.service")
    }
}

/// The names under the host's `[section]` of an owner-edited list, and whether any line was
/// unusable. The file is read on every call so the owner can edit it live. `None` if it does not
/// exist; an error if it is unreadable, or not root-owned and tight-moded.
fn read_list(path: &Path, host: Host, cfg: &Config) -> Result<Option<(Vec<String>, bool)>, String> {
    let shown = path.display();
    let unreadable = |_| format!("cannot read {shown}");
    let mut f = match std::fs::File::open(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        f => f.map_err(unreadable)?,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = f.metadata().map_err(unreadable)?;
        if cfg.restartable_uid.is_some_and(|u| m.uid() != u) || m.mode() & 0o022 != 0 {
            return Err(format!(
                "{shown} must be root-owned and not writable by others"
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = cfg;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut f, &mut text).map_err(unreadable)?;
    let (mut section, mut out, mut bad) = ("", vec![], false);
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let header = line.strip_prefix('[').and_then(|l| l.strip_suffix(']'));
        if let Some(s) = header.filter(|s| ["home-server", "media-server"].contains(s)) {
            section = s;
        } else if header.is_some() || section.is_empty() || !wren_ops::valid_name(line) {
            if header.is_some() {
                section = "";
            }
            bad = true;
            eprintln!("wren-execd: {shown}: line {}: ignored", i + 1);
        } else if section == host_name(host) {
            out.push(line.to_string());
        }
    }
    Ok(Some((out, bad)))
}

/// Whether an automatic plan may touch a container known by these (resolved) names. The owner's
/// list only adds names, so a list that cannot be fully read means asking for everything.
fn check_tap(names: &[&str], host: Host, cfg: &Config) -> Result<(), Refusal> {
    let extra = match read_list(&cfg.tap, host, cfg).map_err(Refusal::Owner)? {
        Some((_, true)) => {
            let e = format!("{} has a line that cannot be read", cfg.tap.display());
            return Err(Refusal::Owner(e));
        }
        Some((l, false)) => l,
        None => vec![],
    };
    match names
        .iter()
        .find(|n| wren_ops::needs_tap(n) || extra.iter().any(|x| x.eq_ignore_ascii_case(n)))
    {
        Some(n) => Err(Refusal::Owner(format!(
            "container {n} is on the list that needs the owner's approval"
        ))),
        None => Ok(()),
    }
}

/// An automatic unit restart is allowed only for names on the plan host's list: the allowlist is
/// the real guard, the systemd walk below is defence in depth and holds for the owner's tap too. `candidates` are the names the unit is
/// known by.
fn check_restartable(
    shown: &str,
    candidates: &[&str],
    host: Host,
    cfg: &Config,
) -> Result<(), Refusal> {
    let (list, _) = read_list(&cfg.restartable, host, cfg)?.ok_or_else(|| {
        Refusal::Owner(format!(
            "no restartable list at {}",
            cfg.restartable.display()
        ))
    })?;
    let hit = |l: &String| candidates.iter().any(|c| l == c || unit_name(l) == *c);
    if list.iter().any(hit) {
        return Ok(());
    }
    Err(Refusal::Owner(format!(
        "unit {shown} is not on the restartable list for {}",
        host_name(host)
    )))
}

/// Length of the longest run of characters both names share, ignoring case.
fn overlap(a: &str, b: &str) -> usize {
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut best = 0;
    for i in 0..a.len() {
        for j in 0..b.len() {
            let same = a[i..].iter().zip(&b[j..]).take_while(|(x, y)| x == y);
            best = best.max(same.count());
        }
    }
    best
}

/// Up to 10 container names on the host that share at least 3 characters in a row with `target`.
fn similar(target: &str, host: Host, cfg: &Config, r: &dyn Runner, limit: Duration) -> String {
    let argv = ["docker", "ps", "-a", "--format", "{{.Names}}"];
    let out = probe(&argv, host, cfg, r, limit).unwrap_or_default();
    let mut near: Vec<(usize, &str)> = out
        .lines()
        .filter(|n| wren_ops::valid_name(n))
        .map(|n| (overlap(target, n), n))
        .filter(|(s, _)| *s >= 3)
        .collect();
    near.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    let near: Vec<&str> = near.into_iter().take(10).map(|(_, n)| n).collect();
    match near.is_empty() {
        true => "no container there has a similar name".into(),
        false => format!("similar names there: {}", near.join(", ")),
    }
}

/// Docker accepts id prefixes, so the name the plan gives may not be the container acted on.
/// Resolve it on the target host, check the real name, and return it with the full id to act on.
fn resolve_container(
    target: &str,
    host: Host,
    cfg: &Config,
    r: &dyn Runner,
    limit: Duration,
) -> Result<(String, String), String> {
    let argv = [
        "docker",
        "inspect",
        "--type",
        "container",
        "--format",
        "{{.Name}}|{{.Id}}",
        "--",
        target,
    ];
    let fail = || {
        format!(
            "container {target}: not found on {}, or docker inspect failed",
            host_name(host)
        )
    };
    let out = probe(&argv, host, cfg, r, limit)
        .ok_or_else(|| format!("{}; {}", fail(), similar(target, host, cfg, r, limit)))?;
    let line = out.strip_suffix('\n').unwrap_or(&out);
    let (name, id) = line
        .split_once('|')
        .filter(|_| !line.contains('\n'))
        .ok_or_else(fail)?;
    let name = name.strip_prefix('/').unwrap_or(name);
    if !wren_ops::valid_name(name) || !hex64(id) {
        return Err(fail());
    }
    if wren_ops::is_protected(name) {
        return Err(format!("container {target} is {name}, which is protected"));
    }
    Ok((name.to_string(), id.to_string()))
}

fn hex64(s: &str) -> bool {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    s.len() == 64 && s.bytes().all(hex)
}

/// The container a restart acts on. An automatic one passes the tap rules by container name and by
/// compose project and service, like an update: `server` in project `nextcloud` is Nextcloud.
fn resolve_restart(
    target: &str,
    host: Host,
    auto: bool,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Result<(String, String), Refusal> {
    let (name, id) = resolve_container(target, host, cfg, r, lookup_limit(deadline))?;
    if auto {
        let i = inspect(&id, host, cfg, r, lookup_limit(deadline))
            .ok_or_else(|| format!("container {name}: docker inspect failed"))?;
        let (project, service) = (label(&i, "project"), label(&i, "service"));
        check_tap(&[&name, &project, &service], host, cfg)?;
    }
    Ok((name, id))
}

/// A `com.docker.compose.*` label of an inspected container, or nothing.
fn label(i: &Value, k: &str) -> String {
    let k = format!("com.docker.compose.{k}");
    i["labels"][k.as_str()].as_str().unwrap_or("").to_string()
}

/// One JSON object per container: every value arrives escaped, whatever the labels hold.
const INSPECT: &str = concat!(
    r#"{"image":{{json .Image}},"ref":{{json .Config.Image}},"status":{{json .State.Status}},"#,
    r#""started":{{json .State.StartedAt}},"#,
    r#""health":{{if .State.Health}}{{json .State.Health.Status}}{{else}}""{{end}},"#,
    r#""start_period":{{if .Config.Healthcheck}}{{json .Config.Healthcheck.StartPeriod}}{{else}}0{{end}},"#,
    r#""labels":{{json .Config.Labels}}}"#
);

fn inspect(
    target: &str,
    host: Host,
    cfg: &Config,
    r: &dyn Runner,
    limit: Duration,
) -> Option<Value> {
    let argv = [
        "docker",
        "inspect",
        "--type",
        "container",
        "--format",
        INSPECT,
        "--",
        target,
    ];
    serde_json::from_str(&probe(&argv, host, cfg, r, limit)?).ok()
}

/// A plain `repo[:tag]`, which can be tagged again for a rollback. Not a digest.
fn image_ref_ok(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.len() <= 255
        && !s.starts_with("sha256:")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"./:_-".contains(&b))
}

/// What an update needs, all of it checked.
struct Update {
    name: String,
    /// The running image: `sha256:<64 hex>`.
    image: String,
    image_ref: String,
    /// `docker compose` with the project, its directory and files.
    compose: Vec<String>,
    service: String,
}

/// Finds a container's compose service from its labels, and checks that it can be updated in
/// place. Labels come from whoever made the container, so each one is checked before root uses it.
fn prepare_update(
    target: &str,
    host: Host,
    auto: bool,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Result<Update, Refusal> {
    let (name, id) = resolve_container(target, host, cfg, r, lookup_limit(deadline))?;
    let no = |why: &str| Refusal::No(format!("container {name}: {why}"));
    let i = inspect(&id, host, cfg, r, lookup_limit(deadline))
        .ok_or_else(|| no("docker inspect failed"))?;
    let label = |k: &str| label(&i, k);
    let (project, service) = (label("project"), label("service"));
    if project.is_empty() || service.is_empty() || label("oneoff") == "True" {
        return Err(no("not a docker compose service, so it can't be updated"));
    }
    for n in [&project, &service] {
        if !wren_ops::valid_name(n) || wren_ops::is_protected(n) {
            return Err(no("its compose project or service name is not allowed"));
        }
    }
    if auto {
        check_tap(&[&name, &project, &service], host, cfg)?;
    }
    let (dir, files, envs) = (
        label("project.working_dir"),
        label("project.config_files"),
        label("project.environment_file"),
    );
    let files: Vec<&str> = files.split(',').collect();
    let envs: Vec<&str> = envs.split(',').filter(|e| !e.is_empty()).collect();
    let paths: Vec<&str> = [dir.as_str()]
        .into_iter()
        .chain(files.iter().copied())
        .chain(envs.iter().copied())
        .collect();
    if !paths.iter().all(|p| wren_ops::path(p)) {
        return Err(no("its compose labels hold a path that is not allowed"));
    }
    let text = |k: &str| i[k].as_str().unwrap_or("").to_string();
    let (image, image_ref) = (text("image"), text("ref"));
    if !image.strip_prefix("sha256:").is_some_and(hex64) {
        return Err(no("docker inspect gave no image id"));
    }
    if !image_ref_ok(&image_ref) {
        return Err(no("its image is pinned to a digest or has an odd name"));
    }
    let ps = |filters: &[String]| {
        let mut a = vec!["docker", "ps", "-a", "-q", "--no-trunc"];
        a.extend(filters.iter().flat_map(|f| ["--filter", f.as_str()]));
        let out = probe(&a, host, cfg, r, lookup_limit(deadline))?;
        let ids: Vec<String> = out.lines().map(String::from).collect();
        ids.iter().all(|x| hex64(x)).then_some(ids)
    };
    let same = ps(&[
        format!("label=com.docker.compose.project={project}"),
        format!("label=com.docker.compose.service={service}"),
    ]);
    if same.as_deref() != Some(std::slice::from_ref(&id)) {
        return Err(no("its service does not have exactly one container"));
    }
    // Recreating a container cuts off those that use its network (a VPN container's clients).
    let all = ps(&[]).ok_or_else(|| no("docker ps failed"))?;
    let mut a = vec![
        "docker",
        "inspect",
        "--type",
        "container",
        "--format",
        "{{.HostConfig.NetworkMode}}",
        "--",
    ];
    a.extend(all.iter().map(String::as_str));
    let modes = probe(&a, host, cfg, r, lookup_limit(deadline))
        .ok_or_else(|| no("docker inspect failed"))?;
    let shared = [format!("container:{id}"), format!("container:{name}")];
    if modes.lines().any(|m| shared.iter().any(|s| s == m)) {
        return Err(no(
            "other containers use its network and must be recreated with it; use a shell step",
        ));
    }
    if auto {
        check_owned(&dir, &paths, host, cfg, r, deadline)
            .map_err(|e| Refusal::Owner(format!("container {name}: {e}")))?;
    }
    let mut compose: Vec<String> = ["docker", "compose", "-p", &project]
        .map(String::from)
        .into();
    compose.extend(["--project-directory".into(), dir.clone()]);
    compose.extend(files.iter().flat_map(|f| ["-f".into(), f.to_string()]));
    compose.extend(
        envs.iter()
            .flat_map(|e| ["--env-file".into(), e.to_string()]),
    );
    Ok(Update {
        name,
        image,
        image_ref,
        compose,
        service,
    })
}

/// A compose file can give its container the whole host, so an automatic update uses only files
/// nobody but root or the owner can change or swap: every path component is checked.
// shortcut: files pulled in by `include`, `extends` or `env_file` are not checked; parse
// `docker compose config` if compose files ever live next to ones Wren can write
fn check_owned(
    dir: &str,
    paths: &[&str],
    host: Host,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Result<(), String> {
    let mut all: Vec<&str> = paths
        .iter()
        .flat_map(|p| Path::new(p).ancestors().filter_map(Path::to_str))
        .collect();
    all.sort_unstable();
    all.dedup();
    let mut a = vec!["stat", "-c", "%u %g %a %F", "--"];
    a.extend(&all);
    let out = probe(&a, host, cfg, r, lookup_limit(deadline))
        .ok_or("its compose files were not found")?;
    // compose reads this one whether or not a label names it; `find` says nothing if it is absent.
    let env = format!("{dir}/.env");
    let a = [
        "find",
        dir,
        "-maxdepth",
        "1",
        "-name",
        ".env",
        "-printf",
        "%U %G %m %y\\n",
    ];
    let env_line = probe(&a, host, cfg, r, lookup_limit(deadline))
        .ok_or("its project directory could not be read")?;
    let ids = match host {
        Host::HomeServer => &cfg.trusted_ids,
        Host::MediaServer => &cfg.media_trusted_ids,
    };
    let known = |id: u32| id == 0 || ids.contains(&id);
    let trusted = |l: &str| {
        let f: Vec<&str> = l.splitn(4, ' ').collect();
        let [uid, gid, mode, kind] = f[..] else {
            return false;
        };
        let (Ok(uid), Ok(gid), Ok(mode)) = (
            uid.parse::<u32>(),
            gid.parse::<u32>(),
            u32::from_str_radix(mode, 8),
        ) else {
            return false;
        };
        known(uid)
            && (mode & 0o020 == 0 || known(gid))
            && mode & 0o002 == 0
            && !["symbolic link", "l"].contains(&kind)
    };
    let mut lines: Vec<&str> = out.lines().collect();
    if lines.len() != all.len() || env_line.lines().count() > 1 {
        return Err("its compose files could not be checked".into());
    }
    if let Some(l) = env_line.lines().next() {
        lines.push(l);
        all.push(&env);
    }
    match lines.iter().position(|l| !trusted(l)) {
        Some(i) => Err(format!(
            "{} is a link, or someone other than root and the owner can change it",
            all[i]
        )),
        None => Ok(()),
    }
}

/// Waits for a container to be healthy, or without a healthcheck to stay up for three looks. One
/// whose healthcheck is still starting gets its start period on top of `verify_timeout`.
fn comes_up(name: &str, host: Host, cfg: &Config, r: &dyn Runner) -> bool {
    let begun = Instant::now();
    let (mut calm, mut since) = (0, Value::Null);
    loop {
        let i = inspect(name, host, cfg, r, RESOLVE_TIMEOUT).unwrap_or_default();
        match (i["status"].as_str(), i["health"].as_str()) {
            (Some("running"), Some("healthy")) => return true,
            (Some("exited" | "dead"), _) | (_, Some("unhealthy")) => return false,
            (Some("running"), Some("")) => {
                calm = if i["started"] == since { calm + 1 } else { 1 };
                since = i["started"].clone();
                if calm == 3 {
                    return true;
                }
            }
            _ => calm = 0,
        }
        let start = Duration::from_nanos(i["start_period"].as_u64().unwrap_or(0));
        if begun.elapsed() >= (start.saturating_add(cfg.verify_timeout)).min(MAX_WAIT) {
            return false;
        }
        std::thread::sleep(cfg.poll);
    }
}

/// Keeps the image an update replaced as `wren-rollback:<name>`, and the one kept before it as
/// `wren-rollback-previous:<name>`. Called only when the container really changed image.
fn keep_image(
    name: &str,
    old: &str,
    host: Host,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> bool {
    let kept = format!("wren-rollback:{name}");
    let run = |a: &[&str]| probe(a, host, cfg, r, lookup_limit(deadline));
    let before = run(&[
        "docker", "image", "inspect", "--format", "{{.Id}}", "--", &kept,
    ]);
    match before.as_deref().map(str::trim) {
        Some(id) if id == old => return true, // an update tried before and rolled back
        Some(_) => {
            let previous = format!("wren-rollback-previous:{name}");
            if run(&["docker", "tag", &kept, &previous]).is_none() {
                return false;
            }
        }
        None => {}
    }
    run(&["docker", "tag", old, &kept]).is_some()
}

/// Pulls and recreates one compose service, and puts the old image back if it does not come up.
/// `Err` means nothing was touched; otherwise exit 0 is a container that is up on the new image.
fn update_container(
    target: &str,
    host: Host,
    auto: bool,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Result<Run, Refusal> {
    let u = prepare_update(target, host, auto, cfg, r, deadline)?;
    let left = || deadline.saturating_duration_since(Instant::now());
    let run = |argv: Vec<String>, limit: Duration| {
        let limit = limit.min(left());
        let out = r.run(&on_host(argv, host, cfg, limit, false), limit);
        let ok = out.exit == Some(0) && !out.timed_out;
        (ok, out.output.chars().take(3000).collect::<String>())
    };
    let compose = |args: &[&str], limit: Duration| {
        let mut a = u.compose.clone();
        a.extend(args.iter().map(|x| x.to_string()));
        a.push(u.service.clone());
        run(a, limit)
    };
    let up_limit = cfg.step_timeout.min(UP_TIMEOUT);
    let up = || {
        compose(
            &["up", "-d", "--no-deps", "--no-build", "--pull", "never"],
            up_limit,
        )
    };
    let done = |code: i32, output: String| {
        Ok(Run {
            exit: Some(code),
            output,
            ..Run::default()
        })
    };
    let (name, old) = (&u.name, &u.image);
    let (ok, out) = compose(&["pull", "--quiet"], cfg.step_timeout);
    if !ok {
        return done(1, format!("Nothing changed: the pull failed.\n{out}"));
    }
    if stopped(cfg) {
        return done(1, format!("Pulled, but {name} was not touched: {STOPPED}."));
    }
    // From here on there must be time to roll back.
    if left() < 2 * (up_limit + MAX_WAIT) {
        return done(
            1,
            format!(
                "Pulled, but {name} was not touched: too little time left. Run the update again on its own."
            ),
        );
    }
    let (ok, out) = up();
    let now = inspect(name, host, cfg, r, RESOLVE_TIMEOUT).unwrap_or_default();
    let image = now["image"].as_str().unwrap_or("");
    let kept = match image == old || keep_image(name, old, host, cfg, r, deadline) {
        true => "",
        false => "\nThe old image could not be tagged for a later rollback.",
    };
    if ok && comes_up(name, host, cfg, r) {
        return done(
            0,
            match image == old {
                true => format!("{name} was already up to date and is running."),
                false => format!("{name} is updated and running.\nImage {image}\nwas {old}{kept}"),
            },
        );
    }
    if image == old {
        return done(
            1,
            format!(
                "{name} did not come up, but its image did not change: nothing to roll back.\n{out}"
            ),
        );
    }
    // The compose file may name another image than the old container did: give that name back.
    let reference = now["ref"].as_str().filter(|x| image_ref_ok(x));
    let reference = reference.unwrap_or(&u.image_ref);
    let tagged = run(
        ["docker", "tag", old, reference].map(String::from).into(),
        RESOLVE_TIMEOUT,
    );
    let back = tagged.0 && up().0 && comes_up(name, host, cfg, r);
    let after = match back {
        true => "the old image is back and running",
        false => "ROLLING BACK FAILED TOO, it needs attention now",
    };
    done(
        1,
        format!("The new image of {name} did not come up; {after}.\nOld image {old}\n{out}"),
    )
}

fn core_unit(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    CORE_UNITS.contains(&n.as_str()) || n.starts_with("systemd-") || n.starts_with("wren-execd.")
}

/// Properties read for every unit: names, load state, and the units a restart propagates to.
const UNIT_PROPS: [&str; 15] = [
    "Id",
    "Names",
    "LoadState",
    "ConsistsOf",
    "BoundBy",
    "RequiredBy",
    "PropagatesStopTo",
    "UpheldBy",
    "Requires",
    "BindsTo",
    "Wants",
    "Upholds",
    "Requisite",
    "Conflicts",
    "ConflictedBy",
];
/// Units a restart starts if they are stopped. Checked, never walked: `Wants` reaches whole
/// targets, and walking those would refuse every restart.
const START_EDGES: [&str; 5] = ["Requires", "BindsTo", "Wants", "Upholds", "Requisite"];
/// Units a restart stops.
const CONFLICT_EDGES: [&str; 2] = ["Conflicts", "ConflictedBy"];
/// The properties naming units that a restart also stops or restarts.
const UNIT_EDGES: [&str; 5] = [
    "ConsistsOf",
    "BoundBy",
    "RequiredBy",
    "PropagatesStopTo",
    "UpheldBy",
];
/// Most units a restart may reach (the unit itself excluded) before it is refused.
const MAX_REACH: usize = 64;

type Props = HashMap<String, String>;

/// `systemctl show` of one unit on the plan's host, as `Key=value` pairs (systemctl does not
/// promise the order of properties, so `--value` would be ambiguous). `None` if it failed.
fn show_unit(
    unit: &str,
    host: Host,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Option<Props> {
    let limit = RESOLVE_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()));
    if limit.is_zero() {
        return None;
    }
    let mut argv = vec!["systemctl", "show"];
    for p in UNIT_PROPS {
        argv.extend(["-p", p]);
    }
    argv.extend(["--", unit]);
    let out = probe(&argv, host, cfg, r, limit)?;
    Some(
        out.lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

fn prop<'a>(p: &'a Props, k: &str) -> &'a str {
    p.get(k).map_or("", String::as_str)
}

/// A unit's own names: its Id and aliases.
fn names(p: &Props) -> impl Iterator<Item = &str> {
    prop(p, "Id")
        .split_whitespace()
        .chain(prop(p, "Names").split_whitespace())
}

/// The units a restart of this one propagates to, one hop.
fn edges(p: &Props) -> impl Iterator<Item = &str> {
    UNIT_EDGES
        .iter()
        .flat_map(|k| prop(p, k).split_whitespace())
}

/// What a restart of this unit starts (its stopped dependencies) or stops (its conflicts).
// shortcut: start/conflict edges are not alias-resolved or walked; the restartable allowlist is the real guard
fn side_effects(unit: &str, p: &Props) -> Result<(), String> {
    let named = |keys: &'static [&str]| keys.iter().flat_map(|k| prop(p, k).split_whitespace());
    if let Some(n) = named(&START_EDGES).find(|n| wren_ops::is_protected(n)) {
        return Err(format!(
            "unit {unit}: restart would start protected unit {n}"
        ));
    }
    if let Some(n) = named(&CONFLICT_EDGES).find(|n| wren_ops::is_protected(n) || core_unit(n)) {
        return Err(format!("unit {unit}: restart would stop {n}"));
    }
    Ok(())
}

/// A unit name can be an alias, and a restart propagates (PartOf, BindsTo, Requires,
/// PropagatesStopTo, Upholds), hop after hop. Resolve the unit on the target host and check its
/// real name and aliases; for a restart, walk every unit it reaches. Returns the real `Id`.
fn resolve_unit(
    unit: &str,
    restart: bool,
    auto: bool,
    host: Host,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Result<String, Refusal> {
    let fail = || format!("unit {unit}: not found, or systemctl show failed");
    let root = show_unit(unit, host, cfg, r, deadline).ok_or_else(fail)?;
    let id = prop(&root, "Id").to_string();
    if id.is_empty() || id.contains(char::is_whitespace) || prop(&root, "LoadState") != "loaded" {
        return Err(fail().into());
    }
    if !restart {
        // Reading logs touches nothing else: the unit's names and one hop are enough.
        return match names(&root)
            .chain(edges(&root))
            .find(|n| wren_ops::is_protected(n))
        {
            Some(n) => Err(format!("unit {unit} reaches {n}, which is protected").into()),
            None => Ok(id),
        };
    }
    if auto {
        check_restartable(unit, &[&unit_name(unit), &id], host, cfg)?;
    }
    if let Some(t) = NO_RESTART_TYPES.iter().find(|t| id.ends_with(*t)) {
        return Err(format!("unit {unit} is {id}: {t} units are never restarted").into());
    }
    // Breadth-first over every unit the restart reaches. `seen` holds every name met, so a
    // dangling reference to a protected or core name is still refused.
    let mut seen: HashSet<String> = names(&root).map(String::from).collect();
    let mut queue = VecDeque::new();
    let enqueue = |p: &Props, seen: &mut HashSet<String>, queue: &mut VecDeque<String>| {
        seen.extend(names(p).map(String::from));
        for n in edges(p) {
            if seen.insert(n.to_string()) {
                queue.push_back(n.to_string());
            }
        }
    };
    side_effects(unit, &root)?;
    enqueue(&root, &mut seen, &mut queue);
    let mut visited = 0;
    while let Some(n) = queue.pop_front() {
        visited += 1;
        if visited > MAX_REACH {
            return Err(format!("unit {unit}: restart reaches too many units").into());
        }
        let lookup_failed = || format!("unit {unit}: restart reaches {n}, whose lookup failed");
        let p = show_unit(&n, host, cfg, r, deadline).ok_or_else(lookup_failed)?;
        // A not-found unit can still carry edges (other units name it), so it is followed too.
        match prop(&p, "LoadState") {
            "loaded" | "not-found" => {
                side_effects(unit, &p)?;
                enqueue(&p, &mut seen, &mut queue);
            }
            _ => return Err(lookup_failed().into()),
        }
    }
    let mut seen: Vec<&String> = seen.iter().collect();
    seen.sort(); // the same refusal message every time
    if let Some(n) = seen.iter().find(|n| wren_ops::is_protected(n)) {
        return Err(format!("unit {unit} reaches {n}, which is protected").into());
    }
    if let Some(n) = seen.iter().find(|n| core_unit(n)) {
        return Err(format!("unit {unit} reaches {n}, a core unit").into());
    }
    Ok(id)
}

/// Runs the steps in order; stops at the first failure, when the stop flag appears, or at the
/// plan's time limit.
/// `auto`: the steps are held to the automatic rules. `unseen`: nobody tapped this run, which is also
/// true of a saved fix, whose steps the owner approved once.
fn run_plan(
    id: &str,
    p: &Plan,
    auto: bool,
    unseen: bool,
    cfg: &Config,
    r: &dyn Runner,
    deadline: Instant,
) -> Value {
    let left = || deadline.saturating_duration_since(Instant::now());
    let mut steps = vec![];
    let mut fine = true;
    // A plan that changes nothing. After a repair a stopped unit is a failed check instead.
    let looks = p.steps.iter().all(|s| match s {
        Step::Shell { command } => wren_ops::read_only_shell(command),
        Step::Logs { .. } | Step::DiskUsage | Step::InspectContainer { .. } => true,
        s => s.reads(),
    });
    let fail = |steps: Vec<Value>, e: &str| json!({ "ok": false, "steps": steps, "error": e });
    for s in &p.steps {
        if stopped(cfg) {
            return fail(steps, STOPPED);
        }
        if left().is_zero() {
            return fail(steps, "plan time limit");
        }
        if let Step::UpdateContainer { name } = s {
            let out = match update_container(name, p.host, auto, cfg, r, deadline) {
                Ok(out) => out,
                Err(e) => return fail(steps, e.text()),
            };
            steps.push(step_result(s, &out));
            if out.exit != Some(0) {
                return json!({ "ok": false, "steps": steps });
            }
            continue;
        }
        if matches!(s, Step::AllowReading { .. } | Step::AutoFix { .. }) {
            let out = leave::give(s, p.host, id, cfg);
            steps.push(step_result(s, &out));
            if out.exit != Some(0) {
                return json!({ "ok": false, "steps": steps });
            }
            continue;
        }
        if s.reads() {
            // A file that is missing or refused is an answer, not a reason to stop.
            let out = leave::look(s, p.host, cfg, r, READ_TIMEOUT.min(left()));
            steps.push(step_result(s, &out));
            continue;
        }
        // Always the catalogue's argv, so what runs is what the card showed; only the target is
        // swapped for the real id it resolved to.
        let mut argv = wren_ops::argv(s);
        let resolved = match argv[0].as_str() {
            // Every docker argv ends `--, <target>`, `systemctl restart` ends `--, <unit>`.
            "docker" => {
                let i = argv.len() - 1;
                // Tap rules again: the name may have moved to another container since `preflight`.
                let auto = auto && argv[1] == "restart";
                let found = resolve_restart(&argv[i], p.host, auto, cfg, r, deadline);
                Some((i, found.map(|(_, id)| id).map_err(|e| e.text().to_string())))
            }
            "systemctl" => {
                let i = argv.len() - 1;
                let found = resolve_unit(&argv[i], true, auto, p.host, cfg, r, deadline);
                Some((i, found.map_err(|e| e.text().to_string())))
            }
            "journalctl" => {
                let found = resolve_unit(&argv[2], false, auto, p.host, cfg, r, deadline);
                Some((2, found.map_err(|e| e.text().to_string())))
            }
            _ => None,
        };
        match resolved {
            Some((i, Ok(id))) => argv[i] = id,
            Some((_, Err(e))) => return fail(steps, &e),
            None => {}
        }
        let restarts = matches!(s, Step::RestartUnit { .. } | Step::RestartContainer { .. });
        let most = match auto && !restarts {
            true => cfg.step_timeout.min(READ_TIMEOUT),
            false => cfg.step_timeout,
        };
        let limit = most.min(left());
        if limit.is_zero() {
            return fail(steps, "plan time limit");
        }
        let mut out = match s {
            Step::Shell { command }
                if unseen && wren_ops::free_text(command) && wren_ops::read_only_shell(command) =>
            {
                read_logs(command, p.host, cfg, r, limit)
            }
            _ => r.run(&on_host(argv, p.host, cfg, limit, false), limit),
        };
        if let Step::Shell { command } = s
            && wren_ops::ends_in_grep(command)
            && out.exit == Some(1)
            && !out.timed_out
            && out.output.trim().is_empty()
        {
            out.output = "(no match)".into();
        }
        let good = !out.timed_out
            && (out.exit == Some(0)
                || matches!(s, Step::Shell { command } if answered(command, &out, looks)));
        steps.push(step_result(s, &out));
        fine &= good;
        // Looking changes nothing, so one look that fails (the status of a stopped unit does) must
        // not hide the next ones.
        if !good && (!auto || restarts) {
            return json!({ "ok": false, "steps": steps });
        }
    }
    json!({ "ok": fine, "steps": steps })
}

/// An automatic command that can show a secret. Its filters get the text with secrets already hidden:
/// after `grep -o` or `tail -c` a secret has lost its name and passes as ordinary text, and counting
/// matches would let someone guess it. The filters only read their input, so they run here.
fn read_logs(command: &str, host: Host, cfg: &Config, r: &dyn Runner, limit: Duration) -> Run {
    let started = Instant::now();
    let sh = |c: &str| -> Vec<String> { ["/bin/sh", "-c", c].map(String::from).into() };
    let Some((source, filters)) = command.split_once('|') else {
        return r.run(&on_host(sh(command), host, cfg, limit, false), limit);
    };
    let argv = on_host(sh(source), host, cfg, limit, false);
    let mut out = r.run_long(&argv, limit, wren_ops::MAX_FILE);
    if out.truncated {
        return Run {
            exit: Some(1),
            output:
                "That is more than 4 MB of log. Narrow it down, for example with -n or --since."
                    .into(),
            ..Run::default()
        };
    }
    let text = wren_ops::redact(&out.output);
    // The status of a stopped unit (3) is an answer like any other.
    let status = source.trim_start().starts_with("systemctl status ") && out.exit == Some(3);
    if out.timed_out || !(out.exit == Some(0) || status) {
        let end = text.floor_char_boundary(OUTPUT_CAP);
        out.truncated = end < text.len();
        out.output = match text.trim().is_empty() {
            true => "The command before the filter failed and said nothing.".into(),
            false => text[..end].into(),
        };
        return out;
    }
    let left = limit.saturating_sub(started.elapsed());
    r.run_with(&sh(filters), left, text)
}

/// A read-only command whose exit code is the answer, not a failure: `systemctl status` or
/// `is-active` of a stopped unit (3) or a count of nothing (`grep -c`: 1, prints 0) in a plan that
/// only looks, and a `grep` that matched nothing (1).
fn answered(command: &str, out: &Run, looks: bool) -> bool {
    if !wren_ops::read_only_shell(command) {
        return false;
    }
    let mut words = command.split_whitespace();
    match out.exit {
        // In a pipe the exit code is the filter's.
        Some(3) => {
            looks
                && words.next() == Some("systemctl")
                && matches!(words.next(), Some("status" | "is-active"))
                && !command.contains('|')
        }
        Some(1) => {
            let said = out.output.trim();
            wren_ops::ends_in_grep(command) && (said == "(no match)" || looks && said == "0")
        }
        _ => false,
    }
}

fn step_result(s: &Step, out: &Run) -> Value {
    json!({
        "text": wren_ops::render(s),
        "exit": out.exit,
        "output": out.output,
        "truncated": out.truncated,
        "timed_out": out.timed_out,
    })
}

/// The two requests about saved fixes. Neither can add one.
fn about_rules(req: &str, cfg: &Config) -> Option<String> {
    let v: Value = serde_json::from_str(req).ok()?;
    let o = v.as_object().filter(|o| o.len() == 1)?;
    let r = match o.iter().next()? {
        (k, Value::Bool(true)) if k == "rules" => {
            leave::rules(&cfg.ledger).map(|l| json!({ "ok": true, "rules": l }))
        }
        (k, f) if k == "forget" => leave::forget(f["host"].as_str()?, f["target"].as_str()?, cfg)
            .map(|had| json!({ "ok": had })),
        _ => return None,
    };
    Some(
        r.unwrap_or_else(|e| json!({ "ok": false, "error": e }))
            .to_string(),
    )
}

/// One request line in, one reply line out (without the newline). Logs only the approval id,
/// a digest prefix, the step count and ok/err: never plan text or output.
pub fn handle_with(req: &str, cfg: &Config, r: &dyn Runner) -> String {
    if serde_json::from_str::<Value>(req).is_ok_and(|v| v == json!({ "hello": true })) {
        return json!({ "ok": true, "proto": wren_ops::PROTO }).to_string();
    }
    if let Some(reply) = about_rules(req, cfg) {
        return reply;
    }
    let deadline = Instant::now() + cfg.plan_timeout;
    let (q, strict) = match admit(req, cfg, r, deadline) {
        Ok(q) => q,
        Err(Refusal::No(e)) => {
            eprintln!("wren-execd: request refused");
            return refused(&e);
        }
        Err(Refusal::Owner(e)) => {
            eprintln!("wren-execd: automatic request needs the owner");
            return json!({ "ok": false, "steps": [], "error": e, "needs_owner": true, "proto": wren_ops::PROTO })
                .to_string();
        }
    };
    let mut reply = run_plan(&q.approval_id, &q.plan, strict, q.auto, cfg, r, deadline);
    // Nobody sees an automatic run's output before the model does.
    if q.auto {
        let done = reply["steps"].as_array_mut().into_iter().flatten();
        for (v, s) in done.zip(&q.plan.steps) {
            let Some(out) = v["output"].as_str() else {
                continue;
            };
            let clean = match s {
                Step::Logs { .. }
                | Step::RestartUnit { .. }
                | Step::RestartContainer { .. }
                | Step::UpdateContainer { .. } => wren_ops::redact(out),
                // A saved fix may hold any command. Its own filters could cut a secret up first.
                // A saved fix may hold any command, and `cut`, `awk` or `grep -o` in it can take a
                // secret out of its line. Nobody is watching, so none of what it printed is passed on.
                Step::Shell { command } if !wren_ops::read_only_shell(command) => {
                    match out.trim().is_empty() {
                        true => continue,
                        false => {
                            "[hidden: nobody approved this run, and its output can hold a secret]"
                                .into()
                        }
                    }
                }
                Step::Shell { command } if wren_ops::free_text(command) => wren_ops::redact(out),
                _ => continue,
            };
            v["output"] = json!(clean);
        }
    }
    reply["proto"] = json!(wren_ops::PROTO);
    let ok = reply["ok"] == true;
    let exits: Vec<Value> = reply["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| s["exit"].clone())
        .collect();
    let done =
        json!({ "approval_id": q.approval_id, "finished_at": now(), "ok": ok, "exits": exits });
    if append(&cfg.ledger, &done).is_err() {
        eprintln!(
            "wren-execd: approval {}: cannot write the result line",
            q.approval_id
        );
    }
    eprintln!(
        "wren-execd: approval {} digest {} steps {}: {}",
        q.approval_id,
        &q.digest[..12],
        q.plan.steps.len(),
        if ok { "ok" } else { "err" }
    );
    reply.to_string()
}

/// `handle_with` on the real system.
#[cfg(unix)]
pub fn handle(req: &str, cfg: &Config) -> String {
    handle_with(req, cfg, &System)
}

/// Runs commands for real: own process group, stdin closed, stdout and stderr in one pipe capped
/// at `OUTPUT_CAP`, the whole group killed at the time limit.
#[cfg(unix)]
pub struct System;

#[cfg(unix)]
fn kill_group(pgid: i32) {
    // SAFETY: plain syscall on a process group this process created.
    unsafe {
        libc::killpg(pgid, libc::SIGKILL);
    }
}

#[cfg(unix)]
impl Runner for System {
    fn run(&self, argv: &[String], limit: Duration) -> Run {
        self.run_long(argv, limit, OUTPUT_CAP)
    }

    fn run_long(&self, argv: &[String], limit: Duration, cap: usize) -> Run {
        run_real(argv, limit, cap, None)
    }

    fn run_with(&self, argv: &[String], limit: Duration, input: String) -> Run {
        run_real(argv, limit, OUTPUT_CAP, Some(input))
    }
}

#[cfg(unix)]
fn run_real(argv: &[String], limit: Duration, cap: usize, input: Option<String>) -> Run {
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Instant;

    const GRACE: Duration = Duration::from_secs(2);
    let failed = |e: std::io::Error| Run {
        output: format!("could not start {}: {e}", argv[0]),
        ..Run::default()
    };
    let (mut rd, wr) = match std::io::pipe() {
        Ok(p) => p,
        Err(e) => return failed(e),
    };
    let wr2 = match wr.try_clone() {
        Ok(w) => w,
        Err(e) => return failed(e),
    };
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(match input {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        })
        .stdout(wr)
        .stderr(wr2)
        .process_group(0)
        .env_remove("LISTEN_FDS")
        .env_remove("LISTEN_PID")
        .env_remove("LISTEN_FDNAMES");
    let spawned = cmd.spawn();
    drop(cmd); // it holds the pipe's write ends: the reader sees EOF only once they close
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return failed(e),
    };
    let pgid = child.id() as i32;
    if let (Some(mut to), Some(text)) = (child.stdin.take(), input) {
        // A filter such as `head` may stop reading early: that is not an error.
        std::thread::spawn(move || drop(to.write_all(text.as_bytes())));
    }

    let buf = Arc::new(Mutex::new((Vec::new(), false)));
    let (tx, done) = mpsc::channel();
    let b = buf.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        // Keep draining past the cap, or a chatty command blocks on a full pipe.
        while let Ok(n @ 1..) = rd.read(&mut chunk) {
            let mut g = b.lock().unwrap_or_else(|e| e.into_inner());
            let room = cap - g.0.len();
            g.1 |= n > room;
            g.0.extend_from_slice(&chunk[..n.min(room)]);
        }
        let _ = tx.send(());
    });

    let deadline = Instant::now() + limit;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                timed_out = true;
                kill_group(pgid); // before reaping, so the group id cannot be reused yet
                break child.wait().ok();
            }
            Err(_) => {
                kill_group(pgid);
                break child.wait().ok();
            }
        }
    };
    // Leftover background processes keep the pipe open: kill them if output has not ended.
    if done.recv_timeout(GRACE).is_err() {
        kill_group(pgid);
        // shortcut: a process that left the group (setsid) can hold the pipe forever and leaks the reader thread; fine for a one-request-at-a-time daemon, revisit if plans start daemons.
        let _ = done.recv_timeout(GRACE);
    }
    let (bytes, mut truncated) =
        std::mem::take(&mut *buf.lock().unwrap_or_else(|e| e.into_inner()));
    let mut output = String::from_utf8_lossy(&bytes).into_owned();
    // Lossy decoding can grow the text; cut back on a char boundary.
    let mut end = output.len().min(cap);
    while !output.is_char_boundary(end) {
        end -= 1;
    }
    truncated |= end < output.len();
    output.truncate(end);
    Run {
        exit: status.and_then(|s| s.code()),
        output,
        truncated,
        timed_out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use wren_ops::Risk;

    struct Fake<F: Fn(&[String]) -> Run> {
        f: F,
        calls: RefCell<Vec<Vec<String>>>,
    }
    impl<F: Fn(&[String]) -> Run> Runner for Fake<F> {
        fn run(&self, argv: &[String], _: Duration) -> Run {
            self.calls.borrow_mut().push(argv.to_vec());
            (self.f)(argv)
        }
    }
    fn fake<F: Fn(&[String]) -> Run>(f: F) -> Fake<F> {
        Fake {
            f,
            calls: RefCell::new(vec![]),
        }
    }
    fn exit(code: i32, out: &str) -> Run {
        Run {
            exit: Some(code),
            output: out.into(),
            ..Run::default()
        }
    }

    fn cfg(name: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("wren-execd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let c = Config {
            ledger: dir.join("ledger.jsonl"),
            stop_flag: dir.join("stop"),
            media_ssh: vec!["ssh".into(), "media".into()],
            step_timeout: Duration::from_secs(1),
            plan_timeout: Duration::from_secs(1200),
            restartable: dir.join("restartable"),
            tap: dir.join("tap"),
            restartable_uid: None,
            trusted_ids: vec![1000],
            media_trusted_ids: vec![],
            verify_timeout: Duration::from_secs(1),
            poll: Duration::ZERO,
        };
        list(&c, "[home-server]\njellyfin\n[media-server]\njellyfin\n");
        c
    }
    /// Writes the allowlist for a test config.
    fn list(c: &Config, text: &str) {
        write_list(&c.restartable, text);
    }
    fn write_list(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        // The real check refuses group/world-writable lists; don't depend on the runner's umask.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
    }
    fn plan(host: Host, steps: Vec<Step>) -> Plan {
        let p = Plan {
            id: "p1".into(),
            host,
            summary: "s".into(),
            steps,
            risk: Risk::Low,
            undo: String::new(),
        };
        wren_ops::validate(&p).unwrap()
    }
    fn req(p: &Plan) -> String {
        request(p, "a-1", false)
    }
    fn request(p: &Plan, id: &str, auto: bool) -> String {
        json!({"approval_id": id, "plan": p, "digest": wren_ops::digest(p), "auto": auto})
            .to_string()
    }
    fn reply(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }
    fn refused(v: &Value, what: &str) {
        assert_eq!(v["ok"], false, "{v}");
        assert_eq!(v["steps"], json!([]), "{v}");
        let e = v["error"].as_str().unwrap_or_default();
        assert!(e.contains(what), "{e:?} lacks {what:?}");
    }
    fn unit(u: &str) -> Step {
        Step::RestartUnit { unit: u.into() }
    }
    fn shell(c: &str) -> Step {
        Step::Shell { command: c.into() }
    }

    #[test]
    fn refuses_when_stopped() {
        let c = cfg("stopped");
        std::fs::write(&c.stop_flag, "").unwrap();
        let r = fake(|_| exit(0, ""));
        let v = reply(&handle_with(
            &req(&plan(Host::HomeServer, vec![Step::DiskUsage])),
            &c,
            &r,
        ));
        refused(&v, "emergency stop");
        assert!(r.calls.borrow().is_empty());
        assert!(!c.ledger.exists());
    }

    #[test]
    fn refuses_digest_mismatch() {
        let c = cfg("digest");
        let r = fake(|_| exit(0, ""));
        let p = plan(Host::HomeServer, vec![unit("jellyfin")]);
        let mut other = p.clone();
        other.steps = vec![unit("sonarr")];
        let bad = json!({"approval_id": "a-1", "plan": other, "digest": wren_ops::digest(&p), "auto": false});
        refused(&reply(&handle_with(&bad.to_string(), &c, &r)), "digest");
        refused(&reply(&handle_with("not json", &c, &r)), "JSON");
        // A hub too old to say whether the owner tapped.
        let mut old: Value = serde_json::from_str(&req(&p)).unwrap();
        old.as_object_mut().unwrap().remove("auto");
        refused(&reply(&handle_with(&old.to_string(), &c, &r)), "JSON");
        assert!(r.calls.borrow().is_empty());
    }

    #[test]
    fn refuses_replay() {
        let c = cfg("replay");
        let r = fake(|_| exit(0, "ok"));
        let q = req(&plan(Host::HomeServer, vec![Step::DiskUsage]));
        assert_eq!(reply(&handle_with(&q, &c, &r))["ok"], true);
        refused(&reply(&handle_with(&q, &c, &r)), "already");
        assert_eq!(r.calls.borrow().len(), 1);
        let ledger = std::fs::read_to_string(&c.ledger).unwrap();
        assert_eq!(ledger.lines().count(), 2, "{ledger}"); // started and result; the replay adds nothing
    }

    #[test]
    fn refuses_protected_even_if_signed() {
        let c = cfg("protected");
        let r = fake(|_| exit(0, ""));
        for p in [
            Plan {
                id: "p1".into(),
                host: Host::HomeServer,
                summary: "s".into(),
                steps: vec![unit("example-fast-model.service")],
                risk: Risk::High,
                undo: String::new(),
            },
            Plan {
                id: "p2".into(),
                host: Host::MediaServer,
                summary: "s".into(),
                steps: vec![shell("nvidia-smi -r")],
                risk: Risk::High,
                undo: String::new(),
            },
        ] {
            refused(&reply(&handle_with(&req(&p), &c, &r)), "protected");
        }
        // Valid steps, but the risk is below the floor: not the validated form the hub signed.
        let mut low = plan(Host::HomeServer, vec![shell("ls")]);
        low.risk = Risk::Low;
        refused(&reply(&handle_with(&req(&low), &c, &r)), "validated");
        assert!(r.calls.borrow().is_empty());
    }

    #[test]
    fn runs_steps_in_order_and_stops_on_failure() {
        let c = cfg("order");
        let r = fake(|a| match a[0].as_str() {
            "/bin/sh" => exit(1, "boom"),
            _ => exit(0, "fine"),
        });
        let p = plan(
            Host::HomeServer,
            vec![Step::DiskUsage, shell("false"), unit("jellyfin")],
        );
        let v = reply(&handle_with(&req(&p), &c, &r));
        assert_eq!(v["ok"], false);
        assert_eq!(
            *r.calls.borrow(),
            [wren_ops::argv(&p.steps[0]), wren_ops::argv(&p.steps[1])]
        );
        let steps = v["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(
            steps[0],
            json!({"text": "df -h", "exit": 0, "output": "fine", "truncated": false, "timed_out": false})
        );
        assert_eq!(steps[1]["text"], "false");
        assert_eq!(steps[1]["exit"], 1);
        assert_eq!(steps[1]["output"], "boom");
    }

    #[test]
    fn stop_flag_mid_plan_stops() {
        let c = cfg("midstop");
        let flag = c.stop_flag.clone();
        let r = fake(move |_| {
            std::fs::write(&flag, "").unwrap();
            exit(0, "")
        });
        let p = plan(Host::HomeServer, vec![Step::DiskUsage, unit("jellyfin")]);
        let v = reply(&handle_with(&req(&p), &c, &r));
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "emergency stop");
        assert_eq!(v["steps"].as_array().unwrap().len(), 1);
        assert_eq!(r.calls.borrow().len(), 1);
    }

    #[test]
    fn container_id_prefix_resolved_and_checked() {
        let id = "abc123".to_string() + &"0".repeat(58);
        let inspect = |t: &str| {
            [
                "docker",
                "inspect",
                "--type",
                "container",
                "--format",
                "{{.Name}}|{{.Id}}",
                "--",
                t,
            ]
            .map(String::from)
            .to_vec()
        };
        // A prefix of a protected container is refused, and nothing is restarted.
        let c = cfg("prefix-bad");
        let bad = format!("/example-fast-model|{id}\n");
        let r = fake(|a| exit(0, if a[1] == "inspect" { &bad } else { "" }));
        let p = plan(
            Host::HomeServer,
            vec![Step::RestartContainer {
                name: "abc12".into(),
            }],
        );
        let v = reply(&handle_with(&req(&p), &c, &r));
        assert_eq!(v["ok"], false);
        assert!(v["error"].as_str().unwrap().contains("protected"), "{v}");
        assert_eq!(*r.calls.borrow(), [inspect("abc12")]);
        // An allowed container runs on its full id; the card text stays what the owner saw.
        let c = cfg("prefix-ok");
        let good = format!("/jellyfin|{id}\n");
        let r = fake(|a| exit(0, if a[1] == "inspect" { &good } else { "line" }));
        let p = plan(
            Host::HomeServer,
            vec![Step::Logs {
                target: "abc12".into(),
                lines: 5,
            }],
        );
        let v = reply(&handle_with(&req(&p), &c, &r));
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["steps"][0]["text"], "docker logs --tail 5 -- abc12");
        assert_eq!(
            r.calls.borrow()[1],
            ["docker", "logs", "--tail", "5", "--", &id]
        );
        // Not found, or output that is not exactly one `/name|<64 hex>` line: refused.
        for (code, out) in [
            (1, "Error: No such container: abc12"),
            (0, "/jellyfin|xyz\n"),
            (0, &*format!("/jellyfin|{id}\n/sonarr|{id}\n")),
        ] {
            let c = cfg("prefix-missing");
            let r = fake(|_| exit(code, out));
            let v = reply(&handle_with(&req(&p), &c, &r));
            assert_eq!(v["ok"], false, "{out}");
            let lookups = if code == 0 { 1 } else { 2 }; // not found: similar names too
            assert_eq!(r.calls.borrow().len(), lookups, "{out}");
        }
    }

    /// `systemctl show` output for a plain unit with no aliases or dependants.
    fn show(id: &str) -> String {
        format!("Id={id}\nNames={id}\nLoadState=loaded\nConsistsOf=\nBoundBy=\nRequiredBy=\n")
    }
    fn is_show(a: &[String]) -> bool {
        a.iter().any(|x| x == "show" || x.contains("'show'"))
    }

    #[test]
    fn media_server_steps_go_through_ssh_sudo_and_timeout() {
        let mut c = cfg("media");
        c.step_timeout = Duration::from_secs(300);
        c.plan_timeout = Duration::from_secs(1200);
        let r = fake(|a| {
            exit(
                0,
                &if is_show(a) {
                    show("jellyfin.service")
                } else {
                    String::new()
                },
            )
        });
        let p = plan(
            Host::MediaServer,
            vec![unit("jellyfin"), shell("echo 'hi' $HOME")],
        );
        assert_eq!(reply(&handle_with(&req(&p), &c, &r))["ok"], true);
        let lookup = "sudo -n -- timeout -k 5 25 'systemctl' 'show' '-p' 'Id' '-p' 'Names' '-p' \
                      'LoadState' '-p' 'ConsistsOf' '-p' 'BoundBy' '-p' 'RequiredBy' '-p' 'PropagatesStopTo' '-p' 'UpheldBy' '-p' 'Requires' '-p' 'BindsTo' '-p' \
                      'Wants' '-p' 'Upholds' '-p' 'Requisite' '-p' 'Conflicts' '-p' 'ConflictedBy' '--' 'jellyfin'";
        assert_eq!(
            *r.calls.borrow(),
            [
                vec!["ssh", "-o", "LogLevel=QUIET", "media", lookup],
                vec![
                    "ssh",
                    "media",
                    "sudo -n -- timeout -k 5 295 'systemctl' 'restart' '--' 'jellyfin.service'"
                ],
                vec![
                    "ssh",
                    "media",
                    r#"sudo -n -- timeout -k 5 295 '/bin/sh' '-c' 'echo '\''hi'\'' $HOME'"#
                ],
            ]
        );
    }

    #[test]
    fn unit_alias_and_propagation_refused() {
        // A fake host: `systemctl show <u>` answers from `units`; any other unit is dangling.
        let run = |name: &str, units: &[(&str, String)], restart: bool| {
            let c = cfg("units");
            list(
                &c,
                "[home-server]\nfoo\njellyfin\nnope\nrouter.service\ndocker\njournald\nwren-execd\nsockets\nx\nx.socket\nmulti-user.target\n",
            );
            let units: HashMap<String, String> = units
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect();
            let r = fake(move |a| {
                if !is_show(a) {
                    return exit(0, "");
                }
                let u = a.last().unwrap();
                let out = units
                    .get(u)
                    .cloned()
                    .unwrap_or_else(|| format!("Id={u}\nNames={u}\nLoadState=not-found\n"));
                exit(0, &out)
            });
            let step = if restart {
                unit(name)
            } else {
                Step::Logs {
                    target: name.into(),
                    lines: 5,
                }
            };
            let v = reply(&handle_with(
                &req(&plan(Host::HomeServer, vec![step])),
                &c,
                &r,
            ));
            let calls = r.calls.borrow().clone();
            (v, calls)
        };
        let refused_with = |(v, calls): (Value, Vec<Vec<String>>), what: &str| {
            assert_eq!(v["ok"], false, "{v}");
            assert!(v["error"].as_str().unwrap().contains(what), "{v}");
            assert!(
                calls.iter().all(|c| is_show(c)),
                "only lookups ran: {calls:?}"
            );
            calls
        };
        let loaded =
            |id: &str, extra: &str| format!("Id={id}\nNames={id}\nLoadState=loaded\n{extra}");

        // An alias of a protected unit: refused for restart and for logs.
        let alias = [(
            "router.service",
            "Id=example-model-router.service\nNames=example-model-router.service router.service\nLoadState=loaded\n".to_string(),
        )];
        refused_with(run("router.service", &alias, true), "protected");
        refused_with(run("router.service", &alias, false), "protected");
        // One hop, and two hops: foo -> bar -> example-dev-model.
        let one = [(
            "foo.service",
            loaded("foo.service", "ConsistsOf=example-dev-model.service\n"),
        )];
        refused_with(run("foo.service", &one, true), "protected");
        let two = [
            (
                "foo.service",
                loaded("foo.service", "ConsistsOf=bar.service\n"),
            ),
            (
                "bar.service",
                loaded("bar.service", "ConsistsOf=example-dev-model.service\n"),
            ),
            (
                "example-dev-model.service",
                loaded("example-dev-model.service", ""),
            ),
        ];
        let calls = refused_with(run("foo.service", &two, true), "example-dev-model.service");
        assert!(calls.iter().any(|c| c.last().unwrap() == "bar.service"));
        // PropagatesStopTo counts too.
        let stop = [
            (
                "foo.service",
                loaded(
                    "foo.service",
                    "PropagatesStopTo=example-gpu-curfew.service\n",
                ),
            ),
            (
                "example-gpu-curfew.service",
                loaded("example-gpu-curfew.service", ""),
            ),
        ];
        refused_with(run("foo.service", &stop, true), "protected");
        // Too many units reached (all dangling, still counted).
        let many: Vec<String> = (0..70).map(|i| format!("u{i}.service")).collect();
        let wide = [(
            "foo.service",
            loaded("foo.service", &format!("RequiredBy={}\n", many.join(" "))),
        )];
        let calls = refused_with(run("foo.service", &wide, true), "too many units");
        assert_eq!(calls.len(), 1 + 64, "the walk stops at the cap");
        // A reached unit whose lookup fails (not merely not-found): refused.
        let broken = [
            (
                "foo.service",
                loaded("foo.service", "BoundBy=bar.service\n"),
            ),
            (
                "bar.service",
                "Id=bar.service\nLoadState=error\n".to_string(),
            ),
        ];
        refused_with(run("foo.service", &broken, true), "lookup failed");
        // A dangling reference to an ordinary unit is fine.
        let dangling = [(
            "foo.service",
            loaded("foo.service", "UpheldBy=gone.service\n"),
        )];
        assert_eq!(run("foo.service", &dangling, true).0["ok"], true);

        // Start-side and conflict effects: checked on every unit reached, never walked.
        let wants = [(
            "jellyfin.service",
            loaded("jellyfin.service", "Wants=example-fast-model.service\n"),
        )];
        refused_with(
            run("jellyfin.service", &wants, true),
            "restart would start protected unit example-fast-model.service",
        );
        let conflicts = [(
            "foo.service",
            loaded("foo.service", "Conflicts=docker.service\n"),
        )];
        refused_with(
            run("foo.service", &conflicts, true),
            "restart would stop docker.service",
        );
        let deep = [
            (
                "foo.service",
                loaded("foo.service", "ConsistsOf=bar.service\n"),
            ),
            (
                "bar.service",
                loaded("bar.service", "ConflictedBy=example-gpu-curfew.service\n"),
            ),
        ];
        refused_with(
            run("foo.service", &deep, true),
            "restart would stop example-gpu-curfew.service",
        );
        let target = [(
            "foo.service",
            loaded(
                "foo.service",
                "Wants=network-online.target\nRequires=sysinit.target\n",
            ),
        )];
        assert_eq!(run("foo.service", &target, true).0["ok"], true);
        // A not-found unit's own edges are still followed.
        let ghost = [
            ("foo.service", loaded("foo.service", "BoundBy=ghost.service\n")),
            ("ghost.service", "Id=ghost.service\nNames=ghost.service\nLoadState=not-found\nConsistsOf=example-dev-model.service\n".to_string()),
            ("example-dev-model.service", "Id=x.service\nLoadState=not-found\n".to_string()),
        ];
        let calls = refused_with(
            run("foo.service", &ghost, true),
            "example-dev-model.service",
        );
        assert!(
            calls
                .iter()
                .any(|c| c.last().unwrap() == "example-dev-model.service")
        );

        // Not found, core units, and unit types that are never restarted.
        refused_with(run("nope.service", &[], true), "not found");
        refused_with(
            run("x.service", &[("x.service", String::new())], true),
            "not found",
        );
        refused_with(
            run("docker", &[("docker", show("docker.service"))], true),
            "core",
        );
        refused_with(
            run(
                "journald",
                &[("journald", show("systemd-journald.service"))],
                true,
            ),
            "core",
        );
        refused_with(
            run(
                "wren-execd.service",
                &[("wren-execd.service", show("wren-execd.service"))],
                true,
            ),
            "core",
        );
        refused_with(
            run("sockets", &[("sockets", show("docker.socket"))], true),
            ".socket",
        );
        refused_with(
            run("x.socket", &[("x.socket", show("x.socket"))], true),
            ".socket",
        );
        refused_with(
            run(
                "multi-user.target",
                &[("multi-user.target", show("multi-user.target"))],
                true,
            ),
            ".target",
        );
        let dep = [(
            "foo.service",
            loaded("foo.service", "RequiredBy=docker.socket\n"),
        )];
        refused_with(run("foo.service", &dep, true), "core");

        // Logs of a core unit are fine.
        let (v, _) = run(
            "docker.service",
            &[("docker.service", show("docker.service"))],
            false,
        );
        assert_eq!(v["ok"], true, "{v}");
        // Allowed: the step acts on the resolved Id, and the text stays what the card showed.
        let (v, calls) = run("jellyfin", &[("jellyfin", show("jellyfin.service"))], true);
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["steps"][0]["text"], "systemctl restart -- jellyfin");
        assert_eq!(calls[1], ["systemctl", "restart", "--", "jellyfin.service"]);
        let (v, calls) = run(
            "jf.service",
            &[("jf.service", show("jellyfin.service"))],
            false,
        );
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(
            calls[1],
            [
                "journalctl",
                "-u",
                "jellyfin.service",
                "-n",
                "5",
                "--no-pager"
            ]
        );
    }

    /// Runs one step on a fake host whose `systemctl show <u>` answers from `shows`
    /// (and docker inspect with `inspect`); returns the reply and the calls made.
    fn exec(
        c: &Config,
        host: Host,
        step: Step,
        shows: &[(&str, String)],
        inspect: &str,
    ) -> (Value, Vec<Vec<String>>) {
        exec_as(c, host, step, shows, inspect, false)
    }
    fn exec_as(
        c: &Config,
        host: Host,
        step: Step,
        shows: &[(&str, String)],
        inspect: &str,
        auto: bool,
    ) -> (Value, Vec<Vec<String>>) {
        let shows: HashMap<String, String> = shows
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        let inspect = inspect.to_string();
        let r = fake(move |a| {
            if a.iter().any(|x| x.contains("inspect")) {
                return exit(0, &inspect);
            }
            if !is_show(a) {
                return exit(0, "");
            }
            let u = a
                .last()
                .unwrap()
                .split_whitespace()
                .last()
                .unwrap()
                .trim_matches('\'');
            let hit = shows.get(u).or_else(|| shows.get(&format!("{u}.service")));
            exit(0, hit.map_or("LoadState=not-found\n", |s| s))
        });
        let _ = std::fs::remove_file(&c.ledger); // each call is a fresh approval
        let q = request(&plan(host, vec![step]), "a-1", auto);
        let v = reply(&handle_with(&q, c, &r));
        let calls = r.calls.borrow().clone();
        (v, calls)
    }
    fn ran(calls: &[Vec<String>], verb: &str) -> bool {
        calls.iter().any(|c| c.iter().any(|x| x.contains(verb)))
    }

    #[test]
    fn unlisted_unit_refused() {
        let c = cfg("unlisted");
        let shows = [("sonarr.service", show("sonarr.service"))];
        let (v, calls) = exec_as(&c, Host::HomeServer, unit("sonarr"), &shows, "", true);
        assert_eq!(v["ok"], false, "{v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap()
                .contains("unit sonarr is not on the restartable list for home-server"),
            "{v}"
        );
        assert!(!ran(&calls, "restart"));
        // Logs are unaffected by the list.
        let step = Step::Logs {
            target: "sonarr.service".into(),
            lines: 5,
        };
        assert_eq!(exec(&c, Host::HomeServer, step, &shows, "").0["ok"], true);
    }

    #[test]
    fn listed_unit_allowed_and_still_walked() {
        let c = cfg("listed");
        let ok = [("jellyfin.service", show("jellyfin.service"))];
        let (v, calls) = exec(&c, Host::HomeServer, unit("jellyfin"), &ok, "");
        assert_eq!(v["ok"], true, "{v}");
        assert!(ran(&calls, "restart"));
        let bad = [(
            "jellyfin.service",
            "Id=jellyfin.service\nNames=jellyfin.service\nLoadState=loaded\nConsistsOf=example-dev-model.service\n"
                .to_string(),
        )];
        let (v, calls) = exec(&c, Host::HomeServer, unit("jellyfin"), &bad, "");
        assert_eq!(v["ok"], false, "{v}");
        assert!(v["error"].as_str().unwrap().contains("protected"), "{v}");
        assert!(!ran(&calls, "restart"));
    }

    #[test]
    fn alias_allowed_by_resolved_id() {
        let c = cfg("alias-ok");
        list(&c, "[home-server]\nreal.service\n");
        let shows = [(
            "nick.service",
            "Id=real.service\nNames=real.service nick.service\nLoadState=loaded\n".to_string(),
        )];
        let (v, calls) = exec(&c, Host::HomeServer, unit("nick.service"), &shows, "");
        assert_eq!(v["ok"], true, "{v}");
        assert!(ran(&calls, "restart"));
        // Listed under the alias only: the requested name counts too.
        list(&c, "[home-server]\nnick\n");
        let (v, _) = exec(&c, Host::HomeServer, unit("nick.service"), &shows, "");
        assert_eq!(v["ok"], true, "{v}");
    }

    fn restart(n: &str) -> Step {
        Step::RestartContainer { name: n.into() }
    }
    /// Runs one plan as `auto` or owner-approved, under its own approval id.
    fn go(c: &Config, r: &dyn Runner, host: Host, steps: Vec<Step>, id: &str, auto: bool) -> Value {
        let mut p = plan(host, steps);
        p.id = id.into();
        reply(&handle_with(&request(&p, id, auto), c, r))
    }
    const CID: &str = "abc1230000000000000000000000000000000000000000000000000000000000";

    /// Answers for one container named `n`, in compose project `project`.
    fn docker(n: &str, project: &str, a: &[String]) -> Run {
        let has = |x: &str| ran(&[a.to_vec()], x);
        let labels = json!({"com.docker.compose.project": project});
        match has("inspect") {
            true if has("{{.Name}}") => exit(0, &format!("/{n}|{CID}\n")),
            true => exit(0, &json!({ "labels": labels }).to_string()),
            false => exit(0, ""),
        }
    }

    #[test]
    fn auto_container_restart_decided_by_resolved_name() {
        let c = cfg("auto-container");
        std::fs::remove_file(&c.restartable).unwrap(); // containers need no list
        let named = |n: &'static str| fake(move |a| docker(n, "media", a));
        let r = named("radarr");
        let v = go(&c, &r, Host::HomeServer, vec![restart("abc12")], "r1", true);
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(
            r.calls.borrow().last().unwrap()[..],
            ["docker", "restart", "--", CID]
        );

        // An innocent id prefix of a database: the whole plan waits, and nothing at all ran.
        let r = named("immich_postgres");
        let steps = || vec![Step::DiskUsage, restart("abc12")];
        let v = go(&c, &r, Host::HomeServer, steps(), "r2", true);
        refused(&v, "immich_postgres");
        assert_eq!(v["needs_owner"], true);
        assert!(!ran(&r.calls.borrow(), "restart") && !ran(&r.calls.borrow(), "df"));
        // The same approval id then runs with the owner's tap, once.
        let v = go(&c, &r, Host::HomeServer, steps(), "r2", false);
        assert_eq!(v["ok"], true, "{v}");
        let v = go(&c, &r, Host::HomeServer, steps(), "r2", false);
        refused(&v, "already");
        assert_eq!(v["needs_owner"], Value::Null);

        // A plain container name inside a tap project.
        let r = fake(|a| docker("server", "nextcloud", a));
        let v = go(
            &c,
            &r,
            Host::HomeServer,
            vec![restart("server")],
            "r6",
            true,
        );
        assert_eq!(v["needs_owner"], true, "{v}");
        assert!(!ran(&r.calls.borrow(), "restart"));

        // The owner's additions, per host; a damaged or unreadable list asks for everything.
        write_list(&c.tap, "[media-server]\nRadarr\n");
        let r = named("radarr");
        let v = go(
            &c,
            &r,
            Host::MediaServer,
            vec![restart("radarr")],
            "r3",
            true,
        );
        assert_eq!(v["needs_owner"], true, "{v}");
        let v = go(
            &c,
            &r,
            Host::HomeServer,
            vec![restart("radarr")],
            "r4",
            true,
        );
        assert_eq!(v["ok"], true, "{v}");
        for bad in ["[home-server]\nson*\n", "[oops]\nsonarr\n", "sonarr\n"] {
            write_list(&c.tap, bad);
            let v = go(
                &c,
                &r,
                Host::HomeServer,
                vec![restart("radarr")],
                "r5",
                true,
            );
            assert_eq!(v["needs_owner"], true, "{bad:?} {v}");
        }
    }

    #[test]
    fn auto_flag_never_carries_an_owner_only_step() {
        let c = cfg("auto-shell");
        let r = fake(|_| exit(0, ""));
        for cmd in ["rm -rf /srv/x", "df -h; id", "apt upgrade", "reboot"] {
            let steps = vec![shell("df -h"), shell(cmd)];
            let v = go(&c, &r, Host::HomeServer, steps, "s1", true);
            refused(&v, "not routine");
            assert_eq!(v["needs_owner"], true, "{cmd}");
        }
        assert!(r.calls.borrow().is_empty());
        assert!(!c.ledger.exists());
        // A unit off the list is the owner's to restart.
        let shows = show("sonarr.service");
        let r = fake(move |_| exit(0, &shows));
        let v = go(&c, &r, Host::HomeServer, vec![unit("sonarr")], "s2", true);
        refused(&v, "restartable list");
        assert_eq!(v["needs_owner"], true);
        let shows = show("sonarr.service");
        let r = fake(move |_| exit(0, &shows));
        let v = go(&c, &r, Host::HomeServer, vec![unit("sonarr")], "s2", false);
        assert_eq!(v["ok"], true, "{v}");
    }

    #[test]
    fn fourth_auto_attempt_in_a_day_needs_the_owner() {
        let c = cfg("cap");
        let r = fake(|a| docker("sonarr", "media", a));
        let once =
            |id: &str, name: &str, host, auto| go(&c, &r, host, vec![restart(name)], id, auto);
        for (id, name) in [("c1", "sonarr"), ("c2", "abc12"), ("c3", "sonarr")] {
            assert_eq!(once(id, name, Host::HomeServer, true)["ok"], true, "{id}");
        }
        let v = once("c4", "abc1", Host::HomeServer, true);
        refused(&v, "3 automatic");
        assert_eq!(v["needs_owner"], true);
        assert_eq!(once("c5", "sonarr", Host::MediaServer, true)["ok"], true);
        assert_eq!(once("c4", "abc1", Host::HomeServer, false)["ok"], true);
        // Too many in one plan count too; attempts older than a day do not.
        let three = vec![restart("sonarr"); 3];
        let v = go(&c, &r, Host::MediaServer, three, "c6", true);
        assert_eq!(v["needs_owner"], true, "{v}");
        let year = now()[..4].to_string();
        let old = std::fs::read_to_string(&c.ledger).unwrap();
        std::fs::write(&c.ledger, old.replace(&format!("\"{year}-"), "\"2020-")).unwrap();
        assert_eq!(once("c7", "sonarr", Host::HomeServer, true)["ok"], true);

        // A torn line: the next one starts afresh, and what can't be counted asks the owner.
        let torn = r#"{"approval_id":"x","targets":["home-server/container/son"#;
        let text = std::fs::read_to_string(&c.ledger).unwrap();
        std::fs::write(&c.ledger, format!("{text}{torn}")).unwrap();
        let v = once("c8", "sonarr", Host::HomeServer, true);
        assert!(v["error"].as_str().unwrap().contains("damaged"), "{v}");
        assert_eq!(v["needs_owner"], true);
        let v = go(&c, &r, Host::HomeServer, vec![Step::DiskUsage], "c9", true);
        assert_eq!(v["ok"], true, "reading needs no count: {v}");
        let text = std::fs::read_to_string(&c.ledger).unwrap();
        assert!(text.contains(&format!("{torn}\n{{")), "{text}");
    }

    #[test]
    fn hello_and_replies_carry_the_protocol_version() {
        let c = cfg("hello");
        let r = fake(|_| exit(0, ""));
        let v = reply(&handle_with(r#"{"hello":true}"#, &c, &r));
        assert_eq!(v, json!({"ok": true, "proto": wren_ops::PROTO}));
        assert!(!c.ledger.exists());
        for steps in [vec![Step::DiskUsage], vec![shell("reboot")]] {
            let v = go(&c, &r, Host::HomeServer, steps, "h1", true);
            assert_eq!(v["proto"], wren_ops::PROTO, "{v}");
        }
        let v = reply(&handle_with("nonsense", &c, &r));
        assert_eq!(v["proto"], wren_ops::PROTO);
    }

    #[test]
    fn auto_reads_are_short_and_no_match_is_fine() {
        let mut c = cfg("reads");
        c.step_timeout = Duration::from_secs(300);
        struct Grep(RefCell<Vec<Duration>>, &'static str);
        impl Runner for Grep {
            fn run(&self, _: &[String], limit: Duration) -> Run {
                self.0.borrow_mut().push(limit);
                exit(1, self.1)
            }
        }
        let cmd = || vec![shell("docker ps -a | grep seerr")];
        let r = Grep(RefCell::default(), "");
        let v = go(&c, &r, Host::HomeServer, cmd(), "g1", true);
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["steps"][0]["output"], "(no match)");
        assert_eq!(r.0.borrow()[0], Duration::from_secs(30));
        let v = go(&c, &r, Host::HomeServer, cmd(), "g2", false);
        assert_eq!(v["ok"], true, "{v}");
        assert!(
            r.0.borrow()[1] > Duration::from_secs(200),
            "the owner's tap"
        );
        let r = Grep(RefCell::default(), "docker: cannot connect");
        assert_eq!(go(&c, &r, Host::HomeServer, cmd(), "g3", true)["ok"], false);
        let r = Grep(RefCell::default(), "");
        let v = go(&c, &r, Host::HomeServer, vec![shell("df -h")], "g4", true);
        assert_eq!(v["ok"], false);
    }

    #[test]
    fn unknown_container_lists_similar_names() {
        let c = cfg("similar");
        let r = fake(|a| match ran(&[a.to_vec()], "inspect") {
            true => exit(1, "Error: No such container"),
            false => exit(0, "jellyseerr\nsonarr\nJellyfin\nbad name\n"),
        });
        let v = go(&c, &r, Host::MediaServer, vec![restart("seer")], "n1", true);
        let e = v["error"].as_str().unwrap();
        assert!(e.contains("seer: not found on media-server"), "{e}");
        assert!(e.ends_with("similar names there: jellyseerr"), "{e}");
        assert_eq!(overlap("seer", "Jellyseerr"), 4);
        assert_eq!(overlap("", "x"), 0);
    }

    /// A fake docker host with one compose service, `sonarr`, whose new image may be bad.
    struct Compose {
        labels: Value,
        stat: &'static str,
        net: String,
        new_health: &'static str,
        pull_ok: bool,
        pulled: char,
        /// `find`'s line for `.env`, and the healthcheck's start period in ns.
        env: &'static str,
        start_period: u64,
        /// What `wren-rollback:sonarr` is.
        kept: RefCell<Option<String>>,
        /// (image the tag points at, image the container runs)
        state: RefCell<(char, char)>,
        calls: RefCell<Vec<String>>,
    }
    fn image(c: char) -> String {
        format!("sha256:{}", c.to_string().repeat(64))
    }
    impl Compose {
        fn new() -> Self {
            Compose {
                labels: json!({
                    "com.docker.compose.project": "media",
                    "com.docker.compose.service": "sonarr",
                    "com.docker.compose.oneoff": "False",
                    "com.docker.compose.project.working_dir": "/opt/media",
                    "com.docker.compose.project.config_files": "/opt/media/a.yml,/opt/media/b.yml",
                    "com.docker.compose.project.environment_file": "/opt/media/.env",
                }),
                stat: "0 0 755 directory",
                net: "bridge".into(),
                new_health: "healthy",
                pull_ok: true,
                pulled: 'b',
                env: "",
                start_period: 0,
                kept: RefCell::new(None),
                state: RefCell::new(('a', 'a')),
                calls: RefCell::new(vec![]),
            }
        }
        fn called(&self, what: &str) -> usize {
            self.calls
                .borrow()
                .iter()
                .filter(|c| c.contains(what))
                .count()
        }
    }
    impl Runner for Compose {
        fn run(&self, argv: &[String], _: Duration) -> Run {
            // The media server's steps arrive as one quoted string; names here need no quotes.
            let line = argv.join(" ").replace('\'', "");
            self.calls.borrow_mut().push(line.clone());
            let mut s = self.state.borrow_mut();
            let has = |x: &str| line.contains(x);
            let out = if has("{{.Name}}") {
                format!("/sonarr|{CID}\n")
            } else if has("docker image inspect") {
                match &*self.kept.borrow() {
                    Some(id) => format!("{id}\n"),
                    None => return exit(1, "No such image"),
                }
            } else if has("find ") {
                self.env.to_string()
            } else if has("NetworkMode") {
                format!("{}\n", self.net)
            } else if has("inspect") {
                let health = if s.1 == 'b' { self.new_health } else { "" };
                json!({"image": image(s.1), "ref": "lscr.io/linuxserver/sonarr:latest",
                       "status": "running", "started": "t", "health": health, "labels": self.labels,
                       "start_period": self.start_period})
                .to_string()
            } else if has("docker ps") {
                format!("{CID}\n")
            } else if has("stat -c") {
                let n = line.split(" -- ").last().unwrap().split(' ').count();
                format!("{}\n", self.stat).repeat(n)
            } else if has(" pull --quiet ") {
                if !self.pull_ok {
                    return exit(1, "no such host");
                }
                s.0 = self.pulled;
                String::new()
            } else if has("docker tag") && has("sonarr:latest") {
                s.0 = 'a';
                String::new()
            } else if has(" up -d ") {
                s.1 = s.0;
                String::new()
            } else {
                assert!(has("docker tag"), "unexpected: {line}");
                if !has("wren-rollback-previous") {
                    let id = line.split("sha256:").nth(1).unwrap();
                    *self.kept.borrow_mut() = Some(format!("sha256:{}", &id[..64]));
                }
                String::new()
            };
            exit(0, &out)
        }
    }
    fn update(c: &Config, r: &Compose, host: Host, auto: bool) -> Value {
        let _ = std::fs::remove_file(&c.ledger);
        let s = Step::UpdateContainer {
            name: "sonarr".into(),
        };
        go(c, r, host, vec![s], "u1", auto)
    }

    #[test]
    fn update_pulls_recreates_and_verifies() {
        let c = cfg("update");
        let r = Compose::new();
        let v = update(&c, &r, Host::HomeServer, true);
        assert_eq!(v["ok"], true, "{v}");
        let s = &v["steps"][0];
        assert!(
            s["text"]
                .as_str()
                .unwrap()
                .starts_with("update container sonarr")
        );
        assert!(s["output"].as_str().unwrap().contains("is updated"), "{v}");
        let base = "docker compose -p media --project-directory /opt/media -f /opt/media/a.yml \
                    -f /opt/media/b.yml --env-file /opt/media/.env";
        let calls = r.calls.borrow().clone();
        let acts: Vec<&String> = calls
            .iter()
            .filter(|c| c.starts_with("docker tag") || c.starts_with("docker compose"))
            .collect();
        assert_eq!(
            acts,
            [
                &format!("{base} pull --quiet sonarr"),
                &format!("{base} up -d --no-deps --no-build --pull never sonarr"),
                &format!("docker tag {} wren-rollback:sonarr", image('a')),
            ]
        );

        // Nothing new: the kept image stays. Another new one: both are kept.
        let mut r = Compose::new();
        r.pulled = 'a';
        r.kept = RefCell::new(Some(image('c')));
        let v = update(&c, &r, Host::HomeServer, true);
        let out = v["steps"][0]["output"].as_str().unwrap();
        assert!(out.contains("already up to date"), "{out}");
        assert_eq!(r.called("docker tag"), 0);
        r.pulled = 'b';
        assert_eq!(update(&c, &r, Host::HomeServer, true)["ok"], true);
        assert_eq!(
            r.called("docker tag wren-rollback:sonarr wren-rollback-previous:sonarr"),
            1
        );
        assert_eq!(*r.kept.borrow(), Some(image('a')));

        // The same through ssh and sudo.
        let r = Compose::new();
        let v = update(&c, &r, Host::MediaServer, true);
        assert_eq!(v["ok"], true, "{v}");
        assert!(r.calls.borrow().iter().all(|c| c.starts_with("ssh ")));
        assert_eq!(
            r.called("sudo -n -- timeout -k 5 1 docker compose -p media"),
            2
        );
    }

    #[test]
    fn update_rolls_back_a_bad_image() {
        let c = cfg("rollback");
        let mut r = Compose::new();
        r.new_health = "unhealthy";
        let v = update(&c, &r, Host::HomeServer, true);
        assert_eq!(v["ok"], false, "{v}");
        assert_eq!(v["steps"][0]["exit"], 1);
        let out = v["steps"][0]["output"].as_str().unwrap();
        assert!(out.contains("the old image is back and running"), "{out}");
        assert_eq!(r.called(" up -d "), 2);
        assert_eq!(*r.state.borrow(), ('a', 'a'));

        // A healthcheck still starting gets its start period before anything is undone.
        let mut quick = cfg("starting");
        quick.verify_timeout = Duration::from_millis(50);
        let mut r = Compose::new();
        (r.new_health, r.start_period) = ("starting", 300_000_000);
        let t = Instant::now();
        let v = update(&quick, &r, Host::HomeServer, true);
        assert_eq!(v["ok"], false);
        assert!(
            t.elapsed() >= Duration::from_millis(350),
            "{:?}",
            t.elapsed()
        );

        let mut r = Compose::new();
        r.pull_ok = false;
        let v = update(&c, &r, Host::HomeServer, true);
        assert_eq!(v["ok"], false);
        let out = v["steps"][0]["output"].as_str().unwrap();
        assert!(out.contains("Nothing changed"), "{out}");
        assert_eq!(r.called(" up -d "), 0);
    }

    #[test]
    fn update_refuses_hostile_labels() {
        let c = cfg("labels");
        for (k, bad) in [
            ("project", ""),
            ("project", "--help"),
            ("project", "a b"),
            ("service", "x;reboot"),
            ("service", "-d"),
            ("service", "example-dev-model"),
            ("oneoff", "True"),
            ("project.working_dir", ""),
            ("project.working_dir", "opt/media"),
            ("project.working_dir", "/opt/../root"),
            ("project.config_files", ""),
            ("project.config_files", "/opt/media/a.yml,../x.yml"),
            ("project.config_files", "/opt/media/$(id).yml"),
            ("project.environment_file", "/opt/media/.env\n/etc/shadow"),
        ] {
            for auto in [true, false] {
                let mut r = Compose::new();
                r.labels[format!("com.docker.compose.{k}").as_str()] = json!(bad);
                let v = update(&c, &r, Host::HomeServer, auto);
                assert_eq!(v["ok"], false, "{k}={bad:?}");
                assert_eq!(v["needs_owner"], Value::Null, "{k}={bad:?} {v}");
                let acted = r.called("docker compose") + r.called("docker tag");
                assert_eq!(acted, 0, "{k}={bad:?}");
            }
        }
        // Not routine, but the owner may say yes: files others can change, a database's project.
        for stat in [
            "995 995 755 directory",
            "0 995 775 directory",
            "0 0 757 directory",
            "0 0 777 symbolic link",
        ] {
            let mut r = Compose::new();
            r.stat = stat;
            let v = update(&c, &r, Host::HomeServer, true);
            assert_eq!(v["needs_owner"], true, "{stat} {v}");
            assert_eq!(r.called("docker compose"), 0);
            let v = update(&c, &r, Host::HomeServer, false);
            assert_eq!(v["ok"], true, "{stat} {v}");
        }
        // The owner's uid on home-server is somebody else's on the media server.
        let mut r = Compose::new();
        r.stat = "1000 1000 775 directory";
        assert_eq!(update(&c, &r, Host::HomeServer, true)["ok"], true);
        let mut r = Compose::new();
        r.stat = "1000 1000 775 directory";
        let v = update(&c, &r, Host::MediaServer, true);
        assert_eq!(v["needs_owner"], true, "{v}");
        let mut named = cfg("media-trust"); // --media-trust-uid 1000 covers its group too
        named.media_trusted_ids = vec![1000];
        let v = update(&named, &r, Host::MediaServer, true);
        assert_eq!(v["ok"], true, "{v}");
        // `.env` counts even when no label names it.
        for (env, ok) in [
            ("1000 1000 600 f\n", true),
            ("995 995 644 f\n", false),
            ("0 0 777 l\n", false),
            ("0 0 666 f\n", false),
        ] {
            let mut r = Compose::new();
            r.env = env;
            let v = update(&c, &r, Host::HomeServer, true);
            assert_eq!(v["ok"], ok, "{env} {v}");
            assert_eq!(v["needs_owner"] == true, !ok, "{env} {v}");
        }
        let mut r = Compose::new();
        r.labels["com.docker.compose.project"] = json!("paperless");
        let v = update(&c, &r, Host::HomeServer, true);
        assert_eq!(v["needs_owner"], true, "{v}");
        // Others use its network: recreating it would cut them off.
        let mut r = Compose::new();
        r.net = format!("container:{CID}");
        let v = update(&c, &r, Host::HomeServer, true);
        assert!(v["error"].as_str().unwrap().contains("network"), "{v}");
        assert_eq!(r.called("docker compose"), 0);
    }

    #[test]
    fn missing_list_refuses_everything() {
        let c = cfg("nolist");
        std::fs::remove_file(&c.restartable).unwrap();
        let shows = [("jellyfin.service", show("jellyfin.service"))];
        let (v, calls) = exec_as(&c, Host::HomeServer, unit("jellyfin"), &shows, "", true);
        assert!(
            v["error"]
                .as_str()
                .unwrap()
                .contains("no restartable list at"),
            "{v}"
        );
        assert!(!ran(&calls, "restart"));
    }

    #[test]
    fn host_sections_are_separate() {
        let c = cfg("sections");
        list(
            &c,
            "# comment\n\n[home-server]\nonly-hp\nbad name!\n[media-server]\nonly-media\n[other]\nonly-hp\n",
        );
        let shows = [
            ("only-hp.service", show("only-hp.service")),
            ("only-media.service", show("only-media.service")),
        ];
        for (host, name, ok) in [
            (Host::HomeServer, "only-hp", true),
            (Host::HomeServer, "only-media", false),
            (Host::MediaServer, "only-media", true),
            (Host::MediaServer, "only-hp", false),
        ] {
            let v = exec_as(&c, host, unit(name), &shows, "", true).0;
            assert_eq!(v["ok"], ok, "{name} {v}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn group_writable_list_refused() {
        use std::os::unix::fs::PermissionsExt;
        let c = cfg("gw");
        let m = std::fs::Permissions::from_mode(0o664);
        std::fs::set_permissions(&c.restartable, m).unwrap();
        let shows = [("jellyfin.service", show("jellyfin.service"))];
        let (v, calls) = exec_as(&c, Host::HomeServer, unit("jellyfin"), &shows, "", true);
        assert!(
            v["error"]
                .as_str()
                .unwrap()
                .contains("root-owned and not writable by others"),
            "{v}"
        );
        assert!(!ran(&calls, "restart"));
    }

    #[test]
    fn plan_time_limit_stops_before_the_next_step() {
        let mut c = cfg("deadline");
        c.plan_timeout = Duration::from_millis(100);
        let limits = RefCell::new(vec![]);
        struct Slow<'a>(&'a RefCell<Vec<Duration>>);
        impl Runner for Slow<'_> {
            fn run(&self, _: &[String], limit: Duration) -> Run {
                self.0.borrow_mut().push(limit);
                std::thread::sleep(Duration::from_millis(150));
                exit(0, "")
            }
        }
        let p = plan(Host::HomeServer, vec![Step::DiskUsage, Step::DiskUsage]);
        let v = reply(&handle_with(&req(&p), &c, &Slow(&limits)));
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "plan time limit");
        assert_eq!(v["steps"].as_array().unwrap().len(), 1);
        let limits = limits.borrow();
        assert_eq!(limits.len(), 1);
        assert!(limits[0] <= Duration::from_millis(100), "{limits:?}");
    }

    #[test]
    fn only_the_allowed_peer() {
        assert!(peer_allowed(1001, 1001));
        assert!(!peer_allowed(1002, 1001));
        assert!(!peer_allowed(0, 1001));
    }

    #[test]
    fn shell_quote_survives_hostile_strings() {
        assert_eq!(shell_quote("abc"), "'abc'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("'; rm -rf / #"), r"''\''; rm -rf / #'");
        assert_eq!(shell_quote("$(x) `y`\nz"), "'$(x) `y`\nz'");
        #[cfg(unix)]
        for s in [
            "'; rm -rf / #",
            "$(touch /tmp/x)",
            "`id`",
            "a\nb",
            "'''",
            "\\'",
        ] {
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", &format!("printf %s {}", shell_quote(s))])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), s);
        }
    }

    #[cfg(unix)]
    #[test]
    fn output_is_capped_and_timeout_kills() {
        let mut c = cfg("capped");
        c.step_timeout = Duration::from_secs(4); // 1 s was too little on a busy machine
        let p = plan(
            Host::HomeServer,
            vec![shell("yes | head -c 100000"), shell("sleep 400")],
        );
        let t = std::time::Instant::now();
        let v = reply(&handle_with(&req(&p), &c, &System));
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
        assert_eq!(v["ok"], false);
        let s = &v["steps"];
        assert_eq!(s[0]["exit"], 0);
        assert_eq!(s[0]["truncated"], true);
        assert_eq!(s[0]["output"].as_str().unwrap().len(), OUTPUT_CAP);
        assert_eq!(s[1]["timed_out"], true);
        assert_eq!(s[1]["exit"], Value::Null);
    }

    fn read(p: &str) -> Step {
        Step::ReadFile {
            path: p.into(),
            from: 1,
            lines: 5,
        }
    }

    #[test]
    fn access_extended_read_keeps_secret_and_command_checks() {
        let c = cfg("access");
        let r = fake(|_| exit(0, "/etc/os-release\nNAME=Example"));
        let mut p = plan(Host::HomeServer, vec![read("/etc/os-release")]);
        p.id = "a1".into();
        let mut req: Value = serde_json::from_str(&request(&p, "a1", true)).unwrap();
        req["owner_read_grant"] = json!(true);
        let v = reply(&handle_with(&req.to_string(), &c, &r));
        assert_eq!(v["steps"][0]["output"], "NAME=Example", "{v}");
        p.id = "a2".into();
        p.steps = vec![shell("rm /tmp/x")];
        let mut req: Value = serde_json::from_str(&request(&p, "a2", true)).unwrap();
        req["owner_read_grant"] = json!(true);
        let v = reply(&handle_with(&req.to_string(), &c, &r));
        assert_ne!(v["ok"], true);
        assert_eq!(r.calls.borrow().len(), 1);
    }

    #[test]
    fn reading_needs_the_owners_permission() {
        let c = cfg("reading");
        let r = fake(|_| exit(0, "/etc/app.conf\nport=1\npassword=x\n"));
        let h = Host::HomeServer;
        let look = || vec![read("/etc/app.conf")];
        let v = go(&c, &r, h, look(), "r1", true);
        refused(&v, "needs the owner's permission");
        assert_eq!(v["needs_owner"], true);
        // Wren can't give it to itself.
        let ask = || vec![Step::AllowReading { minutes: 60 }];
        assert_eq!(go(&c, &r, h, ask(), "r2", true)["needs_owner"], true);
        assert!(r.calls.borrow().is_empty() && !c.ledger.exists());
        assert_eq!(go(&c, &r, h, ask(), "r3", false)["ok"], true);
        let v = go(&c, &r, h, look(), "r4", true);
        assert_eq!(v["steps"][0]["output"], "port=1\npassword=[hidden]", "{v}");
        // This machine only.
        let v = go(&c, &r, Host::MediaServer, look(), "r5", true);
        refused(&v, "needs the owner's permission");
        // Over.
        let l = std::fs::read_to_string(&c.ledger).unwrap();
        let old = l.replace(
            &format!("\"until\":\"{}", chrono::Utc::now().format("%Y")),
            "\"until\":\"2020",
        );
        assert_ne!(l, old);
        std::fs::write(&c.ledger, old).unwrap();
        refused(&go(&c, &r, h, look(), "r6", true), "permission");
    }

    #[test]
    fn a_link_to_a_secret_is_not_shown() {
        let c = cfg("link");
        for (out, want) in [
            ("/etc/shadow\nroot:x\n", "can't be opened"),
            ("root:x\n", "could not be checked"),
            ("/etc/a\n\0bin", "not a text file"),
        ] {
            let r = fake(move |_| exit(0, out));
            let _ = std::fs::remove_file(&c.ledger);
            let v = go(&c, &r, Host::HomeServer, vec![read("/etc/a")], "l1", false);
            let got = v["steps"][0]["output"].as_str().unwrap();
            assert!(got.contains(want) && !got.contains("root:x"), "{v}");
        }
    }

    #[test]
    fn saved_fix_runs_only_while_broken_and_as_approved() {
        let c = cfg("rule");
        let h = Host::HomeServer;
        let fix = || vec![shell("rm -f /run/x.lock"), unit("sonarr")];
        let rule = Step::AutoFix {
            target: "sonarr.service".into(),
            steps: fix(),
        };
        let mut all = fix();
        all.push(rule);
        let sick = std::cell::Cell::new(false);
        let r = fake(
            |a| match (is_show(a), a.iter().any(|x| x == "ActiveState")) {
                (_, true) if sick.get() => exit(0, "ActiveState=failed\nSubState=failed\n"),
                (_, true) => exit(0, "ActiveState=active\nSubState=running\nResult=success\n"),
                (true, _) => exit(0, &show("sonarr.service")),
                _ => exit(0, ""),
            },
        );
        assert_eq!(go(&c, &r, h, fix(), "f1", true)["needs_owner"], true);
        let rules = || reply(&handle_with(r#"{"rules":true}"#, &c, &r))["rules"].clone();
        assert_eq!(rules(), json!([]));
        assert_eq!(go(&c, &r, h, all, "f2", false)["ok"], true);
        assert_eq!(rules()[0]["target"], "sonarr.service");
        refused(&go(&c, &r, h, fix(), "f3", true), "not failing now");
        sick.set(true);
        for id in ["f4", "f5", "f6"] {
            let v = go(&c, &r, h, fix(), id, true);
            assert_eq!(v["ok"], true, "{v}");
        }
        refused(&go(&c, &r, h, fix(), "f7", true), "24 hours");
        // Other steps, or the same on the other machine, are not what was approved.
        let more = vec![shell("rm -rf /run/x.lock"), unit("sonarr")];
        assert_eq!(go(&c, &r, h, more, "f8", true)["needs_owner"], true);
        let v = go(&c, &r, Host::MediaServer, fix(), "f9", true);
        assert_eq!(v["needs_owner"], true);
        let q = r#"{"forget":{"host":"home-server","target":"sonarr.service"}}"#;
        assert_eq!(reply(&handle_with(q, &c, &r))["ok"], true);
        assert_eq!(rules(), json!([]));
        assert_eq!(go(&c, &r, h, fix(), "f10", true)["needs_owner"], true);
    }

    /// The owner approved the steps of a saved fix once, but nobody sees what a later run prints.
    #[test]
    fn a_saved_fix_does_not_show_secrets_either() {
        let c = cfg("rule-secrets");
        let fix = || {
            vec![
                shell("rm -f /run/x.lock"),
                shell("docker logs web | grep -o ........"),
                shell("docker logs web | awk 1"),
                shell("cut -c13- /etc/web.conf"),
                shell("cat /etc/web.conf"),
                unit("sonarr"),
            ]
        };
        let mut all = fix();
        all.push(Step::AutoFix {
            target: "sonarr.service".into(),
            steps: fix(),
        });
        let sick = std::cell::Cell::new(false);
        let r = fake(
            |a| match (is_show(a), a.iter().any(|x| x == "ActiveState")) {
                (_, true) if sick.get() => exit(0, "ActiveState=failed\nSubState=failed\n"),
                (_, true) => exit(0, "ActiveState=active\nSubState=running\nResult=success\n"),
                (true, _) => exit(0, &show("sonarr.service")),
                _ => exit(0, "DB_PASSWORD=hunter2"),
            },
        );
        assert_eq!(go(&c, &r, Host::HomeServer, all, "s1", false)["ok"], true);
        sick.set(true);
        r.calls.borrow_mut().clear();
        let v = go(&c, &r, Host::HomeServer, fix(), "s2", true);
        assert_eq!(v["ok"], true, "{v}");
        assert!(!v.to_string().contains("hunter2"), "{v}");
        // The log is read on its own, and its filter is a second command.
        let calls = r.calls.borrow();
        let ran = |c: &str| {
            calls
                .iter()
                .any(|a| a.last().is_some_and(|l| l.trim() == c))
        };
        assert!(
            ran("docker logs web") && ran("grep -o ........"),
            "{calls:?}"
        );
        assert!(!ran("docker logs web | grep -o ........"));
    }

    #[test]
    fn a_failed_look_does_not_stop_the_next() {
        let c = cfg("looks");
        // 4: no such unit. (3, a stopped one, is an answer rather than a failure.)
        let r = fake(|a| exit(if a[2].contains("status") { 4 } else { 0 }, "x"));
        let looks = || vec![shell("systemctl status x"), shell("df -h")];
        let v = go(&c, &r, Host::HomeServer, looks(), "k1", true);
        assert_eq!(
            (&v["ok"], v["steps"].as_array().unwrap().len()),
            (&json!(false), 2)
        );
        let v = go(&c, &r, Host::HomeServer, looks(), "k2", false);
        assert_eq!(
            v["steps"].as_array().unwrap().len(),
            1,
            "a tapped plan stops"
        );
    }

    #[test]
    fn a_failed_fix_saves_nothing() {
        let c = cfg("rule-fail");
        let r = fake(|_| exit(1, ""));
        let rule = Step::AutoFix {
            target: "x".into(),
            steps: vec![shell("true")],
        };
        let v = go(
            &c,
            &r,
            Host::HomeServer,
            vec![shell("false"), rule],
            "n1",
            false,
        );
        assert_eq!(v["ok"], false);
        assert!(
            !std::fs::read_to_string(&c.ledger)
                .unwrap()
                .contains("\"rule\"")
        );
    }

    /// The scripts themselves, on a real shell.
    #[cfg(target_os = "linux")]
    #[test]
    fn reading_scripts_work_and_report_the_real_path() {
        let d = cfg("real").ledger.with_file_name("");
        let d = std::fs::canonicalize(d).unwrap();
        let p = |n: &str| d.join(n).to_str().unwrap().to_string();
        std::fs::write(p("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::os::unix::fs::symlink(p("a.txt"), p("link")).unwrap();
        let run = |s: Step| {
            System
                .run(&wren_ops::argv(&s), Duration::from_secs(5))
                .output
        };
        let whole = format!("{}\none\ntwo\nthree\n", p("a.txt"));
        assert_eq!(run(read(&p("link"))), whole, "the link's target is named");
        let dir = d.to_str().unwrap().trim_end_matches('/').to_string();
        let out = run(Step::FindFiles {
            path: dir.clone(),
            name: "*.txt".into(),
        });
        assert_eq!(out, format!("{dir}\n./a.txt\n"));
        assert!(run(Step::ListDir { path: dir.clone() }).starts_with(&format!("{dir}\n")));
        assert!(
            !run(read(&dir)).starts_with('/'),
            "a directory is not a file"
        );
    }

    #[test]
    fn lines_and_search_see_only_what_is_shown() {
        let c = cfg("pick");
        let text = "/etc/a\none\nDB_PassWord=hunter2\ntoken:\n  hunter3\n\n  hunter4\nhunter\n";
        let r = fake(move |_| exit(0, text));
        let run = |s: Step, id: &str| {
            let v = go(&c, &r, Host::HomeServer, vec![s], id, false);
            v["steps"][0]["output"].as_str().unwrap().to_string()
        };
        let search = |p: &str| Step::SearchFile {
            path: "/etc/a".into(),
            pattern: p.into(),
        };
        assert_eq!(run(search("hunt"), "p1"), "7:hunter");
        assert_eq!(run(search("PassWord=h"), "p2"), "(nothing found)");
        assert_eq!(run(search("("), "p3"), "the pattern is not valid");
        // Starting below a name does not uncover its value.
        for (id, from) in [("p4", 4), ("p5", 6)] {
            let s = Step::ReadFile {
                path: "/etc/a".into(),
                from,
                lines: 1,
            };
            assert_eq!(run(s, id), "[hidden]");
        }
    }

    #[test]
    fn automatic_output_is_redacted_and_the_owners_is_not() {
        let c = cfg("redact");
        let r = fake(|_| exit(0, "up 3 days\nDB_PASSWORD=hunter2"));
        let step = || vec![shell("ps aux"), shell("docker logs web")];
        let v = go(&c, &r, Host::HomeServer, step(), "e1", true);
        for s in v["steps"].as_array().unwrap() {
            assert_eq!(s["output"], "up 3 days\nDB_PASSWORD=[hidden]", "{v}");
        }
        let v = go(&c, &r, Host::HomeServer, step(), "e2", false);
        assert_eq!(
            v["steps"][0]["output"], "up 3 days\nDB_PASSWORD=hunter2",
            "{v}"
        );
    }

    #[test]
    fn automatic_ping_of_a_dotted_name_needs_the_owner() {
        let c = cfg("ping");
        let r = fake(|_| exit(0, "ok"));
        let ping = || vec![shell("ping -c 1 a1b2.leak.example.com")];
        let v = go(&c, &r, Host::HomeServer, ping(), "p1", true);
        assert_eq!(v["needs_owner"], true, "{v}");
        assert!(r.calls.borrow().is_empty());
        assert_eq!(
            go(&c, &r, Host::HomeServer, ping(), "p2", false)["ok"],
            true
        );
        let v = go(
            &c,
            &r,
            Host::HomeServer,
            vec![shell("ping -c 1 10.0.0.1")],
            "p3",
            true,
        );
        assert_eq!(v["ok"], true, "{v}");
    }

    /// Filters see text whose secrets are hidden already, whatever they cut out or count.
    #[cfg(unix)]
    #[test]
    fn filters_cannot_get_at_a_secret() {
        let c = cfg("filters");
        let log = "printf 'start\\nDB_PASSWORD=hunter2\\nstop\\n'";
        let run = |f: &str| {
            read_logs(
                &format!("{log} |{f}"),
                Host::HomeServer,
                &c,
                &System,
                Duration::from_secs(5),
            )
        };
        for f in [
            "grep -o ........",
            "grep -oE =.+",
            "tail -c 14",
            "head -c 24",
            "grep hunter",
            "grep -c =h",
        ] {
            let out = run(f);
            assert!(
                !out.output.contains("hunt") && !out.output.contains("er2"),
                "{f}: {out:?}"
            );
        }
        assert_eq!(run("grep -c hunter").output.trim(), "0");
        assert_eq!(run("grep -c st").output.trim(), "2");
        let failed = read_logs(
            "echo gone >&2; false | grep x",
            Host::HomeServer,
            &c,
            &System,
            Duration::from_secs(5),
        );
        assert_eq!((failed.exit, failed.output.trim()), (Some(1), "gone"));
    }

    #[test]
    fn a_failed_log_source_fails_the_step() {
        let r = fake(|a| match a[2].starts_with("docker logs") {
            true => exit(1, "No such container: nosuch"),
            false => exit(1, ""),
        });
        for cmd in [
            "docker logs nosuch | grep timeout",
            "docker logs nosuch | grep -c timeout",
        ] {
            let v = go(
                &cfg("nosuch"),
                &r,
                Host::HomeServer,
                vec![shell(cmd)],
                "n1",
                true,
            );
            assert_eq!(v["ok"], false, "{v}");
            assert!(
                v["steps"][0]["output"]
                    .as_str()
                    .unwrap()
                    .contains("No such container")
            );
        }
    }

    #[test]
    fn a_count_of_nothing_after_a_repair_fails_the_plan() {
        let c = cfg("count");
        let r = fake(|a| {
            if a[2].contains("grep") {
                exit(1, "0")
            } else {
                exit(0, "x")
            }
        });
        let count = || shell("docker ps | grep -c web");
        let steps = vec![shell("systemctl daemon-reload"), count()];
        assert_eq!(
            go(&c, &r, Host::HomeServer, steps, "c1", false)["ok"],
            false
        );
        assert_eq!(
            go(&c, &r, Host::HomeServer, vec![count()], "c2", false)["ok"],
            true
        );
    }

    /// A container called "token-…" must stay visible to the monitor, state and all.
    #[test]
    fn automatic_tables_are_not_cut() {
        let row = "a1 img:1 \"run\" 2 days ago Restarting (1) 0.0.0.0:80->80/tcp token-refresher";
        let r = fake(move |_| exit(0, row));
        let v = go(
            &cfg("tables"),
            &r,
            Host::HomeServer,
            vec![shell("docker ps -a")],
            "t1",
            true,
        );
        assert_eq!(v["steps"][0]["output"], row, "{v}");
    }

    #[test]
    fn a_unit_still_down_after_a_repair_fails_the_plan() {
        let c = cfg("repair-check");
        let r = fake(|a| {
            exit(
                if a.iter().any(|x| x.contains("is-active")) {
                    3
                } else {
                    0
                },
                "x",
            )
        });
        let check = || shell("systemctl is-active jellyfin");
        let steps = vec![shell("systemctl daemon-reload"), check()];
        let v = go(&c, &r, Host::HomeServer, steps, "r1", false);
        assert_eq!(v["ok"], false, "{v}");
        let v = go(&c, &r, Host::HomeServer, vec![check()], "r2", false);
        assert_eq!(v["ok"], true, "{v}");
    }

    #[test]
    fn an_informative_exit_code_is_not_a_failure() {
        let c = cfg("informative");
        let run = |cmd: &str, code: i32, out: &str, id: &str| {
            let out = out.to_string();
            let r = fake(move |_| exit(code, &out));
            go(&c, &r, Host::HomeServer, vec![shell(cmd)], id, false)
        };
        for (i, (cmd, code, out)) in [
            ("systemctl status jellyfin", 3, "inactive (dead)"),
            ("systemctl is-active jellyfin", 3, "inactive"),
            ("docker ps | grep seerr", 1, ""),
            ("docker ps | grep -c seerr", 1, "0"),
        ]
        .into_iter()
        .enumerate()
        {
            let v = run(cmd, code, out, &format!("y{i}"));
            assert_eq!(v["ok"], true, "{cmd}: {v}");
            assert_eq!(v["steps"][0]["exit"], code, "{cmd}: {v}");
        }
        for (i, (cmd, code, out)) in [
            ("systemctl status jellyfin", 4, "not found"),
            ("systemctl is-enabled jellyfin", 3, ""),
            ("systemctl restart jellyfin", 3, ""),
            ("systemctl status jellyfin | head", 3, ""),
            ("docker ps | grep seerr", 2, ""),
            ("docker ps | grep seerr", 1, "cannot connect"),
            ("df -h", 1, ""),
            ("rm x | grep y", 1, ""),
        ]
        .into_iter()
        .enumerate()
        {
            let v = run(cmd, code, out, &format!("n{i}"));
            assert_eq!(v["ok"], false, "{cmd}: {v}");
        }
    }
}
