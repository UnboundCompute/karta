//! Results that come back for work that is gone by then. The engine and everybody else go on.

use karta::adapters::ModelResult;
use serde_json::json;

use crate::common::fakes::{Fate, Script, moves};
use crate::common::*;

/// Says `go` while the AI or the chat is slow, then `end`, and lets the result in at last.
fn in_the_middle(name: &str, lines: &str, end: &str) -> Bench {
    let program = agent(&format!(
        "  case exact \"end\" {{ {end} }}
  case exact \"ping\" {{ send(person, \"pong\") }}
{lines}"
    ));
    let b = Bench::new(&format!("gone-{name}-{}", end.len()), &program);
    let late = || Script::Hang(ModelResult::Answer("late".into()));
    b.model.plan([late(), late()]);
    b.say("go");
    until("asked", || !b.model.asked().is_empty());
    b.say("end");
    until("the end", || {
        b.rows("SELECT id FROM karta_work WHERE event = 1 AND state IN ('thinking','waiting')")
            .is_empty()
    });
    b.say_as("bob", "ping");
    until("pong", || b.texts().contains(&"pong".to_string()));
    b.model.release();
    b.idle();
    b.say_as("bob", "ping");
    b.idle();
    b
}

const KINDS: [(&str, &str); 5] = [
    (
        "think",
        "  on Message(m) { let t = think<Text>(Context(\"hi\", m.text))?  send(person, t) }",
    ),
    (
        "case",
        "  case exact \"go\" { step a { let t = think<Text>(Context(\"hi\"))?  send(person, t) } }
  on Message(m) { }",
    ),
    (
        "ask",
        "  case exact \"go\" { step a = ask<Bool>(person, \"if they want tea\") step b { send(person, \"{a}\") } }
  on Message(m) { }",
    ),
    (
        "branches",
        "  on Message(m) {
    let r = parallel for x in [\"a\", \"b\"] { think<Text>(Context(\"hi\", x))? }
    send(person, \"{r}\")
  }",
    ),
    (
        "child",
        "  work w() { let t = think<Text>(Context(\"hi\"))?  send(person, t) }
  on Message(m) { do w() }",
    ),
];

#[test]
fn a_late_answer_for_a_forgotten_person_is_dropped() {
    for (name, lines) in KINDS {
        let b = in_the_middle(name, lines, "forget(person)");
        assert_eq!(b.texts(), ["pong", "pong"], "{name}");
        assert_eq!(b.reports(), [""; 0], "{name}");
        assert_eq!(b.rows("SELECT id FROM karta_thinks"), [""; 0], "{name}");
        assert_eq!(b.rows("SELECT * FROM karta_forget"), [""; 0], "{name}");
    }
}

#[test]
fn a_late_answer_for_cancelled_work_is_dropped() {
    for (name, lines) in KINDS {
        let b = in_the_middle(name, lines, "cancel all");
        assert_eq!(b.texts(), ["pong", "pong"], "{name}");
        assert_eq!(b.reports(), [""; 0], "{name}");
    }
}

#[test]
fn a_call_that_names_a_forgotten_person_goes_on_for_the_others() {
    let text = "data Seen { p: Person }\n".to_string()
        + &agent(
            "  case exact \"in\" { Seen.add(p: person) }
  case exact \"wipe\" { for s in Seen.all { forget(s.p) } }
  case \"they want tea\" { send(person, \"tea\") }
  on Message(m) { send(person, \"nothing\") }",
        );
    let b = Bench::new("gone-named", &text);
    b.tell("in");
    let Script::Say(tea) = moves("", &[("start_they_want_tea", json!({}))]) else {
        unreachable!("it is said at once")
    };
    b.model.plan([Script::Hang(tea)]);
    b.say_as("bob", "ann wants tea and so do I");
    until("asked", || !b.model.asked().is_empty());
    b.say_as("cy", "wipe");
    until("forgotten", || {
        b.rows("SELECT seq FROM karta_events WHERE sender = 'ann'")
            .is_empty()
    });
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["tea"]);
    assert_eq!(b.reports(), [""; 0]);
}

#[test]
fn a_goodbye_of_an_every_is_said_once() {
    let text = agent("  on Message(m) { start Bye(person) }")
        + "agent Bye(p: Person) { every 2.seconds { send(p, \"Goodbye\")  forget(p) } }\n";
    let b = Bench::new("gone-goodbye", &text);
    b.tell("bye");
    b.chat.plan(&[Fate::Hang]);
    b.advance(2_000);
    until("sent", || !b.chat.attempts().is_empty());
    for _ in 0..3 {
        b.advance(2_000);
    }
    b.chat.release();
    b.idle();
    b.advance(10_000);
    b.idle();
    assert_eq!(b.chat.attempts().len(), 1);
    assert_eq!(b.rows("SELECT item FROM karta_every"), [""; 0]);
}

#[test]
fn a_missing_row_ends_only_its_own_work() {
    for (n, sql) in [
        "DELETE FROM karta_thinks",
        "DELETE FROM karta_work",
        "DELETE FROM karta_agents WHERE key LIKE '%ann%'",
    ]
    .into_iter()
    .enumerate()
    {
        let text = agent(
            "  case exact \"ping\" { send(person, \"pong\") }
  on Message(m) { let t = think<Text>(Context(\"hi\"))?  send(person, t) }",
        );
        let b = Bench::new(&format!("gone-row-{n}"), &text);
        b.model
            .plan([Script::Hang(ModelResult::Answer("late".into()))]);
        b.say("go");
        until("asked", || !b.model.asked().is_empty());
        let file = rusqlite::Connection::open(&b.db).unwrap();
        file.busy_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        file.execute(sql, []).unwrap();
        b.model.release();
        b.idle();
        b.say_as("bob", "ping");
        b.idle();
        assert_eq!(b.texts(), ["pong"], "{sql}");
        let told = b.reports().iter().any(|r| r.contains("is missing"));
        // Without the work, nobody waits for the answer any more.
        assert_eq!(told, n != 1, "{sql}");
    }
}
