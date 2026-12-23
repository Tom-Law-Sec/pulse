//! Plan model shared by pulse-hub (proposes, shows cards) and wren-execd (runs as root).
//! Both sides validate with `validate` and must compute the same `digest`.

mod look;
pub use look::{MAX_FILE, allowed, looks_only, redact, routine_form};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Never touched by a plan. `*-model.service` is a glob: any name ending `-model.service`.
pub const PROTECTED: &[&str] = &[
    "*-model-router.service",
    "*-gpu-curfew.service",
    "*-model.service",
];

/// Its path is banned in shell steps; wren-execd refuses to start with any other stop flag.
pub const STOP_FLAG: &str = "/var/lib/wren-ops/stop";

/// wren-execd's protocol version, in every reply and in its answer to `{"hello":true}`. From 2 on
/// execd checks automatic plans itself; the hub sends it none before it has seen that.
pub const PROTO: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Host {
    #[serde(rename = "home-server")]
    HomeServer,
    #[serde(rename = "media-server")]
    MediaServer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Step {
    RestartUnit {
        unit: String,
    },
    RestartContainer {
        name: String,
    },
    /// Pull and recreate one docker compose service in place, rolling back if it does not come up.
    UpdateContainer {
        name: String,
    },
    /// State, health, image, networks, ports and mounts; never env, labels or the command line.
    InspectContainer {
        name: String,
    },
    Logs {
        target: String,
        lines: u32,
    },
    DiskUsage,
    Shell {
        command: String,
    },
    /// The owner lets Wren use the four reading steps below on this host, for a while.
    AllowReading {
        minutes: u32,
    },
    ReadFile {
        path: String,
        #[serde(default = "first_line")]
        from: u32,
        #[serde(default = "page")]
        lines: u32,
    },
    /// Lines of one file that match an extended regular expression.
    SearchFile {
        path: String,
        pattern: String,
    },
    ListDir {
        path: String,
    },
    /// Names only, `name` as in `find -name`.
    FindFiles {
        path: String,
        name: String,
    },
    /// Saved once the steps before it worked: when `target` (a unit with its type, or a container)
    /// is broken again, exactly these steps may run without a tap.
    AutoFix {
        target: String,
        steps: Vec<Step>,
    },
}

fn first_line() -> u32 {
    1
}

fn page() -> u32 {
    200
}

impl Step {
    /// A step that needs the owner's reading permission when nobody tapped the plan itself.
    pub fn reads(&self) -> bool {
        matches!(
            self,
            Step::ReadFile { .. }
                | Step::SearchFile { .. }
                | Step::ListDir { .. }
                | Step::FindFiles { .. }
        )
    }
}

/// True for a unit name with its type; anything else a plan names is a container.
pub fn is_unit(name: &str) -> bool {
    has_suffix(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    pub host: Host,
    pub summary: String,
    pub steps: Vec<Step>,
    pub risk: Risk,
    pub undo: String,
}

const UNIT_SUFFIXES: &[&str] = &[
    ".service", ".socket", ".timer", ".target", ".mount", ".path", ".slice", ".scope",
];

fn name_ok(s: &str) -> bool {
    // First char alphanumeric: a leading '-' would be read as an option.
    s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@._:-".contains(&b))
}

fn has_suffix(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    UNIT_SUFFIXES.iter().any(|x| n.ends_with(x))
}

/// systemctl/journalctl add `.service` themselves when no unit type is given.
fn unit_name(name: &str) -> String {
    if has_suffix(name) {
        name.to_string()
    } else {
        format!("{name}.service")
    }
}

/// Compares the stem, ignoring case, unit type and `@instance`, so `example-dev-model@x.service` and `example-dev-model` both match.
fn protected(name: &str) -> bool {
    let mut base = name.to_ascii_lowercase();
    if let Some(x) = UNIT_SUFFIXES.iter().find(|x| base.ends_with(*x)) {
        base.truncate(base.len() - x.len());
    }
    let base = base.split('@').next().unwrap_or("");
    PROTECTED.iter().any(|pattern| {
        let stem = pattern.trim_end_matches(".service");
        match stem.strip_prefix('*') {
            Some(suffix) => base.ends_with(suffix),
            None => base == stem,
        }
    })
}

/// For wren-execd, which re-checks a container's real name after resolving an id prefix.
pub fn is_protected(name: &str) -> bool {
    protected(name)
}

/// Containers whose restart or update always needs the owner's tap: data, auth, money, git, the
/// way in. Substrings of the lowercased name, so `immich_postgres` and `forgejo-runner` match;
/// erring towards asking is the point.
const TAP: &[&str] = &[
    "db",
    "postgres",
    "pgvector",
    "redis",
    "valkey",
    "memcached",
    "mongo",
    "broker",
    "mysql",
    "mariadb",
    "vaultwarden",
    "gate",
    "finance",
    "forgejo",
    "nextcloud",
    "paperless",
    "immich",
    "caddy",
    "adguard",
    "open-webui",
    "heart",
    "hermes",
    "cloudflared",
    "netbird",
];

/// True when a container may be restarted or updated only after the owner's approval. The hub
/// asks about the typed name; wren-execd, which decides, asks about the resolved one.
pub fn needs_tap(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    protected(name) || TAP.iter().any(|t| n.contains(t))
}

/// True for a name a step may carry (wren-execd checks compose labels with it too).
pub fn valid_name(s: &str) -> bool {
    name_ok(s)
}

fn check_name(what: &str, name: &str) -> Result<(), String> {
    if !name_ok(name) {
        return Err(format!("invalid {what} name: {name:?}"));
    }
    if protected(name) {
        return Err(format!("{name} is protected"));
    }
    Ok(())
}

/// Characters that can make the card show something other than what runs: controls (except
/// newline and tab), zero-width and joiner marks, bidi embeddings, overrides, isolates and marks, soft hyphen, line and paragraph separators,
/// BOM, tag characters.
pub fn invisible(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

/// `s` with every [`invisible`] character shown as a `\u{XXXX}` escape, for text the hub cannot
/// refuse (Hermes's prompts).
pub fn visible(s: &str) -> String {
    s.chars()
        .map(|c| match invisible(c) {
            true => format!("\\u{{{:04X}}}", c as u32),
            false => c.to_string(),
        })
        .collect()
}

/// Card text must read exactly as it runs: no invisible characters.
fn check_text(what: &str, s: &str) -> Result<(), String> {
    match s.chars().find(|c| invisible(*c)) {
        Some(c) => Err(format!(
            "{what} contains an invisible or control character U+{:04X}",
            c as u32
        )),
        None => Ok(()),
    }
}

fn floor(s: &Step) -> Risk {
    match s {
        Step::AutoFix { steps, .. } => steps.iter().map(floor).max().unwrap_or(Risk::High),
        Step::AllowReading { .. } => Risk::Medium,
        Step::ReadFile { .. }
        | Step::SearchFile { .. }
        | Step::ListDir { .. }
        | Step::FindFiles { .. } => Risk::Low,
        Step::Shell { .. } => Risk::High,
        Step::RestartUnit { .. } | Step::RestartContainer { .. } | Step::UpdateContainer { .. } => {
            Risk::Medium
        }
        Step::InspectContainer { .. } | Step::Logs { .. } | Step::DiskUsage => Risk::Low,
    }
}

/// Longest reading permission one tap can give.
const MAX_READING: u32 = 120;

fn check_step(s: &Step) -> Result<(), String> {
    match s {
        Step::RestartUnit { unit } => check_name("unit", unit)?,
        Step::RestartContainer { name }
        | Step::UpdateContainer { name }
        | Step::InspectContainer { name } => check_name("container", name)?,
        Step::Logs { target, lines } => {
            check_name("log target", target)?;
            if *lines > 2000 {
                return Err("logs: more than 2000 lines".into());
            }
        }
        Step::DiskUsage => {}
        Step::Shell { command } => {
            if command.is_empty() || command.chars().count() > 4000 {
                return Err("shell command empty or longer than 4000 characters".into());
            }
            check_text("shell command", command)?;
            let lower = command.to_ascii_lowercase();
            let banned = ["gpu-curfew", "-model", "nvidia", STOP_FLAG];
            if let Some(b) = banned.into_iter().find(|b| lower.contains(b)) {
                return Err(format!("shell step mentions protected {b:?}"));
            }
        }
        Step::AllowReading { minutes } => {
            if !(5..=MAX_READING).contains(minutes) {
                return Err(format!("allow_reading: 5 to {MAX_READING} minutes"));
            }
        }
        Step::ReadFile { path, from, lines } => {
            look::check_path(path, false)?;
            if *from == 0 || *from > 10_000_000 || !(1..=1000).contains(lines) {
                return Err("read_file: from starts at 1, and at most 1000 lines".into());
            }
        }
        Step::SearchFile { path, pattern } => {
            look::check_path(path, false)?;
            check_text("pattern", pattern)?;
            if pattern.is_empty() || pattern.chars().count() > 200 || pattern.contains('\n') {
                return Err(
                    "search_file: the pattern is empty, too long or has a line break".into(),
                );
            }
        }
        Step::ListDir { path } => look::check_path(path, true)?,
        Step::FindFiles { path, name } => {
            look::check_path(path, true)?;
            let ok = |c: char| c.is_ascii_alphanumeric() || "._-*?@+".contains(c);
            if name.is_empty() || name.len() > 100 || !name.chars().all(ok) {
                return Err("find_files: name is a plain file name, * and ? allowed".into());
            }
        }
        Step::AutoFix { target, steps } => {
            check_name("auto_fix target", target)?;
            if steps.is_empty() || steps.len() > 10 {
                return Err("auto_fix: 1 to 10 steps".into());
            }
            for s in steps {
                if matches!(s, Step::AutoFix { .. } | Step::AllowReading { .. }) {
                    return Err("auto_fix: its steps can't give permissions".into());
                }
                // Its compose files may have changed since the owner looked.
                if matches!(s, Step::UpdateContainer { .. }) {
                    return Err("auto_fix: an update can't be saved, use a restart".into());
                }
                check_step(s)?;
            }
        }
    }
    Ok(())
}

pub fn validate(p: &Plan) -> Result<Plan, String> {
    if p.steps.len() > 20 {
        return Err("more than 20 steps".into());
    }
    if p.summary.chars().count() > 500 {
        return Err("summary longer than 500 characters".into());
    }
    if p.undo.chars().count() > 1000 {
        return Err("undo longer than 1000 characters".into());
    }
    check_text("summary", &p.summary)?;
    check_text("undo", &p.undo)?;
    let mut risk = p.risk;
    for (i, s) in p.steps.iter().enumerate() {
        check_step(s)?;
        // Last, so it is saved only after the fix it belongs to has worked.
        if matches!(s, Step::AutoFix { .. }) && (i == 0 || i + 1 != p.steps.len()) {
            return Err("auto_fix must be the last step, after the fix itself".into());
        }
        risk = risk.max(floor(s));
    }
    Ok(Plan { risk, ..p.clone() })
}

fn canon(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut kv: Vec<_> = m.into_iter().map(|(k, v)| (k, canon(v))).collect();
            kv.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(kv.into_iter().collect())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(canon).collect()),
        v => v,
    }
}

/// Lowercase hex SHA-256 of canonical JSON (sorted keys, no spaces) of `{id, host, steps, risk}`.
pub fn digest(p: &Plan) -> String {
    let v = serde_json::json!({ "id": p.id, "host": p.host, "steps": p.steps, "risk": p.risk });
    // Sorting is explicit: serde_json's `preserve_order` feature (via feature unification) would otherwise change the bytes.
    let text = canon(v).to_string();
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What `InspectContainer` prints. Env, labels, the command line and healthcheck output can hold
/// secrets, so fields are named one by one.
const INSPECT_FIELDS: &str = concat!(
    r#"{"name":{{json .Name}},"state":{{json .State.Status}},"exit_code":{{json .State.ExitCode}},"#,
    r#""oom_killed":{{json .State.OOMKilled}},"started":{{json .State.StartedAt}},"#,
    r#""finished":{{json .State.FinishedAt}},"#,
    r#""health":"{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}","#,
    r#""restart_count":{{json .RestartCount}},"restart_policy":{{json .HostConfig.RestartPolicy.Name}},"#,
    r#""image":{{json .Config.Image}},"image_id":{{json .Image}},"#,
    r#""network_mode":{{json .HostConfig.NetworkMode}},"#,
    r#""networks":"{{range $k, $v := .NetworkSettings.Networks}}{{$k}} {{$v.IPAddress}}; {{end}}","#,
    r#""ports":{{json .NetworkSettings.Ports}},"mounts":{{json .Mounts}}}"#
);

/// Exact argv the executor runs; `render` shows the same thing. Empty for `UpdateContainer`,
/// which is several commands built by wren-execd from the container's compose labels, and for the
/// two permissions, which run nothing.
pub fn argv(s: &Step) -> Vec<String> {
    let v: Vec<String> = match s {
        Step::RestartUnit { unit } => ["systemctl", "restart", "--", unit]
            .map(String::from)
            .into(),
        Step::RestartContainer { name } => {
            ["docker", "restart", "--", name].map(String::from).into()
        }
        Step::UpdateContainer { .. } | Step::AllowReading { .. } | Step::AutoFix { .. } => vec![],
        Step::ReadFile { .. }
        | Step::SearchFile { .. }
        | Step::ListDir { .. }
        | Step::FindFiles { .. } => look::argv(s),
        Step::InspectContainer { name } => [
            "docker",
            "inspect",
            "--type",
            "container",
            "--format",
            INSPECT_FIELDS,
            "--",
            name,
        ]
        .map(String::from)
        .into(),
        Step::Logs { target, lines } if has_suffix(target) => [
            "journalctl".into(),
            "-u".into(),
            unit_name(target),
            "-n".into(),
            lines.to_string(),
            "--no-pager".into(),
        ]
        .into(),
        Step::Logs { target, lines } => [
            "docker".into(),
            "logs".into(),
            "--tail".into(),
            lines.to_string(),
            "--".into(),
            target.clone(),
        ]
        .into(),
        Step::DiskUsage => ["df", "-h"].map(String::from).into(),
        Step::Shell { command } => ["/bin/sh", "-c", command].map(String::from).into(),
    };
    v
}

/// A command whose output repeats what programs wrote or were started with, where a secret can turn
/// up. Tables such as `docker ps` are not: hiding part of a row would lose the container's state.
pub fn free_text(command: &str) -> bool {
    // The first segment, as `read_only_shell` splits it: `journalctl|grep x` is journalctl too.
    let first = command.split('|').next().unwrap_or("");
    let words: Vec<&str> = first.split_whitespace().take(3).collect();
    matches!(
        words[..],
        ["journalctl" | "ps" | "w", ..]
            | ["docker", "logs" | "top", ..]
            | ["docker", "compose", "logs"]
            | ["systemctl", "status", ..]
    )
}

/// True when every step of a plan is routine: read-only (execd wants the owner's reading permission
/// for files), a unit restart (execd checks its
/// root-owned list), or a restart or update of a container that needs no tap. The hub runs it
/// without asking; execd checks this again, then the resolved names.
pub fn auto_ok(p: &Plan) -> bool {
    validate(p).is_ok()
        && !p.steps.is_empty()
        && p.steps.iter().all(|s| match s {
            Step::Shell { command } => read_only_shell(command),
            Step::RestartContainer { name } | Step::UpdateContainer { name } => !needs_tap(name),
            Step::RestartUnit { .. }
            | Step::InspectContainer { .. }
            | Step::Logs { .. }
            | Step::DiskUsage => true,
            Step::AllowReading { .. } | Step::AutoFix { .. } => false,
            s => s.reads(),
        })
}

/// Metacharacters that chain, redirect, substitute, glob or quote. None may appear.
const SHELL_BAD: &str = ";|&<>$`(){}[]\\*?!~#'\"";

type Check = fn(&str) -> bool;

/// Strict argument check: every argument is one of `flags`, an option from `valued` (`-x V`,
/// `--name V` or `--name=V`) with an accepted value, or a positional, of which at most `max`.
fn args_ok(a: &[&str], flags: &[&str], valued: &[(&str, Check)], max: usize, pos: Check) -> bool {
    let mut seen = 0;
    let mut it = a.iter();
    while let Some(t) = it.next() {
        let (name, inline) = match t.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v)),
            _ => (*t, None),
        };
        let ok = if let Some((_, good)) = valued.iter().find(|(n, _)| *n == name) {
            match inline {
                Some(v) => good(v),
                None => it.next().is_some_and(|v| good(v)),
            }
        } else if t.starts_with('-') {
            flags.contains(t)
        } else {
            seen += 1;
            seen <= max && pos(t)
        };
        if !ok {
            return false;
        }
    }
    true
}

