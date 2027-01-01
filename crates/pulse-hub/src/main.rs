//! pulse-hub CLI.
//!
//! ```text
//! pulse-hub serve   [--data DIR] [--bind 100.64.0.10:8870] [--wren-socket PATH] [--caldav FILE] [--finance TOKEN_FILE]
//!                   [--hermes http://127.0.0.1:8642 --hermes-key FILE]
//!                   [--execd /run/wren-execd.sock] [--stop-flag /var/lib/wren-ops/stop]
//!                   [--auto-approve] [--monitor]
//!                   [--voice http://127.0.0.1:PORT [--voice-key FILE]]
//!                   [--vela-bind 127.0.0.1:8871 --vela-auth http://127.0.0.1:3080/api/v1/auths/ --vela-owner OWUI_USER_ID]
//! pulse-hub pair    [--data DIR] [--url https://100.64.0.10:8870/]
//! pulse-hub devices [--data DIR]
//! pulse-hub revoke  [--data DIR] DEVICE_ID
//! pulse-hub notify  [--data DIR] [--kind checkin|reminder] TITLE BODY
//! ```
//! DIR defaults to `$XDG_DATA_HOME/pulse-hub` or `~/.local/share/pulse-hub`.

use pulse_core::Db;
use pulse_core::hub_client::{fingerprint, pairing_uri};
use pulse_hub::{Hub, PAIR_TTL_MIN, Paths, Store, load_or_make_cert, router, serve, tls_acceptor};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_BIND: &str = "127.0.0.1:8870";

fn usage() -> ! {
    eprintln!(
        "usage: pulse-hub serve|pair|devices|revoke|notify|import-ics [--data DIR] [--bind ADDR] [--url URL] [--kind KIND] [--wren-socket PATH] [--caldav FILE] [--finance TOKEN_FILE] [--hermes URL --hermes-key FILE | --cloud-dir DIR] [--execd SOCKET] [--stop-flag FILE] [--auto-approve] [--monitor] [--voice URL [--voice-key FILE]] [--vela-bind ADDR --vela-auth URL --vela-owner ID] [--quiet-hours 03:00-07:00] [--itinerary 07:00] [--daily-reset 04:00 [--shared-memory]] [--calendar NAME] [DEVICE_ID | TITLE BODY | ICS_FILE]"
    );
    std::process::exit(2)
}

fn default_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(d).join("pulse-hub");
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_else(|| usage());
    PathBuf::from(home).join(".local/share/pulse-hub")
}

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("pulse-hub: {msg}");
    std::process::exit(1)
}

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--pdf-worker")
    {
        std::process::exit(pulse_hub::files::pdf_worker());
    }
    run();
}

