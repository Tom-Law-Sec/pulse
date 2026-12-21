//! CalDAV client (RFC 4791 + RFC 6578 sync-collection) on reqwest. See D28.
//!
//! - Talks only to the configured server: every href is resolved against it, and redirects and
//!   hrefs that leave its scheme, host and port are refused.
//! - `https://` only, except `http://` to loopback or the emulator host in debug builds.
//! - Credentials go in the Authorization header only; never in URLs, errors or logs.
//! - No DNS SRV discovery: the configured URL, then `/.well-known/caldav`.
//! - An optional user-supplied CA certificate (PEM) is trusted on top of the built-in roots.

use quick_xml::events::Event;
use reqwest::{Method, StatusCode, Url};
use std::time::Duration;

const MAX_BODY: usize = 8 * 1024 * 1024;
const MULTIGET_BATCH: usize = 50;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DavError {
    #[error("Couldn't find the server name. Check the URL, and that the VPN is on if you need it.")]
    Dns,
    #[error(
        "The secure connection failed: the server's certificate isn't trusted or doesn't match."
    )]
    Tls,
    #[error("The server refused the username or app password.")]
    Auth,
    #[error("The server answered, but no CalDAV calendars were found at that address.")]
    NotCaldav,
    #[error("Couldn't reach the server.")]
    Network,
    #[error("The event changed on the server.")]
    Conflict,
    #[error("Not found on the server.")]
    NotFound,
    #[error("The sync token expired.")]
    TokenInvalid,
    #[error("The server sent an unexpected reply ({0}).")]
    Bad(String),
    #[error("{0}")]
    Config(String),
}

impl DavError {
    /// Errors that mean "offline": keep the queue and show cached data.
    pub fn is_offline(&self) -> bool {
        matches!(self, DavError::Dns | DavError::Network)
    }
}

/// Connection settings. The password comes from secure storage and is only held in memory.
#[derive(Clone)]
pub struct DavConfig {
    pub url: String,
    pub username: String,
    pub password: String,
    pub ca_pem: Option<String>,
}

impl std::fmt::Debug for DavConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DavConfig")
            .field("url", &self.url)
            .field("password", &"<redacted>")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteCalendar {
    pub href: String,
    pub name: String,
    pub color: Option<String>,
    pub ctag: Option<String>,
    pub sync_token: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Delta {
    pub changed: Vec<(String, String)>, // (href, etag)
    pub removed: Vec<String>,
    pub token: Option<String>,
}

/// Write precondition.
#[derive(Debug, Clone, Copy)]
pub enum Cond<'a> {
    /// `If-None-Match: *`: fail if the resource exists.
    Create,
    /// `If-Match: <etag>` (the ETag exactly as the server sent it).
    Match(&'a str),
}

pub struct DavClient {
    http: reqwest::Client,
    base: Url,
    user: String,
    pass: String,
}

/// Checks a configured server URL against the transport rules.
pub fn check_url(url: &str) -> Result<Url, DavError> {
    let u =
        Url::parse(url.trim()).map_err(|_| DavError::Config("That isn't a valid URL.".into()))?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err(DavError::Config(
            "Put the username in its own field, not in the URL.".into(),
        ));
    }
    let host = u.host_str().unwrap_or("");
    match u.scheme() {
        "https" => {}
        "http"
            if cfg!(debug_assertions) && matches!(host, "127.0.0.1" | "localhost" | "10.0.2.2") => {
        }
        _ => {
            return Err(DavError::Config(
                "Use an https:// address (plain http isn't allowed).".into(),
            ));
        }
    }
    if host.is_empty() {
        return Err(DavError::Config("The URL has no server name.".into()));
    }
    Ok(u)
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn classify(e: &reqwest::Error) -> DavError {
    if e.is_timeout() {
        return DavError::Network;
    }
    // reqwest doesn't type DNS/TLS failures: read the cause chain (it never holds credentials).
    let mut chain = String::new();
    let mut src: Option<&dyn std::error::Error> = Some(e);
    while let Some(s) = src {
        chain.push_str(&s.to_string().to_lowercase());
        chain.push(' ');
        src = s.source();
    }
    if chain.contains("dns")
        || chain.contains("failed to lookup")
        || chain.contains("no such host")
        || chain.contains("name or service not known")
        || chain.contains("nodename nor servname")
    {
        DavError::Dns
    } else if chain.contains("certificate") || chain.contains("tls") || chain.contains("handshake")
    {
        DavError::Tls
    } else {
        DavError::Network
    }
}

/// A tiny namespace-agnostic XML tree (local names only), enough for DAV multistatus.
#[derive(Debug, Default)]
struct Node {
    name: String,
    attrs: Vec<(String, String)>,
    text: String,
    kids: Vec<Node>,
}

impl Node {
    fn child(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find(|k| k.name == name)
    }
    fn all<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        for k in &self.kids {
            if k.name == name {
                out.push(k);
            }
            k.all(name, out);
        }
    }
    fn find_all(&self, name: &str) -> Vec<&Node> {
        let mut v = Vec::new();
        self.all(name, &mut v);
        v
    }
    fn first(&self, name: &str) -> Option<&Node> {
        self.find_all(name).into_iter().next()
    }
}

