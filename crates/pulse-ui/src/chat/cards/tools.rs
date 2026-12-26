//! What Wren did while answering: one quiet line per tool call, several folded into one. Names,
//! previews and results are untrusted: text nodes only.

use crate::components::*;
use chrono::{DateTime, Utc};
use leptos::prelude::*;
use leptos_icons::Icon;
use pulse_types::{ChatEntry, ToolCall};
use std::time::Duration;

/// Hermes's own tools: name, while it runs, once done, and whether it can change something.
const HERMES: [(&str, &str, &str, bool); 27] = [
    ("web_search", "Searching the web", "Searched the web", false),
    ("x_search", "Searching X", "Searched X", false),
    (
        "web_extract",
        "Reading a web page",
        "Read a web page",
        false,
    ),
    (
        "browser_navigate",
        "Opening a web page",
        "Opened a web page",
        false,
    ),
    (
        "browser_snapshot",
        "Looking at the page",
        "Looked at the page",
        false,
    ),
    (
        "browser_vision",
        "Looking at the page",
        "Looked at the page",
        false,
    ),
    (
        "browser_scroll",
        "Scrolling the page",
        "Scrolled the page",
        false,
    ),
    (
        "browser_back",
        "Going back a page",
        "Went back a page",
        false,
    ),
    (
        "browser_get_images",
        "Finding pictures on the page",
        "Found pictures on the page",
        false,
    ),
    (
        "browser_click",
        "Clicking on the page",
        "Clicked on the page",
        true,
    ),
    (
        "browser_type",
        "Typing into the page",
        "Typed into the page",
        true,
    ),
    ("terminal", "Running a command", "Ran a command", true),
    ("process", "Managing a command", "Managed a command", true),
    ("execute_code", "Running code", "Ran code", true),
    ("read_file", "Reading a file", "Read a file", false),
    ("search_files", "Searching files", "Searched files", false),
    ("write_file", "Writing a file", "Wrote a file", true),
    ("patch", "Editing a file", "Edited a file", true),
    (
        "memory",
        "Updating Wren's memory",
        "Updated Wren's memory",
        true,
    ),
    (
        "session_search",
        "Looking through past chats",
        "Looked through past chats",
        false,
    ),
    ("skill_view", "Reading a skill", "Read a skill", false),
    (
        "skills_list",
        "Looking up skills",
        "Looked up skills",
        false,
    ),
    ("todo", "Planning the steps", "Planned the steps", false),
    ("clarify", "Asking you", "Asked you", false),
    ("send_message", "Sending a message", "Sent a message", true),
    (
        "vision_analyze",
        "Looking at a picture",
        "Looked at a picture",
        false,
    ),
    (
        "image_generate",
        "Making a picture",
        "Made a picture",
        false,
    ),
];

/// Pulse's tools by area (`habits.log` arrives as `mcp_pulse_habits_log`).
const AREAS: [(&str, &str); 11] = [
    ("habits", "your habits"),
    ("todos", "your to-dos"),
    ("notes", "your notes"),
    ("calendar", "your calendar"),
    ("workouts", "your workouts"),
    ("health", "your health data"),
    ("nutrition", "your meals"),
    ("finance", "your finances"),
    ("notifications", "your notifications"),
    ("reminders", "your reminders"),
    ("actions", "Wren's own changes"),
];

/// Pulse's tools that only read. Everything else in an area changes something.
const PULSE_READS: [&str; 20] = [
    "habits_list",
    "habits_get",
    "todos_list",
    "notes_search",
    "notes_get",
    "calendar_range",
    "workouts_history",
    "workouts_get",
    "workouts_sessions",
    "health_day",
    "nutrition_day",
    "finance_month",
    "finance_categories",
    "finance_dashboard",
    "finance_uncategorised",
    "notifications_history",
    "actions_list",
    "today_overview",
    "search_everything",
    "ops_status",
];

/// A tool call in plain words.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub now: String,
    pub past: String,
    /// It can have changed something. Unknown tools count as if they did.
    pub writes: bool,
}

