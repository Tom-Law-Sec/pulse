//! Looking at files as root. The reading steps run without a tap while the owner's reading
//! permission lasts, so what they may open, and what is hidden in it, is decided here.

use crate::{Plan, Step, path, read_only_shell, unit_name, valid_name};

/// What comes after one of these in a line is hidden.
const NAMES: &[&str] = &[
    "passw",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "_key",
    "-key",
    "psk",
    "credential",
    "authorization",
    "bearer",
    "cookie",
    "pwd",
    "_pass",
    "-pass",
    "pass=",
    "pass:",
    "pw=",
    "pw:",
    "_auth",
];

/// Where system, app and log files live. Home directories, `/proc` and `/dev` are not here.
const ROOTS: &[&str] = &[
    "/etc",
    "/usr/local",
    "/usr/lib",
    "/opt",
    "/srv",
    "/var/log",
    "/var/lib",
    "/run/systemd",
];

/// A path with one of these in it, in any case, is never opened: secrets, the owner's money and
/// mail, and what guards Wren itself.
const DENIED: &[&str] = &[
    "secret",
    "token",
    "passw",
    "shadow",
    "credential",
    "private",
    "key",
    "cookie",
    "session",
    "sudoers",
    ".ssh",
    ".env",
    ".gnupg",
    ".git",
    "gnupg",
    "system-connections",
    "wpa_supplicant",
    "wireguard",
    "netbird",
    "letsencrypt",
    "acme",
    "backup",
    "finance",
    "vaultwarden",
    "gate",
    "wren",
    "pulse",
    "hermes",
    "heart",
    "mail",
    "rak",
    "creds",
    "auth.txt",
    "id_rsa",
    "id_dsa",
    "id_ec",
    "id_ed",
    ".pass",
    "forgejo",
    "gitea",
    // Container settings with their environment, volumes and images.
    "/var/lib/docker",
    "/var/lib/containerd",
    "/var/lib/containers",
];
const DENIED_ENDINGS: &[&str] = &[
    ".pem", ".p12", ".pfx", ".kdbx", ".jks", ".ovpn", ".db", ".sqlite", ".sqlite3", ".sql",
    ".dump", ".csv", ".eml", ".ofx", ".qif", ".pdf", "-wal", ".env",
];
/// Apps that keep the owner's documents: only their configuration and logs are opened.
const DOCUMENTS: &[&str] = &["nextcloud", "paperless", "immich", "obsidian", "webui"];
const PLAIN: &[&str] = &[".yml", ".yaml", ".conf", ".log"];

/// Whether a reading step may open this path. wren-execd asks again about the path that was
/// really opened, after every link.
pub fn check_path(p: &str, dir: bool) -> Result<(), String> {
    if !path(p) {
        return Err(format!("{p:?} must be a plain absolute path"));
    }
    allowed(p, dir)
}

/// The rule alone, for a resolved path, which may hold any character.
pub fn allowed(p: &str, dir: bool) -> Result<(), String> {
    let l = p.to_lowercase();
    let no = |why: &str| Err(format!("{p} can't be opened by a reading step: {why}"));
    if !ROOTS
        .iter()
        .any(|r| l == *r || l.starts_with(&format!("{r}/")))
    {
        return no(
            "only system, app and log files under /etc, /usr/local, /usr/lib, /opt, /srv, /var/log and /var/lib can",
        );
    }
    let ada = |c: &str| c == "ada" || c.starts_with("ada-") || c.starts_with("ada_");
    if DENIED.iter().any(|d| l.contains(d)) || l.split('/').any(ada) {
        return no("it may hold secrets or private data");
    }
    if !dir
        && (DENIED_ENDINGS.iter().any(|e| l.ends_with(e))
            || DOCUMENTS.iter().any(|d| l.contains(d)) && !PLAIN.iter().any(|e| l.ends_with(e)))
    {
        return no("it may hold secrets or private data");
    }
    Ok(())
}

