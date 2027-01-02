//! Several open questions for one person, and no model to tell which one a message answers.

use crate::common::*;

const ASKS: &str = "agent Helper(person: Person) {
  case exact \"a\" {
    step x = ask<Int>(person, \"A?\", exact: true)
    step y { send(person, \"A was {x}\") }
  }
  case exact \"b\" {
    step x = ask<Text>(person, \"B?\", exact: true)
    step y { send(person, \"B was {x}\") }
  }
  case exact \"c\" {
    step x = ask<Bool>(person, \"C?\", exact: true)
    step y { send(person, \"C was {x}\") }
  }
  case exact \"list\" {
    step x = ask<List<Bool>>(person, \"Which?\", [\"tea\", \"milk\"], exact: true)
    step y { send(person, \"{x[0]} {x[1]}\") }
  }
  on Message(m) { send(person, \"other {m.text}\") }
}
";

const WHICH: &str = "Which of these do you mean?\n1. B?\n2. A?";

#[test]
fn a_person_picks_the_question_that_was_meant() {
    let mut b = Bench::new("pick", ASKS);
    for text in ["a", "b", "4"] {
        b.tell(text);
    }
    b.restart_after_a_crash(ASKS);
    b.tell("2");
    b.tell("hello");
    assert_eq!(b.texts(), ["A?", "B?", WHICH, "A was 4", "B was hello"]);
}

#[test]
fn a_picked_question_is_asked_again_if_the_first_message_was_no_answer() {
    let b = Bench::new("pick-again", ASKS);
    for text in ["a", "b", "hello", "2", "1", "2"] {
        b.tell(text);
    }
    assert_eq!(b.texts()[2..], [WHICH, "A?", "A was 1", "B was 2"]);
}

#[test]
fn a_message_that_only_one_question_can_take_is_its_answer() {
    let b = Bench::new("pick-clear", ASKS);
    for text in ["a", "c", "yes", "4"] {
        b.tell(text);
    }
    assert_eq!(b.texts()[2..], ["C was true", "A was 4"]);
}

#[test]
fn a_question_about_a_list_needs_no_model() {
    let b = Bench::new("pick-list", ASKS);
    for text in ["list", "2 no", "yes"] {
        b.tell(text);
    }
    assert_eq!(b.texts(), ["Which?\n\n1. tea\n2. milk", "true false"]);
}