pub fn label(name: &str, preview: &str) -> Label {
    let l = |now: &str, past: &str, writes| Label {
        now: now.into(),
        past: past.into(),
        writes,
    };
    if let Some((_, now, past, writes)) = HERMES.iter().find(|t| t.0 == name) {
        return match ssh_host(preview).filter(|_| name == "terminal") {
            Some(h) => l(&format!("{now} on {h}"), &format!("{past} on {h}"), *writes),
            None => l(now, past, *writes),
        };
    }
    let flat = name.replace('.', "_");
    let tool = flat
        .strip_prefix("mcp_pulse_hub_")
        .or_else(|| flat.strip_prefix("mcp_pulse_"))
        .unwrap_or(&flat);
    match tool {
        "pulse_schema" | "pulse_query" | "search_everything" | "query" | "schema" => {
            return l(
                "Looking through your Pulse data",
                "Looked through your Pulse data",
                false,
            );
        }
        "today_overview" => return l("Checking today", "Checked today", false),
        "chat_read_file" => return l("Reading an attachment", "Read an attachment", false),
        "workouts_programmes" => {
            return l(
                "Checking your training week",
                "Checked your training week",
                false,
            );
        }
        // Import only prepares a preview. The paired owner's answer is the save.
        "workouts_import_program" => {
            return l(
                "Previewing your programme",
                "Prepared a programme preview",
                false,
            );
        }
        "workouts_record_result" => {
            return l(
                "Recording your result",
                "Recorded your workout result",
                true,
            );
        }
        "ops_status" => return l("Checking on a fix", "Checked on a fix", false),
        "ops_propose" => return l("Proposing a fix", "Proposed a fix", true),
        _ => {}
    }
    let area = AREAS
        .iter()
        .find(|(a, _)| tool.strip_prefix(a).is_some_and(|r| r.starts_with('_')));
    if let Some((_, what)) = area {
        return if PULSE_READS.contains(&tool) {
            l(
                &format!("Checking {what}"),
                &format!("Checked {what}"),
                false,
            )
        } else {
            l(
                &format!("Changing {what}"),
                &format!("Changed {what}"),
                true,
            )
        };
    }
    let words = tool
        .trim_start_matches("mcp_")
        .split('_')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let words: String = words.chars().take(60).collect();
    let words = if words.is_empty() { "a tool" } else { &words };
    l(&format!("Using {words}"), &format!("Used {words}"), true)
}

/// The host of an `ssh` command, if that is how the command starts.
fn ssh_host(preview: &str) -> Option<String> {
    let mut words = preview.trim().strip_prefix("ssh ")?.split_whitespace();
    let host = words.find(|w| !w.starts_with('-'))?;
    let host = host.rsplit('@').next()?;
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
    (!host.is_empty() && host.len() <= 40 && host.chars().all(ok)).then(|| host.to_string())
}

/// The folded line over several calls.
pub fn summary(tools: &[ToolCall]) -> String {
    if let Some(t) = tools.iter().rev().find(|t| t.state == "running") {
        return label(&t.name, &t.preview).now;
    }
    let failed = tools.iter().filter(|t| t.state == "failed").count();
    let steps = format!("{} steps", tools.len());
    match failed {
        0 => steps,
        n => format!("{steps}, {n} failed"),
    }
}

/// Addresses of pages the tools opened, each once. Only plain ones: the host is shown to the
/// owner, so anything that could hide it (a name before an @, a cut-off address) is left out.
pub fn pages(tools: &[ToolCall]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let opened = ["web_extract", "browser_navigate"];
    for t in tools
        .iter()
        .filter(|t| t.state == "done" && opened.contains(&t.name.as_str()))
    {
        let mut rest = t.preview.as_str();
        while let Some(i) = rest.find("http") {
            let tail = &rest[i..];
            let end = tail
                .find(|c: char| c.is_whitespace() || "\"'<>`,)]}\\".contains(c))
                .unwrap_or(tail.len());
            let url = &tail[..end];
            let cut = url.contains('…') || url.ends_with("...");
            if !cut && host_of(url).is_some() && !out.iter().any(|u| u == url) {
                out.push(url.to_string());
            }
            rest = &tail[end.max(4)..];
        }
    }
    out
}

