//! Markdown → sanitised HTML. Notes and imported text are untrusted, so the pipeline is
//! pulldown-cmark → wiki-link rewrite → ammonia, and ammonia always runs last.
//!
//! Wiki links (`[[habit:Gym]]`, `[[Shopping list]]`, `[[habit:Gym|label]]`) come from
//! pulldown-cmark's own wikilink parser, so they are never recognised inside code. They become
//! in-app fragment links the UI intercepts: `#habit/<id>`, `#note/<id>`, or `#broken/<kind>`.
//!
//! [`chat`] is a second, stricter profile for what Wren writes: web links only, raw HTML shown as
//! text, and one piece of HTML per block so that a streaming reply only redraws its last block.

use pulldown_cmark::{
    CodeBlockKind, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, TextMergeStream, html,
};
use pulse_types::EntityKind;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// Resolves a wiki-link target to an entity id. `None` = broken or not available yet.
pub type Resolver<'a> = &'a dyn Fn(EntityKind, &str) -> Option<String>;

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_WIKILINKS
}

/// `habit:Gym` → (Habit, "Gym"). No known prefix → a note title.
pub fn parse_target(target: &str) -> (EntityKind, &str) {
    match target.split_once(':') {
        Some((k, rest)) => match EntityKind::parse(k.trim()) {
            Some(kind) => (kind, rest.trim()),
            None => (EntityKind::Note, target.trim()),
        },
        None => (EntityKind::Note, target.trim()),
    }
}

/// Every wiki-link target in a note, for back-references and tests.
pub fn wiki_targets(md: &str) -> Vec<(EntityKind, String)> {
    Parser::new_ext(md, options())
        .filter_map(|ev| match ev {
            Event::Start(Tag::Link {
                link_type: LinkType::WikiLink { .. },
                dest_url,
                ..
            }) => {
                let (k, name) = parse_target(&dest_url);
                Some((k, name.to_string()))
            }
            _ => None,
        })
        .collect()
}

pub fn render(md: &str, resolve: Resolver) -> String {
    // Inside an un-piped wiki link, the visible text is the target: drop the "habit:" prefix.
    let mut strip_prefix = false;
    let events = Parser::new_ext(md, options()).map(|ev| match ev {
        Event::Start(Tag::Link {
            link_type: LinkType::WikiLink { has_pothole },
            dest_url,
            title,
            id,
        }) => {
            let (kind, name) = parse_target(&dest_url);
            let href = match resolve(kind, name) {
                Some(found) => format!("#{}/{}", kind.as_str(), found),
                None => format!("#broken/{}", kind.as_str()),
            };
            strip_prefix = !has_pothole;
            Event::Start(Tag::Link {
                link_type: LinkType::Inline,
                dest_url: CowStr::from(href),
                title,
                id,
            })
        }
        Event::Text(t) if strip_prefix => {
            strip_prefix = false;
            Event::Text(CowStr::from(parse_target(&t).1.to_string()))
        }
        Event::End(TagEnd::Link) => {
            strip_prefix = false;
            Event::End(TagEnd::Link)
        }
        other => other,
    });
    let mut out = String::with_capacity(md.len() * 3 / 2);
    html::push_html(&mut out, events);
    sanitise(&out)
}

/// The allowlist. No images (they'd be remote fetches or data: payloads), no styles, no
/// scripts or event handlers; links only http(s), mailto and in-app fragments.
pub fn sanitise(html: &str) -> String {
    ammonia::Builder::default()
        .url_schemes(HashSet::from(["http", "https", "mailto"]))
        .rm_tags(["img"])
        .add_tags(["input"])
        .add_tag_attributes("input", ["type", "checked", "disabled"])
        .link_rel(Some("noopener noreferrer nofollow"))
        .clean(html)
        .to_string()
}

/// Longest chat message rendered as Markdown; longer ones are shown as plain text.
const CHAT_MAX: usize = 200_000;
/// Deepest nesting rendered as Markdown. People don't write deeper; attacks on the parser do.
const CHAT_DEPTH: usize = 40;

