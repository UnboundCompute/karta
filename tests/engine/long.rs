//! Code that runs for long is moved aside and does not hold up others.

use std::time::Duration;

use karta::adapters::Incoming;
use karta::turn::Limits;

use crate::common::*;

const LOOP: &str = "agent Helper(person: Person) {
  case Message(m) if m.text == \"stop\" { cancel all  send(person, \"stopped\")  handled }
  on Message(m) as reply {
    if m.text == \"long\" { send(person, \"held\")  var i = 0  while true { i += 1 } }
    send(person, m.text)
  }
}
";

#[test]
fn others_are_answered_and_a_stop_gets_through_during_a_long_loop() {
    let b = Bench::new("long-loop", LOOP);
    b.say_as("ann", "long");
    until("moved aside", || {
        !b.rows("SELECT id FROM work WHERE state = 'moved'")
            .is_empty()
    });
    b.say_as("bob", "hi");
    until("bob is answered", || b.texts() == ["hi"]);
    b.say_as("ann", "stop");
    b.idle();
    // The first part of the turn asked for a message, which was never sent.
    assert_eq!(b.texts(), ["hi", "stopped"]);
}

#[test]
fn the_engine_stops_during_a_long_loop() {
    let mut b = Bench::new("long-stop", LOOP);
    b.say("long");
    until("moved aside", || {
        !b.rows("SELECT id FROM work WHERE state = 'moved'")
            .is_empty()
    });
    b.take().stop().unwrap();
}

#[test]
fn a_turn_ends_at_a_limit_that_was_set() {
    let b = Bench::new(
        "turn-limit",
        "agent Helper(person: Person) { on Message(m) {} }",
    );
    let options = karta::engine::Options {
        limits: Limits {
            turn_steps: Some(10_000),
            turn_time: Some(Duration::from_secs(60)),
        },
        ..b.options()
    };
    let db = folder("turn-limit-2").join("test.db");
    let handle = karta::engine::start(&db, compile(LOOP), options).unwrap();
    let long = Incoming {
        id: "e1".into(),
        from: "ann".into(),
        text: "long".into(),
    };
    assert!(handle.event(long).unwrap());
    handle.idle().unwrap();
    let reports = handle
        .look(|c| {
            c.query_row("SELECT text FROM reports", [], |r| r.get::<_, String>(0))
                .unwrap()
        })
        .unwrap();
    assert!(reports.contains("did too much"), "{reports}");
}