#[tokio::main]
async fn run() {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| usage());
    // Check the command before touching the disk, so `--help` or a typo creates nothing.
    if !matches!(
        cmd.as_str(),
        "serve" | "pair" | "devices" | "revoke" | "notify" | "import-ics"
    ) {
        usage();
    }
    let (mut dir, mut bind, mut url, mut rest) =
        (default_dir(), DEFAULT_BIND.to_string(), None, Vec::new());
    let mut kind = "checkin".to_string();
    let mut wren_socket: Option<PathBuf> = None;
    let mut cloud_dir: Option<PathBuf> = None;
    let mut caldav: Option<PathBuf> = None;
    let mut finance: Option<PathBuf> = None;
    let (mut hermes, mut hermes_key): (Option<String>, Option<PathBuf>) = (None, None);
    let mut quiet: Option<String> = None;
    let mut itinerary: Option<String> = None;
    let mut daily_reset: Option<String> = None;
    let mut share = false;
    let mut calendar = "Google".to_string();
    let mut execd = PathBuf::new();
    let mut stop_flag = PathBuf::from(pulse_hub::ops::STOP_FLAG);
    let (mut auto_approve, mut monitor) = (false, false);
    let (mut media_bind, mut media_token): (Option<String>, Option<std::path::PathBuf>) =
        (None, None);
    let (mut vela_bind, mut vela_auth, mut vela_owner): (
        Option<String>,
        Option<String>,
        Option<String>,
    ) = (None, None, None);
    let (mut voice, mut voice_key): (Option<String>, Option<PathBuf>) = (None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--data" => dir = args.next().map(PathBuf::from).unwrap_or_else(|| usage()),
            "--bind" => bind = args.next().unwrap_or_else(|| usage()),
            "--url" => url = Some(args.next().unwrap_or_else(|| usage())),
            "--kind" => kind = args.next().unwrap_or_else(|| usage()),
            "--calendar" => calendar = args.next().unwrap_or_else(|| usage()),
            "--cloud-dir" => {
                cloud_dir = Some(args.next().map(PathBuf::from).unwrap_or_else(|| usage()))
            }
            "--caldav" => caldav = Some(args.next().map(PathBuf::from).unwrap_or_else(|| usage())),
            "--quiet-hours" => quiet = Some(args.next().unwrap_or_else(|| usage())),
            "--daily-reset" => daily_reset = Some(args.next().unwrap_or_else(|| usage())),
            "--shared-memory" => share = true,
            "--itinerary" => itinerary = Some(args.next().unwrap_or_else(|| usage())),
            "--finance" => {
                finance = Some(args.next().map(PathBuf::from).unwrap_or_else(|| usage()))
            }
            "--hermes" => hermes = Some(args.next().unwrap_or_else(|| usage())),
            "--hermes-key" => {
                hermes_key = Some(args.next().map(PathBuf::from).unwrap_or_else(|| usage()))
            }
            "--execd" => execd = args.next().map(PathBuf::from).unwrap_or_else(|| usage()),
            "--stop-flag" => stop_flag = args.next().map(PathBuf::from).unwrap_or_else(|| usage()),
            "--auto-approve" => auto_approve = true,
            "--monitor" => monitor = true,
            "--voice" => voice = Some(args.next().unwrap_or_else(|| usage())),
            "--voice-key" => {
                voice_key = Some(args.next().map(PathBuf::from).unwrap_or_else(|| usage()))
            }
            "--media-bind" => media_bind = Some(args.next().unwrap_or_else(|| usage())),
            "--media-token" => media_token = Some(args.next().unwrap_or_else(|| usage()).into()),
            "--vela-bind" => vela_bind = Some(args.next().unwrap_or_else(|| usage())),
            "--vela-auth" => vela_auth = Some(args.next().unwrap_or_else(|| usage())),
            "--vela-owner" => vela_owner = Some(args.next().unwrap_or_else(|| usage())),
            "--wren-socket" => {
                wren_socket = Some(args.next().map(PathBuf::from).unwrap_or_else(|| usage()))
            }
            _ => rest.push(a),
        }
    }
    if (auto_approve || monitor) && execd.as_os_str().is_empty() {
        fail("Specify --execd explicitly for automation");
    }
    if execd.as_os_str().is_empty() {
        execd = dir.join("disabled-executor.sock");
    }
    if cmd == "serve" {
        let addr = bind
            .parse::<std::net::SocketAddrV4>()
            .unwrap_or_else(|_| fail("Use a private VPN IPv4 address and port"));
        let [a, b, ..] = addr.ip().octets();
        if !(addr.ip().is_loopback() || a == 100 && (64..128).contains(&b)) || addr.port() == 0 {
            fail("The hub must bind to loopback or a private VPN address in 100.64.0.0/10");
        }
    }
    let mut mk = std::fs::DirBuilder::new();
    mk.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut mk, 0o700); // the hub's data is private
    mk.create(&dir).unwrap_or_else(|e| fail(e));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = dir.symlink_metadata().unwrap_or_else(|e| fail(e));
        if !m.is_dir() || m.permissions().mode() & 0o077 != 0 {
            fail("Use a private data directory (mode 0700)");
        }
    }
    let p = Paths { dir };
    let store = || Store::open(&p.store()).unwrap_or_else(|e| fail(e));
    match cmd.as_str() {
        "serve" => {
            let (cert, key) = load_or_make_cert(&p).unwrap_or_else(|e| fail(e));
            let tls = tls_acceptor(cert, key).unwrap_or_else(|e| fail(e));
            let db = Db::open(&p.hub_db()).unwrap_or_else(|e| fail(e));
            let mut hub = Hub::new(db, store())
                .unwrap_or_else(|e| fail(e))
                .with_files(p.hub_db(), p.store())
                .with_pdf_worker(
                    std::env::current_exe().unwrap_or_else(|_| fail("Cannot locate pulse-hub")),
                )
                .with_ops(execd, stop_flag)
                .with_auto_approve(auto_approve);
            hub.food_catalogue = std::env::var_os("PULSE_FOOD_DB").map(std::path::PathBuf::from);
            if let Some(q) = quiet {
                let t = |s: &str| chrono::NaiveTime::parse_from_str(s.trim(), "%H:%M").ok();
                let Some((from, to)) = q.split_once('-').and_then(|(a, b)| Some((t(a)?, t(b)?)))
                else {
                    fail("--quiet-hours takes HH:MM-HH:MM, e.g. 03:00-07:00")
                };
                eprintln!(
                    "pulse-hub: quiet hours {q} (phone's clock): Wren's messages wait until they end"
                );
                hub = hub.with_quiet(from, to);
            }
            match (voice, voice_key) {
                (Some(url), key) => {
                    if let Some(k) = &key {
                        pulse_hub::caldav::private_file(k).unwrap_or_else(|e| fail(e));
                    }
                    let v = pulse_hub::voice::Voice::new(&url, key.as_deref())
                        .unwrap_or_else(|e| fail(e));
                    hub = hub.with_voice(v);
                    eprintln!("pulse-hub: voice via {url}");
                }
                (None, None) => {}
                (None, Some(_)) => fail("--voice-key needs --voice"),
            }
            let hub = Arc::new(hub);
            if let Some(dir) = cloud_dir {
                if hermes.is_some()
                    || hermes_key.is_some()
                    || daily_reset.is_some()
                    || monitor
                    || auto_approve
                    || share
                {
                    fail(
                        "Direct cloud chat cannot be combined with Hermes, automatic operations, monitoring or nightly processing",
                    );
                }
                let h = pulse_hub::hermes::Hermes::cloud_only(&dir).unwrap_or_else(|e| fail(e));
                let _ = hub.chat.set(pulse_hub::chat::spawn(hub.clone(), h));
                eprintln!("pulse-hub: optional text-only providers enabled");
            } else {
                match (hermes, hermes_key) {
                    (Some(url), Some(key)) => {
                        pulse_hub::caldav::private_file(&key).unwrap_or_else(|e| fail(e));
                        let h =
                            pulse_hub::hermes::Hermes::new(&url, &key).unwrap_or_else(|e| fail(e));
                        let _ = hub.chat.set(pulse_hub::chat::spawn(hub.clone(), h));
                        eprintln!("pulse-hub: Wren chat via {url}");
                    }
                    (None, None) => eprintln!("pulse-hub: Wren chat off (no --hermes)"),
                    _ => fail("--hermes and --hermes-key go together"),
                }
            }
            pulse_hub::ops::sweep_interrupted(&hub).await;
            pulse_hub::ops::spawn_auto(hub.clone());
            pulse_hub::ops::spawn_expiry(hub.clone()); // plans expire 24 h after filing
            tokio::spawn(pulse_hub::files::run_cleanup(hub.clone()));
            if monitor {
                eprintln!("pulse-hub: checking home-server and media-server every 5 minutes");
                tokio::spawn(pulse_hub::monitor::run(hub.clone()));
            }
            match wren_socket {
                #[cfg(unix)]
                Some(path) => {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::remove_file(&path); // a stale socket from the last run
                    let l = tokio::net::UnixListener::bind(&path).unwrap_or_else(|e| fail(e));
                    // Owner and group only: Hermes reaches it through the pulse-hub group.
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660))
                        .unwrap_or_else(|e| fail(e));
                    eprintln!("pulse-hub: Wren tools on {}", path.display());
                    tokio::spawn(pulse_hub::serve_wren(l, hub.clone()));
                }
                #[cfg(not(unix))]
                Some(_) => fail("--wren-socket needs Linux"),
                None => eprintln!("pulse-hub: Wren tools off (no --wren-socket)"),
            }
            match (media_bind, media_token) {
                (Some(b), Some(f)) => {
                    let addr = pulse_hub::vela::check_bind(&b).unwrap_or_else(|e| fail(e));
                    let token = std::fs::read_to_string(&f)
                        .ok()
                        .filter(|t| t.trim().len() >= 16)
                        .unwrap_or_else(|| fail("--media-token: unreadable or too short"));
                    let l = tokio::net::TcpListener::bind(addr)
                        .await
                        .unwrap_or_else(|e| fail(format!("can't bind {b}: {e}")));
                    let app = pulse_hub::events::router(hub.clone(), &token);
                    eprintln!("pulse-hub: media monitor alerts on http://{b}/");
                    tokio::spawn(async move {
                        if let Err(e) = axum::serve(l, app).await {
                            eprintln!("pulse-hub: media listener stopped: {e}");
                        }
                    });
                }
                (None, None) => {}
                _ => fail("--media-bind and --media-token go together"),
            }
            match (vela_bind, vela_auth, vela_owner) {
                (Some(b), Some(url), Some(owner)) => {
                    let addr = pulse_hub::vela::check_bind(&b).unwrap_or_else(|e| fail(e));
                    pulse_hub::vela::check_auth_url(&url).unwrap_or_else(|e| fail(e));
                    let l = tokio::net::TcpListener::bind(addr)
                        .await
                        .unwrap_or_else(|e| fail(format!("can't bind {b}: {e}")));
                    let app = pulse_hub::vela::router(
                        hub.clone(),
                        pulse_hub::vela::VelaAuth::new(&url, &owner),
                    );
                    eprintln!("pulse-hub: Vela chat on http://{b}/ (owner session via {url})");
                    tokio::spawn(async move {
                        if let Err(e) = axum::serve(l, app).await {
                            eprintln!("pulse-hub: Vela listener stopped: {e}");
                        }
                    });
                }
                (None, None, None) => eprintln!("pulse-hub: Vela chat off (no --vela-bind)"),
                _ => fail("--vela-bind, --vela-auth and --vela-owner go together"),
            }
            match caldav {
                Some(f) => {
                    let cfg = pulse_hub::caldav::read_config(&f).unwrap_or_else(|e| fail(e));
                    tokio::spawn(pulse_hub::caldav::run(hub.clone(), cfg));
                }
                None => eprintln!("pulse-hub: calendar sync off (no --caldav)"),
            }
            if let Some(at) = itinerary {
                let Ok(t) = chrono::NaiveTime::parse_from_str(at.trim(), "%H:%M") else {
                    fail("--itinerary takes HH:MM, e.g. 07:00")
                };
                eprintln!("pulse-hub: today's itinerary goes out at {at} (phone's clock)");
                tokio::spawn(pulse_hub::itinerary::run(hub.clone(), t));
            }
            if let Some(at) = daily_reset {
                let Ok(t) = chrono::NaiveTime::parse_from_str(at.trim(), "%H:%M") else {
                    fail("--daily-reset takes HH:MM, e.g. 04:00")
                };
                eprintln!("pulse-hub: chats are summed up and cleared at {at} (phone's clock)");
                tokio::spawn(pulse_hub::nightly::run(hub.clone(), t, share));
            }
            let key = finance.map(|f| pulse_hub::ada::read_key(&f).unwrap_or_else(|e| fail(e)));
            if key.is_none() {
                eprintln!("pulse-hub: no --finance token; a finance server can be set in the app");
            }
            tokio::spawn(pulse_hub::ada::run(hub.clone(), key));
            // Last: the VPN can take minutes after a boot, and Wren's local sockets mustn't wait for it.
            // shortcut: retries until the NetBird address exists instead of IP_FREEBIND; switch
            // to a socket2 FREEBIND bind if start-up delay ever matters.
            let listener = loop {
                match tokio::net::TcpListener::bind(&bind).await {
                    Ok(l) => break l,
                    Err(e) => {
                        eprintln!("pulse-hub: can't bind {bind} yet ({e}); retrying in 5 s");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            };
            eprintln!("pulse-hub: listening on https://{bind}/");
            tokio::select! {
                _ = serve(listener, tls, router(hub)) => {}
                _ = tokio::signal::ctrl_c() => eprintln!("pulse-hub: stopping"),
            }
        }
        "pair" => {
            let url = url.unwrap_or_else(|| {
                fail("Specify --url https://VPN-IP:8870/ or use pulse-server pair")
            });
            let cert =
                std::fs::read(p.cert()).unwrap_or_else(|_| fail("Start the hub before pairing"));
            let sample = pairing_uri(&url, &fingerprint(&cert), "A");
            pulse_core::hub_client::parse_pairing(&sample)
                .unwrap_or_else(|_| fail("Invalid VPN pairing address"));
            let code = store().new_pair_code().unwrap_or_else(|e| fail(e));
            let uri = pairing_uri(&url, &fingerprint(&cert), &code);
            let qr = qrcode::QrCode::new(uri.as_bytes())
                .unwrap_or_else(|e| fail(e))
                .render::<qrcode::render::unicode::Dense1x2>()
                .quiet_zone(true)
                .build();
            println!("{qr}");
            println!("In Pulse: Settings → Wren hub → Pair, then scan this code.");
            println!("Or paste: {uri}");
            println!("The code works once and expires in {PAIR_TTL_MIN} minutes.");
        }
        "devices" => {
            for d in store().devices().unwrap_or_else(|e| fail(e)) {
                println!(
                    "{}  {}  paired {}  last seen {}{}",
                    d.id,
                    d.name,
                    d.created_at,
                    d.last_seen_at.as_deref().unwrap_or("never"),
                    if d.revoked_at.is_some() {
                        "  REVOKED"
                    } else {
                        ""
                    }
                );
            }
        }
        "revoke" => {
            let id = rest.first().unwrap_or_else(|| usage());
            match store().revoke(id).unwrap_or_else(|e| fail(e)) {
                true => println!("Revoked {id}. That phone can't sync until it pairs again."),
                false => fail("no such active device"),
            }
        }
        "import-ics" => {
            // Imports a calendar export into Nextcloud with the hub's account (D43).
            let [file] = rest.as_slice() else { usage() };
            let conf = caldav.unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_default()
                    .join(".config/pulse-hub/caldav.conf")
            });
            let cfg = pulse_hub::caldav::read_config(&conf).unwrap_or_else(|e| fail(e));
            let text = std::fs::read_to_string(file).unwrap_or_else(|e| fail(e));
            let r = pulse_hub::caldav::import_ics(&cfg, &text, &calendar)
                .await
                .unwrap_or_else(|e| fail(e));
            println!(
                "calendar \"{calendar}\" ({}): {} added, {} already there, {} without a UID skipped, {} failed",
                if r.created_calendar {
                    "created"
                } else {
                    "existing"
                },
                r.created,
                r.existing,
                r.no_uid,
                r.failed.len()
            );
            for f in &r.failed {
                println!("  {f}");
            }
            println!("The running hub picks it up on its next calendar sync (within 5 min).");
        }
        "notify" => {
            let [title, body] = rest.as_slice() else {
                usage()
            };
            let id = store()
                .add_message(&kind, title, body)
                .unwrap_or_else(|e| fail(e));
            println!("Queued message {id} for every paired phone.");
        }
        _ => usage(),
    }
}