/// A web address as a browser will open it: http(s) with a host. Addresses with a name or
/// password in them are refused, because `https://bank.example@evil.example` misleads.
pub fn web_url(s: &str) -> Option<reqwest::Url> {
    let u = reqwest::Url::parse(s.trim()).ok()?;
    let plain = u.username().is_empty() && u.password().is_none();
    (matches!(u.scheme(), "http" | "https") && u.host_str().is_some() && plain).then_some(u)
}

/// A chat message as sanitised HTML, one string per top-level block. `live`: the text is still
/// being written, so half-finished markup at its end is closed or held back.
pub fn chat(md: &str, live: bool) -> Vec<String> {
    if md.len() > CHAT_MAX {
        return vec![plain(md)];
    }
    let settled = if live { settle(md) } else { md.to_string() };
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut blocks = Vec::new();
    let mut block: Vec<Event> = Vec::new();
    let mut depth = 0usize;
    let mut in_code = false;
    // Whether each open link or picture became a link.
    let mut links: Vec<bool> = Vec::new();
    for ev in TextMergeStream::new(Parser::new_ext(&settled, opts)) {
        match &ev {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > CHAT_DEPTH {
            return vec![plain(md)];
        }
        match ev {
            Event::Start(Tag::CodeBlock(kind)) => {
                in_code = true;
                block.push(Event::Html(code_head(&kind).into()));
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code = false;
                block.push(Event::Html("</code></pre></div>".into()));
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                links.push(open_link(&mut block, &links, &dest_url));
            }
            // Never fetched: a picture on the web is a link to it.
            Event::Start(Tag::Image { dest_url, .. }) => {
                links.push(open_link(&mut block, &links, &dest_url));
                block.push(Event::Text("Picture: ".into()));
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                if links.pop() == Some(true) {
                    block.push(Event::End(TagEnd::Link));
                }
            }
            Event::Start(Tag::HtmlBlock) => block.push(Event::Start(Tag::Paragraph)),
            Event::End(TagEnd::HtmlBlock) => block.push(Event::End(TagEnd::Paragraph)),
            Event::Html(t) | Event::InlineHtml(t) => raw_html(&mut block, &t),
            // In a chat, a new line is meant as one.
            Event::SoftBreak => block.push(Event::HardBreak),
            Event::Text(t) if !in_code && links.is_empty() => linkify(&mut block, &t),
            other => block.push(other),
        }
        if depth == 0 {
            let mut out = String::new();
            html::push_html(&mut out, block.drain(..));
            blocks.push(sanitise_chat(&out));
        }
    }
    blocks.retain(|b| !b.trim().is_empty());
    blocks
}

/// The whole text, unformatted.
fn plain(md: &str) -> String {
    let mut out = String::from("<pre class=\"plain\">");
    html::push_html(&mut out, std::iter::once(Event::Text(md.into())));
    out.push_str("</pre>");
    sanitise_chat(&out)
}

/// What stands above a code block: its language and the copy button the UI listens to.
fn code_head(kind: &CodeBlockKind) -> String {
    let lang = match kind {
        CodeBlockKind::Fenced(info) => info.split([' ', ',', '{']).next().unwrap_or(""),
        CodeBlockKind::Indented => "",
    };
    let known = |c: char| c.is_ascii_alphanumeric() || "+#._-".contains(c);
    let lang: String = lang.chars().filter(|c| known(*c)).take(20).collect();
    let lang = if lang.is_empty() { "text" } else { &lang };
    format!(
        "<div class=\"code\"><div class=\"code-head\"><span>{lang}</span>\
         <button type=\"button\" class=\"code-copy\">Copy</button></div><pre><code>"
    )
}

/// Starts a link if the address is a web address and no link is open. Says whether it did.
fn open_link(block: &mut Vec<Event>, open: &[bool], dest: &str) -> bool {
    let url = web_url(dest).filter(|_| !open.contains(&true));
    if let Some(u) = &url {
        block.push(Event::Start(link_tag(u)));
    }
    url.is_some()
}

fn link_tag(u: &reqwest::Url) -> Tag<'static> {
    Tag::Link {
        link_type: LinkType::Inline,
        dest_url: CowStr::from(u.to_string()),
        title: "".into(),
        id: "".into(),
    }
}