fn digits(v: &str) -> bool {
    (1..=9).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit())
}

/// A pool, dataset or image name: starts with a letter, so a bare interval is not one.
fn dataset(v: &str) -> bool {
    v.starts_with(|c: char| c.is_ascii_alphabetic())
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/_.:@-".contains(c))
}

fn word(t: &str) -> bool {
    !t.is_empty()
        && !t.starts_with('-')
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || ":_.@-,".contains(c))
}

fn ip_ok(a: &[&str]) -> bool {
    let flags = [
        "-4", "-6", "-s", "-br", "-brief", "-j", "-json", "-d", "-details", "-o", "-oneline",
    ];
    let a = &a[a.iter().take_while(|x| flags.contains(x)).count()..];
    let [obj, rest @ ..] = a else { return false };
    if !matches!(*obj, "addr" | "a" | "link" | "route" | "r" | "neigh") {
        return false;
    }
    let rest = match rest {
        [] => return true,
        ["show" | "list", r @ ..] => r,
        _ => return false, // anything but show or list first could be a verb (`ip addr a` adds)
    };
    let mut it = rest.iter();
    while let Some(t) = it.next() {
        let ok = match *t {
            "dev" => it.next().is_some_and(|d| word(d)),
            "up" => true,
            x => flags.contains(&x),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn systemctl_ok(a: &[&str]) -> bool {
    let [verb, rest @ ..] = a else { return false };
    let verbs = [
        "status",
        "is-active",
        "is-enabled",
        "is-failed",
        "list-units",
        "list-unit-files",
        "list-timers",
    ];
    verbs.contains(verb)
        && rest.iter().all(|t| {
            matches!(
                *t,
                "--no-pager"
                    | "--all"
                    | "-a"
                    | "--failed"
                    | "-n"
                    | "--no-legend"
                    | "-l"
                    | "--full"
                    | "--user"
                    | "--system"
            ) || t.strip_prefix("--type=").is_some_and(word)
                || word(t) // a unit name, a number or a type after -t
        })
}

fn journalctl_ok(a: &[&str]) -> bool {
    // Allowlist: other options read arbitrary files or hosts (--file, -D, --root, --image, -M, -H)
    // or change state (--vacuum-*, --rotate, --flush).
    let flag = |t: &str| {
        matches!(
            t,
            "--no-pager"
                | "-b"
                | "--boot"
                | "-k"
                | "--dmesg"
                | "-r"
                | "--reverse"
                | "-x"
                | "-q"
                | "--quiet"
                | "--no-hostname"
                | "--list-boots"
                | "--disk-usage"
                | "-e"
                | "--utc"
        ) || [
            "--unit=",
            "--lines=",
            "--priority=",
            "--since=",
            "--until=",
            "--output=",
            "--identifier=",
            "--boot=",
        ]
        .iter()
        .any(|p| t.starts_with(p))
    };
    // No --grep: it searches before secrets are hidden, so its answers could spell one out. A pipe
    // to grep searches afterwards.
    let takes = |t: &str| {
        matches!(
            t,
            "-u" | "--unit"
                | "-p"
                | "--priority"
                | "-S"
                | "--since"
                | "-U"
                | "--until"
                | "-o"
                | "--output"
                | "-t"
                | "--identifier"
        )
    };
    let mut it = a.iter();
    while let Some(t) = it.next() {
        let ok = if takes(t) {
            it.next().is_some_and(|v| word(v) || v.starts_with('+'))
        } else {
            // -n/--lines take an optional value: attached, or a following bare number (journalctl
            // reads one). Only digits may stand alone, so the option can't swallow a flag.
            flag(t)
                || *t == "-n"
                || *t == "--lines"
                || !t.is_empty() && t.chars().all(|c| c.is_ascii_digit())
                || t.strip_prefix("-n")
                    .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Fixed flags only. Left out on purpose: what prints labels, environment or whole command lines
/// (`--no-trunc`, `--format` other than the plain table, `logs --details`, ps options for `top`).
fn docker_ok(a: &[&str]) -> bool {
    fn filter(v: &str) -> bool {
        // `label=` would answer questions about label values.
        v.split_once('=').is_some_and(|(k, v)| {
            [
                "status", "name", "health", "id", "ancestor", "network", "volume", "publish",
                "exited",
            ]
            .contains(&k)
                && !v.is_empty()
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "/_.:-".contains(c))
        })
    }
    fn tail(v: &str) -> bool {
        v == "all" || digits(v)
    }
    fn time(v: &str) -> bool {
        v.starts_with(|c: char| c.is_ascii_digit()) && word(v)
    }
    const NONE: usize = 0;
    const ANY: usize = 12;
    match a {
        ["ps", r @ ..] => args_ok(
            r,
            &[
                "-a", "--all", "-q", "--quiet", "-aq", "-qa", "-s", "--size", "-as", "-l",
                "--latest",
            ],
            &[
                ("-f", filter),
                ("--filter", filter),
                ("-n", digits),
                ("--last", digits),
                ("--format", |v| v == "table"),
            ],
            NONE,
            word,
        ),
        ["images", r @ ..] => args_ok(
            r,
            &["-a", "--all", "-q", "--quiet", "--digests"],
            &[],
            1,
            dataset,
        ),
        ["info" | "version"] => true,
        ["top", c] => word(c),
        ["logs", r @ ..] => args_ok(
            r,
            &["-t", "--timestamps"],
            &[
                ("-n", tail),
                ("--tail", tail),
                ("--since", time),
                ("--until", time),
            ],
            1,
            word,
        ),
        ["stats", r @ ..] => {
            r.contains(&"--no-stream")
                && args_ok(r, &["--no-stream", "-a", "--all"], &[], ANY, word)
        }
        ["system", "df", r @ ..] => args_ok(r, &["-v", "--verbose"], &[], NONE, word),
        ["compose", "ls", r @ ..] => args_ok(r, &["-a", "--all", "-q", "--quiet"], &[], NONE, word),
        ["compose", "ps", r @ ..] => args_ok(
            r,
            &["-a", "--all", "-q", "--quiet", "--services"],
            &[],
            ANY,
            word,
        ),
        ["compose", "logs", r @ ..] => args_ok(
            r,
            &["-t", "--timestamps", "--no-color"],
            &[
                ("-n", tail),
                ("--tail", tail),
                ("--since", time),
                ("--until", time),
            ],
            ANY,
            word,
        ),
        _ => false,
    }
}

/// Pools, datasets and filesystems: fixed flags and plain names, never an interval, which would
/// keep the command running, or `zpool status -c`, which runs scripts.
fn storage_ok(cmd: &str, a: &[&str]) -> bool {
    fn cols(v: &str) -> bool {
        !v.is_empty()
            && v.chars()
                .all(|c| c.is_ascii_alphanumeric() || ",:_-".contains(c))
            && !v.starts_with('-')
    }
    match (cmd, a) {
        ("zpool", ["status", r @ ..]) => {
            args_ok(r, &["-v", "-x", "-P", "-L", "-s", "-t"], &[], 12, dataset)
        }
        ("zpool", ["list", r @ ..]) => args_ok(
            r,
            &["-v", "-H", "-p", "-P", "-L"],
            &[("-o", cols)],
            12,
            dataset,
        ),
        ("zfs", ["list", r @ ..]) => args_ok(
            r,
            &["-H", "-p", "-r"],
            &[
                ("-o", cols),
                ("-t", cols),
                ("-s", cols),
                ("-S", cols),
                ("-d", digits),
            ],
            12,
            dataset,
        ),
        ("zfs", ["get", r @ ..]) => {
            let i = r
                .iter()
                .take_while(|x| ["-H", "-p", "-r"].contains(x))
                .count();
            matches!(&r[i..], [props, names @ ..]
                if cols(props) && names.iter().all(|n| dataset(n)))
        }
        ("btrfs", ["filesystem", "df" | "show" | "usage", r @ ..]) => {
            args_ok(r, &["-h", "-H", "-b", "-T", "--si"], &[], 1, path)
        }
        _ => false,
    }
}

/// Per-command allowlist for the plain info commands: only the listed short flags (bundled
/// is fine), listed long flags, flags whose value is checked, and plain path or word
/// positionals. Anything else (file-reading options, abbreviations, ps environment output) is
/// refused: output reaches Wren without the owner seeing the command first.
struct Spec {
    short: &'static str,
    short_val: &'static str,
    long: &'static [&'static str],
    long_val: &'static [&'static str],
    pos: Pos,
}
#[derive(PartialEq)]
enum Pos {
    None,
    Path,
    Word,
}

fn spec(cmd: &str) -> Option<Spec> {
    use Pos::*;
    let s = |short, short_val, long, long_val, pos| {
        Some(Spec {
            short,
            short_val,
            long,
            long_val,
            pos,
        })
    };
    match cmd {
        "df" => s(
            "ahHiklPTx",
            "",
            &[
                "--human-readable",
                "--si",
                "--inodes",
                "--local",
                "--print-type",
                "--total",
                "--all",
            ],
            &["--output"],
            Path,
        ),
        "free" => s(
            "bkmghtw",
            "",
            &[
                "--human", "--wide", "--total", "--si", "--bytes", "--kibi", "--mebi", "--gibi",
            ],
            &[],
            None,
        ),
        "uptime" => s("ps", "", &["--pretty", "--since"], &[], None),
        "uname" => s("asnrvmpio", "", &["--all"], &[], None),
        "lsblk" => s(
            "abdfmlnprtSz",
            "o",
            &[
                "--all", "--bytes", "--nodeps", "--fs", "--list", "--json", "--paths", "--raw",
                "--tree", "--perms", "--scsi",
            ],
            &["--output"],
            Path,
        ),
        "lscpu" => s("abcexyJ", "", &["--all", "--extended", "--json"], &[], None),
        "nproc" => s("", "", &["--all"], &[], None),
        "findmnt" => s(
            "AbDlnruv",
            "to",
            &["--df", "--list", "--real", "--json", "--raw"],
            &["--output", "--types"],
            Path,
        ),
        "lsusb" => s("tv", "", &["--tree", "--verbose"], &[], None),
        "lspci" => s("vnktD", "", &[], &[], None),
        "whoami" => s("", "", &[], &[], None),
        "id" => s("gGnru", "", &[], &[], Word),
        "w" | "who" => s("hsbdHlmpqrtTu", "", &[], &[], None),
        "last" => s("nFiwax", "", &[], &[], Word),
        "du" => s(
            "achsSkmLDPxb0",
            "d",
            &[
                "--summarize",
                "--human-readable",
                "--apparent-size",
                "--total",
                "--one-file-system",
                "--si",
                "--all",
                "--bytes",
            ],
            &["--max-depth"],
            Path,
        ),
        "ls" => s(
            "laAhRtSrdi1Fn",
            "",
            &["--all", "--human-readable", "--almost-all", "--recursive"],
            &["--sort"],
            Path,
        ),
        "stat" => s(
            "fLt",
            "",
            &["--file-system", "--dereference", "--terse"],
            &[],
            Path,
        ),
        _ => Option::None,
    }
}

/// An absolute path with no `..` and only plain characters.
pub fn path(t: &str) -> bool {
    t.starts_with('/')
        && !t.split('/').any(|seg| seg == "..")
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-:@".contains(c))
}

/// `ps` in fixed forms only: `ps aux`/`auxf`/`-ef`/`-eF`, optionally `-o`/`-eo FIELDS` and
/// `--sort=FIELD`, FIELDS from a list with no environment field.
fn ps_ok(a: &[&str]) -> bool {
    const FIELDS: [&str; 22] = [
        "pid", "ppid", "user", "uid", "comm", "args", "cmd", "%cpu", "%mem", "pcpu", "pmem", "rss",
        "vsz", "etime", "etimes", "stat", "start", "time", "nlwp", "ni", "pri", "psr",
    ];
    let fields = |v: &str| v.split(',').all(|f| FIELDS.contains(&f));
    let mut it = a.iter();
    while let Some(t) = it.next() {
        let ok = match *t {
            "aux" | "auxf" | "auxww" | "-ef" | "-eF" | "-e" | "-A" | "-H" | "--forest" => true,
            "-o" | "-eo" | "-Ao" => it.next().is_some_and(|v| fields(v)),
            x => x
                .strip_prefix("--sort=")
                .is_some_and(|v| fields(v.trim_start_matches(['-', '+']))),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn plain_ok(cmd: &str, a: &[&str]) -> bool {
    if cmd == "ps" {
        return ps_ok(a);
    }
    let Some(sp) = spec(cmd) else { return false };
    let val = |v: &str| {
        v.chars()
            .all(|c| c.is_ascii_alphanumeric() || ",._-%+:".contains(c))
            && !v.is_empty()
    };
    let mut it = a.iter();
    while let Some(t) = it.next() {
        let ok = if let Some(l) = t.strip_prefix("--") {
            match l.split_once('=') {
                Some((n, v)) => sp.long_val.contains(&format!("--{n}").as_str()) && val(v),
                Option::None => {
                    sp.long.contains(t)
                        || sp.long_val.contains(t) && it.next().is_some_and(|v| val(v))
                }
            }
        } else if let Some(f) = t.strip_prefix('-') {
            match f.chars().last() {
                Some(c) if sp.short_val.contains(c) => {
                    f[..f.len() - 1].chars().all(|c| sp.short.contains(c))
                        && it.next().is_some_and(|v| val(v))
                }
                Some(_) => f.chars().all(|c| sp.short.contains(c)),
                Option::None => false,
            }
        } else {
            match sp.pos {
                Pos::Path => path(t),
                Pos::Word => word(t),
                Pos::None => false,
            }
        };
        if !ok {
            return false;
        }
    }
    true
}

/// True for a shell command on the read-only allowlist, alone or piped through at most two pure
/// filters. Anything unusual is false: this guards root commands that run with no tap.
pub fn read_only_shell(text: &str) -> bool {
    let mut seg = text.split('|');
    let first = seg.next().unwrap_or("");
    let rest: Vec<&str> = seg.collect();
    rest.len() <= 2 && read_only_command(first) && rest.iter().all(|s| filter_ok(s))
}

/// True when a routine command's exit code is `grep`'s, for which 1 means no line matched.
pub fn ends_in_grep(text: &str) -> bool {
    read_only_shell(text)
        && text
            .rsplit_once('|')
            .is_some_and(|(_, last)| last.trim_start().starts_with("grep "))
}

/// A pipe segment that only reads stdin: fixed flags, and no file operand in any position.
fn filter_ok(text: &str) -> bool {
    let Some(t) = tokens(text) else { return false };
    let num = digits;
    let count = |v: &str| num(v.strip_prefix(['+', '-']).unwrap_or(v));
    // (bundled short flags, flags that take a value)
    let (short, valued) = match t[0] {
        "grep" => ("ivEFwxcnohs", "ABCme"),
        "head" => ("qv", "nc"),
        "tail" => ("qv", "nc"),
        "sort" => ("nrhuVfbgM", "kt"),
        "uniq" => ("cdui", ""),
        "wc" => ("lwcmL", ""),
        _ => return false,
    };
    let value = |flag: char, v: &str| match (t[0], flag) {
        ("grep", 'e') => !v.starts_with('-'),
        ("grep", _) => num(v),
        ("sort", 'k') => {
            v.starts_with(|c: char| c.is_ascii_digit())
                && v.chars()
                    .all(|c| c.is_ascii_digit() || ".,nrhbfgMV".contains(c))
        }
        ("sort", _) => v.len() == 1 && ":,/.=_".contains(v),
        _ => count(v),
    };
    let (mut pattern, mut operands) = (false, 0);
    let mut it = t[1..].iter();
    while let Some(a) = it.next() {
        let Some(flags) = a.strip_prefix('-') else {
            operands += 1;
            continue;
        };
        // A bundle: plain flags, then at most one that takes the rest (or the next word) as value.
        let ok = match flags.find(|c| !short.contains(c)) {
            None => !flags.is_empty(), // a bare `-` is stdin or a file: refused
            Some(0) if matches!(t[0], "head" | "tail") && num(flags) => true, // `head -20`
            Some(i) => {
                let c = flags.as_bytes()[i] as char;
                pattern |= c == 'e';
                valued.contains(c)
                    && match &flags[i + 1..] {
                        "" => it.next().is_some_and(|v| value(c, v)),
                        v => value(c, v),
                    }
            }
        };
        if !ok {
            return false;
        }
    }
    // grep's one operand is its pattern; a second one, or any for the others, would be a file.
    operands == usize::from(t[0] == "grep" && !pattern)
}

/// Public addresses that `ping` may ask without a tap, to see whether the internet is there.
const WELL_KNOWN: [&str; 3] = ["1.1.1.1", "8.8.8.8", "9.9.9.9"];

/// A host whose choice tells no outsider anything: on this network, one of `WELL_KNOWN`, or a plain
/// name. A dotted name is a DNS question, a public address a packet, and both can carry data. A
/// number such as 134744072 is an address too.
fn tells_nobody(h: &str) -> bool {
    use std::net::IpAddr;
    match h.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => {
            let [x, y, ..] = a.octets();
            a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || (x == 100 && (64..128).contains(&y))
                || WELL_KNOWN.contains(&h)
        }
        Ok(IpAddr::V6(a)) => {
            let top = a.segments()[0];
            a.is_loopback() || top & 0xfe00 == 0xfc00 || top & 0xffc0 == 0xfe80
        }
        Err(_) => !h.contains(['.', ':']) && h.starts_with(|c: char| c.is_ascii_alphabetic()),
    }
}

/// `ping` with a bounded count and wait to one host that `tells_nobody`.
fn ping_ok(a: &[&str]) -> bool {
    let small = |v: Option<&&str>| v.is_some_and(|v| matches!(*v, "1" | "2" | "3" | "4" | "5"));
    let (mut count, mut hosts) = (false, 0);
    let mut it = a.iter();
    while let Some(t) = it.next() {
        let ok = match *t {
            "-c" => {
                count = true;
                small(it.next())
            }
            "-W" => small(it.next()),
            "-4" | "-6" | "-n" => true,
            h => {
                hosts += 1;
                h.len() <= 253
                    && h.as_bytes()[0].is_ascii_alphanumeric()
                    && h.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
                    && tells_nobody(h)
            }
        };
        if !ok {
            return false;
        }
    }
    count && hosts == 1
}

/// The words of one plain command, or `None` if it holds anything the shell would interpret.
fn tokens(text: &str) -> Option<Vec<&str>> {
    if text
        .chars()
        .any(|c| !c.is_ascii() || c.is_ascii_control() || invisible(c) || SHELL_BAD.contains(c))
    {
        return None;
    }
    let t: Vec<&str> = text.trim_matches(' ').split(' ').collect();
    (t.len() <= 12 && t.iter().all(|x| !x.is_empty() && x.len() <= 200)).then_some(t)
}

fn read_only_command(text: &str) -> bool {
    let Some(t) = tokens(text) else { return false };
    let a = &t[1..];
    match t[0] {
        "df" | "free" | "uptime" | "uname" | "lsblk" | "lscpu" | "nproc" | "findmnt" | "lsusb"
        | "lspci" | "whoami" | "id" | "w" | "who" | "last" | "du" | "ls" | "stat" | "ps" => {
            plain_ok(t[0], a)
        }
        "hostname" => a.iter().all(|x| {
            matches!(
                *x,
                "-f" | "-s"
                    | "-i"
                    | "-I"
                    | "-d"
                    | "-A"
                    | "-a"
                    | "-y"
                    | "--fqdn"
                    | "--short"
                    | "--ip-address"
                    | "--all-ip-addresses"
                    | "--domain"
                    | "--long"
                    | "--alias"
                    | "--yp"
                    | "--all-fqdns"
            )
        }),
        // A bare positional sets the clock, -s sets it too: only flags and `+FORMAT`.
        "date" => a.iter().all(|x| {
            x.starts_with('+')
                || matches!(
                    *x,
                    "-u" | "--utc" | "--universal" | "-R" | "--rfc-email" | "-I" | "--iso-8601"
                )
        }),
        // -c reads a file, -s sets values.
        "sensors" => a.iter().all(|x| matches!(*x, "-f" | "-A" | "-u" | "-j")),
        // -F reads a file and shows it in its errors, -K closes sockets, -D writes a file.
        "ss" => a.iter().all(|x| {
            x.strip_prefix('-')
                .is_some_and(|f| !f.is_empty() && f.chars().all(|c| "tulnpaxsimoeH460".contains(c)))
        }),
        "ip" => ip_ok(a),
        "ping" => ping_ok(a),
        "netbird" => a == ["status"], // -d and --json add peers' keys
        "nvidia-smi" => args_ok(
            a,
            &["-q", "-L"],
            &[
                ("--query-gpu", |v| v.split(',').all(word)),
                ("--format", |v| v.split(',').all(word)),
            ],
            0,
            word,
        ),
        "smartctl" => {
            let dev = |x: &str| x.starts_with("/dev/") && path(x);
            a.iter().filter(|x| dev(x)).count() == 1
                && a.iter()
                    .all(|x| matches!(*x, "-a" | "-H" | "-i" | "-A" | "--scan") || dev(x))
        }
        "systemctl" => systemctl_ok(a),
        "journalctl" => journalctl_ok(a),
        "docker" => docker_ok(a),
        "zpool" | "zfs" | "btrfs" => storage_ok(t[0], a),
        _ => false,
    }
}

pub fn render(s: &Step) -> String {
    match s {
        Step::Shell { command } => command.clone(),
        Step::InspectContainer { name } => {
            format!("inspect container {name} (state, health, image, networks, ports, mounts)")
        }
        Step::UpdateContainer { name } => format!(
            "update container {name} (docker compose pull, then up -d; rolls back if it fails)"
        ),
        Step::AllowReading { minutes } => format!(
            "let Wren read system, app and log files on this machine for {minutes} minutes (nothing is changed; files that hold passwords are refused, and values that look like one are hidden)"
        ),
        Step::ReadFile { path, from, lines } => {
            let to = from.saturating_add(*lines).saturating_sub(1);
            format!("read {path}, lines {from} to {to}")
        }
        Step::SearchFile { path, pattern } => format!("search {path} for {pattern:?}"),
        Step::ListDir { path } => format!("list {path}"),
        Step::FindFiles { path, name } => format!("find files named {name} under {path}"),
        Step::AutoFix { target, steps } => format!(
            "FROM NOW ON, whenever {target} fails again, do this without asking (at most 3 times in 24 hours): {}",
            steps.iter().map(render).collect::<Vec<_>>().join("; then ")
        ),
        _ => argv(s).join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(steps: Vec<Step>, risk: Risk) -> Plan {
        Plan {
            id: "p1".into(),
            host: Host::MediaServer,
            summary: "s".into(),
            steps,
            risk,
            undo: "u".into(),
        }
    }
    fn shell(c: &str) -> Step {
        Step::Shell { command: c.into() }
    }

    #[test]
    fn ping_tells_no_outsider_anything() {
        for h in [
            "10.0.0.1",
            "192.168.1.1",
            "100.64.0.30",
            "127.0.0.1",
            "fe80::1",
            "fd00::1",
            "1.1.1.1",
            "localhost",
            "nas",
        ] {
            assert!(read_only_shell(&format!("ping -c 1 {h}")), "{h}");
        }
        for h in [
            "8.8.4.4",
            "2001:db8:1:2:6861:636b:6564:2121",
            "134744072",
            "0x08080808",
            "100.128.0.1",
            "a.example.com",
        ] {
            assert!(!read_only_shell(&format!("ping -c 1 {h}")), "{h}");
        }
    }

    #[test]
    fn commands_that_can_show_a_secret_are_known() {
        for c in [
            "journalctl -u web -n 5",
            "ps aux",
            "w",
            "docker logs web | grep -o ....",
            "docker top web",
            "docker compose logs web",
            "systemctl status web",
            "journalctl|grep -o ....",
            "ps|grep x",
            "w|head -c 4",
        ] {
            assert!(free_text(c), "{c}");
        }
        for c in [
            "docker ps -a",
            "df -h",
            "systemctl is-active web",
            "who",
            "docker images",
        ] {
            assert!(!free_text(c), "{c}");
        }
        for c in [
            "journalctl --grep=PASSWORD=h",
            "journalctl --grep PASSWORD.h",
            "journalctl -g PASSWORD.h",
            "journalctl -gPASSWORD.h",
            "journalctl -u web -g x",
            "journalctl -qg x",
        ] {
            assert!(!read_only_shell(c), "{c}");
        }
        assert!(read_only_shell("journalctl -u web -n 50 | grep -i error"));
    }

    #[test]
    fn read_only_shell_refuses_file_reads_and_secrets() {
        for c in [
            "du --files0-from=/etc/shadow",
            "du --files0-f=/etc/shadow",
            "du -X /etc/shadow /",
            "du --exclude-from=/etc/shadow /",
            "findmnt -F /etc/shadow",
            "findmnt --tab-file /etc/shadow",
            "last -f /etc/shadow",
            "lspci -F /etc/shadow",
            "lspci -A dump",
            "lspci -O x",
            "ps --format=pid,environ",
            "ps -o pid,environ",
            "ps eaux",
            "ps -eo pid,e",
            "ls /etc/../root",
            "free -s 1",
            "ps auxe",
            "ps e",
            "ps -eo pid,environ",
            "docker inspect jellyfin",
            "docker top jellyfin eww",
            "docker top jellyfin -o environ",
            "systemctl show jellyfin",
            "systemctl cat jellyfin",
            "journalctl --file /etc/shadow",
            "journalctl -D /root",
            "journalctl --directory=/root",
            "journalctl --root /",
            "journalctl -M other",
            "journalctl /usr/bin/sshd",
            "journalctl -u -D",
        ] {
            assert!(!read_only_shell(c), "{c}");
        }
        for c in [
            "du -sh /srv",
            "ps aux",
            "ps -eo pid,user,pcpu,comm",
            "journalctl -u jellyfin -n 50 --no-pager",
            "journalctl --since=-1h -p err",
            "journalctl -b -k",
            "journalctl -n50 -u jellyfin",
            "journalctl --lines=20",
            "findmnt -D",
        ] {
            assert!(read_only_shell(c), "{c}");
        }
    }

    #[test]
    fn pipes_only_into_pure_filters() {
        for c in [
            "docker ps -a | grep seerr",
            "docker ps -a | grep -i -E seerr",
            "journalctl -u jellyfin -n 500 --no-pager | grep -i error | tail -n 20",
            "ps aux | sort -rk 3,3nr | head -5",
            "ps aux | sort -k3 | head -n 5",
            "docker ps -a | wc -l",
            "df -h |grep -v tmpfs| sort",
            "docker logs --tail 200 web | grep -A 3 -e timeout",
            "ss -tlnp | sort | uniq -c",
            "ping -c 3 -W 2 100.64.0.30",
            "ping -c 1 media-host",
            "ping -c 1 localhost",
            "ping -c 1 fe80::1",
            "netbird status",
        ] {
            assert!(read_only_shell(c), "{c}");
        }
        for c in [
            "df -h | sh",
            "df -h |",
            "| grep x",
            "df -h || reboot",
            "df -h | grep x | sort | uniq",
            "df -h | grep",
            "df -h | grep x /etc/shadow",
            "df -h | grep -e x /etc/shadow",
            "df -h | grep -f /etc/shadow x",
            "df -h | grep -f/etc/shadow",
            "df -h | grep -if /etc/shadow",
            "df -h | grep -r x",
            "df -h | grep -R root",
            "df -h | grep --file=/etc/shadow x",
            "df -h | grep 'a b'",
            "df -h | grep a*",
            "df -h | grep -",
            "df -h | grep -e -f",
            "df -h | sort -o /etc/passwd",
            "df -h | sort -o/etc/passwd",
            "df -h | sort -no /etc/passwd",
            "df -h | sort -T /root",
            "df -h | sort /etc/shadow",
            "df -h | sort --files0-from=/etc/shadow",
            "df -h | sort --compress-program=sh",
            "df -h | tail -f",
            "df -h | tail -f /etc/shadow",
            "df -h | tail -n 5 /etc/shadow",
            "df -h | head /etc/shadow",
            "df -h | uniq /etc/shadow /etc/passwd",
            "df -h | wc --files0-from=/etc/shadow",
            "df -h | tee /etc/passwd",
            "df -h | xargs rm",
            "df -h | awk x",
            "rm -rf /x | grep y",
            "df -h | grep x; reboot",
            "df -h | grep x > /etc/passwd",
            "df -h | grep $HOME",
            "ping media-host",
            "ping -c 6 media-host",
            "ping -c 100 media-host",
            "ping -c 3 -f media-host",
            "ping -c 3 -W 60 media-host",
            "ping -c 3 a b",
            "ping -c 3 -I eth0 a",
            "ping -c",
            // A dotted name is a DNS question someone outside can read: it needs a tap.
            "ping -c 1 secret.example.com",
            "ping -c 1 media-host.example.net",
            "ping -c 1 host.",
            "ping -c 1 300.1.1.1",
            "ping -c 1 a:b",
            "netbird",
            "netbird status -d",
            "netbird status --json",
            "netbird down",
        ] {
            assert!(!read_only_shell(c), "{c}");
        }
    }

    #[test]
    fn every_command_has_an_allowlist() {
        for c in [
            "ss -tulnp",
            "ss -s",
            "ss -t -a -4",
            "sensors",
            "sensors -j",
            "docker ps -aq",
            "docker ps --format table",
            "docker ps -a --filter status=exited -f name=seerr",
            "docker images",
            "docker images lscr.io/linuxserver/sonarr",
            "docker logs -t --since 2h --tail=100 web",
            "docker stats --no-stream web db",
            "docker system df -v",
            "docker info",
            "docker compose ls -a",
            "zpool status -v tank",
            "zpool list",
            "zfs list -r -o name,used tank/media",
            "zfs get -H used,quota tank",
            "btrfs filesystem show",
            "btrfs filesystem usage -h /srv",
            "smartctl -H /dev/disk/by-id/ata-x_1",
            "systemctl list-units --type=service",
        ] {
            assert!(read_only_shell(c), "{c}");
        }
        for c in [
            "ss -F /etc/shadow",
            "ss -F/etc/shadow",
            "ss --filter=/etc/shadow",
            "ss -tF /etc/shadow",
            "ss -D /etc/passwd",
            "ss -tK",
            "ss -E",
            "ss -",
            "ss --tcp",
            "ss -t dst 1.2.3.4",
            "sensors -c /etc/shadow",
            "sensors --config-file=/etc/shadow",
            "sensors -s",
            "sensors --set",
            "sensors x",
            "docker ps --no-trunc",
            "docker ps -a --no-trunc=true",
            "docker ps --format json",
            "docker ps --format=json",
            "docker ps --format",
            "docker ps -f label=secret=a",
            "docker ps --filter label=x",
            "docker ps x",
            "docker images --format json",
            "docker images --no-trunc",
            "docker info --format json",
            "docker info -f json",
            "docker version x",
            "docker df",
            "docker logs --details web",
            "docker logs -ft web",
            "docker logs --follow=true web",
            "docker logs a b",
            "docker stats --no-stream --no-trunc",
            "docker stats --no-stream=false",
            "docker system df --format json",
            "docker compose ps --format json",
            "docker compose ps --no-trunc",
            "docker compose ls --format json",
            "docker compose logs --follow web",
            "zpool status 5",
            "zpool status tank 5 2",
            "zpool status -c upath",
            "zpool list -T d 1",
            "zfs list -Z",
            "zfs get",
            "zfs get all /etc/../x;",
            "btrfs filesystem show --x",
            "btrfs filesystem usage ../x",
            "smartctl -a /dev/../etc/shadow",
            "smartctl -a /etc/shadow",
            "systemctl list-units --type=",
        ] {
            assert!(!read_only_shell(c), "{c}");
        }
        assert!(ends_in_grep("docker ps -a | grep seerr"));
        assert!(!ends_in_grep("docker ps -a | grep x | wc -l"));
        assert!(!ends_in_grep("cat /etc/shadow | grep x"));
        assert!(!ends_in_grep("df -h"));
    }

    #[test]
    fn inspect_step_never_asks_for_secrets() {
        let s = Step::InspectContainer {
            name: "vaultwarden".into(),
        };
        let p = validate(&plan(vec![s.clone()], Risk::Low)).unwrap();
        assert_eq!(p.risk, Risk::Low);
        assert!(auto_ok(&p), "reading is routine for every container");
        let a = argv(&s);
        assert_eq!((a[1].as_str(), a[a.len() - 2].as_str()), ("inspect", "--"));
        for bad in [
            ".Env",
            "Labels",
            "Cmd",
            "Args",
            "Entrypoint",
            ".Log",
            ".Path",
        ] {
            assert!(!a[5].contains(bad), "{bad}");
        }
        assert!(!render(&s).contains("{{"));
    }

    #[test]
    fn read_only_shell_table() {
        let ok = [
            "df -h",
            "lsblk -d -o NAME,SIZE,ROTA,MODEL",
            "systemctl status jellyfin",
            "journalctl -u jellyfin -n 50 --no-pager",
            "docker ps -a",
            "docker stats --no-stream",
            "ip addr show",
            "du -sh /srv/media",
            "ip -br a",
            "ip link show dev eth0",
            "docker compose logs web",
            "docker system df",
            "zpool status",
            "btrfs filesystem usage /",
            "smartctl -a /dev/sda",
            "nvidia-smi -q",
            "uptime",
            "systemctl list-units --failed --no-pager",
            "date +%s",
            "hostname -f",
            "ss -tlnp",
            "docker logs --tail 50 web",
        ];
        for c in ok {
            assert!(read_only_shell(c), "{c}");
        }
        let long = format!("ls {}", "a".repeat(201));
        let many = "ls a b c d e f g h i j k l";
        let bad = [
            "df -h; rm -rf /",
            "df -h | sh",
            "ls $(id)",
            "systemctl restart x",
            "systemctl stop x",
            "journalctl --vacuum-size=1M",
            "journalctl -f",
            "journalctl --follow",
            "journalctl --fol",
            "journalctl --vac=1M",
            "journalctl -fu x",
            "journalctl --rotate",
            "docker rm x",
            "docker logs -f x",
            "docker logs --follow x",
            "docker stats",
            "ip route add 1.2.3.4 dev x",
            "ip addr a 1.2.3.4/24 dev eth0",
            "ip addr del 1.2.3.4/24",
            "ip link set eth0 down",
            "/bin/df",
            "sudo df",
            "env df",
            "rm -rf /",
            "cat /etc/shadow",
            "find / -delete",
            "ls 'a'",
            "ls \"a\"",
            "df  -h",
            "",
            " ",
            "ls *",
            "ls a\nb",
            "ls a\tb",
            "ls a\rb",
            "ls a\u{202E}b",
            "ls a\u{e9}",
            "echo hi",
            "date 010112002026",
            "date -s 2020-01-01",
            "hostname evil",
            "ss -K",
            "ss --kill",
            "sensors -s",
            "smartctl -t long /dev/sda",
            "smartctl -a",
            "nvidia-smi -pm 1",
            "systemctl status x --now",
            "systemctl daemon-reload",
            "docker exec x sh",
            "docker compose up",
            "docker compose logs -f",
            "zpool destroy x",
            "zfs destroy x",
            "btrfs filesystem resize 1 /",
            "ls >x",
            "ls a&b",
            "ls a#b",
            "ls ~",
            "ls a\\b",
            "ls !x",
            "ls {a,b}",
            "ls [a]",
            "ls a?",
            many,
            long.as_str(),
        ];
        for c in bad {
            assert!(!read_only_shell(c), "{c:?}");
        }
        assert!(read_only_shell("ls /a /b /c /d /e /f /g /h /i /j /k")); // 12 tokens
    }

    #[test]
    fn auto_ok_needs_every_step_routine() {
        let ro = plan(vec![Step::DiskUsage, shell("df -h")], Risk::High);
        assert!(auto_ok(&ro));
        let logs = Step::Logs {
            target: "jellyfin".into(),
            lines: 50,
        };
        let rs = Step::RestartContainer {
            name: "sonarr".into(),
        };
        assert!(auto_ok(&plan(vec![logs, rs], Risk::High)));
        assert!(!auto_ok(&plan(
            vec![Step::DiskUsage, shell("systemctl restart x")],
            Risk::High
        )));
        assert!(!auto_ok(&plan(vec![], Risk::Low)));
        let prot = Step::RestartUnit {
            unit: "foo-model.service".into(),
        };
        assert!(!auto_ok(&plan(vec![prot], Risk::High)));
    }

    #[test]
    fn tap_containers_are_never_auto() {
        let restart = |n: &str| Step::RestartContainer { name: n.into() };
        let update = |n: &str| Step::UpdateContainer { name: n.into() };
        for n in [
            "db",
            "immich_postgres",
            "Nextcloud-Redis",
            "paperless-broker-1",
            "mariadb",
            "vaultwarden",
            "gateway-web",
            "finance-finance-worker-1",
            "forgejo",
            "caddy",
            "adguardhome",
            "open-webui",
            "heart-search",
            "cloudflared",
            "netbird",
        ] {
            assert!(needs_tap(n), "{n}");
            for s in [restart(n), update(n)] {
                let p = plan(vec![Step::DiskUsage, s], Risk::Medium);
                assert!(validate(&p).is_ok(), "still possible with a tap: {n}");
                assert!(!auto_ok(&p), "{n}");
            }
        }
        for n in ["sonarr", "jellyfin", "freshrss", "uptime-kuma", "gluetun"] {
            let p = plan(vec![restart(n), update(n)], Risk::Medium);
            assert!(auto_ok(&p), "{n}");
        }
        assert!(needs_tap("foo-model"));
        assert!(validate(&plan(vec![update("foo-model")], Risk::Low)).is_err());
        assert!(validate(&plan(vec![update("--help")], Risk::Low)).is_err());
        let v = validate(&plan(vec![update("sonarr")], Risk::Low)).unwrap();
        assert_eq!(v.risk, Risk::Medium);
        assert!(render(&update("sonarr")).starts_with("update container sonarr"));
        let s: Step =
            serde_json::from_str(r#"{"action":"update_container","name":"sonarr"}"#).unwrap();
        assert_eq!(s, update("sonarr"));
    }

    #[test]
    fn floors_raise_risk() {
        let v = validate(&plan(vec![shell("ls")], Risk::Low)).unwrap();
        assert_eq!(v.risk, Risk::High);
        let v = validate(&plan(
            vec![Step::RestartContainer {
                name: "sonarr".into(),
            }],
            Risk::Low,
        ))
        .unwrap();
        assert_eq!(v.risk, Risk::Medium);
        let v = validate(&plan(vec![Step::DiskUsage], Risk::Low)).unwrap();
        assert_eq!(v.risk, Risk::Low);
        // never lowered
        let v = validate(&plan(vec![Step::DiskUsage], Risk::High)).unwrap();
        assert_eq!(v.risk, Risk::High);
    }

    #[test]
    fn protected_units_refused() {
        for u in [
            "example-model-router.service",
            "example-dev-model.service",
            "foo-model.service",
        ] {
            assert!(
                validate(&plan(vec![Step::RestartUnit { unit: u.into() }], Risk::Low)).is_err(),
                "{u}"
            );
            assert!(
                validate(&plan(
                    vec![Step::Logs {
                        target: u.into(),
                        lines: 10
                    }],
                    Risk::Low
                ))
                .is_err(),
                "{u}"
            );
        }
        for c in [
            "nvidia-smi -r",
            "systemctl stop example-gpu-curfew.service",
            "rm /var/lib/wren-ops/stop",
            "x foo-model.service",
        ] {
            assert!(validate(&plan(vec![shell(c)], Risk::High)).is_err(), "{c}");
        }
    }

    #[test]
    fn limits_enforced() {
        let bad = |s| validate(&plan(vec![s], Risk::Low)).is_err();
        assert!(bad(Step::RestartUnit { unit: "a b".into() }));
        assert!(bad(Step::RestartContainer { name: "".into() }));
        assert!(bad(Step::RestartContainer {
            name: "a".repeat(129)
        }));
        assert!(bad(Step::Logs {
            target: "x".into(),
            lines: 2001
        }));
        assert!(bad(shell("")));
        assert!(bad(shell(&"a".repeat(4001))));
        assert!(validate(&plan(vec![Step::DiskUsage; 21], Risk::Low)).is_err());
        let mut p = plan(vec![], Risk::Low);
        p.summary = "a".repeat(501);
        assert!(validate(&p).is_err());
        p.summary.clear();
        p.undo = "a".repeat(1001);
        assert!(validate(&p).is_err());
    }

    #[test]
    fn digest_is_stable_and_order_independent() {
        let a: Plan = serde_json::from_str(
            r#"{"id":"p1","host":"media-server","summary":"s","steps":[{"action":"logs","target":"x","lines":5}],"risk":"low","undo":"u"}"#,
        )
        .unwrap();
        let b: Plan = serde_json::from_str(
            r#"{"undo":"u","risk":"low","steps":[{"lines":5,"target":"x","action":"logs"}],"summary":"s","host":"media-server","id":"p1"}"#,
        )
        .unwrap();
        assert_eq!(digest(&a), digest(&b));
        assert_eq!(digest(&a).len(), 64);
        let mut c = a.clone();
        c.steps = vec![Step::Logs {
            target: "x".into(),
            lines: 6,
        }];
        assert_ne!(digest(&a), digest(&c));
        // summary and undo are not covered
        let mut d = a.clone();
        d.summary = "other".into();
        assert_eq!(digest(&a), digest(&d));
    }

    #[test]
    fn render_matches_card_text() {
        let r = |s| render(&s);
        assert_eq!(
            r(Step::RestartUnit {
                unit: "jellyfin.service".into()
            }),
            "systemctl restart -- jellyfin.service"
        );
        assert_eq!(
            r(Step::RestartContainer {
                name: "sonarr".into()
            }),
            "docker restart -- sonarr"
        );
        assert_eq!(
            r(Step::Logs {
                target: "x.service".into(),
                lines: 200
            }),
            "journalctl -u x.service -n 200 --no-pager"
        );
        assert_eq!(
            r(Step::Logs {
                target: "x".into(),
                lines: 200
            }),
            "docker logs --tail 200 -- x"
        );
        assert_eq!(r(Step::DiskUsage), "df -h");
        assert_eq!(r(shell("ls -l")), "ls -l");
    }

    #[test]
    fn argv_matches_render() {
        let t = Step::Logs {
            target: "foo.timer".into(),
            lines: 5,
        };
        assert_eq!(
            argv(&t),
            ["journalctl", "-u", "foo.timer", "-n", "5", "--no-pager"]
        );
        assert_eq!(render(&t), argv(&t).join(" "));
        let t = Step::RestartUnit {
            unit: "a.service".into(),
        };
        assert_eq!(argv(&t), ["systemctl", "restart", "--", "a.service"]);
        assert_eq!(argv(&shell("ls | wc")), ["/bin/sh", "-c", "ls | wc"]);
    }

    #[test]
    fn suffixless_instance_and_case_variants_refused() {
        for u in [
            "example-model-router",
            "example-fast-model",
            "example-dev-model",
            "example-gpu-curfew",
            "foo-model",
            "example-dev-model@x.service",
            "foo-model@1",
            "Example-Dev-Model",
            "EXAMPLE-MODEL-ROUTER.SERVICE",
            "foo-model.socket",
        ] {
            assert!(
                validate(&plan(vec![Step::RestartUnit { unit: u.into() }], Risk::Low)).is_err(),
                "{u}"
            );
            assert!(
                validate(&plan(
                    vec![Step::Logs {
                        target: u.into(),
                        lines: 1
                    }],
                    Risk::Low
                ))
                .is_err(),
                "{u}"
            );
            assert!(
                validate(&plan(
                    vec![Step::RestartContainer { name: u.into() }],
                    Risk::Low
                ))
                .is_err(),
                "{u}"
            );
        }
        for c in [
            "systemctl stop example-dev-model",
            "systemctl stop example-gpu-curfew",
            "NVIDIA-smi",
            "systemctl stop Foo-Model",
            "touch /VAR/lib/wren-ops/STOP",
        ] {
            assert!(validate(&plan(vec![shell(c)], Risk::High)).is_err(), "{c}");
        }
        assert!(
            validate(&plan(
                vec![Step::RestartUnit {
                    unit: "jellyfin".into()
                }],
                Risk::Low
            ))
            .is_ok()
        );
    }

    #[test]
    fn invisible_characters_refused() {
        for c in [
            '\u{202E}',
            '\u{200B}',
            '\u{200F}',
            '\u{202A}',
            '\u{2060}',
            '\u{2064}',
            '\u{2066}',
            '\u{2069}',
            '\u{FEFF}',
            '\u{61C}',
            '\u{2028}',
            '\u{2029}',
            '\u{AD}',
            '\u{E0041}',
            '\u{E0000}',
            '\u{E007F}',
            '\r',
            '\u{1b}',
            '\0',
            '\u{7f}',
            '\u{85}',
        ] {
            let text = format!("ls {c}x");
            let e = validate(&plan(vec![shell(&text)], Risk::High)).unwrap_err();
            assert!(e.contains(&format!("U+{:04X}", c as u32)), "{e}");
            let mut p = plan(vec![Step::DiskUsage], Risk::Low);
            p.summary = text.clone();
            assert!(validate(&p).unwrap_err().contains("summary"));
            let mut p = plan(vec![Step::DiskUsage], Risk::Low);
            p.undo = text;
            assert!(validate(&p).unwrap_err().contains("undo"));
        }
        assert!(
            validate(&plan(
                vec![shell("for i in 1 2; do\n\techo $i\ndone")],
                Risk::High
            ))
            .is_ok()
        );
        assert_eq!(visible("a\u{202E}b\nc\u{0}"), "a\\u{202E}b\nc\\u{0000}");
        assert_eq!(
            visible("a\u{AD}b\u{2028}\u{E0041}"),
            "a\\u{00AD}b\\u{2028}\\u{E0041}"
        );
        assert_eq!(visible("plain ünïcode"), "plain ünïcode");
    }

    #[test]
    fn leading_dash_refused() {
        for n in ["--help", "-f", "--all"] {
            assert!(
                validate(&plan(vec![Step::RestartUnit { unit: n.into() }], Risk::Low)).is_err(),
                "{n}"
            );
            assert!(
                validate(&plan(
                    vec![Step::RestartContainer { name: n.into() }],
                    Risk::Low
                ))
                .is_err(),
                "{n}"
            );
            assert!(
                validate(&plan(
                    vec![Step::Logs {
                        target: n.into(),
                        lines: 1
                    }],
                    Risk::Low
                ))
                .is_err(),
                "{n}"
            );
        }
    }
}
