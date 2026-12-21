//! Cards in the chat: Wren's plans and questions with the owner's answer buttons, and what Wren
//! did while answering (tool calls). Package P2.

mod tools;

use super::state::use_chat;
use crate::components::*;
use leptos::prelude::*;
use pulse_types::ApprovalCard;
pub use tools::{PagesOpened, ToolCalls, changes, host_of};

/// What a card offers the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Buttons {
    /// Approve, Deny, Reply.
    ApproveDenyReply,
    /// A question: a text field and Send only.
    AnswerOnly,
    /// Answered: state and result instead.
    None,
}

/// A card's text, exactly as shown.
#[derive(Debug, Clone, PartialEq)]
pub struct CardText {
    pub summary: String,
    pub host: Option<String>,
    pub risk: Option<String>,
    pub high: bool,
    /// Ran without a tap: the hub's routine read-only tier.
    pub auto: bool,
    /// Each step verbatim, with its warning if it is a free-form command.
    pub steps: Vec<(String, Option<StepLabel>)>,
    pub undo: Option<String>,
    pub status: Option<String>,
    /// Result lines with their output (empty if none).
    pub result: Vec<(String, String)>,
    pub buttons: Buttons,
}

/// The warning on a free-form command, by where it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepLabel {
    /// A plan's Shell step: wren-execd runs it as root.
    Root,
    /// Hermes's own command: its terminal is jailed, without root.
    Sandbox,
}

impl StepLabel {
    pub fn text(self) -> &'static str {
        match self {
            StepLabel::Root => "runs as root, unrestricted",
            StepLabel::Sandbox => "runs in Wren's sandbox, unrestricted",
        }
    }
}

/// Step `i` is free-form per the hub's `shell_steps`; a missing or mismatched list counts every
/// step as free-form (fail safe).
fn free_form(c: &ApprovalCard, i: usize) -> bool {
    c.shell_steps.len() != c.steps.len() || c.shell_steps[i]
}

/// A card from Hermes's permission plugin: `<tool> (plugin approval rule)`. The tool runs where it
/// lives, not in the sandbox. Only a lone tool name counts, so that a shell command with those
/// words at its end keeps its warning.
pub fn from_plugin(c: &ApprovalCard) -> bool {
    c.kind == "hermes_approval"
        && c.summary
            .strip_suffix(" (plugin approval rule)")
            .is_some_and(|t| {
                !t.is_empty()
                    && t.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_-.:/".contains(c))
            })
}

pub fn card_view(c: &ApprovalCard) -> CardText {
    let pending = c.state == "pending";
    let answer = c.answer_text.clone().unwrap_or_default();
    let status = (!pending).then(|| match (c.state.as_str(), c.kind.as_str()) {
        ("approved", _) => "Approved".to_string(),
        ("denied", _) => "Denied".to_string(),
        ("detail", "hermes_clarify") => format!("You answered: {answer}"),
        ("detail", _) => format!("You replied: {answer}"),
        ("expired", _) => "Expired unanswered".to_string(),
        ("running", _) => "Running…".to_string(),
        ("done", _) => "Done".to_string(),
        // The hub restarted mid-run or the executor never answered: it may have run.
        ("failed", _)
            if c.result
                .as_deref()
                .and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok())
                .and_then(|v| v["error"].as_str().map(|e| e.contains("outcome unknown")))
                == Some(true) =>
        {
            "Outcome unknown: check the executor ledger".to_string()
        }
        ("failed", _) => "Failed".to_string(),
        (s, _) => s.to_string(),
    });
    let mut result = Vec::new();
    if let Some(r) = c
        .result
        .as_deref()
        .and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok())
    {
        if let Some(e) = r["error"].as_str() {
            result.push((format!("Error: {e}"), String::new()));
        }
        let all = r["steps"].as_array().map_or(&[][..], |a| a.as_slice());
        for (i, st) in all.iter().enumerate() {
            let end = match (st["timed_out"].as_bool(), st["exit"].as_i64()) {
                (Some(true), _) => "timed out".to_string(),
                (_, Some(x)) => format!("exit {x}"),
                _ => "no exit code".to_string(),
            };
            let text = st["text"].as_str().unwrap_or("?");
            let mut out = st["output"].as_str().unwrap_or("").to_string();
            if st["truncated"].as_bool() == Some(true) {
                out.push_str("\n[output cut at 16 KiB]");
            }
            // One command needs no number.
            let n = if all.len() > 1 {
                format!("{}. ", i + 1)
            } else {
                String::new()
            };
            result.push((format!("{n}{text}: {end}"), out));
        }
    }
    CardText {
        summary: c.summary.clone(),
        host: c.host.clone(),
        auto: c.auto,
        risk: c.risk.clone(),
        high: c.risk.as_deref() == Some("high"),
        steps: c
            .steps
            .iter()
            .enumerate()
            // A plugin card's title already is its one line.
            .filter(|(_, s)| !(from_plugin(c) && **s == c.summary))
            .map(|(i, s)| {
                let label = match c.kind.as_str() {
                    "hermes_approval" => StepLabel::Sandbox,
                    _ => StepLabel::Root,
                };
                let warn = free_form(c, i) && !from_plugin(c);
                (s.clone(), warn.then_some(label))
            })
            .collect(),
        undo: c.undo.clone().filter(|u| !u.trim().is_empty()),
        status,
        result,
        buttons: match (pending, c.kind.as_str()) {
            (false, _) => Buttons::None,
            (true, "hermes_clarify") => Buttons::AnswerOnly,
            (true, _) => Buttons::ApproveDenyReply,
        },
    }
}

