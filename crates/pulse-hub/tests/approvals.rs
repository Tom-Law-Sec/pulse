//! Approvals and the chat log: first answer wins, cards replay with their current state.

use chrono::{Duration, Utc};
use pulse_hub::{AnswerOutcome, Store};
use wren_ops::{Host, Plan, Risk, Step};

fn store(name: &str) -> Store {
    let d = std::env::temp_dir().join(format!("pulse-appr-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Store::open(&d.join("devices.db")).unwrap()
}

fn plan() -> Plan {
    Plan {
        id: "p1".into(),
        host: Host::MediaServer,
        summary: "Restart sonarr".into(),
        steps: vec![Step::RestartContainer {
            name: "sonarr".into(),
        }],
        risk: Risk::Medium,
        undo: "none needed".into(),
    }
}

#[test]
fn approval_round_trip() {
    let s = store("round");
    let p = plan();
    let id = s
        .add_approval("plan", Some(&p), None, None, "", None)
        .unwrap();
    let a = s.approval(&id).unwrap().unwrap();
    assert_eq!((a.state.as_str(), a.kind.as_str()), ("pending", "plan"));
    assert_eq!(a.digest.as_deref(), Some(wren_ops::digest(&p).as_str()));
    let AnswerOutcome::Taken(t) = s.answer_approval(&id, "approve", None, "phone").unwrap() else {
        panic!("not taken")
    };
    assert_eq!(t.state, "approved");
    assert_eq!(t.answered_by.as_deref(), Some("phone"));
    s.set_approval_result(&id, "done", &serde_json::json!({"ok": true}))
        .unwrap();
    let a = s.approval(&id).unwrap().unwrap();
    assert_eq!(a.state, "done");
    assert!(a.result_json.unwrap().contains("ok"));
    assert!(matches!(
        s.answer_approval("nope", "deny", None, "phone").unwrap(),
        AnswerOutcome::NotFound
    ));
    assert!(s.answer_approval(&id, "bogus", None, "phone").is_err());
    s.set_kv("wren.session_id", "abc").unwrap();
    assert_eq!(s.kv("wren.session_id").unwrap().as_deref(), Some("abc"));
    assert_eq!(s.kv("missing").unwrap(), None);
}

#[test]
fn answer_twice_conflicts() {
    let s = store("twice");
    let id = s
        .add_approval("plan", Some(&plan()), None, None, "", None)
        .unwrap();
    assert!(matches!(
        s.answer_approval(&id, "approve", None, "phone").unwrap(),
        AnswerOutcome::Taken(_)
    ));
    match s.answer_approval(&id, "deny", None, "vela").unwrap() {
        AnswerOutcome::AlreadyAnswered(a) => {
            assert_eq!(a.state, "approved");
            assert_eq!(a.answered_by.as_deref(), Some("phone"));
        }
        _ => panic!("second answer must conflict"),
    }
}

#[test]
fn expiry_after_24h() {
    let s = store("expiry");
    let old = s
        .add_approval("plan", Some(&plan()), None, None, "", None)
        .unwrap();
    assert!(
        s.expire_approvals(Utc::now() + Duration::hours(23))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        s.expire_approvals(Utc::now() + Duration::hours(25))
            .unwrap(),
        vec![old.clone()]
    );
    assert_eq!(s.approval(&old).unwrap().unwrap().state, "expired");
    // answered ones are left alone (a plan's id is its approval id, so a second plan needs its own)
    let p2 = Plan {
        id: "p2".into(),
        ..plan()
    };
    let a = s
        .add_approval("plan", Some(&p2), None, None, "", None)
        .unwrap();
    s.answer_approval(&a, "deny", None, "phone").unwrap();
    assert!(
        s.expire_approvals(Utc::now() + Duration::hours(25))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn log_after_includes_card_state() {
    let s = store("log");
    let m = s.log_add("owner", "hi", None, None, true).unwrap();
    let w = s.log_add("wren", "he", None, Some("r1"), false).unwrap();
    s.log_append(w, "llo").unwrap();
    s.log_finish(w).unwrap();
    let id = s
        .add_approval("plan", Some(&plan()), None, None, "", None)
        .unwrap();
    let c = s.log_add("card", "", Some(&id), None, true).unwrap();
    let hp = s
        .add_approval(
            "hermes_approval",
            None,
            Some("r1"),
            Some("q1"),
            "rm -rf /tmp/x",
            None,
        )
        .unwrap();
    let h = s.log_add("card", "", Some(&hp), None, true).unwrap();

    let all = s.log_after(0, 10).unwrap();
    assert_eq!(
        all.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![m, w, c, h]
    );
    assert_eq!(all[1].text, "hello");
    assert!(all[1].done);
    let card = all[2].card.clone().unwrap();
    assert_eq!(card.state, "pending");
    assert_eq!(card.host.as_deref(), Some("media-server"));
    assert_eq!(card.steps, vec!["docker restart -- sonarr"]);
    assert_eq!(card.risk.as_deref(), Some("medium"));
    let hc = all[3].card.clone().unwrap();
    assert_eq!((hc.host, hc.risk.as_deref()), (None, Some("high")));
    assert_eq!(hc.steps, vec!["rm -rf /tmp/x"]);

    s.answer_approval(&id, "detail", Some("why?"), "vela")
        .unwrap();
    let again = s.log_after(m, 10).unwrap();
    assert_eq!(again.len(), 3);
    let card = again[1].card.clone().unwrap();
    assert_eq!(card.state, "detail");
    assert_eq!(card.answer_text.as_deref(), Some("why?"));
    assert_eq!(s.log_after(0, 2).unwrap().len(), 2);
}

#[test]
fn card_flags_shell_steps_by_kind_not_text() {
    let s = store("shell");
    let mut p = plan();
    p.steps = vec![
        Step::RestartUnit {
            unit: "jellyfin".into(),
        },
        // A Shell step dressed as a catalogue one is still free-form.
        Step::Shell {
            command: "systemctl restart x; rm -rf /".into(),
        },
    ];
    let id = s
        .add_approval("plan", Some(&p), None, None, "", None)
        .unwrap();
    let c = s.approval(&id).unwrap().unwrap().card();
    assert!(c.steps[1].starts_with("systemctl "));
    assert_eq!(c.shell_steps, vec![false, true]);

    let h = s
        .add_approval("hermes_approval", None, Some("r"), Some("q"), "ls", None)
        .unwrap();
    assert_eq!(
        s.approval(&h).unwrap().unwrap().card().shell_steps,
        vec![true]
    );
    let q = s
        .add_approval(
            "hermes_clarify",
            None,
            Some("r"),
            Some("q"),
            "Which?",
            Some(1),
        )
        .unwrap();
    assert!(
        s.approval(&q)
            .unwrap()
            .unwrap()
            .card()
            .shell_steps
            .is_empty()
    );
}

/// Hermes's text cannot be refused, so the card shows its invisible characters escaped.
#[test]
fn hermes_prompt_shows_invisible_characters() {
    let s = store("visible");
    let h = s
        .add_approval(
            "hermes_approval",
            None,
            Some("r"),
            Some("q"),
            "echo hi \u{202E}fdsa\u{200B}",
            None,
        )
        .unwrap();
    let c = s.approval(&h).unwrap().unwrap().card();
    assert_eq!(c.summary, "echo hi \\u{202E}fdsa\\u{200B}");
    assert_eq!(c.steps, vec!["echo hi \\u{202E}fdsa\\u{200B}"]);
}

/// A Hermes answer that never arrived can be taken back from any answered state; a plan never.
#[test]
fn unanswer_is_for_hermes_cards_only() {
    let s = store("unanswer");
    let p = s
        .add_approval("plan", Some(&plan()), None, None, "", None)
        .unwrap();
    s.answer_approval(&p, "approve", None, "phone").unwrap();
    assert!(!s.unanswer_approval(&p).unwrap());
    assert_eq!(s.approval(&p).unwrap().unwrap().state, "approved");
    for choice in ["approve", "deny", "detail"] {
        let h = s
            .add_approval("hermes_approval", None, Some("r"), Some("q"), "ls", None)
            .unwrap();
        s.answer_approval(&h, choice, Some("t"), "phone").unwrap();
        assert!(s.unanswer_approval(&h).unwrap(), "{choice}");
        let row = s.approval(&h).unwrap().unwrap();
        assert_eq!((row.state.as_str(), row.answer_text), ("pending", None));
    }
}

/// A finished run's (or a dead process's) pending prompts expire; plans and other runs stay.
#[test]
fn prompts_expire_with_their_run() {
    let s = store("prompts");
    let add = |kind: &str, run: &str| {
        s.add_approval(kind, None, Some(run), Some("q"), "x", Some(1))
            .unwrap()
    };
    let (a, b, c) = (
        add("hermes_approval", "r1"),
        add("hermes_clarify", "r1"),
        add("hermes_approval", "r2"),
    );
    let p = s
        .add_approval("plan", Some(&plan()), None, None, "", None)
        .unwrap();
    let mut got = s.expire_prompts(Some("r1")).unwrap();
    got.sort();
    let mut want = vec![a.clone(), b.clone()];
    want.sort();
    assert_eq!(got, want);
    let st = |id: &str| s.approval(id).unwrap().unwrap().state;
    assert_eq!((st(&c), st(&p)), ("pending".into(), "pending".into()));
    assert_eq!(s.expire_prompts(None).unwrap(), vec![c.clone()]);
    assert_eq!(st(&p), "pending");
}