/// The host an http(s) address leads to, or None if it isn't plain enough to be sure.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let ok = |c: char| c.is_ascii_alphanumeric() || "-_.:[]".contains(c);
    (!host.is_empty() && host.chars().all(ok)).then(|| host.to_ascii_lowercase())
}

/// What the tools and cards of a turn may have changed, in words, each once.
pub fn changes(turn: &[ChatEntry]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for e in turn {
        for t in &e.tools {
            let l = label(&t.name, &t.preview);
            if l.writes && !out.contains(&l.past) {
                out.push(l.past);
            }
        }
        if let Some(c) = &e.card
            && matches!(c.state.as_str(), "approved" | "running" | "done" | "failed")
            && !out.contains(&c.summary)
        {
            out.push(c.summary.clone());
        }
    }
    out
}

fn millis(iso: &str) -> Option<i64> {
    iso.parse::<DateTime<Utc>>()
        .ok()
        .map(|t| t.timestamp_millis())
}

/// "0.4 s" is noise: whole seconds, and nothing under one.
fn took(ms: i64) -> String {
    match ms / 1000 {
        ..=0 => String::new(),
        s @ 1..=59 => format!("{s} s"),
        s => format!("{} min {} s", s / 60, s % 60),
    }
}

/// From the first start to the last end, or to `now` while one runs.
fn span(tools: &[ToolCall], now: i64) -> String {
    let start = tools.iter().filter_map(|t| millis(&t.started_at)).min();
    let end = if tools.iter().any(|t| t.state == "running") {
        Some(now)
    } else {
        tools
            .iter()
            .filter_map(|t| t.ended_at.as_deref().and_then(millis))
            .max()
    };
    match (start, end) {
        (Some(a), Some(b)) => took(b - a),
        _ => String::new(),
    }
}

fn now_ms() -> i64 {
    js_sys::Date::now() as i64
}

#[component]
fn StateIcon(#[prop(into)] state: Signal<String>) -> impl IntoView {
    move || match state.get().as_str() {
        "running" => {
            view! { <span class="tool-icon spin"><Icon icon=icondata::LuLoaderCircle/></span> }
        }
        "failed" => {
            view! { <span class="tool-icon error-text"><Icon icon=icondata::LuX/></span> }
        }
        _ => view! { <span class="tool-icon"><Icon icon=icondata::LuCheck/></span> },
    }
}

/// Tool calls of one entry, with live status.
#[component]
pub fn ToolCalls(#[prop(into)] tools: Signal<Vec<ToolCall>>) -> impl IntoView {
    let now = RwSignal::new(now_ms());
    let running = Memo::new(move |_| tools.with(|t| t.iter().any(|t| t.state == "running")));
    // One clock, and only while something runs.
    Effect::new(move |_| {
        if running.get() {
            now.set(now_ms());
            if let Ok(h) =
                set_interval_with_handle(move || now.set(now_ms()), Duration::from_secs(1))
            {
                on_cleanup(move || h.clear());
            }
        }
    });
    let count = Memo::new(move |_| tools.with(Vec::len));
    let many = Memo::new(move |_| count.get() > 1);
    let rows = move || {
        view! {
            <For each=move || 0..count.get() key=|i| *i children=move |i| {
                let t = Memo::new(move |_| tools.with(|t| t.get(i).cloned()));
                view! { <ToolRow tool=t now=now/> }
            }/>
        }
    };
    let state = Signal::derive(move || {
        let s = if running.get() { "running" } else { "done" };
        s.to_string()
    });
    move || {
        if count.with(|n| *n == 0) {
            return ().into_any();
        }
        if !many.get() {
            return view! { <div class="tools">{rows()}</div> }.into_any();
        }
        view! {
            <details class="tools">
                <summary class="tool-line">
                    <StateIcon state=state/>
                    <span class="tool-name">{move || tools.with(|t| summary(t))}</span>
                    <span class="tool-time">{move || tools.with(|t| span(t, now.get()))}</span>
                    <span class="tool-chev"><Icon icon=icondata::LuChevronRight/></span>
                </summary>
                <div class="tool-list">{rows()}</div>
            </details>
        }
        .into_any()
    }
}