/// Keep the action and its outcome visible. Command text belongs inside the disclosure.
pub fn activity_line(card: &ApprovalCard) -> Option<String> {
    if card.state == "pending" || !matches!(card.kind.as_str(), "plan" | "hermes_approval") {
        return None;
    }
    let status = card_view(card).status?;
    let host = card
        .host
        .as_deref()
        .map(|h| format!(" on {h}"))
        .unwrap_or_default();
    let summary = card.summary.lines().next().unwrap_or("").trim();
    let label = if summary.is_empty()
        || card.kind != "plan"
        || card.steps.iter().any(|s| summary.contains(s.as_str()))
    {
        "Command".into()
    } else {
        let mut short = summary.chars().take(100).collect::<String>();
        if summary.chars().count() > 100 {
            short.push('…');
        }
        short
    };
    Some(format!("{status}{host} · {label}"))
}

#[component]
pub fn Activity(card: ApprovalCard, line: String, reason: Option<String>) -> impl IntoView {
    let v = card_view(&card);
    view! {
        <details class="wren-activity">
            <summary>{line}</summary>
            {reason.map(|t|view!{<p>{t}</p>})}
            <p>{v.summary}</p>
            {v.steps.into_iter().map(|(s,_)|view!{<pre class="step-cmd">{s}</pre>}).collect_view()}
            {v.result.into_iter().map(|(line,out)|view!{
                <div class="card-result"><p class="t-sm">{line}</p>
                {(!out.is_empty()).then(||view!{<pre class="step-cmd">{out}</pre>})}</div>
            }).collect_view()}
            {v.undo.map(|u|view!{<p class="muted t-sm">{format!("Undo: {u}")}</p>})}
        </details>
    }
}

