//! wren-execd: socket-activated root executor (see `deploy/wren-execd.socket`).
//!
//! Flags: `--allow-uid UID` (required: the hub's user), `--socket PATH` (only without socket
//! activation), `--ledger PATH`, `--stop-flag PATH` (must be `wren_ops::STOP_FLAG`),
//! `--media-ssh "ssh -i … user@host"` (split on whitespace), `--restartable PATH` (allowlist of
//! restartable units, default `/etc/wren-execd/restartable`), `--tap PATH` (more containers that
//! need the owner's approval, default `/etc/wren-execd/tap`). Both are read on every request.
//! `--media-trust-uid UID` (repeatable): an account on the media server, besides root, whose
//! compose files an automatic update may use. Only give it one that has sudo there.

#[cfg(not(unix))]
fn main() {
    eprintln!("wren-execd runs on Linux only");
    std::process::exit(1);
}

#[cfg(unix)]
fn main() {
    if let Err(e) = serve() {
        eprintln!("wren-execd: {e}");
        std::process::exit(1);
    }
}

/// The connected peer's uid (`SO_PEERCRED`), or `None` if the kernel would not say.
#[cfg(unix)]
fn peer_uid(c: &std::os::unix::net::UnixStream) -> Option<u32> {
    use std::os::unix::io::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` and `len` are valid for writes and sized for SO_PEERCRED.
    let rc = unsafe {
        libc::getsockopt(
            c.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    (rc == 0 && len as usize == std::mem::size_of::<libc::ucred>()).then_some(cred.uid)
}

/// One `\n`-terminated line of at most `max` bytes, read within `limit` in total.
#[cfg(unix)]
fn read_request(
    c: &mut std::os::unix::net::UnixStream,
    max: usize,
    limit: std::time::Duration,
) -> Option<String> {
    use std::io::Read;
    let deadline = std::time::Instant::now() + limit;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    while !buf.contains(&b'\n') {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() || buf.len() > max {
            return None;
        }
        c.set_read_timeout(Some(left)).ok()?;
        match c.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    // Exactly one line: anything after the newline is not part of a valid request.
    if !buf.ends_with(b"\n") || buf.iter().filter(|&&b| b == b'\n').count() != 1 {
        return None;
    }
    String::from_utf8(buf).ok()
}

#[cfg(unix)]
fn serve() -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::io::FromRawFd;
    use std::os::unix::net::UnixListener;
    use std::time::Duration;

    /// The hub sends a plan of at most 20 steps; anything near this size is not one.
    const MAX_REQUEST: usize = 1 << 20;

    let mut cfg = wren_execd::Config::default();
    let mut socket = None;
    let mut allow_uid = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--allow-uid" => {
                let v = val()?;
                allow_uid = Some(
                    v.parse::<u32>()
                        .map_err(|_| format!("bad --allow-uid {v:?}"))?,
                )
            }
            "--socket" => socket = Some(val()?),
            "--ledger" => cfg.ledger = val()?.into(),
            "--stop-flag" => cfg.stop_flag = val()?.into(),
            "--restartable" => cfg.restartable = val()?.into(),
            "--media-trust-uid" => {
                let v = val()?;
                cfg.media_trusted_ids.push(
                    v.parse()
                        .map_err(|_| format!("bad --media-trust-uid {v:?}"))?,
                )
            }
            "--tap" => cfg.tap = val()?.into(),
            "--media-ssh" => cfg.media_ssh = val()?.split_whitespace().map(String::from).collect(),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    let allow_uid = allow_uid.ok_or("--allow-uid is required (the hub's uid)")?;
    // The hub runs as the owner's own sudo account, so its compose files add no privilege here.
    cfg.trusted_ids.push(allow_uid);
    if cfg.media_ssh.is_empty() {
        return Err("--media-ssh is empty".into());
    }
    // Shell steps are refused when they mention wren_ops::STOP_FLAG; any other path would let a
    // plan remove the flag that is meant to stop it.
    if cfg.stop_flag != std::path::Path::new(wren_ops::STOP_FLAG) {
        return Err(format!("--stop-flag must be {}", wren_ops::STOP_FLAG));
    }

    let activated = std::env::var("LISTEN_FDS").as_deref() == Ok("1")
        && std::env::var("LISTEN_PID").ok() == Some(std::process::id().to_string());
    let listener = if activated {
        // systemd passes the one listening socket as fd 3, without close-on-exec; set it so
        // root's child commands don't inherit it.
        // SAFETY: plain fcntl on an fd number; the result is checked.
        if unsafe { libc::fcntl(3, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return Err("socket activation: fd 3 is not open".into());
        }
        // SAFETY: fd 3 is open (checked above) and nothing else in this process owns it.
        unsafe { UnixListener::from_raw_fd(3) }
    } else {
        let p = socket.ok_or("no socket: start through wren-execd.socket or pass --socket PATH")?;
        let l = UnixListener::bind(&p).map_err(|e| format!("bind {p}: {e}"))?;
        // Only root without socket activation: the socket unit grants the hub's group instead.
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod {p}: {e}"))?;
        l
    };

    // One connection at a time: plans never run concurrently, and the ledger check-then-append
    // needs no lock.
    loop {
        let mut c = match listener.accept() {
            Ok((c, _)) => c,
            Err(e) => {
                eprintln!("wren-execd: accept: {e}");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        // The socket's group admits more than the hub; only the hub's uid is served.
        match peer_uid(&c) {
            Some(uid) if wren_execd::peer_allowed(uid, allow_uid) => {}
            uid => {
                let n = uid.map_or("unknown".to_string(), |u| u.to_string());
                eprintln!("wren-execd: refused peer uid={n}");
                continue; // dropping `c` closes it
            }
        }
        let _ = c.set_write_timeout(Some(Duration::from_secs(10)));
        // A silent client must not block everyone else: 10 s for the whole request.
        let reply = match read_request(&mut c, MAX_REQUEST, Duration::from_secs(10)) {
            Some(line) => wren_execd::handle(&line, &cfg),
            None => wren_execd::refused("the request was not one complete line"),
        };
        // The hub may have given up; the ledger already has the outcome.
        let _ = c.write_all(format!("{reply}\n").as_bytes());
    }
}