/// One call: what it did, how it went, and on tapping it what went in and came out.
#[component]
fn ToolRow(tool: Memo<Option<ToolCall>>, now: RwSignal<i64>) -> impl IntoView {
    let get = move |f: fn(&ToolCall) -> String| {
        Memo::new(move |_| tool.with(|t| t.as_ref().map(f).unwrap_or_default()))
    };
    let state = get(|t| t.state.clone());
    let name = get(|t| {
        let l = label(&t.name, &t.preview);
        match t.state.as_str() {
            "running" => l.now,
            "failed" => format!("{}: failed", l.now),
            _ => l.past,
        }
    });
    let preview = get(|t| t.preview.clone());
    let result = get(|t| t.result.clone().unwrap_or_default());
    let raw = get(|t| t.name.clone());
    view! {
        <details class="tool">
            <summary class="tool-line">
                <StateIcon state=state/>
                <span class="tool-name">{name}</span>
                <span class="tool-time">{move || tool.with(|t| t.as_ref()
                    .map(|t| span(std::slice::from_ref(t), now.get())).unwrap_or_default())}</span>
                <span class="tool-chev"><Icon icon=icondata::LuChevronRight/></span>
            </summary>
            <div class="tool-detail">
                <span class="mono">{raw}</span>
                <Show when=move || !preview.get().trim().is_empty()><pre>{preview}</pre></Show>
                <Show when=move || !result.get().trim().is_empty()>
                    <span class="mono">"Result"</span>
                    <pre>{result}</pre>
                </Show>
            </div>
        </details>
    }
}

