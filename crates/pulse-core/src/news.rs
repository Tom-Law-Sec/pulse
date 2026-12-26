//! The daily briefing's headlines: a fixed list of public RSS feeds, read by the phone itself.
//! Nothing is sent but the request, no AI reads them, and a feed can only link to its own site.

use chrono::{DateTime, Utc};
use pulse_types::NewsItem;
use quick_xml::events::Event;
use std::time::Duration;

/// A feed and the hosts its links may point to.
type Feed = (&'static str, &'static [&'static str]);

/// (key, label, feeds)
pub const TOPICS: [(&str, &str, &[Feed]); 9] = [
    (
        "world",
        "World",
        &[
            ("https://feeds.bbci.co.uk/news/world/rss.xml", BBC),
            ("https://www.theguardian.com/world/rss", GUARDIAN),
            ("https://feeds.npr.org/1004/rss.xml", &["npr.org"]),
        ],
    ),
    (
        "uk",
        "UK",
        &[
            ("https://feeds.bbci.co.uk/news/uk/rss.xml", BBC),
            ("https://www.theguardian.com/uk-news/rss", GUARDIAN),
            ("https://feeds.skynews.com/feeds/rss/uk.xml", SKY),
        ],
    ),
    (
        "tech",
        "Technology",
        &[
            ("https://feeds.bbci.co.uk/news/technology/rss.xml", BBC),
            ("https://www.theguardian.com/uk/technology/rss", GUARDIAN),
            ("https://feeds.skynews.com/feeds/rss/technology.xml", SKY),
        ],
    ),
    (
        "science",
        "Science",
        &[
            (
                "https://feeds.bbci.co.uk/news/science_and_environment/rss.xml",
                BBC,
            ),
            ("https://www.theguardian.com/science/rss", GUARDIAN),
            (
                "https://www.sciencedaily.com/rss/top/science.xml",
                &["sciencedaily.com"],
            ),
        ],
    ),
    (
        "business",
        "Business",
        &[
            ("https://feeds.bbci.co.uk/news/business/rss.xml", BBC),
            ("https://www.theguardian.com/uk/business/rss", GUARDIAN),
            ("https://feeds.skynews.com/feeds/rss/business.xml", SKY),
        ],
    ),
    (
        "health",
        "Health",
        &[
            ("https://feeds.bbci.co.uk/news/health/rss.xml", BBC),
            ("https://www.theguardian.com/society/health/rss", GUARDIAN),
            ("https://feeds.npr.org/1128/rss.xml", &["npr.org"]),
        ],
    ),
    (
        "sport",
        "Sport",
        &[
            ("https://feeds.bbci.co.uk/sport/rss.xml", BBC),
            ("https://www.theguardian.com/uk/sport/rss", GUARDIAN),
            ("https://www.skysports.com/rss/12040", &["skysports.com"]),
        ],
    ),
    (
        "security",
        "Cyber security",
        &[
            (
                "https://arstechnica.com/security/feed/",
                &["arstechnica.com"],
            ),
            (
                "https://www.bleepingcomputer.com/feed/",
                &["bleepingcomputer.com"],
            ),
            (
                "https://www.theguardian.com/technology/data-computer-security/rss",
                GUARDIAN,
            ),
        ],
    ),
    (
        "gaming",
        "Gaming",
        &[
            ("https://www.eurogamer.net/feed", &["eurogamer.net"]),
            (
                "https://www.rockpapershotgun.com/feed",
                &["rockpapershotgun.com"],
            ),
        ],
    ),
];
const BBC: &[&str] = &["bbc.co.uk", "bbc.com"];
const GUARDIAN: &[&str] = &["theguardian.com"];
const SKY: &[&str] = &["news.sky.com"];
/// Chosen topics, comma separated, in the phone's local state.
pub const TOPICS_KEY: &str = "news.topics";
const MAX_BODY: usize = 2 * 1024 * 1024;
const MAX_LINK: usize = 4096;
const MAX_IN_FLIGHT: usize = TOPICS.len();
/// Headlines per topic, shared between its feeds so one busy source can't fill the list.
const PER_TOPIC: usize = 6;

/// Known keys only, in the list's order.
pub fn known(keys: &[String]) -> Vec<String> {
    TOPICS
        .iter()
        .filter(|t| keys.iter().any(|k| k == t.0))
        .map(|t| t.0.to_string())
        .collect()
}

fn plain_https(u: &reqwest::Url) -> bool {
    u.scheme() == "https" && u.port().is_none() && u.username().is_empty() && u.password().is_none()
}

/// Pass the same normalized URL to the display and the browser.
fn article_link(link: &str, hosts: &[&str]) -> Option<String> {
    if link.len() > MAX_LINK {
        return None;
    }
    let link = link.trim();
    if link.contains('\\') || link.contains(char::is_control) {
        return None;
    }
    let u = reqwest::Url::parse(link).ok()?;
    let h = u.host_str()?;
    (plain_https(&u)
        && u.as_str().len() <= MAX_LINK
        && hosts
            .iter()
            .any(|a| h == *a || h.strip_suffix(a).is_some_and(|p| p.ends_with('.'))))
    .then(|| u.to_string())
}

fn same_site(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    plain_https(to) && from.origin() == to.origin()
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => match name.strip_prefix('#')?.strip_prefix('x') {
            Some(hex) => char::from_u32(u32::from_str_radix(hex, 16).ok()?),
            None => char::from_u32(name[1..].parse().ok()?),
        },
    }
}

/// The first few `<item>`s of one feed. Anything malformed ends the reading there.
fn parse(topic: &str, hosts: &[&str], max: usize, body: &str) -> Vec<NewsItem> {
    let mut r = quick_xml::Reader::from_str(body);
    let (mut out, mut depth, mut item_depth, mut tag) = (Vec::new(), 0, None, String::new());
    let [mut title, mut link, mut date] = [const { String::new() }; 3];
    while out.len() < max {
        let text = match r.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                if depth > 64 {
                    break;
                }
                tag.clear();
                if item_depth.is_none() && e.name().as_ref() == "item" {
                    item_depth = Some(depth);
                    title.clear();
                    link.clear();
                    date.clear();
                } else if item_depth == Some(depth - 1) {
                    tag = e.name().as_ref().to_string();
                }
                continue;
            }
            Ok(Event::End(e)) => {
                tag.clear();
                let end_item = item_depth == Some(depth) && e.name().as_ref() == "item";
                depth -= 1;
                if end_item {
                    item_depth = None;
                    let t: String = title
                        .split_whitespace()
                        .take(200)
                        .collect::<Vec<_>>()
                        .join(" ");
                    let t: String = t.chars().filter(|c| !c.is_control()).take(200).collect();
                    if !t.is_empty()
                        && let Some(url) = article_link(&link, hosts)
                        && !out.iter().any(|i: &NewsItem| i.link == url)
                    {
                        out.push(NewsItem {
                            topic: topic.into(),
                            title: t,
                            link: url,
                            published: DateTime::parse_from_rfc2822(date.trim())
                                .ok()
                                .map(|d| d.with_timezone(&Utc).to_rfc3339()),
                        });
                    }
                }
                continue;
            }
            Ok(Event::Text(t)) => t.xml10_content().into_owned(),
            Ok(Event::CData(t)) => t.to_string(),
            Ok(Event::GeneralRef(e)) => entity(&e).map(String::from).unwrap_or_default(),
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::DocType(_)) => break,
            Ok(_) => continue,
        };
        match tag.as_str() {
            "title" if title.len() < 2048 => title.extend(text.chars().take(2048)),
            "link" if link.len() <= MAX_LINK => link.extend(text.chars().take(MAX_LINK + 1)),
            "pubDate" if date.len() < 128 => date.extend(text.chars().take(128)),
            _ => {}
        }
    }
    out
}

