//! Messages that the AI could not sort: its call failed for good, so code reads them.

use karta::adapters::ModelResult;

use crate::common::fakes::Script;
use crate::common::*;

/// The AI gives no answer at all.
fn nothing(b: &Bench) {
    b.model.plan([Script::Say(ModelResult::Refused)]);
}

fn asks() -> String {
    agent(
        "  case exact \"a\" {
    step x = ask<Int>(person, \"A?\", exact: true)
    step y { send(person, \"A was {x}\") }
  }
  case exact \"b\" {
    step x = ask<Int>(person, \"B?\", exact: true)
    step y { send(person, \"B was {x}\") }
  }
  case exact \"c\" {
    step x = ask<Bool>(person, \"C?\", exact: true)
    step y { send(person, \"C was {x}\") }
  }
  on Message(m) { send(person, \"nowhere\") }",
    )
}

const WHICH: &str = "Which of these do you mean?\n1. B?\n2. A?";

#[test]
fn a_plain_answer_is_not_lost_with_the_call() {
    let b = Bench::new("unsorted-plain", &asks());
    b.tell("c");
    nothing(&b);
    b.tell("no");
    assert_eq!(b.texts(), ["C?", "C was false"]);
    assert_eq!(b.model.asked().len(), 1);
    assert!(b.logs().iter().any(|l| l.contains("An AI call")));
}

#[test]
fn two_questions_get_the_numbered_list() {
    let mut b = Bench::new("unsorted-two", &asks());
    b.tell("a");
    b.tell("b");
    b.tell("4");
    b.restart_after_a_crash(&asks());
    b.tell("2");
    assert_eq!(b.texts(), ["A?", "B?", WHICH, "A was 4"]);
    // A bare number fits both, so there is nothing that the AI could tell.
    assert!(b.model.asked().is_empty());
}

#[test]
fn what_was_asked_during_the_call_does_not_take_the_message() {
    let b = Bench::new("unsorted-later", &asks());
    b.tell("a");
    b.model.plan([Script::Hang(ModelResult::Refused)]);
    b.say("4");
    until("asked", || b.model.asked().len() == 1);
    b.say("b");
    until("B is asked", || b.texts().len() == 2);
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["A?", "B?", "A was 4"]);
}