/// Web pages the tools opened. Not citations: nothing says which line came from which page.
#[component]
pub fn PagesOpened(
    #[prop(into)] tools: Signal<Vec<ToolCall>>,
    /// Asks before it opens the address.
    on_open: Callback<String>,
) -> impl IntoView {
    let urls = Memo::new(move |_| tools.with(|t| pages(t)));
    move || {
        let urls = urls.get();
        (!urls.is_empty()).then(|| {
            view! {
                <details class="tools pages">
                    <summary class="tool-line">
                        <span class="tool-icon"><Icon icon=icondata::LuGlobe/></span>
                        <span class="tool-name">{format!("Pages opened ({})", urls.len())}</span>
                        <span class="tool-chev"><Icon icon=icondata::LuChevronRight/></span>
                    </summary>
                    <ul class="page-list">
                        {urls.into_iter().map(|u| {
                            let host = host_of(&u).unwrap_or_default();
                            let path = u.split_once("://").map_or("", |x| x.1)[host.len()..].to_string();
                            view! { <li><Button variant=Variant::Ghost on_click=Callback::new(move |_| on_open.run(u.clone()))>
                                <b>{host}</b><span class="page-path">{path}</span>
                            </Button></li> }
                        }).collect_view()}
                    </ul>
                </details>
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::fixtures::{card, entry};
    use super::*;

    fn tool(name: &str, preview: &str, state: &str) -> ToolCall {
        ToolCall {
            call_id: name.into(),
            name: name.into(),
            preview: preview.into(),
            state: state.into(),
            started_at: "2026-12-19T10:00:00Z".into(),
            ended_at: (state != "running").then(|| "2026-12-19T10:00:12Z".into()),
            result: None,
        }
    }

    #[test]
    fn names_are_plain_words() {
        let now = |n: &str, p: &str| label(n, p).now;
        assert_eq!(now("web_search", "weather"), "Searching the web");
        assert_eq!(now("mcp_pulse_habits_list", ""), "Checking your habits");
        assert_eq!(now("habits.log", ""), "Changing your habits");
        assert_eq!(
            now("terminal", "ssh -q codex@media-host uptime"),
            "Running a command on media-host"
        );
        assert_eq!(now("terminal", "echo ssh media-host"), "Running a command");
        assert_eq!(now("terminal", "ssh $(x) y"), "Running a command");
        assert_eq!(
            now("mcp_nextcloud_files_list", ""),
            "Using nextcloud files list"
        );
        assert_eq!(now("", ""), "Using a tool");
        assert!(now(&"x".repeat(500), "").len() < 80);
    }

    #[test]
    fn programme_preview_does_not_claim_a_workout_was_saved() {
        for name in [
            "mcp_pulse_chat_read_file",
            "workouts.programmes",
            "mcp_pulse_hub_workouts_import_program",
        ] {
            assert!(!label(name, "").writes);
        }
        assert!(label("workouts.record_result", "").writes);
    }

    #[test]
    fn unknown_tools_count_as_writing() {
        for n in [
            "terminal",
            "habits.log",
            "mcp_github_get_file",
            "ops.propose",
            "habitsx",
        ] {
            assert!(label(n, "").writes, "{n}");
        }
        for n in [
            "web_search",
            "mcp_pulse_finance_month",
            "pulse.query",
            "today_overview",
        ] {
            assert!(!label(n, "").writes, "{n}");
        }
    }

    #[test]
    fn several_calls_fold_into_one_line() {
        let mut t = vec![
            tool("web_search", "", "done"),
            tool("web_extract", "", "running"),
        ];
        assert_eq!(summary(&t), "Reading a web page");
        t[1].state = "done".into();
        assert_eq!(summary(&t), "2 steps");
        t[0].state = "failed".into();
        assert_eq!(summary(&t), "2 steps, 1 failed");
    }

    #[test]
    fn times_are_whole_seconds() {
        let done = [tool("a", "", "done")];
        assert_eq!(span(&done, 0), "12 s");
        let start = millis("2026-12-19T10:00:00Z").unwrap();
        let run = [tool("a", "", "running")];
        assert_eq!(span(&run, start + 65_400), "1 min 5 s");
        // The phone's clock is behind the hub's.
        assert_eq!(span(&run, start - 9_000), "");
        assert_eq!(span(&[], 0), "");
    }

    #[test]
    fn pages_are_the_ones_opened_and_plain() {
        let t = [
            tool("web_search", "https://not.opened.example", "done"),
            tool(
                "web_extract",
                r#"["https://a.example/x?y=1", "https://b.example"]"#,
                "done",
            ),
            tool("browser_navigate", "https://b.example", "done"),
            tool("browser_navigate", "https://failed.example", "failed"),
            tool(
                "browser_navigate",
                "https://bank.example@evil.example/",
                "done",
            ),
            tool("browser_navigate", "https://cut.example/lon…", "done"),
            tool("browser_navigate", "javascript:http", "done"),
        ];
        assert_eq!(pages(&t), ["https://a.example/x?y=1", "https://b.example"]);
    }

    #[test]
    fn the_host_is_the_real_one_or_none() {
        assert_eq!(
            host_of("https://A.Example:8443/x").unwrap(),
            "a.example:8443"
        );
        assert_eq!(host_of("http://a.example?x@b").unwrap(), "a.example");
        for bad in [
            "https://bank.example@evil.example",
            "https://evil.example\\@bank.example",
            "https://b\u{fc}cher.example",
            "javascript:alert(1)",
            "https:///x",
            "//a.example",
        ] {
            assert_eq!(host_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn changes_of_a_turn_are_listed_once() {
        let mut a = entry(2, "wren", "", None);
        a.tools = vec![
            tool("web_search", "", "done"),
            tool("write_file", "", "done"),
            tool("write_file", "", "failed"),
        ];
        let denied = entry(3, "card", "", Some(card("plan", "denied", &[])));
        let ran = entry(4, "card", "", Some(card("plan", "done", &[])));
        assert_eq!(
            changes(&[a, denied, ran]),
            ["Wrote a file", "Jellyfin is down"]
        );
    }
}