async fn get(client: &reqwest::Client, url: &str) -> Option<String> {
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = crate::http_body::read(response, MAX_BODY).await.ok()?;
    Some(String::from_utf8_lossy(&body).into_owned())
}

/// Newest first. A feed that fails is left out; an error only when every one does.
pub async fn fetch(keys: &[String]) -> Result<Vec<NewsItem>, String> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(12))
        .user_agent("Pulse")
        // Feeds don't move between sites; a redirect elsewhere is not followed.
        .redirect(reqwest::redirect::Policy::custom(|a| {
            let same = a.previous().first().is_some_and(|u| same_site(u, a.url()));
            match same && a.previous().len() < 4 {
                true => a.follow(),
                false => a.stop(),
            }
        }))
        .build()
        .map_err(|_| "Couldn't start the news reader.")?;
    let chosen = known(keys);
    // Start one feed per topic first. Share a deadline and cancel pending work
    // when the reader closes, instead of leaving detached requests behind.
    let mut queue = Vec::new();
    for (key, _, feeds) in TOPICS {
        if chosen.iter().any(|k| k == key) {
            for (rank, &(url, hosts)) in feeds.iter().enumerate() {
                queue.push((rank, key, url, hosts, PER_TOPIC.div_ceil(feeds.len())));
            }
        }
    }
    queue.sort_by_key(|feed| feed.0);
    let mut pending = queue.into_iter().enumerate();
    let mut tasks = tokio::task::JoinSet::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    let mut pages = Vec::new();
    while tokio::time::Instant::now() < deadline {
        while tasks.len() < MAX_IN_FLIGHT {
            let Some((index, (_, key, url, hosts, max))) = pending.next() else {
                break;
            };
            let client = client.clone();
            tasks.spawn(async move {
                let body = get(&client, url).await?;
                Some((index, parse(key, hosts, max, &body)))
            });
        }
        let Ok(Some(task)) = tokio::time::timeout_at(deadline, tasks.join_next()).await else {
            break;
        };
        if let Ok(Some(page)) = task {
            pages.push(page);
        }
    }
    pages.sort_by_key(|page| page.0);
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<_> = pages
        .into_iter()
        .flat_map(|(_, items)| items)
        .filter(|item| seen.insert(item.link.clone()))
        .collect();
    if out.is_empty() && !chosen.is_empty() {
        return Err("Couldn't get the news. Check your connection and try again.".into());
    }
    out.sort_by(|a, b| b.published.cmp(&a.published));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_links_and_same_origin_redirects_only() {
        assert_eq!(
            article_link("HTTPS://WWW.BBC.COM:443/News", BBC).as_deref(),
            Some("https://www.bbc.com/News")
        );
        for raw in [
            "https://www.bbc.com:8080/a",
            "https://someone@bbc.com/x",
            "https://www.bbc.com.evil.example/a",
            "https://www.bbc.com\\story",
            "https://www.bbc.com/one\ntwo",
        ] {
            assert!(article_link(raw, BBC).is_none());
        }
        let url = |s: &str| reqwest::Url::parse(s).unwrap();
        let source = url("https://news.example/a");
        assert!(same_site(&source, &url("https://news.example/b")));
        assert!(!same_site(&source, &url("http://news.example/b")));
        assert!(!same_site(&source, &url("https://news.example:8443/b")));
        assert!(!same_site(&source, &url("https://other.example/b")));
        assert!(!same_site(&source, &url("https://user@news.example/b")));
    }

    #[test]
    fn duplicate_or_oversize_items_do_not_spend_the_headline_quota() {
        let xml = format!(
            "<rss><item><title>A</title><link>https://bbc.com/a</link></item>
            <item><title>A again</title><link>https://BBC.COM:443/a</link></item>
            <item><title>Long</title><link>https://bbc.com/{}</link></item>
            <item><title>B</title><link>https://bbc.com/b</link>
            <image><title>Logo</title><link>https://bbc.com/logo</link></image></item></rss>",
            "x".repeat(MAX_LINK)
        );
        let got = parse("world", BBC, 2, &xml);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].title, "B");
        assert_eq!(got[1].link, "https://bbc.com/b");
    }

    #[test]
    fn ignores_deeply_nested_items_and_document_types() {
        let item = "<item><title>A</title><link>https://bbc.com/a</link></item>";
        for prefix in ["<rss>".repeat(65), "<!DOCTYPE rss><rss>".to_string()] {
            assert!(parse("uk", BBC, 2, &format!("{prefix}{item}")).is_empty());
        }
    }

    /// Run by hand (`--ignored`): every listed feed still answers with usable headlines.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn every_feed_has_headlines() {
        let client = reqwest::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(12))
            .user_agent("Pulse")
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for (key, _, feeds) in TOPICS {
            for &(url, hosts) in feeds {
                let body = get(&client, url).await.unwrap_or_default();
                assert!(!parse(key, hosts, 6, &body).is_empty(), "{url}");
            }
        }
    }

    #[test]
    fn reads_items_and_keeps_only_the_feeds_own_links() {
        let xml = r#"<rss><channel><title>Feed</title><link>https://bbc.co.uk</link>
          <item><title><![CDATA[Tea &  biscuits]]></title><link>https://www.bbc.co.uk/a</link>
            <pubDate>Thu, 24 Dec 2026 07:00:00 GMT</pubDate></item>
          <item><title>Fish &amp; chips &#x2014; now</title><link>https://www.bbc.com/b</link></item>
          <item><title>Bad host</title><link>https://evilbbc.co.uk/x</link></item>
          <item><title>Not https</title><link>http://www.bbc.co.uk/x</link></item>
          <item><title>Script</title><link>javascript:alert(1)</link></item>
        </channel></rss>"#;
        let got = parse("uk", BBC, 6, xml);
        assert_eq!(
            got.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(),
            ["Tea & biscuits", "Fish & chips \u{2014} now"]
        );
        assert_eq!(
            got[0].published.as_deref(),
            Some("2026-12-24T07:00:00+00:00")
        );
        assert!(parse("uk", BBC, 6, "<rss><item><title>cut").is_empty());
        assert_eq!(
            known(&["sport".into(), "nope".into(), "uk".into()]),
            ["uk", "sport"]
        );
    }
}
