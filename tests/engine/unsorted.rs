//! Messages that the AI could not sort: its call failed for good, so code reads them.

use karta::adapters::ModelResult;

use crate::common::fakes::Script;
use crate::common::*;

const JUNK: [&str; 4] = ["junk"; 4];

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
    b.model.say(&JUNK);
    b.tell("no");
    assert_eq!(b.texts(), ["C?", "C was false"]);
    assert_eq!(b.model.asked().len(), 4);
    assert!(b.logs().iter().any(|l| l.contains("An AI call")));
}

#[test]
fn two_questions_get_the_numbered_list() {
    let mut b = Bench::new("unsorted-two", &asks());
    b.tell("a");
    b.tell("b");
    b.model.say(&JUNK);
    b.tell("4");
    b.restart_after_a_crash(&asks());
    b.model.say(&JUNK);
    b.tell("2");
    assert_eq!(b.texts(), ["A?", "B?", WHICH, "A was 4"]);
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

#[test]
fn a_number_picks_from_the_list_also_with_a_model() {
    let b = Bench::new("unsorted-pick", &asks());
    b.tell("a");
    b.tell("b");
    let one = r#"{"answer":{"q1":{"kind":"answer","value":4},"q2":{"kind":"other_topic"},
        "belongs":{"kind":"nowhere"}}}"#;
    b.model.say(&[one]);
    b.tell("4");
    b.tell("2");
    assert_eq!(b.texts(), ["A?", "B?", WHICH, "A was 4"]);
    assert_eq!(b.model.asked().len(), 1);
}
