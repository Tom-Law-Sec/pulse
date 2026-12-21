//! A small in-memory CalDAV server for tests and emulator demos. Test-only: not part of the app.
//!
//! Layout (Nextcloud-like):
//! - `/dav/` → principal `/dav/principals/u/` → home `/dav/calendars/u/`
//! - `/dav/calendars/u/personal/` (VEVENT) and `/dav/calendars/u/tasks/` (VTODO only)
//! - `/.well-known/caldav` redirects to `/dav/`
//!
//! Supports PROPFIND (depth 0/1), REPORT sync-collection / calendar-query / calendar-multiget,
//! GET, PUT (If-Match / If-None-Match), DELETE (If-Match), Basic auth. Sync tokens are
//! `http://mock/sync/<n>`. `POST /_mock/touch?href=…` rewrites an event server-side (simulates
//! another device) so a 412 can be shown on the emulator.

use base64::Engine;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use tiny_http::{Header, Request, Response, Server};

pub const CAL: &str = "/dav/calendars/u/personal/";
const TASKS: &str = "/dav/calendars/u/tasks/";

#[derive(Default)]
pub struct State {
    pub user: String,
    pub pass: String,
    /// href → (etag, data)
    pub objects: BTreeMap<String, (String, String)>,
    /// (token after the change, href, deleted)
    pub changes: Vec<(u64, String, bool)>,
    pub token: u64,
    next_etag: u64,
    /// When true, PUT replies carry no ETag (some servers do this).
    pub put_without_etag: bool,
    /// Method + path of every request, for assertions.
    pub requests: Vec<String>,
    /// Oldest token the server still accepts (simulates an expired token).
    pub min_token: u64,
}

impl State {
    fn bump(&mut self, href: &str, deleted: bool) -> u64 {
        self.token += 1;
        self.changes.push((self.token, href.to_string(), deleted));
        self.token
    }

    /// Store an object as another client would.
    pub fn put(&mut self, href: &str, data: &str) -> String {
        self.next_etag += 1;
        let etag = format!("\"e{}\"", self.next_etag);
        self.objects
            .insert(href.to_string(), (etag.clone(), data.to_string()));
        self.bump(href, false);
        etag
    }

    pub fn delete(&mut self, href: &str) {
        if self.objects.remove(href).is_some() {
            self.bump(href, true);
        }
    }

    fn ctag(&self) -> String {
        format!("c{}", self.token)
    }

    fn sync_token(&self) -> String {
        format!("http://mock/sync/{}", self.token)
    }
}

pub struct MockServer {
    pub url: String,
    pub state: Arc<Mutex<State>>,
    server: Arc<Server>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl MockServer {
    /// Listens on `addr` (e.g. `127.0.0.1:0`).
    pub fn start(addr: &str, user: &str, pass: &str) -> MockServer {
        let server = Arc::new(Server::http(addr).expect("bind"));
        let port = server.server_addr().to_ip().expect("ip").port();
        let state = Arc::new(Mutex::new(State {
            user: user.into(),
            pass: pass.into(),
            ..State::default()
        }));
        let (s, st) = (server.clone(), state.clone());
        let thread = std::thread::spawn(move || {
            for req in s.incoming_requests() {
                handle(req, &st);
            }
        });
        MockServer {
            url: format!("http://127.0.0.1:{port}/dav/"),
            state,
            server,
            thread: Some(thread),
        }
    }
}

fn header(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str().to_string())
}

fn xml(status: u16, body: String) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_data(body.into_bytes())
        .with_status_code(status)
        .with_header(
            Header::from_bytes("Content-Type", "application/xml; charset=utf-8").expect("header"),
        )
}

fn empty(status: u16) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_data(Vec::new()).with_status_code(status)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

const MS_OPEN: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:" xmlns:cal="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/" xmlns:x1="http://apple.com/ns/ical/">"#;

fn ok_resp(href: &str, props: &str) -> String {
    format!(
        "<d:response><d:href>{}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
        esc(href)
    )
}

