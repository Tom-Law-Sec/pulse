//! A demo Wren for the chat screen until the real one is reachable through pulse-hub (W3).
//! It reads a few facts about today and answers from fixed templates. It never writes.
//! shortcut: canned replies with no model behind them, replace with the hub chat proxy in W3.

use pulse_types::{ActionCard, ChatEvent, WrenMood};

/// What the demo Wren knows about today.
#[derive(Debug, Default, Clone)]
pub struct Facts {
    /// Names of habits still due today.
    pub habits_left: Vec<String>,
    /// (start "HH:MM" or empty for all-day, title) of today's events.
    pub events: Vec<(String, String)>,
}

fn has(msg: &str, words: &[&str]) -> bool {
    words.iter().any(|w| msg.contains(w))
}

/// Splits text into word-sized deltas, so the UI streams it like a real reply.
fn words(text: &str) -> impl Iterator<Item = ChatEvent> + '_ {
    text.split_inclusive(' ').map(|w| ChatEvent::Delta {
        text: w.to_string(),
    })
}

/// The whole reply to `msg` as stream events, ending with `Done`.
pub fn reply(msg: &str, facts: &Facts) -> Vec<ChatEvent> {
    let m = msg.to_lowercase();
    let mut ev = vec![ChatEvent::Mood {
        mood: WrenMood::Thinking,
    }];
    let (text, card, replies): (String, Option<ActionCard>, Vec<&str>) =
        if has(&m, &["done", "did it", "yes"]) {
            ev.push(ChatEvent::Mood {
                mood: WrenMood::Happy,
            });
            (
                "Nice work. In this demo I don't log anything, so tick it off yourself on Today."
                    .into(),
                None,
                vec!["What's left today?"],
            )
        } else if has(&m, &["not yet", "snooze", "later"]) {
            (
                "OK, I'll leave it for now. The real Wren will remind you again later.".into(),
                None,
                vec!["What's left today?"],
            )
        } else if has(&m, &["gym", "workout", "train"]) {
            (
                "Quick check-in:".into(),
                Some(ActionCard {
                    title: "Did you do your workout today?".into(),
                    body: "Tap an answer. In this demo nothing is saved.".into(),
                    actions: vec!["Done".into(), "Not yet".into(), "Snooze 1h".into()],
                }),
                vec![],
            )
        } else if has(
            &m,
            &["today", "left", "plan", "brief", "what's", "whats", "next"],
        ) {
            ev.push(ChatEvent::Mood {
                mood: WrenMood::Reading,
            });
            (
                today_text(facts),
                None,
                vec!["How's my workout week?", "Thanks"],
            )
        } else if has(&m, &["thank", "cheers"]) {
            ev.push(ChatEvent::Mood {
                mood: WrenMood::Happy,
            });
            ("Any time.".into(), None, vec![])
        } else {
            (
                "I'm the demo Wren: I can tell you what's left today or check in on a workout. \
                 The real Wren connects once pulse-hub is set up."
                    .into(),
                None,
                vec!["What's left today?", "Did I train today?"],
            )
        };
    ev.push(ChatEvent::Mood {
        mood: WrenMood::Talking,
    });
    ev.extend(words(&text));
    if let Some(card) = card {
        ev.push(ChatEvent::Card { card });
        // Waiting for the user's answer; the UI keeps this until they reply.
        ev.push(ChatEvent::Mood {
            mood: WrenMood::Asking,
        });
    }
    if !replies.is_empty() {
        ev.push(ChatEvent::Replies {
            options: replies.into_iter().map(String::from).collect(),
        });
    }
    ev.push(ChatEvent::Done);
    ev
}

fn today_text(f: &Facts) -> String {
    let events = match f.events.as_slice() {
        [] => "Nothing in your calendar today.".to_string(),
        evs => {
            let list: Vec<String> = evs
                .iter()
                .map(|(t, s)| {
                    if t.is_empty() {
                        s.clone()
                    } else {
                        format!("{s} at {t}")
                    }
                })
                .collect();
            format!("Today you have {}.", list.join(", "))
        }
    };
    let habits = match f.habits_left.as_slice() {
        [] => "All habits are done.".to_string(),
        [h] => format!("One habit left: {h}."),
        hs => format!("{} habits left: {}.", hs.len(), hs.join(", ")),
    };
    format!("{events} {habits}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(ev: &[ChatEvent]) -> String {
        ev.iter()
            .filter_map(|e| match e {
                ChatEvent::Delta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn today_reply_uses_facts_and_streams_in_order() {
        let f = Facts {
            habits_left: vec!["Water".into()],
            events: vec![
                ("09:00".into(), "Standup".into()),
                (String::new(), "Holiday".into()),
            ],
        };
        let ev = reply("What's left today?", &f);
        assert_eq!(
            ev[0],
            ChatEvent::Mood {
                mood: WrenMood::Thinking
            }
        );
        assert_eq!(ev.last(), Some(&ChatEvent::Done));
        assert_eq!(
            text(&ev),
            "Today you have Standup at 09:00, Holiday. One habit left: Water."
        );
        // Talking comes right before the first delta.
        let first = ev
            .iter()
            .position(|e| matches!(e, ChatEvent::Delta { .. }))
            .unwrap();
        assert_eq!(
            ev[first - 1],
            ChatEvent::Mood {
                mood: WrenMood::Talking
            }
        );
    }

    #[test]
    fn workout_asks_with_a_card() {
        let ev = reply("did I go to the gym", &Facts::default());
        let card = ev.iter().find_map(|e| match e {
            ChatEvent::Card { card } => Some(card),
            _ => None,
        });
        assert_eq!(card.unwrap().actions, ["Done", "Not yet", "Snooze 1h"]);
        assert!(ev.contains(&ChatEvent::Mood {
            mood: WrenMood::Asking
        }));
    }

    #[test]
    fn empty_day_and_events_serialise_tagged() {
        assert_eq!(
            text(&reply("today", &Facts::default())),
            "Nothing in your calendar today. All habits are done."
        );
        let j = serde_json::to_string(&ChatEvent::Mood {
            mood: WrenMood::Happy,
        })
        .unwrap();
        assert_eq!(j, r#"{"kind":"mood","mood":"happy"}"#);
    }
}
