//! `pulse-mcp [--socket PATH]`: Hermes spawns this; it talks to pulse-hub's Wren socket.
//! Default socket: /run/pulse-hub/wren.sock.

use serde_json::Value;
use std::io::{BufRead, Write};

/// Waits up to `wait` for the hub's socket. Nothing has been sent yet, so trying again is safe.
#[cfg(unix)]
fn connect(
    path: &str,
    wait: std::time::Duration,
) -> Result<std::os::unix::net::UnixStream, String> {
    let end = std::time::Instant::now() + wait;
    loop {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(s) => return Ok(s),
            Err(e) if std::time::Instant::now() >= end => return Err(e.to_string()),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(500)),
        }
    }
}

#[cfg(unix)]
fn backend(path: String) -> impl FnMut(Value) -> Result<Value, String> {
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    let mut conn: Option<(BufReader<UnixStream>, UnixStream)> = None;
    move |req: Value| {
        // Only a request the hub never got is sent again: repeating one it did get could run a
        // plan twice. A closed connection fails the write.
        for _ in 0..2 {
            if conn.is_none() {
                // The hub may still be starting, and Hermes gives up on us for good if we fail now.
                let s = connect(&path, std::time::Duration::from_secs(20))?;
                // Longer than the hub's 90 s wait for an automatic plan (`ops::INLINE_WAIT`).
                s.set_read_timeout(Some(std::time::Duration::from_secs(120)))
                    .ok();
                conn = Some((BufReader::new(s.try_clone().map_err(|e| e.to_string())?), s));
            }
            let (r, w) = conn.as_mut().expect("connected");
            // One write for the whole line, so a failure means no complete request arrived.
            if w.write_all(format!("{req}\n").as_bytes()).is_err() {
                conn = None; // hub restarted: reconnect once
                continue;
            }
            let mut line = String::new();
            if r.read_line(&mut line).is_ok_and(|n| n > 0) {
                return serde_json::from_str(&line).map_err(|e| e.to_string());
            }
            conn = None; // a late reply must not answer the next request
            return Err("no reply in time; the call may still have taken effect, so check before repeating it".into());
        }
        Err("no reply from pulse-hub".into())
    }
}

#[cfg(not(unix))]
fn backend(_: String) -> impl FnMut(Value) -> Result<Value, String> {
    |_| Err("pulse-mcp needs a Unix socket (Linux)".to_string())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut socket = "/run/pulse-hub/wren.sock".to_string();
    while let Some(a) = args.next() {
        match (a.as_str(), args.next()) {
            ("--socket", Some(p)) => socket = p,
            _ => {
                eprintln!("usage: pulse-mcp [--socket PATH]");
                std::process::exit(2);
            }
        }
    }
    let mut backend = backend(socket);
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => pulse_mcp::handle(&msg, &mut backend),
            Err(_) => Some(serde_json::json!({ "jsonrpc": "2.0", "id": null,
                "error": { "code": -32700, "message": "parse error" } })),
        };
        if let Some(r) = reply
            && writeln!(out, "{r}").and_then(|_| out.flush()).is_err()
        {
            break;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A request the hub took but never answered is not sent again; a stale connection is replaced.
    #[test]
    fn never_repeats_a_delivered_request() {
        use std::io::BufReader;
        let path = std::env::temp_dir().join(format!("pulse-mcp-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let l = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let hub = std::thread::spawn(move || {
            let mut got = vec![];
            for answer in [true, false, true] {
                let (mut s, _) = l.accept().unwrap();
                let mut line = String::new();
                BufReader::new(s.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                got.push(line.trim().to_string());
                if answer {
                    s.write_all(b"{\"ok\":1}\n").unwrap();
                }
            }
            got
        });
        let mut b = backend(path.to_string_lossy().into_owned());
        let first = b(serde_json::json!(1));
        std::thread::sleep(std::time::Duration::from_millis(200)); // the hub hangs up
        let second = b(serde_json::json!(2));
        let third = b(serde_json::json!(3));
        assert!(first.is_ok());
        assert!(second.unwrap_err().contains("may still have taken effect"));
        assert!(third.is_ok());
        assert_eq!(hub.join().unwrap(), ["1", "2", "3"]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_hub_that_starts_late_is_waited_for() {
        let path = std::env::temp_dir().join(format!("pulse-mcp-late-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let at = path.clone();
        let hub = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(700));
            std::os::unix::net::UnixListener::bind(&at)
                .unwrap()
                .accept()
                .unwrap();
        });
        let p = path.to_str().unwrap();
        assert!(connect(p, std::time::Duration::from_secs(10)).is_ok());
        hub.join().unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(connect(p, std::time::Duration::ZERO).is_err());
    }
}