/// Raw HTML is shown as it was typed, except line breaks, which models write inside tables.
fn raw_html(block: &mut Vec<Event>, t: &str) {
    let tag = t.trim().to_ascii_lowercase();
    if matches!(tag.as_str(), "<br>" | "<br/>" | "<br />") {
        block.push(Event::HardBreak);
        return;
    }
    for (i, line) in t.trim_end().split('\n').enumerate() {
        if i > 0 {
            block.push(Event::HardBreak);
        }
        block.push(Event::Text(line.to_string().into()));
    }
}

/// Bare web addresses become links.
fn linkify(block: &mut Vec<Event>, text: &str) {
    let mut rest = text;
    let mut from = 0;
    while let Some(i) = rest[from..].find("http").map(|i| i + from) {
        let tail = &rest[i..];
        if !tail.starts_with("http://") && !tail.starts_with("https://") {
            from = i + 4;
            continue;
        }
        let end = tail
            .find(|c: char| c.is_whitespace() || "<>\"`|".contains(c))
            .unwrap_or(tail.len());
        let mut url = &tail[..end];
        let mut extra = url
            .matches(')')
            .count()
            .saturating_sub(url.matches('(').count());
        while let Some(c) = url.chars().last() {
            if c == ')' && extra > 0 {
                extra -= 1;
            } else if !".,;:!?'*]}".contains(c) {
                break;
            }
            url = &url[..url.len() - c.len_utf8()];
        }
        let Some(u) = web_url(url) else {
            from = i + end; // never looked at again, so hostile text stays cheap
            continue;
        };
        if i > 0 {
            block.push(Event::Text(rest[..i].to_string().into()));
        }
        block.push(Event::Start(link_tag(&u)));
        block.push(Event::Text(url.to_string().into()));
        block.push(Event::End(TagEnd::Link));
        rest = &rest[i + url.len()..];
        from = 0;
    }
    if !rest.is_empty() {
        block.push(Event::Text(rest.to_string().into()));
    }
}

/// Makes the end of a half-written message look like what it is about to become, so it doesn't
/// jump: markers without content yet are held back, open bold and code are closed.
fn settle(md: &str) -> String {
    let start = md.rfind('\n').map_or(0, |i| i + 1);
    let (head, last) = md.split_at(start);
    let fenced = in_fence(head);
    let mark = last.trim();
    let only_markers = !mark.is_empty() && mark.chars().all(|c| "-=*_`~#>|+: \t".contains(c));
    let opening = !fenced && (mark.starts_with("```") || mark.starts_with("~~~"));
    let mut out = if only_markers || opening {
        head.to_string()
    } else {
        md.to_string()
    };
    if fenced {
        return out;
    }
    // A table is one only from its second line on.
    let table = out
        .trim_end()
        .rsplit('\n')
        .take_while(|l| l.trim_start().starts_with('|'))
        .fold((0, false), |(n, ruled), l| {
            let rule = l.contains('-') && l.chars().all(|c| "|-: \t\r".contains(c));
            (n + l.len() + 1, ruled || rule)
        });
    if table.0 > 0 && !table.1 {
        out.truncate((out.trim_end().len() + 1).saturating_sub(table.0));
        return out;
    }
    close_inline(&mut out);
    out
}

/// Whether the text ends inside a fenced code block.
fn in_fence(text: &str) -> bool {
    let mut open: Option<(char, usize)> = None;
    for line in text.lines() {
        let l = line.trim_start();
        let Some(c) = l.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            continue;
        };
        let n = l.chars().take_while(|x| *x == c).count();
        match open {
            None if n >= 3 && !(c == '`' && l[n..].contains('`')) => open = Some((c, n)),
            Some((o, m)) if o == c && n >= m && l[n..].trim().is_empty() => open = None,
            _ => {}
        }
    }
    open.is_some()
}