fn handle(mut req: Request, st: &Arc<Mutex<State>>) {
    let mut body = String::new();
    let _ = req.as_reader().read_to_string(&mut body);
    let method = req.method().as_str().to_string();
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let path = path.to_string();
    let mut s = st.lock().expect("state");
    s.requests.push(format!("{method} {path}"));

    if path == "/.well-known/caldav" {
        let r = empty(301).with_header(Header::from_bytes("Location", "/dav/").expect("header"));
        let _ = req.respond(r);
        return;
    }
    if path == "/_mock/touch" && method == "POST" {
        // Another device edits the event: new SUMMARY suffix and a fresh LAST-MODIFIED.
        let href = query.strip_prefix("href=").unwrap_or("").to_string();
        let resp = match s.objects.get(&href).cloned() {
            Some((_, data)) => {
                let re = regex::Regex::new(r"(?m)^(SUMMARY:[^\r\n]*)").expect("re");
                let data = re.replace(&data, "$1 (edited elsewhere)").to_string();
                let re = regex::Regex::new(r"(?m)^LAST-MODIFIED:[^\r\n]*").expect("re");
                let data = re
                    .replace(&data, "LAST-MODIFIED:20991231T000000Z")
                    .to_string();
                s.put(&href, &data);
                empty(204)
            }
            None => empty(404),
        };
        let _ = req.respond(resp);
        return;
    }
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", s.user, s.pass))
    );
    if header(&req, "Authorization").as_deref() != Some(expected.as_str()) {
        let r = empty(401).with_header(
            Header::from_bytes("WWW-Authenticate", "Basic realm=\"mock\"").expect("header"),
        );
        let _ = req.respond(r);
        return;
    }
    let depth = header(&req, "Depth").unwrap_or_else(|| "0".into());
    let resp = match (method.as_str(), path.as_str()) {
        ("PROPFIND", "/dav/") | ("PROPFIND", "/dav") => xml(
            207,
            format!(
                "{MS_OPEN}{}</d:multistatus>",
                ok_resp(
                    "/dav/",
                    "<d:current-user-principal><d:href>/dav/principals/u/</d:href></d:current-user-principal>"
                )
            ),
        ),
        ("PROPFIND", "/dav/principals/u/") => xml(
            207,
            format!(
                "{MS_OPEN}{}</d:multistatus>",
                ok_resp(
                    "/dav/principals/u/",
                    "<cal:calendar-home-set><d:href>/dav/calendars/u/</d:href></cal:calendar-home-set>"
                )
            ),
        ),
        ("PROPFIND", "/dav/calendars/u/") => {
            let mut out = String::from(MS_OPEN);
            out.push_str(&ok_resp(
                "/dav/calendars/u/",
                "<d:resourcetype><d:collection/></d:resourcetype>",
            ));
            if depth != "0" {
                out.push_str(&ok_resp(CAL, &format!(
                    "<d:resourcetype><d:collection/><cal:calendar/></d:resourcetype><d:displayname>Personal</d:displayname><cs:getctag>{}</cs:getctag><d:sync-token>{}</d:sync-token><x1:calendar-color>#0082c9</x1:calendar-color><cal:supported-calendar-component-set><cal:comp name=\"VEVENT\"/></cal:supported-calendar-component-set>",
                    s.ctag(), s.sync_token()
                )));
                out.push_str(&ok_resp(TASKS, "<d:resourcetype><d:collection/><cal:calendar/></d:resourcetype><d:displayname>Tasks</d:displayname><cal:supported-calendar-component-set><cal:comp name=\"VTODO\"/></cal:supported-calendar-component-set>"));
            }
            out.push_str("</d:multistatus>");
            xml(207, out)
        }
        ("PROPFIND", p) if p == CAL => xml(
            207,
            format!(
                "{MS_OPEN}{}</d:multistatus>",
                ok_resp(
                    CAL,
                    &format!(
                        "<cs:getctag>{}</cs:getctag><d:sync-token>{}</d:sync-token>",
                        s.ctag(),
                        s.sync_token()
                    )
                )
            ),
        ),
        ("REPORT", p) if p == CAL => report(&mut s, &body),
        ("GET", p) if s.objects.contains_key(p) => {
            let (etag, data) = s.objects[p].clone();
            Response::from_data(data.into_bytes())
                .with_header(Header::from_bytes("ETag", etag).expect("header"))
                .with_header(Header::from_bytes("Content-Type", "text/calendar").expect("header"))
        }
        ("GET", _) => empty(404),
        ("PUT", p) if p.starts_with(CAL) && p.ends_with(".ics") => {
            let current = s.objects.get(p).map(|(e, _)| e.clone());
            let if_match = header(&req, "If-Match");
            let if_none = header(&req, "If-None-Match");
            let fail = match (&current, if_match.as_deref(), if_none.as_deref()) {
                (Some(_), _, Some("*")) => true,
                (None, Some(_), _) => return respond(req, empty(404)),
                (Some(cur), Some(m), _) => m != "*" && m != cur,
                _ => false,
            };
            if fail {
                empty(412)
            } else {
                let etag = s.put(p, &body);
                let r = empty(if current.is_some() { 204 } else { 201 });
                if s.put_without_etag {
                    r
                } else {
                    r.with_header(Header::from_bytes("ETag", etag).expect("header"))
                }
            }
        }
        ("DELETE", p) => match (
            s.objects.get(p).map(|(e, _)| e.clone()),
            header(&req, "If-Match"),
        ) {
            (None, _) => empty(404),
            (Some(cur), Some(m)) if m != "*" && m != cur => empty(412),
            _ => {
                s.delete(p);
                empty(204)
            }
        },
        _ => empty(404),
    };
    let _ = req.respond(resp);
}