fn local(name: &str) -> String {
    name.rsplit(':').next().unwrap_or("").to_string()
}

fn node(e: &quick_xml::events::BytesStart) -> Node {
    Node {
        name: local(e.name().as_ref()),
        attrs: e
            .attributes()
            .flatten()
            .map(|a| (local(a.key.as_ref()), a.value.into_owned()))
            .collect(),
        ..Node::default()
    }
}

fn parse_xml(body: &str) -> Result<Node, DavError> {
    let mut r = quick_xml::Reader::from_str(body);
    let mut stack = vec![Node::default()];
    loop {
        match r.read_event() {
            // WebDAV replies are a few levels deep; a hostile server can't make the walk overflow.
            Ok(Event::Start(_)) if stack.len() > 64 => {
                return Err(DavError::Bad(
                    "The server's reply is nested too deeply.".into(),
                ));
            }
            Ok(Event::Start(e)) => stack.push(node(&e)),
            Ok(Event::Empty(e)) => stack.last_mut().expect("root").kids.push(node(&e)),
            Ok(Event::End(_)) => {
                let n = stack.pop().expect("balanced");
                stack
                    .last_mut()
                    .ok_or_else(|| DavError::Bad("bad XML".into()))?
                    .kids
                    .push(n);
            }
            Ok(Event::Text(t)) => stack
                .last_mut()
                .expect("root")
                .text
                .push_str(&t.xml10_content()),
            Ok(Event::CData(t)) => stack.last_mut().expect("root").text.push_str(&t),
            Ok(Event::GeneralRef(e)) => {
                let r: &str = &e;
                let ch = match r {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ => r
                        .strip_prefix("#x")
                        .or_else(|| r.strip_prefix("#X"))
                        .and_then(|h| u32::from_str_radix(h, 16).ok())
                        .or_else(|| r.strip_prefix('#').and_then(|d| d.parse().ok()))
                        .and_then(char::from_u32),
                };
                if let Some(c) = ch {
                    stack.last_mut().expect("root").text.push(c);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(DavError::Bad("bad XML".into())),
        }
    }
    if stack.len() != 1 {
        return Err(DavError::Bad("bad XML".into()));
    }
    Ok(stack.pop().expect("root"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// One `<response>` of a multistatus: href, status and the props from its 200 propstat.
struct Resp<'a> {
    href: String,
    status: Option<u16>,
    props: Vec<&'a Node>,
}

fn status_code(s: &str) -> Option<u16> {
    s.split_whitespace().nth(1)?.parse().ok()
}

fn responses(root: &Node) -> Vec<Resp<'_>> {
    root.find_all("response")
        .into_iter()
        .map(|r| {
            let href = r
                .child("href")
                .map(|h| h.text.trim().to_string())
                .unwrap_or_default();
            let status = r.child("status").and_then(|s| status_code(&s.text));
            let props = r
                .kids
                .iter()
                .filter(|k| k.name == "propstat")
                .filter(|ps| ps.child("status").and_then(|s| status_code(&s.text)) == Some(200))
                .filter_map(|ps| ps.child("prop"))
                .collect();
            Resp {
                href,
                status,
                props,
            }
        })
        .collect()
}

impl Resp<'_> {
    fn prop(&self, name: &str) -> Option<&Node> {
        self.props.iter().find_map(|p| p.child(name))
    }
    fn prop_text(&self, name: &str) -> Option<String> {
        self.prop(name)
            .map(|n| n.text.trim().to_string())
            .filter(|t| !t.is_empty())
    }
}

impl DavClient {
    pub fn new(cfg: &DavConfig) -> Result<Self, DavError> {
        let base = check_url(&cfg.url)?;
        if cfg.username.trim().is_empty() || cfg.password.is_empty() {
            return Err(DavError::Config(
                "Enter the username and app password.".into(),
            ));
        }
        let allowed = base.clone();
        let mut b = reqwest::Client::builder()
            .user_agent(format!(
                "Pulse/{} (personal test build)",
                env!("CARGO_PKG_VERSION")
            ))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::custom(move |a| {
                if same_origin(a.url(), &allowed) && a.previous().len() < 5 {
                    a.follow()
                } else {
                    a.stop()
                }
            }));
        if let Some(pem) = cfg.ca_pem.as_deref().filter(|p| !p.trim().is_empty()) {
            let certs = reqwest::Certificate::from_pem_bundle(pem.as_bytes())
                .map_err(|_| DavError::Config("The CA certificate isn't valid PEM.".into()))?;
            if certs.is_empty() {
                return Err(DavError::Config(
                    "The CA certificate isn't valid PEM.".into(),
                ));
            }
            for c in certs {
                b = b.add_root_certificate(c);
            }
        }
        Ok(Self {
            http: b.build().map_err(|_| DavError::Network)?,
            base,
            user: cfg.username.trim().to_string(),
            pass: cfg.password.clone(),
        })
    }

    /// Resolves a server href; refuses anything on another origin.
    pub fn url(&self, href: &str) -> Result<Url, DavError> {
        let u = self
            .base
            .join(href)
            .map_err(|_| DavError::Bad("bad href".into()))?;
        if !same_origin(&u, &self.base) {
            return Err(DavError::Bad("href on another server".into()));
        }
        Ok(u)
    }

    async fn send(
        &self,
        method: &str,
        href: &str,
        depth: Option<&str>,
        body: Option<String>,
        extra: &[(&str, &str)],
    ) -> Result<(StatusCode, Option<String>, String), DavError> {
        let url = self.url(href)?;
        let method = Method::from_bytes(method.as_bytes()).expect("valid method");
        let mut req = self
            .http
            .request(method, url)
            .basic_auth(&self.user, Some(&self.pass));
        if let Some(d) = depth {
            req = req.header("Depth", d);
        }
        if let Some(b) = body {
            let ct = if b.starts_with("BEGIN:VCALENDAR") {
                "text/calendar; charset=utf-8"
            } else {
                "application/xml; charset=utf-8"
            };
            req = req.header("Content-Type", ct).body(b);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let mut resp = req.send().await.map_err(|e| classify(&e))?;
        let status = resp.status();
        // Only 401 means bad credentials; a 403 can be an expired sync token (RFC 6578).
        if status == StatusCode::UNAUTHORIZED {
            return Err(DavError::Auth);
        }
        let etag = resp
            .headers()
            .get("ETag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| classify(&e))? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_BODY {
                return Err(DavError::Bad("reply too large".into()));
            }
        }
        Ok((status, etag, String::from_utf8_lossy(&body).into_owned()))
    }

    async fn propfind(
        &self,
        href: &str,
        depth: &str,
        props: &str,
    ) -> Result<(StatusCode, String), DavError> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/" xmlns:ic="http://apple.com/ns/ical/"><d:prop>{props}</d:prop></d:propfind>"#
        );
        let (s, _, b) = self
            .send("PROPFIND", href, Some(depth), Some(body), &[])
            .await?;
        Ok((s, b))
    }

    /// Finds the user's calendars that hold events.
    pub async fn discover(&self) -> Result<Vec<RemoteCalendar>, DavError> {
        let start = self.base.path().to_string();
        let mut principal = self.principal(&start).await?;
        if principal.is_none() {
            principal = self.principal("/.well-known/caldav").await.unwrap_or(None);
        }
        let principal = principal.ok_or(DavError::NotCaldav)?;
        let (s, body) = self
            .propfind(&principal, "0", "<c:calendar-home-set/>")
            .await?;
        if !s.is_success() {
            return Err(DavError::NotCaldav);
        }
        let root = parse_xml(&body)?;
        let home = root
            .first("calendar-home-set")
            .and_then(|h| h.child("href"))
            .map(|h| h.text.trim().to_string())
            .ok_or(DavError::NotCaldav)?;
        self.calendars(&home).await
    }

    async fn principal(&self, href: &str) -> Result<Option<String>, DavError> {
        let (s, body) = self
            .propfind(href, "0", "<d:current-user-principal/>")
            .await?;
        if !s.is_success() {
            return Ok(None);
        }
        let root = parse_xml(&body)?;
        Ok(root
            .first("current-user-principal")
            .and_then(|p| p.child("href"))
            .map(|h| h.text.trim().to_string()))
    }

    pub async fn calendars(&self, home: &str) -> Result<Vec<RemoteCalendar>, DavError> {
        let (s, body) = self
            .propfind(
                home,
                "1",
                "<d:resourcetype/><d:displayname/><cs:getctag/><d:sync-token/><ic:calendar-color/><c:supported-calendar-component-set/>",
            )
            .await?;
        if !s.is_success() {
            return Err(DavError::NotCaldav);
        }
        let root = parse_xml(&body)?;
        let mut out = Vec::new();
        for r in responses(&root) {
            let is_cal = r
                .prop("resourcetype")
                .is_some_and(|t| t.child("calendar").is_some());
            let events = r
                .prop("supported-calendar-component-set")
                .is_none_or(|set| {
                    set.kids.is_empty()
                        || set.kids.iter().any(|c| {
                            c.name == "comp"
                                && c.attrs.iter().any(|(k, v)| k == "name" && v == "VEVENT")
                        })
                });
            if !is_cal || !events || !self.url(&r.href).is_ok() {
                continue;
            }
            out.push(RemoteCalendar {
                name: r.prop_text("displayname").unwrap_or_else(|| {
                    r.href
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or("Calendar")
                        .to_string()
                }),
                color: r.prop_text("calendar-color"),
                ctag: r.prop_text("getctag"),
                sync_token: r.prop_text("sync-token"),
                href: r.href,
            });
        }
        Ok(out)
    }

    /// (ctag, sync-token) of one calendar.
    pub async fn ctag(&self, href: &str) -> Result<(Option<String>, Option<String>), DavError> {
        let (s, body) = self
            .propfind(href, "0", "<cs:getctag/><d:sync-token/>")
            .await?;
        if s == StatusCode::NOT_FOUND {
            return Err(DavError::NotFound);
        }
        let root = parse_xml(&body)?;
        let r = responses(&root);
        let r = r.first().ok_or(DavError::Bad("empty reply".into()))?;
        Ok((r.prop_text("getctag"), r.prop_text("sync-token")))
    }

    /// RFC 6578. `token: None` = initial sync.
    pub async fn sync_collection(
        &self,
        href: &str,
        token: Option<&str>,
    ) -> Result<Delta, DavError> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:sync-collection xmlns:d="DAV:"><d:sync-token>{}</d:sync-token><d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>"#,
            xml_escape(token.unwrap_or(""))
        );
        let (s, _, b) = self
            .send("REPORT", href, Some("1"), Some(body), &[])
            .await?;
        match s.as_u16() {
            207 => {}
            403 | 409 if b.contains("valid-sync-token") => return Err(DavError::TokenInvalid),
            400 | 403 | 409 | 412 if token.is_some() => return Err(DavError::TokenInvalid),
            404 => return Err(DavError::NotFound),
            c => return Err(DavError::Bad(format!("HTTP {c}"))),
        }
        let root = parse_xml(&b)?;
        let mut d = Delta {
            token: root
                .kids
                .iter()
                .find_map(|m| m.child("sync-token"))
                .or_else(|| root.first("sync-token"))
                .map(|t| t.text.trim().to_string()),
            ..Delta::default()
        };
        let own = self.url(href)?;
        for r in responses(&root) {
            if self.url(&r.href).is_ok_and(|u| u.path() == own.path()) {
                continue;
            }
            if r.status == Some(404) {
                d.removed.push(r.href);
            } else if let Some(etag) = r.prop_text("getetag") {
                d.changed.push((r.href, etag));
            }
        }
        Ok(d)
    }

    /// Every event href and ETag (when there's no sync token).
    pub async fn list_etags(&self, href: &str) -> Result<Vec<(String, String)>, DavError> {
        let body = r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"/></c:comp-filter></c:filter></c:calendar-query>"#;
        let (s, _, b) = self
            .send("REPORT", href, Some("1"), Some(body.into()), &[])
            .await?;
        if s.as_u16() != 207 {
            return Err(DavError::Bad(format!("HTTP {}", s.as_u16())));
        }
        let root = parse_xml(&b)?;
        Ok(responses(&root)
            .into_iter()
            .filter_map(|r| r.prop_text("getetag").map(|e| (r.href, e)))
            .collect())
    }

    /// (href, etag, iCalendar text) for the given hrefs.
    pub async fn multiget(
        &self,
        cal: &str,
        hrefs: &[String],
    ) -> Result<Vec<(String, String, String)>, DavError> {
        let mut out = Vec::new();
        for chunk in hrefs.chunks(MULTIGET_BATCH) {
            let list: String = chunk
                .iter()
                .map(|h| format!("<d:href>{}</d:href>", xml_escape(h)))
                .collect();
            let body = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop>{list}</c:calendar-multiget>"#
            );
            let (s, _, b) = self.send("REPORT", cal, Some("1"), Some(body), &[]).await?;
            if s.as_u16() != 207 {
                return Err(DavError::Bad(format!("HTTP {}", s.as_u16())));
            }
            let root = parse_xml(&b)?;
            for r in responses(&root) {
                if let (Some(e), Some(data)) = (r.prop_text("getetag"), r.prop("calendar-data")) {
                    out.push((r.href.clone(), e, data.text.clone()));
                }
            }
        }
        Ok(out)
    }

    /// (etag, text), or `None` when the resource is gone.
    pub async fn get(&self, href: &str) -> Result<Option<(Option<String>, String)>, DavError> {
        let (s, etag, b) = self.send("GET", href, None, None, &[]).await?;
        match s.as_u16() {
            200 => Ok(Some((etag, b))),
            404 | 410 => Ok(None),
            c => Err(DavError::Bad(format!("HTTP {c}"))),
        }
    }

    /// Returns the new ETag when the server sends one (some servers don't on PUT).
    pub async fn put(
        &self,
        href: &str,
        ics: &str,
        cond: Cond<'_>,
    ) -> Result<Option<String>, DavError> {
        let h = match cond {
            Cond::Create => ("If-None-Match", "*"),
            Cond::Match(e) => ("If-Match", e),
        };
        let (s, etag, _) = self
            .send("PUT", href, None, Some(ics.to_string()), &[h])
            .await?;
        match s.as_u16() {
            200 | 201 | 204 => Ok(etag),
            412 => Err(DavError::Conflict),
            404 => Err(DavError::NotFound),
            c => Err(DavError::Bad(format!("HTTP {c}"))),
        }
    }

    /// Creates a calendar collection at `href` (ending in `/`). `Conflict` if it exists.
    pub async fn mkcalendar(&self, href: &str, name: &str) -> Result<(), DavError> {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><c:mkcalendar xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:set><d:prop><d:displayname>{}</d:displayname><c:supported-calendar-component-set><c:comp name=\"VEVENT\"/></c:supported-calendar-component-set></d:prop></d:set></c:mkcalendar>",
            xml_escape(name)
        );
        let (s, _, _) = self.send("MKCALENDAR", href, None, Some(body), &[]).await?;
        match s.as_u16() {
            200 | 201 => Ok(()),
            405 => Err(DavError::Conflict),
            c => Err(DavError::Bad(format!("HTTP {c}"))),
        }
    }

    pub async fn delete(&self, href: &str, etag: &str) -> Result<(), DavError> {
        let (s, _, _) = self
            .send("DELETE", href, None, None, &[("If-Match", etag)])
            .await?;
        match s.as_u16() {
            200 | 204 | 404 | 410 => Ok(()),
            412 => Err(DavError::Conflict),
            c => Err(DavError::Bad(format!("HTTP {c}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_rules() {
        assert!(check_url("https://cloud.example/remote.php/dav").is_ok());
        assert!(check_url("http://cloud.example/").is_err());
        assert!(check_url("https://me:pw@cloud.example/").is_err());
        assert!(check_url("ftp://cloud.example/").is_err());
        assert_eq!(
            check_url("http://127.0.0.1:5232/").is_ok(),
            cfg!(debug_assertions)
        );
    }

    #[test]
    fn hrefs_stay_on_the_server() {
        let c = DavClient::new(&DavConfig {
            url: "https://cloud.example/remote.php/dav/".into(),
            username: "u".into(),
            password: "p".into(),
            ca_pem: None,
        })
        .unwrap();
        assert!(c.url("/remote.php/dav/calendars/u/personal/").is_ok());
        assert!(c.url("https://evil.example/x").is_err());
        assert!(c.url("http://cloud.example/x").is_err());
        assert!(c.url("https://cloud.example:8443/x").is_err());
    }

    #[test]
    fn debug_never_shows_the_password() {
        let cfg = DavConfig {
            url: "https://x".into(),
            username: "u".into(),
            password: "hunter2".into(),
            ca_pem: None,
        };
        assert!(!format!("{cfg:?}").contains("hunter2"));
    }

    #[test]
    fn deep_xml_is_refused() {
        let body = format!("{}{}", "<a>".repeat(100), "</a>".repeat(100));
        assert!(parse_xml(&format!("{}{}", "<a>".repeat(20), "</a>".repeat(20))).is_ok());
        assert!(matches!(parse_xml(&body), Err(DavError::Bad(_))));
    }

    #[test]
    fn parses_multistatus_with_prefixes_and_entities() {
        let x = r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>/c/a&amp;b.ics</D:href><D:propstat><D:prop><D:getetag>"1"</D:getetag></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat><D:propstat><D:prop><D:displayname/></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat></D:response><D:response><D:href>/c/gone.ics</D:href><D:status>HTTP/1.1 404 Not Found</D:status></D:response><D:sync-token>t2</D:sync-token></D:multistatus>"#;
        let root = parse_xml(x).unwrap();
        let r = responses(&root);
        assert_eq!(r[0].href, "/c/a&b.ics");
        assert_eq!(r[0].prop_text("getetag").as_deref(), Some("\"1\""));
        assert_eq!(r[0].prop_text("displayname"), None);
        assert_eq!(r[1].status, Some(404));
        assert_eq!(root.first("sync-token").unwrap().text, "t2");
    }
}