/// Most of a file that is looked at, from its start.
pub const MAX_FILE: usize = 4 << 20;

/// One fixed script per step. Its first line of output is the path that was really opened, read
/// from the open descriptor or the directory it is in, so a link swapped meanwhile can't hide it.
pub fn argv(s: &Step) -> Vec<String> {
    const OPEN: &str = r#"exec 3<"$1" && [ -f /proc/self/fd/3 ] && readlink /proc/self/fd/3 && "#;
    const ENTER: &str = r#"cd -P "$1" && /bin/pwd -P && "#;
    let (script, args) = match s {
        // The whole file: what to hide is decided on all of it, then wren-execd takes the lines.
        Step::ReadFile { path, .. } | Step::SearchFile { path, .. } => {
            (format!("{OPEN}head -c {MAX_FILE} <&3"), vec![path.clone()])
        }
        Step::ListDir { path } => (format!("{ENTER}ls -la"), vec![path.clone()]),
        Step::FindFiles { path, name } => (
            format!(r#"{ENTER}find . -xdev -maxdepth 6 -name "$2" | head -n 100"#),
            vec![path.clone(), name.clone()],
        ),
        _ => return vec![],
    };
    ["/bin/sh".into(), "-c".into(), script, "look".into()]
        .into_iter()
        .chain(args)
        .collect()
}

/// `text` with what looks like a secret replaced: the rest of a line after a telling name and its
/// separator, a login inside an address, and long random strings.
pub fn redact(text: &str) -> String {
    const HIDDEN: &str = "[hidden]";
    if text.contains("PRIVATE KEY") {
        return format!("{HIDDEN}: this holds a private key");
    }
    let base64 = |c: char| c.is_ascii_alphanumeric() || "+/=".contains(c);
    let line = |l: &str| -> String {
        // A line of a key file whose header was not read.
        if l.trim().len() >= 40 && l.trim().chars().all(base64) {
            return HIDDEN.into();
        }
        let low = l.to_ascii_lowercase(); // same byte offsets as `l`
        let cut = NAMES
            .iter()
            .filter_map(|n| {
                let i = low.find(n)? + n.len();
                // "token expired" in a log is worth reading; "password x" is not worth the risk.
                let word = low[..i].rfind([' ', '\t', '"', '\'']).map_or(0, |w| w + 1);
                let spaced = ["passw", "passphrase", "psk", "bearer", "authorization"].contains(n)
                    || low[word..].starts_with('-'); // `--token x`
                let sep = |c: char| "=:>".contains(c) || spaced && c == ' ';
                low[i - 1..].find(sep).map(|j| i + j)
            })
            .filter(|i| !l[*i..].trim().is_empty())
            .min();
        let mut out = match cut {
            Some(i) => format!("{}{HIDDEN}", &l[..i]),
            None => l.to_string(),
        };
        // A password hash: `$2b$...`, `$6$...`, `$argon2id$...`.
        if let Some(i) = out.match_indices('$').map(|(i, _)| i).find(|i| {
            let id = &out[i + 1..];
            let n = id.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(0);
            (1..=10).contains(&n) && id[n..].starts_with('$')
        }) {
            out = format!("{}{HIDDEN}", &out[..i]);
        }
        let mut from = 0;
        while let Some(i) = out[from..].find("://").map(|i| from + i + 3) {
            let end = out[i..]
                .find(|c: char| c.is_whitespace() || "'\"".contains(c))
                .map_or(out.len(), |e| i + e);
            if let Some(at) = out[i..end].rfind('@') {
                out.replace_range(i..i + at, HIDDEN);
            }
            from = i;
        }
        let word = |c: char| c.is_ascii_alphanumeric() || "_+=".contains(c);
        let mut done = String::new();
        let mut rest = out.as_str();
        while !rest.is_empty() {
            let n = rest.find(|c| !word(c)).unwrap_or(rest.len());
            let (w, tail) = rest.split_at(n);
            let has = |f: fn(&char) -> bool| w.chars().any(|c| f(&c));
            let (digit, lower, upper) = (
                has(char::is_ascii_digit),
                has(char::is_ascii_lowercase),
                has(char::is_ascii_uppercase),
            );
            let random =
                digit && (w.len() >= 20 && lower && upper || w.len() >= 32 && (lower || upper));
            done.push_str(if random { HIDDEN } else { w });
            let m = tail.find(word).unwrap_or(tail.len());
            done.push_str(&tail[..m]);
            rest = &tail[m..];
        }
        done
    };
    // A name with nothing after its separator: the value is on the next, deeper lines.
    let mut under: Option<usize> = None;
    let mut out = vec![];
    for l in text.split('\n') {
        if l.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        // A list may sit at the same depth as its name.
        let indent = l.len() - l.trim_start().len();
        if under.is_some_and(|u| indent > u || indent == u && l.trim_start().starts_with("- ")) {
            out.push(HIDDEN.to_string());
            continue;
        }
        let low = l
            .trim_end()
            .trim_end_matches(['|', '-', ' '])
            .to_ascii_lowercase();
        let opens = low.ends_with([':', '=', '>', '"']) && NAMES.iter().any(|n| low.contains(n));
        under = opens.then_some(indent);
        out.push(line(l));
    }
    out.join("\n")
}

/// The words of one simple command, quotes taken off. `None` if the shell would do more with it.
fn words(text: &str) -> Option<Vec<String>> {
    let (mut out, mut cur, mut open) = (vec![], None::<String>, None::<char>);
    for c in text.chars() {
        match (open, c) {
            (Some(q), c) if c == q => open = None,
            (Some('"'), '$' | '`' | '\\') | (_, '\n') => return None,
            (Some(_), c) => cur.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                open = Some(c);
                cur.get_or_insert_default();
            }
            (None, ' ') => out.extend(cur.take()),
            (None, c) if ";|&<>$`(){}[]\\*?!~#".contains(c) => return None,
            (None, c) => cur.get_or_insert_default().push(c),
        }
    }
    out.extend(cur);
    open.is_none().then_some(out)
}