fn respond(req: Request, r: Response<std::io::Cursor<Vec<u8>>>) {
    let _ = req.respond(r);
}

fn report(s: &mut State, body: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut out = String::from(MS_OPEN);
    if body.contains("sync-collection") {
        let re = regex::Regex::new(r"<d:sync-token>([^<]*)</d:sync-token>").expect("re");
        let given = re
            .captures(body)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
        let since = if given.is_empty() {
            0
        } else {
            match given
                .strip_prefix("http://mock/sync/")
                .and_then(|n| n.parse::<u64>().ok())
            {
                Some(n) if n >= s.min_token && n <= s.token => n,
                _ => {
                    return xml(403, r#"<?xml version="1.0"?><d:error xmlns:d="DAV:"><d:valid-sync-token/></d:error>"#.into());
                }
            }
        };
        let mut seen = BTreeMap::new();
        for (t, href, deleted) in &s.changes {
            if *t > since {
                seen.insert(href.clone(), *deleted);
            }
        }
        if since == 0 {
            seen.retain(|_, d| !*d);
        }
        for (href, deleted) in seen {
            match (deleted, s.objects.get(&href)) {
                (false, Some((etag, _))) => out.push_str(&ok_resp(&href, &format!("<d:getetag>{}</d:getetag>", esc(etag)))),
                _ => out.push_str(&format!("<d:response><d:href>{}</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>", esc(&href))),
            }
        }
        out.push_str(&format!("<d:sync-token>{}</d:sync-token>", s.sync_token()));
    } else if body.contains("calendar-multiget") {
        let re = regex::Regex::new(r"<d:href>([^<]*)</d:href>").expect("re");
        for c in re.captures_iter(body) {
            let href = c[1].replace("&amp;", "&");
            if let Some((etag, data)) = s.objects.get(&href) {
                out.push_str(&ok_resp(
                    &href,
                    &format!(
                        "<d:getetag>{}</d:getetag><cal:calendar-data>{}</cal:calendar-data>",
                        esc(etag),
                        esc(data)
                    ),
                ));
            }
        }
    } else {
        for (href, (etag, _)) in &s.objects {
            out.push_str(&ok_resp(
                href,
                &format!("<d:getetag>{}</d:getetag>", esc(etag)),
            ));
        }
    }
    out.push_str("</d:multistatus>");
    xml(207, out)
}