/// Closes bold and inline code left open in the last paragraph.
fn close_inline(out: &mut String) {
    let from = out.rfind("\n\n").map_or(0, |i| i + 2);
    let para = &out.as_bytes()[from..];
    let (mut tick, mut bold, mut i) = (0usize, false, 0usize);
    while i < para.len() {
        match para[i] {
            b'\\' if tick == 0 => i += 1,
            b'`' => {
                let n = para[i..].iter().take_while(|b| **b == b'`').count();
                if tick == 0 {
                    tick = n;
                } else if tick == n {
                    tick = 0;
                }
                i += n - 1;
            }
            b'*' if tick == 0 && para.get(i + 1) == Some(&b'*') => {
                bold = !bold;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    let mut close = |mark: &str, c: char| {
        // Nothing follows the opening marker yet, or the closing one is half there.
        let len = out.trim_end().trim_end_matches(c).len();
        let bare = out[..len].is_empty() || out[..len].ends_with(char::is_whitespace);
        if out[len..].trim_end().len() >= mark.len() && bare {
            out.truncate(len);
        } else {
            if c == '*' {
                out.truncate(len);
            }
            out.push_str(mark);
        }
    };
    if tick > 0 {
        close(&"`".repeat(tick), '`');
    }
    if bold {
        close("**", '*');
    }
}

/// The chat's allowlist: what [`chat`] itself writes, and nothing else.
fn sanitise_chat(html: &str) -> String {
    static CHAT: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
        let mut b = ammonia::Builder::default();
        b.tags(HashSet::from([
            "a",
            "p",
            "br",
            "hr",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "strong",
            "em",
            "del",
            "code",
            "pre",
            "ul",
            "ol",
            "li",
            "blockquote",
            "table",
            "thead",
            "tbody",
            "tr",
            "th",
            "td",
            "input",
            "div",
            "span",
            "button",
        ]))
        .generic_attributes(HashSet::new())
        .tag_attributes(HashMap::from([
            ("a", HashSet::from(["href"])),
            ("ol", HashSet::from(["start"])),
            ("input", HashSet::from(["type", "checked", "disabled"])),
            ("button", HashSet::from(["type"])),
        ]))
        .allowed_classes(HashMap::from([
            ("div", HashSet::from(["code", "code-head"])),
            ("button", HashSet::from(["code-copy"])),
            ("pre", HashSet::from(["plain"])),
        ]))
        .url_schemes(HashSet::from(["http", "https"]))
        .url_relative(ammonia::UrlRelative::Deny)
        .link_rel(Some("noopener noreferrer nofollow"));
        b
    });
    CHAT.clean(html).to_string()
}

/// Plain text for list excerpts: markdown syntax and markup removed, whitespace collapsed.
pub fn excerpt(md: &str, max_chars: usize) -> String {
    let mut text = String::new();
    let mut in_wiki = false;
    for ev in Parser::new_ext(md, options()) {
        match ev {
            Event::Start(Tag::Link {
                link_type: LinkType::WikiLink { has_pothole },
                ..
            }) => {
                in_wiki = !has_pothole;
            }
            Event::Text(t) if in_wiki => {
                in_wiki = false;
                text.push_str(parse_target(&t).1);
            }
            Event::Text(t) | Event::Code(t) => text.push_str(&t),
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::CodeBlock
                | TagEnd::TableCell,
            ) => text.push('\n'),
            _ => {}
        }
        if text.len() > max_chars * 4 {
            break;
        }
    }
    let mut collapsed = String::new();
    for line in text.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            continue;
        }
        if !collapsed.is_empty() {
            let stopped = collapsed.ends_with(['.', ',', ':', ';', '!', '?']);
            collapsed.push_str(if stopped { " " } else { ", " });
        }
        collapsed.push_str(&line);
    }
    match collapsed.char_indices().nth(max_chars) {
        Some((i, _)) => format!("{}…", collapsed[..i].trim_end()),
        None => collapsed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: EntityKind, _: &str) -> Option<String> {
        None
    }

    fn gym(k: EntityKind, name: &str) -> Option<String> {
        (k == EntityKind::Habit && name.eq_ignore_ascii_case("gym")).then(|| "H1".into())
    }

    fn r(md: &str) -> String {
        render(md, &none)
    }

    /// Checks markup only: text nodes are escaped (they can't contain `<`), so "onerror" shown as
    /// visible text is harmless and ignored here.
    fn assert_clean(html: &str) {
        let mut low = String::new();
        let mut in_tag = false;
        for c in html.to_ascii_lowercase().chars() {
            match c {
                '<' => in_tag = true,
                '>' => {
                    in_tag = false;
                    low.push('>');
                }
                _ => {}
            }
            if in_tag {
                low.push(c);
            }
        }
        for bad in [
            "<script",
            "javascript:",
            "onerror",
            "onload",
            "onclick",
            "<iframe",
            "<svg",
            "<img",
            "data:text",
            "<style",
            "style=",
        ] {
            assert!(!low.contains(bad), "{bad:?} survived in {html}");
        }
    }

    #[test]
    fn script_tags_are_stripped() {
        let h = r("hi <script>alert(1)</script> there\n\n<script src=x></script>");
        assert_clean(&h);
        assert!(h.contains("hi"));
    }

    #[test]
    fn javascript_links_are_stripped_in_every_spelling() {
        for md in [
            "[x](javascript:alert(1))",
            "[x](JaVaScRiPt:alert(1))",
            "[x](&#106;avascript:alert(1))",
            "[x]( javascript:alert(1))",
            "<a href=\"javascript:alert(1)\">x</a>",
            "<a href=\"jav&#x09;ascript:alert(1)\">x</a>",
            "[x](data:text/html;base64,PHNjcmlwdD4=)",
            "<javascript:alert(1)>",
        ] {
            assert_clean(&r(md));
        }
    }

    #[test]
    fn event_handlers_and_dangerous_tags_are_stripped() {
        for md in [
            "<img src=x onerror=alert(1)>",
            "<svg onload=alert(1)><circle/></svg>",
            "<iframe src=\"https://example.com\"></iframe>",
            "<div onclick=\"x()\" style=\"color:red\">t</div>",
            "<style>body{display:none}</style>",
            "![pic](https://tracker.example/p.png)",
            "<object data=x></object><embed src=x>",
        ] {
            assert_clean(&r(md));
        }
    }

    #[test]
    fn safe_markdown_survives() {
        let h = r(
            "# T\n\n**b** _i_ ~~s~~ `c`\n\n- [x] done\n\n[site](https://example.com)\n\n| a |\n|---|\n| 1 |",
        );
        for want in [
            "<h1>",
            "<strong>",
            "<em>",
            "<del>",
            "<code>",
            "<table>",
            "type=\"checkbox\"",
        ] {
            assert!(h.contains(want), "missing {want} in {h}");
        }
        assert!(h.contains("href=\"https://example.com\""));
        assert!(h.contains("rel=\"noopener noreferrer nofollow\""));
    }

    #[test]
    fn wiki_links_resolve_or_show_broken() {
        let h = render(
            "See [[habit:Gym]] and [[habit:Nope]] and [[workout:2026-12-14]].",
            &gym,
        );
        assert!(h.contains("<a href=\"#habit/H1\""), "{h}");
        assert!(
            h.contains(">Gym</a>"),
            "prefix stripped from the label: {h}"
        );
        assert!(h.contains("href=\"#broken/habit\""));
        assert!(h.contains("href=\"#broken/workout\""));
        assert!(h.contains(">2026-12-14</a>"));
    }

    #[test]
    fn piped_wiki_link_keeps_label_and_plain_target_is_a_note() {
        let h = render("[[habit:Gym|my gym]] [[Shopping list]]", &|k, n| {
            (k == EntityKind::Note && n == "Shopping list").then(|| "N1".into())
        });
        assert!(h.contains(">my gym</a>"), "{h}");
        assert!(h.contains("href=\"#note/N1\""), "{h}");
    }

    #[test]
    fn wiki_links_in_code_are_left_alone() {
        let h = render("`[[habit:Gym]]`\n\n```\n[[habit:Gym]]\n```", &gym);
        assert!(!h.contains("#habit/"), "{h}");
        assert!(h.contains("[[habit:Gym]]"));
    }

    #[test]
    fn wiki_link_with_markup_in_the_name_is_escaped() {
        let h = render(
            "[[habit:<img src=x onerror=alert(1)>]] [[x\" onmouseover=\"y]]",
            &none,
        );
        assert_clean(&h);
        assert!(!h.contains("onmouseover=\"y\""), "{h}");
    }

    #[test]
    fn targets_are_parsed() {
        assert_eq!(parse_target("habit:Gym"), (EntityKind::Habit, "Gym"));
        assert_eq!(
            parse_target("Shopping: list"),
            (EntityKind::Note, "Shopping: list")
        );
        assert_eq!(
            wiki_targets("[[habit:Gym]] `[[habit:No]]` [[Plan]]"),
            vec![
                (EntityKind::Habit, "Gym".into()),
                (EntityKind::Note, "Plan".into())
            ]
        );
    }

    #[test]
    fn excerpt_is_plain_text() {
        assert_eq!(
            excerpt("# Title\n\nSome **bold** text", 100),
            "Title, Some bold text"
        );
        assert_eq!(excerpt("abcdefghij", 4), "abcd…");
        assert_eq!(excerpt("<script>x</script>", 50), "");
        assert_eq!(
            excerpt("Use [[habit:Gym]] and [[habit:Gym|the gym]]", 50),
            "Use Gym and the gym"
        );
    }

    /// The chat profile, as one string.
    fn c(md: &str) -> String {
        chat(md, false).join("")
    }

    #[test]
    fn chat_shows_raw_html_as_text() {
        for md in [
            "hi <script>alert(1)</script>",
            "<script>\nalert(1)\n</script>",
            "<img src=x onerror=alert(1)>",
            "<svg onload=alert(1)><circle/></svg>",
            "<iframe src=\"https://example.com\"></iframe>",
            "<div onclick=\"x()\" style=\"color:red\">t</div>",
            "<style>body{display:none}</style>",
            "<a href=\"javascript:alert(1)\">x</a>",
            "<button class=\"code-copy\">Copy</button>",
            "<math><mi//xlink:href=\"data:x,<script>alert(4)</script>\">",
            "<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\">",
            "<!-- <img src=x onerror=alert(1)> -->",
            "| a |\n|---|\n| <img src=x onerror=alert(1)> |",
        ] {
            let h = c(md);
            assert_clean(&h);
            for tag in ["<button", "<a ", "<div", "<math", "<noscript", "<!--"] {
                assert!(!h.contains(tag), "{tag} came through in {h}");
            }
            assert!(h.contains("&lt;"), "not shown as text: {h}");
        }
        assert_eq!(c("a<br>b").trim(), "<p>a<br>\nb</p>");
    }

    #[test]
    fn chat_links_are_web_links_or_no_links() {
        for bad in [
            "[x](javascript:alert(1))",
            "[x](JaVaScRiPt:alert(1))",
            "[x](&#106;avascript:alert(1))",
            "[x](java\tscript:alert(1))",
            "<javascript:alert(1)>",
            "[x](data:text/html;base64,PHNjcmlwdD4=)",
            "[x](vbscript:x)",
            "[x](file:///sdcard/x)",
            "[x](intent://x#Intent;scheme=http;end)",
            "[x](mailto:a@b.example)",
            "[x](#habit/H1)",
            "[x](/v1/chat)",
            "[x](//evil.example/)",
            "[x](https://bank.example@evil.example/)",
            "[x](https://u:p@evil.example/)",
            "[[habit:Gym]]",
            "[x][r]\n\n[r]: javascript:alert(1)",
        ] {
            let h = c(bad);
            assert_clean(&h);
            assert!(!h.contains("<a"), "{bad} became a link: {h}");
        }
        // The address is the one a browser opens, whatever was written.
        let href = |md: &str| {
            let h = c(md);
            let from = h
                .find("href=\"")
                .unwrap_or_else(|| panic!("no link in {h}"))
                + 6;
            h[from..].split('"').next().unwrap().to_string()
        };
        assert_eq!(href("[x](HTTPS://Example.COM/A)"), "https://example.com/A");
        assert_eq!(
            href("[bank.example](https://evil.example\\\\@bank.example)"),
            "https://evil.example/@bank.example"
        );
        assert!(href("[x](https://b\u{fc}cher.example)").contains("xn--bcher-kva"));
        assert!(!c("[x](https://a.example \"title\")").contains("title"));
        // An attribute can't be broken out of.
        let h = c("[x](<https://a.example/\" onclick=\"y>)");
        assert!(!h.contains("\" onclick"), "{h}");
    }

    #[test]
    fn chat_links_bare_addresses() {
        let h = c("See https://a.example/x_(y), or (http://b.example/q?a=1&b=2). httpx http");
        assert!(h.contains(">https://a.example/x_(y)</a>,"), "{h}");
        assert!(h.contains("href=\"http://b.example/q?a=1&amp;b=2\""), "{h}");
        assert!(h.contains("</a>). httpx http"), "{h}");
        assert!(!c("`https://a.example`").contains("<a"));
        assert!(!c("```\nhttps://a.example\n```").contains("<a"));
        assert_eq!(
            c("[https://a.example](https://b.example)")
                .matches("<a")
                .count(),
            1
        );
        assert!(!c("https://bank.example@evil.example").contains("<a"));
    }

    #[test]
    fn chat_pictures_are_never_fetched() {
        let h = c("![cat](https://tracker.example/p.png)");
        assert_clean(&h);
        assert!(
            h.contains("<a href=\"https://tracker.example/p.png\""),
            "{h}"
        );
        assert!(h.contains(">Picture: cat</a>"), "{h}");
        let h = c("![x](data:image/png;base64,AAAA)");
        assert!(h.contains("<p>Picture: x</p>"), "{h}");
        let h = c("[![a](https://a.example/a.png)](https://b.example)");
        assert_eq!(h.matches("<a").count(), 1, "{h}");
        assert_eq!(h.matches("</a>").count(), 1, "{h}");
    }

    #[test]
    fn chat_code_has_a_label_and_a_copy_button() {
        let h = c("```rust,ignore\nlet a = \"<b>\";\n```");
        assert!(h.contains("<div class=\"code\">"), "{h}");
        assert!(h.contains("<span>rust</span>"), "{h}");
        assert!(h.contains("class=\"code-copy\""), "{h}");
        assert!(h.contains("let a = \"&lt;b&gt;\";"), "{h}");
        assert!(c("    indented").contains("<span>text</span>"));
        let h = c("```<img/src=x/onerror=alert(1)>\nx\n```");
        assert_clean(&h);
        assert!(c("```c++\nx\n```").contains("<span>c++</span>"));
        // Inside a list too.
        assert!(c("1. a\n   ```sh\n   ls\n   ```").contains("<span>sh</span>"));
    }

    #[test]
    fn chat_keeps_ordinary_markdown_in_blocks() {
        let b = chat(
            "# T\n\none\ntwo **b**\n\n- a\n- [x] b\n\n3. c\n\n| a | b |\n|---|--:|\n| 1 | 2 |\n\n---\n\n> q",
            false,
        );
        assert_eq!(b.len(), 7, "{b:#?}");
        assert!(b[0].contains("<h1>"));
        assert!(b[1].contains("one<br>"));
        assert!(b[2].contains("type=\"checkbox\""));
        assert!(b[3].contains("start=\"3\""));
        assert!(b[4].contains("<td>2</td>"), "{}", b[4]);
        assert!(b[5].contains("<hr"));
        assert!(b[6].contains("<blockquote>"));
        assert!(chat("", false).is_empty());
        assert!(chat(" \n\n", true).is_empty());
    }

    #[test]
    fn half_open_fences_look_like_code() {
        let live = |md: &str| chat(md, true);
        // Nothing yet, then a labelled block with the code so far.
        assert_eq!(live("Run:\n\n``").len(), 1);
        assert_eq!(live("Run:\n\n```py").len(), 1, "no half label");
        let b = live("Run:\n\n```python\nprint(1)\n# not a heading\n**x");
        assert_eq!(b.len(), 2, "{b:?}");
        assert!(b[1].contains("<span>python</span>"));
        assert!(b[1].contains("# not a heading\n**x</code>"), "{}", b[1]);
        // The closing fence, arriving one tick at a time, never shows.
        let want = live("```\na\n```\n");
        for end in ["`", "``", "```"] {
            assert_eq!(live(&format!("```\na\n{end}")), want, "{end}");
        }
        // Finished: exactly what was written.
        assert!(c("```\na\n``").contains("a\n``"));
    }

    #[test]
    fn half_written_markup_is_settled() {
        let live = |md: &str| chat(md, true).join("");
        // "-" under a paragraph would turn it into a heading until the list item arrives.
        assert_eq!(live("Two things\n-"), live("Two things\n"));
        assert_eq!(live("a **bo"), c("a **bo**"));
        assert_eq!(live("a **bold*"), c("a **bold**"));
        assert_eq!(live("a **bold** b"), c("a **bold** b"));
        assert_eq!(live("a **").trim(), "<p>a</p>");
        assert_eq!(live("use `ls -l"), c("use `ls -l`"));
        assert_eq!(live("use `").trim(), "<p>use</p>");
        assert_eq!(live("**a `b"), c("**a `b`**"));
        // A table shows once it is one.
        assert_eq!(live("T:\n\n| a | b |"), live("T:\n\n"));
        assert_eq!(live("T:\n\n| a | b |\n|--"), live("T:\n\n"));
        assert!(live("| a | b |\n|---|---|\n| 1").contains("<td>1</td>"));
    }

    #[test]
    fn every_prefix_of_a_message_is_safe() {
        let md = "# H\u{e9}\n\na **b** `c` [x](https://a.example) \u{1f600}\n```rs\nlet x;\n```\n| a |\n|---|\n| `1` |\n\n<img src=x onerror=y> ***z*** ~~~";
        for (i, _) in md.char_indices() {
            assert_clean(&chat(&md[..i], true).join(""));
        }
    }

    #[test]
    fn huge_and_hostile_messages_stay_cheap() {
        let t = std::time::Instant::now();
        let many = 60_000;
        for md in [
            ">".repeat(many),
            "- ".repeat(many),
            "[".repeat(many),
            "*a ".repeat(many),
            "`".repeat(many) + "a",
            "![".repeat(many),
            "http".repeat(many / 4),
            "https://a@".repeat(many / 10),
            "https://a.example/".to_string() + &")".repeat(many),
            "https://a.example/".repeat(many / 18),
            "|a".repeat(many) + "\n" + &"|-".repeat(many),
            "<b".repeat(many),
            "\n\na".repeat(many / 3),
        ] {
            assert_clean(&chat(&md, true).join(""));
            assert_clean(&chat(&md, false).join(""));
        }
        let big = "<img src=x onerror=y> **x** ".repeat(100_000);
        let h = chat(&big, true);
        assert_eq!(h.len(), 1);
        assert_clean(&h[0]);
        assert!(h[0].starts_with("<pre class=\"plain\">"));
        // Debug build; a release build is many times faster.
        assert!(t.elapsed().as_secs() < 60, "{:?}", t.elapsed());
    }
}