/// The structured step that does what a plain shell command does, if there is one.
fn structured(command: &str) -> Option<Step> {
    let w = words(command.trim())?;
    let w: Vec<&str> = w.iter().map(String::as_str).collect();
    let read = |path: &str, from: u32, lines: u32| {
        Some(Step::ReadFile {
            path: path.into(),
            from,
            lines: lines.clamp(1, 1000),
        })
    };
    let num = |v: &str| v.parse::<u32>().ok();
    match w.as_slice() {
        ["cat", p] => read(p, 1, 1000),
        ["head", p] => read(p, 1, 10),
        ["head", "-n", n, p] => read(p, 1, num(n)?),
        ["head", n, p] => read(p, 1, num(n.strip_prefix("-n").or(n.strip_prefix('-'))?)?),
        ["sed", "-n", range, p] => {
            let range = range.strip_suffix('p')?;
            let (a, b) = range.split_once(',').unwrap_or((range, range));
            let (a, b) = (num(a)?, num(b)?);
            read(p, a, b.checked_sub(a)?.checked_add(1)?)
        }
        ["grep", rest @ ..] => {
            let n = rest.iter().take_while(|x| x.starts_with('-')).count();
            let flags: String = rest[..n].iter().map(|f| &f[1..]).collect();
            let [pattern, p] = rest[n..] else { return None };
            if !flags.chars().all(|c| "nEi".contains(c)) {
                return None;
            }
            let mut pattern = pattern.to_string();
            if !flags.contains('E') {
                // Basic to extended: only the alternation differs in what is translated here.
                pattern = pattern.replace(r"\|", "\u{1}");
                if pattern.contains(['(', ')', '+', '?', '{', '}', '|', '\\']) {
                    return None;
                }
                pattern = pattern.replace('\u{1}', "|");
            }
            (!flags.contains('i')).then(|| Step::SearchFile {
                path: p.into(),
                pattern,
            })
        }
        ["find", p, "-name", name] => Some(Step::FindFiles {
            path: p.to_string(),
            name: name.to_string(),
        }),
        ["find", p, "-maxdepth", _, "-name", name] | ["find", p, "-name", name, "-maxdepth", _] => {
            Some(Step::FindFiles {
                path: p.to_string(),
                name: name.to_string(),
            })
        }
        ["docker", "inspect", rest @ ..] => {
            let mut names = rest.iter().filter(|x| valid_name(x));
            let name = names.next()?.to_string();
            names
                .next()
                .is_none()
                .then_some(Step::InspectContainer { name })
        }
        ["systemctl", "restart", unit] => Some(Step::RestartUnit {
            unit: unit_name(unit),
        }),
        ["docker", "restart", name] => Some(Step::RestartContainer {
            name: name.to_string(),
        }),
        _ => None,
    }
}

