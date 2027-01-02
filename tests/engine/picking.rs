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

#[test]
fn what_fits_several_questions_goes_on_like_any_other_message() {
    let b = Bench::new("pick", ASKS);
    for text in ["a", "b", "4"] {
        b.tell(text);
    }
    assert_eq!(b.texts(), ["A?", "B?", "other 4"]);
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
