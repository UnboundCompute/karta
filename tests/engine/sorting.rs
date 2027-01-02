//! Which question, case or `on` a message goes to, and the times of open cases.

use crate::common::fakes::said;
use crate::common::*;

/// The newest answers of the AI are for this message only.
fn answer(b: &Bench, message: &str, answers: &[&str]) {
    b.model.say(answers);
    b.tell(message);
}

fn states(b: &Bench) -> Vec<String> {
    b.rows("SELECT name || ': ' || state FROM karta_flows ORDER BY id")
}

fn two_questions() -> String {
    agent(
        "  case exact \"oven\" {
    step a = ask<Bool>(person, \"Is the oven off?\", exact: true)
    step b { send(person, \"oven {a}\") }
  }
  case exact \"door\" {
    step a = ask<Bool>(person, \"Is the door shut?\", exact: true)
    step b { send(person, \"door {a}\") }
  }
  on Message(m) { send(person, \"nowhere\") }",
    )
}

const YES_TO_BOTH: &str = r#"{"answer":{"q1":{"kind":"answer","value":true},
    "q2":{"kind":"other_topic"},"belongs":{"kind":"nowhere"}}}"#;
const THE_OVEN: &str = r#"{"answer":{"q1":{"kind":"other_topic"},
    "q2":{"kind":"answer","value":true},"belongs":{"kind":"nowhere"}}}"#;

#[test]
fn a_bare_yes_is_never_put_to_one_of_two_questions() {
    let b = Bench::new("bare_yes", &two_questions());
    b.tell("oven");
    b.tell("door");
    // Even if the AI guesses.
    answer(&b, "yes", &[YES_TO_BOTH]);
    let texts = b.texts();
    assert_eq!(texts.len(), 3);
    assert!(texts[2].contains("Is the oven off?") && texts[2].contains("Is the door shut?"));
    assert_eq!(states(&b), ["exact \"oven\": open", "exact \"door\": open"]);
    answer(&b, "the oven, I mean", &[THE_OVEN]);
    assert_eq!(b.texts()[3], "oven true");
    assert_eq!(states(&b), ["exact \"oven\": done", "exact \"door\": open"]);
}

fn booking() -> String {
    agent(
        "  case exact \"stop\" { send(person, \"stopped\") }
  case \"they want to book\" {
    remember 7.days
    remind 1.day, 2.days \"ask if they still want it\"
    step day = ask<Text>(person, \"Which day?\", exact: true)
    step last { send(person, \"Booked for {day}\") }
    case \"they ask for the price\" { send(person, \"Ten\") }
  }
  case \"only for the staff\" for Staff { send(person, \"Hello staff\") }
  on Message(m) { send(person, \"nowhere\") }",
    )
}

#[test]
fn with_nothing_to_sort_no_ai_is_asked() {
    let b = Bench::new("no_sorting", &booking());
    b.tell("Stop ");
    assert_eq!(b.texts(), ["stopped"]);
    assert!(b.model.asked().is_empty());
}

#[test]
fn a_case_by_its_meaning_and_one_inside_it() {
    let mut b = Bench::new("meanings", &booking());
    answer(&b, "a table please", &[r#"{"answer":{"belongs":"c1"}}"#]);
    assert_eq!(b.texts(), ["Which day?"]);
    // Nobody who is not meant by the `for` sees that case, not even the AI.
    let asked = said(&b.model.asked()[0]).join("\n");
    assert!(!asked.contains("only for the staff"), "{asked}");
    b.restart_after_a_crash(&booking());
    let price = r#"{"answer":{"q1":{"kind":"other_topic"},"belongs":"c2"}}"#;
    answer(&b, "what does it cost", &[price]);
    assert_eq!(b.texts()[1], "Ten");
    let friday = r#"{"answer":{"q1":{"kind":"answer","value":"Friday"},"belongs":"nowhere"}}"#;
    answer(&b, "Friday", &[friday]);
    assert_eq!(b.texts()[2], "Booked for Friday");
}

#[test]
fn what_was_not_offered_cannot_be_chosen() {
    let b = Bench::new("not_offered", &booking());
    answer(&b, "hm", &[r#"{"answer":{"belongs":"c9"}}"#; 4]);
    assert_eq!(b.texts(), ["nowhere"]);
    assert!(states(&b).is_empty());
}

#[test]
fn an_open_case_reminds_and_closes_in_time() {
    const DAY: i64 = 86_400_000;
    let b = Bench::new("closing", &booking());
    answer(&b, "a table please", &[r#"{"answer":{"belongs":"c1"}}"#]);
    b.model.say(&["Still there?"]);
    b.advance(DAY);
    b.idle();
    assert_eq!(b.texts(), ["Which day?", "Still there?"]);
    b.advance(6 * DAY);
    b.idle();
    assert_eq!(states(&b)[0], "they want to book: closed");
}

#[test]
fn a_case_ends_with_the_one_around_it() {
    let program = agent(
        "  case exact \"out\" {
    step a = ask<Int>(person, \"How many?\", exact: true)
    step b { fail \"none left\" }
    case exact \"in\" { step c = ask<Bool>(person, \"Sure?\", exact: true) }
  }",
    );
    let b = Bench::new("around", &program);
    b.tell("out");
    b.tell("in");
    let three = r#"{"answer":{"q1":{"kind":"other_topic"},"q2":{"kind":"answer","value":3},
        "belongs":{"kind":"nowhere"}}}"#;
    answer(&b, "3", &[three]);
    let all = [
        "exact \"out\": reverted",
        "exact \"out\" > exact \"in\": cancelled",
    ];
    assert_eq!(states(&b), all);
}

#[test]
fn a_case_that_matched_takes_the_message_unless_it_continues() {
    let b = Bench::new(
        "takes",
        &agent(
            "  case exact \"oven\" {
    step a = ask<Bool>(person, \"Is the oven off?\", exact: true)
    step b { send(person, \"oven {a}\") }
  }
  case Message(m) if m.text == \"bye\" { send(person, \"bye bye\") }
  case Message(m) if m.text == \"bye\" { send(person, \"never\") }
  case Message(m) if m.text == \"psst\" { send(person, \"heard\")  handled  continue }
  on Message(m) { send(person, \"nowhere\") }",
        ),
    );
    b.tell("psst");
    assert_eq!(b.texts(), ["heard", "nowhere"]);
    b.tell("oven");
    b.tell("bye");
    // It is no unclear answer to the question, which would be sent again.
    assert_eq!(b.texts()[2..], ["Is the oven off?", "bye bye"]);
    assert_eq!(states(&b), ["exact \"oven\": open"]);
}

#[test]
fn a_case_inside_another_passes_the_message_on_to_all_others() {
    let b = Bench::new(
        "inside_passes",
        &agent(
            "  case exact \"out\" {
    step a = ask<Int>(person, \"How many?\", exact: true)
    case exact \"hey\" { send(person, \"one\")  continue }
    case if message.text == \"hey\" { send(person, \"two\")  continue }
  }
  case exact \"hey\" { send(person, \"three\")  continue }
  case Message(m) if m.text == \"hey\" { send(person, \"four\") }
  on Message(m) { send(person, \"nowhere\") }",
        ),
    );
    b.tell("out");
    b.tell("hey");
    assert_eq!(b.texts(), ["How many?", "one", "two", "three", "four"]);
    assert_eq!(states(&b)[0], "exact \"out\": open");
}

#[test]
fn a_case_that_waits_for_a_step_is_reported_once() {
    let b = Bench::new(
        "needs_step",
        "agent Helper(person: Person) {
  case exact \"go\" {
    step a = ask<Int>(person, \"How many?\", exact: true)
    step b = ask<Int>(person, \"And then?\", exact: true)
    case exact \"price\" { send(person, \"{a} times ten\") }
  }
}
",
    );
    for text in ["go", "price", "price", "4", "price"] {
        b.tell(text);
    }
    assert_eq!(b.texts().last().unwrap(), "4 times ten");
    let reports = b.reports();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert!(reports[0].contains("the step `a` has no value yet"));
}