/// The same plan with shell steps written as structured ones, when that makes the whole plan
/// routine. Otherwise nothing is changed, so the owner is shown what Wren wrote.
pub fn routine_form(p: &Plan) -> Option<Plan> {
    let steps = p
        .steps
        .iter()
        .map(|s| match s {
            Step::Shell { command } if !read_only_shell(command) => structured(command),
            s => Some(s.clone()),
        })
        .collect::<Option<Vec<_>>>()?;
    let q = Plan { steps, ..p.clone() };
    crate::auto_ok(&q).then_some(q)
}

/// True when a plan only looks at things: no reason to bother the owner with a card. Used only to
/// refuse a plan, never to run one.
pub fn looks_only(p: &Plan) -> bool {
    const LOOK: &[&str] = &[
        "cat",
        "grep",
        "egrep",
        "zgrep",
        "head",
        "tail",
        "less",
        "find",
        "ls",
        "stat",
        "file",
        "wc",
        "cut",
        "tr",
        "echo",
        "true",
        "df",
        "du",
        "ps",
        "ss",
        "free",
        "uptime",
        "lsblk",
        "findmnt",
        "readlink",
        "realpath",
        "md5sum",
        "sha256sum",
    ];
    let segment = |t: &str| {
        let w: Vec<&str> = t.split_whitespace().collect();
        match w.as_slice() {
            [] => true,
            ["find", r @ ..] => !r.iter().any(|x| {
                [
                    "-delete", "-ok", "-okdir", "-fls", "-fprint", "-fprint0", "-fprintf",
                ]
                .contains(x)
                    || x.starts_with("-exec")
            }),
            ["sed", "-n", r @ ..] => !r.iter().any(|x| x.starts_with('-')),
            ["sort", r @ ..] => !r
                .iter()
                .any(|x| x.starts_with("-o") || x.starts_with("--o")),
            ["uniq", r @ ..] => r.iter().all(|x| x.starts_with('-')),
            ["ip", r @ ..] => r.len() == 1 || r.contains(&"show") || r.contains(&"list"),
            ["journalctl", r @ ..] => !r.iter().any(|x| {
                ["--vacuum", "--rotate", "--flush", "--sync"]
                    .iter()
                    .any(|b| x.starts_with(b))
            }),
            ["dmesg", r @ ..] => r.iter().all(|x| ["-T", "-H", "--level=err"].contains(x)),
            [
                "docker",
                "inspect" | "logs" | "ps" | "images" | "stats" | "top",
                ..,
            ] => true,
            ["systemctl", v, ..] => {
                [
                    "status",
                    "show",
                    "cat",
                    "is-active",
                    "is-enabled",
                    "is-failed",
                ]
                .contains(v)
                    || v.starts_with("list-")
            }
            [c, ..] => LOOK.contains(c),
        }
    };
    let shell = |c: &str| {
        let c = c.replace("2>/dev/null", "").replace("2>&1", "");
        // In quotes the separators below are plain text: take those parts out first.
        let c: String = c
            .split(['\'', '"'])
            .step_by(2)
            .collect::<Vec<_>>()
            .join("x");
        !c.contains(['>', '<', '`', '\n'])
            && !c.contains("$(")
            && c.split(['|', '&', ';']).all(segment)
    };
    !p.steps.is_empty()
        && p.steps.iter().all(|s| match s {
            Step::Shell { command } => shell(command),
            Step::InspectContainer { .. } | Step::Logs { .. } | Step::DiskUsage => true,
            s => s.reads(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Host, Risk, auto_ok, render, validate};

    fn plan(steps: Vec<Step>) -> Plan {
        Plan {
            id: "x".into(),
            host: Host::MediaServer,
            summary: "s".into(),
            steps,
            risk: Risk::Low,
            undo: String::new(),
        }
    }
    fn sh(c: &str) -> Step {
        Step::Shell { command: c.into() }
    }

    #[test]
    fn secrets_and_private_data_are_never_opened() {
        for p in [
            "/usr/local/sbin/media-storage-supervisor.py",
            "/etc/systemd/system/x.service",
            "/var/log/syslog",
            "/opt/docker/paperless/docker-compose.yml",
            "/var/lib/jellyseerr/settings.json",
            "/etc/adapter.conf",
        ] {
            assert_eq!(check_path(p, false), Ok(()), "{p}");
        }
        for p in [
            "/etc/shadow",
            "/etc/shadow-",
            "/root/.bashrc",
            "/home/<user>/x.conf",
            "/proc/1/environ",
            "/opt/app/.env",
            "/opt/app/prod.env",
            "/opt/app/id.key",
            "/etc/ssh/ssh_host_rsa_key",
            "/etc/wren-execd/tap",
            "/var/lib/Hermes/x.log",
            "/opt/ada/main.py",
            "/opt/docker/finance/app.py",
            "/opt/docker/paperless/media/letter.txt",
            "/var/lib/x/app.db",
            "/var/lib/docker/containers/1/config.v2.json",
            "/etc/../root/x",
            "/etcetera/x",
            "etc/hosts",
        ] {
            assert!(check_path(p, false).is_err(), "{p}");
        }
    }

    #[test]
    fn redacts_values_not_code() {
        for (a, b) in [
            ("DB_PASSWORD=hunter2", "DB_PASSWORD=[hidden]"),
            ("  - API_KEY: abc", "  - API_KEY:[hidden]"),
            ("<ApiKey>abc</ApiKey>", "<ApiKey>[hidden]"),
            ("url=http://me:pw@host/x", "url=http://[hidden]@host/x"),
            ("u http://me:p/w@host", "u http://[hidden]@host"),
            ("    run(args, timeout=10)", "    run(args, timeout=10)"),
            ("x 0123456789abcdef0123456789abcdef y", "x [hidden] y"),
            ("password:", "password:"),
            ("token expired", "token expired"),
            (
                "tokens:\r\n\n- abc\n- def\nport: 1",
                "tokens:\r\n\n[hidden]\n[hidden]\nport: 1",
            ),
            ("X --api-key abc 1", "X --api-key [hidden]"),
            ("  wpa-psk MyWifi", "  wpa-psk [hidden]"),
            ("AuthPass=x", "AuthPass=[hidden]"),
            (
                "abcdefghijklmnopqrstuvwxyz/abcdefghijklmnopqrstuvwxyz",
                "[hidden]",
            ),
            ("SMTP_PASS=x y", "SMTP_PASS=[hidden]"),
            ("bypass: yes, pass: x", "bypass:[hidden]"),
            (
                "password:\n  - abc\nport: 1",
                "password:\n[hidden]\nport: 1",
            ),
            ("u $6$ab$cd/ef", "u [hidden]"),
            ("costs $5 and $6", "costs $5 and $6"),
            ("k abcDEF1234567890abcd", "k [hidden]"),
            ("é password=é", "é password=[hidden]"),
            ("mysql --password abc", "mysql --password [hidden]"),
        ] {
            assert_eq!(redact(a), b);
        }
        assert!(!redact("a\n-----BEGIN PRIVATE KEY-----\nabc").contains("abc"));
    }

    #[test]
    fn shell_reads_become_steps() {
        let f = "/usr/local/sbin/x.py";
        let form = |c: &str| routine_form(&plan(vec![sh(c)])).map(|p| render(&p.steps[0]));
        for (c, want) in [
            (format!("cat {f}"), format!("read {f}, lines 1 to 1000")),
            (
                format!("sed -n 160,205p {f}"),
                format!("read {f}, lines 160 to 205"),
            ),
            (format!("head -20 {f}"), format!("read {f}, lines 1 to 20")),
            (
                format!(r"grep -n 'a b\|c' {f}"),
                format!("search {f} for \"a b|c\""),
            ),
            (
                "systemctl restart x".into(),
                "systemctl restart -- x.service".into(),
            ),
        ] {
            assert_eq!(form(&c), Some(want), "{c}");
        }
        for c in [
            "cat /etc/shadow",
            "cat /etc/hosts; rm x",
            "cat /etc/hosts > /x",
            "sed -n 5,2p /etc/hosts",
            "sed -i s/a/b/ /etc/hosts",
            "grep \"$(id)\" /etc/hosts",
            "docker restart nextcloud",
            "rm /etc/hosts",
        ] {
            assert_eq!(form(c), None, "{c}");
        }
        // One step that is not routine: the plan is left as it was written.
        assert!(routine_form(&plan(vec![sh("cat /etc/hosts"), sh("rm /x")])).is_none());
    }

    #[test]
    fn tells_looking_from_doing() {
        for c in [
            "find /opt /etc -name 'a.yml' -o -name 'b.yml' 2>/dev/null | head -5",
            "ls -la /a 2>/dev/null || ls /b || echo 'not; found'",
            "docker inspect x --format {{.Config.Env}}",
            "cat /root/x",
        ] {
            assert!(looks_only(&plan(vec![sh(c)])), "{c}");
        }
        for c in [
            "cat > /etc/x",
            "echo 1 >> /etc/x",
            "ls && rm x",
            "find / -delete",
            "find / -exec rm {} +",
            "echo $(rm x)",
            "echo \"x\" && reboot",
            "docker exec x ls",
            "ip link set eth0 down",
            "journalctl --vacuum-size=1M",
            "sort -o /etc/x /etc/x",
            "sed -n -i p f",
            "systemctl restart x",
        ] {
            assert!(!looks_only(&plan(vec![sh(c)])), "{c}");
        }
    }

    #[test]
    fn permissions_are_never_routine() {
        let fix = |target: &str, steps| Step::AutoFix {
            target: target.into(),
            steps,
        };
        let ask = Step::AllowReading { minutes: 60 };
        assert!(validate(&plan(vec![ask.clone()])).is_ok());
        assert!(!auto_ok(&plan(vec![ask.clone()])));
        let good = plan(vec![sh("rm /x"), fix("a.service", vec![sh("rm /x")])]);
        let v = validate(&good).unwrap();
        assert_eq!(v.risk, Risk::High);
        assert!(!auto_ok(&v));
        for bad in [
            vec![fix("a", vec![sh("rm /x")])], // no fix before it
            vec![fix("a", vec![sh("x")]), sh("y")],
            vec![sh("x"), fix("a", vec![])],
            vec![sh("x"), fix("a", vec![ask])],
            vec![sh("x"), fix("a", vec![fix("a", vec![sh("x")])])],
            vec![
                sh("x"),
                fix("a", vec![sh("systemctl stop example-dev-model")]),
            ],
            vec![sh("x"), fix("example-dev-model.service", vec![sh("x")])],
            vec![Step::AllowReading { minutes: 9999 }],
        ] {
            assert!(validate(&plan(bad.clone())).is_err(), "{bad:?}");
        }
    }
}
