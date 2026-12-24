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
                "https://api.theregister.com/api/v1/article?orderBy=published&site_id=2&remapper=rss&query=tag:security",
                &["theregister.com"],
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

fn allowed(link: &str, hosts: &[&str]) -> bool {
    reqwest::Url::parse(link).is_ok_and(|u| {
        u.scheme() == "https"
            && u.username().is_empty()
            && u.password().is_none()
            && u.host_str().is_some_and(|h| {
                hosts
                    .iter()
                    .any(|a| h == *a || h.strip_suffix(a).is_some_and(|p| p.ends_with('.')))
            })
    })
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
    let (mut out, mut in_item, mut tag) = (Vec::new(), false, String::new());
    let [mut title, mut link, mut date] = [const { String::new() }; 3];
    while out.len() < max {
        let text = match r.read_event() {
            Ok(Event::Start(e)) => {
                tag = e.name().as_ref().to_string();
                if tag == "item" {
                    in_item = true;
                    title.clear();
                    link.clear();
                    date.clear();
                }
                continue;
            }
            Ok(Event::End(e)) => {
                tag.clear();
                if e.name().as_ref() == "item" {
                    in_item = false;
                    let t: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
                    let t: String = t.chars().filter(|c| !c.is_control()).take(200).collect();
                    if !t.is_empty() && allowed(link.trim(), hosts) {
                        out.push(NewsItem {
                            topic: topic.into(),
                            title: t,
                            link: link.trim().into(),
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
            Ok(_) => continue,
        };
        if in_item {
            match tag.as_str() {
                "title" => title.push_str(&text),
                "link" => link.push_str(&text),
                "pubDate" => date.push_str(&text),
                _ => {}
            }
        }
    }
    out
}

async fn get(client: &reqwest::Client, url: &str) -> Option<String> {
    let mut r = client.get(url).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_BODY {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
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
            let same = a.previous().first().and_then(|u| u.host_str()) == a.url().host_str();
            match same && a.previous().len() < 4 {
                true => a.follow(),
                false => a.stop(),
            }
        }))
        .build()
        .map_err(|_| "Couldn't start the news reader.")?;
    let chosen = known(keys);
    // All at once: one slow site must not hold up the rest.
    let mut tasks = Vec::new();
    for (key, _, feeds) in TOPICS.iter().filter(|t| chosen.iter().any(|k| k == t.0)) {
        for &(url, hosts) in *feeds {
            let (client, max) = (client.clone(), PER_TOPIC.div_ceil(feeds.len()));
            tasks.push(tokio::spawn(async move {
                Some(parse(key, hosts, max, &get(&client, url).await?))
            }));
        }
    }
    let mut out: Vec<NewsItem> = Vec::new();
    for task in tasks {
        for item in task.await.ok().flatten().unwrap_or_default() {
            if !out.iter().any(|o| o.link == item.link) {
                out.push(item);
            }
        }
    }
    if out.is_empty() && !chosen.is_empty() {
        return Err("Couldn't get the news. Check your connection and try again.".into());
    }
    out.sort_by(|a, b| b.published.cmp(&a.published));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run by hand (`--ignored`): every listed feed still answers with usable headlines.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn every_feed_has_headlines() {
        let client = reqwest::Client::builder()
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