#[cfg(test)]
#[test]
fn action_summary_keeps_output_and_commands_in_details() {
    let mut c = super::fixtures::card("plan", "pending", &["df -h"]);
    assert_eq!(activity_line(&c), None);
    c.summary = "Checked disk space\nextra".into();
    c.result = Some(r#"{"steps":[{"text":"df -h","output":"raw disk report","exit":0}]}"#.into());
    for state in ["done", "failed", "running"] {
        c.state = state.into();
        let line = activity_line(&c).unwrap();
        assert!(
            line.contains("Checked disk space")
                && !line.contains("extra")
                && !line.contains("raw")
                && !line.contains("df -h")
        );
        assert_eq!(card_view(&c).result[0].1, "raw disk report");
    }
    c.summary = "df -h".into();
    assert!(!activity_line(&c).unwrap().contains("df -h"));
    c.kind = "hermes_clarify".into();
    assert_eq!(activity_line(&c), None);
}

/// Wren's plan or question, verbatim (text nodes only), with the owner's answer buttons while
/// it is pending. The buttons come after everything they are about, and no command scrolls in a box
/// of its own, so the owner can't reach Approve without passing the whole text. `about`: what a plugin's card asks for, line by line.
#[component]
pub fn ApprovalBox(card: ApprovalCard, about: Option<String>) -> impl IntoView {
    let chat = use_chat();
    let v = card_view(&card);
    let id = StoredValue::new(card.id.clone());
    let buttons = v.buttons;
    let question = buttons == Buttons::AnswerOnly;
    let detail = RwSignal::new(question);
    let text = RwSignal::new(String::new());
    let answering = RwSignal::new(false);
    let answer = move |choice: &'static str| {
        if answering.get_untracked() {
            return;
        }
        answering.set(true);
        let t = (choice == "detail").then(|| text.get_untracked());
        chat.answer(id.get_value(), choice, t, answering);
    };
    let send_detail = move || {
        if !text.get_untracked().trim().is_empty() {
            answer("detail");
        }
    };
    let high = v.high;
    let single = v.steps.len() == 1; // one command needs no number
    let label = if question {
        "Your answer"
    } else {
        "What should Wren change?"
    };
    view! {
        <div class="action-card approval" role="group" aria-label=if question { "Wren asks" } else { "Wren's plan" }>
            <p class="t-md"><b>{v.summary}</b></p>
            <div class="row-wrap card-meta">
                {v.host.map(|h| view! { <span class="mono">{format!("on {h}")}</span> })}
                {v.risk.map(|r| view! { <span class="risk-chip" class:high=high>{format!("{r} risk")}</span> })}
                {v.auto.then(|| view! { <span class="muted t-sm">"Auto-run (routine)"</span> })}
            </div>
            {(!v.steps.is_empty()).then(|| view! {
                <ol class="steps" class:single=single>
                    {v.steps.into_iter().map(|(s, label)| view! {
                        <li>
                            <pre class="step-cmd">{s}</pre>
                            {label.map(|l| view! {
                                <span class="step-label" class:root=l == StepLabel::Root>{l.text()}</span>
                            })}
                        </li>
                    }).collect_view()}
                </ol>
            })}
            {about.map(|t| view! { <p class="card-about">{t}</p> })}
            {v.undo.map(|u| view! { <p class="muted t-sm">{format!("Undo: {u}")}</p> })}
            {v.status.map(|s| view! { <p class="card-state"><b>{s}</b></p> })}
            {v.result.into_iter().map(|(line, out)| view! {
                <div class="card-result">
                    <p class="t-sm">{line}</p>
                    {(!out.is_empty()).then(|| view! { <pre class="step-cmd">{out}</pre> })}
                </div>
            }).collect_view()}
            {(buttons == Buttons::ApproveDenyReply).then(|| view! {
                <div class="row-wrap">
                    <Button disabled=answering on_click=Callback::new(move |_| answer("approve"))>"Approve"</Button>
                    <Button variant=Variant::Danger disabled=answering on_click=Callback::new(move |_| answer("deny"))>"Deny"</Button>
                    <Button variant=Variant::Secondary disabled=answering on_click=Callback::new(move |_| detail.update(|d| *d = !*d))>"Reply"</Button>
                </div>
            })}
            {move || (buttons != Buttons::None && detail.get()).then(|| view! {
                <form class="card-detail" on:submit=move |ev| { ev.prevent_default(); send_detail(); }>
                    <input type="text" enterkeyhint="send" placeholder=label aria-label=label
                        prop:value=move || text.get()
                        on:input=move |ev| text.set(event_target_value(&ev))/>
                    <Button variant=Variant::Secondary disabled=answering on_click=Callback::new(move |_| send_detail())>"Send"</Button>
                </form>
            })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::card;
    use super::*;

    /// Grep-level (the UI has no DOM tests): the card's command blocks must not take the
    /// stepper buttons' `.step` class, which squeezes them to 40px.
    #[test]
    fn card_commands_use_their_own_class() {
        let src = include_str!("cards.rs");
        let css = include_str!("cards.css");
        assert!(!src.contains(concat!("<pre class=", "\"step\">")));
        let (activity, approval) = src.split_once("pub fn ApprovalBox(").unwrap();
        for section in [activity, approval] {
            assert_eq!(
                section
                    .matches(concat!("<pre class=", "\"step-cmd\">"))
                    .count(),
                2
            );
        }
        assert!(css.contains("pre.step-cmd {"));
        assert!(!css.contains("pre.step {"));
    }

    /// A command in a box that scrolls could hide its end above the Approve button. Only output
    /// of finished commands may.
    #[test]
    fn a_command_is_never_cut_off() {
        let css = include_str!("cards.css");
        let rule = css.split("pre.step-cmd {").nth(1).unwrap();
        let rule = &rule[..rule.find('}').unwrap()];
        for bad in [
            "max-height",
            "overflow: auto",
            "overflow: hidden",
            "line-clamp",
        ] {
            assert!(!rule.contains(bad), "{bad} in {rule}");
        }
        let src = include_str!("cards.rs");
        let at = |s: &str| src.find(s).unwrap();
        assert!(at("<ol class=\"steps\"") < at("answer(\"approve\")"));
        assert!(at("<p class=\"card-about\">") < at("answer(\"approve\")"));
    }

    #[test]
    fn auto_card_is_labelled() {
        let mut c = card("plan", "done", &["df -h"]);
        assert!(!card_view(&c).auto);
        c.auto = true;
        assert!(card_view(&c).auto);
    }

    #[test]
    fn card_text_shows_exact_steps() {
        let steps = [
            "systemctl restart -- jellyfin",
            "rm -rf /tmp/x && echo \"<b>hi</b>\"  # two  spaces",
            // A Shell step disguised as a catalogue one: flagged by kind, not by its text.
            "systemctl restart x; rm -rf /",
        ];
        let mut c = card("plan", "pending", &steps);
        c.shell_steps = vec![false, true, true];
        let v = card_view(&c);
        let root = Some(StepLabel::Root);
        assert_eq!(
            v.steps,
            vec![
                (steps[0].to_string(), None),
                (steps[1].to_string(), root),
                (steps[2].to_string(), root),
            ]
        );
        assert_eq!(v.summary, "Jellyfin is down");
        assert_eq!(v.host.as_deref(), Some("home-server"));
        assert_eq!((v.risk.as_deref(), v.high), (Some("high"), true));
        assert_eq!(v.undo.as_deref(), Some("nothing"));
        assert_eq!(v.buttons, Buttons::ApproveDenyReply);
        assert_eq!(v.status, None);
        // No flags from the hub (or the wrong count): every step is labelled.
        c.shell_steps = vec![false];
        assert!(card_view(&c).steps.iter().all(|(_, l)| *l == root));

        // Hermes's own commands run in its jail, not as root; same buttons.
        let mut h = card("hermes_approval", "pending", &["rm -rf /"]);
        h.shell_steps = vec![true];
        let h = card_view(&h);
        assert_eq!(
            h.steps,
            vec![("rm -rf /".to_string(), Some(StepLabel::Sandbox))]
        );
        assert_eq!(
            StepLabel::Sandbox.text(),
            "runs in Wren's sandbox, unrestricted"
        );
        assert_eq!(StepLabel::Root.text(), "runs as root, unrestricted");
        assert_eq!(h.buttons, Buttons::ApproveDenyReply);
        // A plugin's card is about a tool, which no sandbox holds.
        let plugin = |command: &str| {
            let mut c = card("hermes_approval", "pending", &[command]);
            c.summary = command.into();
            c.shell_steps = vec![true];
            card_view(&c).steps.first().map(|s| s.1)
        };
        // Its title says it all: no second line with the same words.
        assert_eq!(
            plugin("mcp_github_delete_file (plugin approval rule)"),
            None
        );
        assert_eq!(
            plugin("rm -rf / # (plugin approval rule)"),
            Some(Some(StepLabel::Sandbox))
        );
        // A question takes only an answer.
        assert_eq!(
            card_view(&card("hermes_clarify", "pending", &[])).buttons,
            Buttons::AnswerOnly
        );

        // Answered: state and result instead of buttons.
        let mut done = card("plan", "failed", &steps[..1]);
        done.result = Some(
            r#"{"ok":false,"steps":[{"text":"systemctl restart -- jellyfin","exit":1,"output":"boom","truncated":false,"timed_out":false}]}"#
                .into(),
        );
        let v = card_view(&done);
        assert_eq!(v.buttons, Buttons::None);
        assert_eq!(v.status.as_deref(), Some("Failed"));
        assert_eq!(
            v.result,
            vec![(
                "systemctl restart -- jellyfin: exit 1".to_string(),
                "boom".to_string()
            )]
        );
        let mut u = card("plan", "failed", &steps[..1]);
        u.result = Some(r#"{"ok":false,"error":"the executor did not answer in time; outcome unknown, check the executor ledger"}"#.into());
        assert_eq!(
            card_view(&u).status.as_deref(),
            Some("Outcome unknown: check the executor ledger")
        );
        // Executor output saying the same words is not an unknown outcome.
        u.result = Some(r#"{"ok":false,"steps":[{"output":"outcome unknown"}]}"#.into());
        assert_eq!(card_view(&u).status.as_deref(), Some("Failed"));
        let mut d = card("plan", "detail", &steps[..1]);
        d.answer_text = Some("use docker".into());
        assert_eq!(
            card_view(&d).status.as_deref(),
            Some("You replied: use docker")
        );
        let mut e = card("plan", "failed", &steps[..1]);
        e.result = Some(r#"{"ok":false,"error":"the executor is not running"}"#.into());
        assert_eq!(
            card_view(&e).result,
            vec![(
                "Error: the executor is not running".to_string(),
                String::new()
            )]
        );
    }
}
