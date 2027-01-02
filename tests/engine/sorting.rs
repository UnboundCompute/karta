//! Which question, case or `on` a message goes to, and the times of open cases.

use karta::adapters::ModelResult;
use serde_json::{Value as Json, json};

use crate::common::fakes::{Script, moves, said};
use crate::common::*;

/// The AI found nothing that fits.
fn said_none() -> Script {
    Script::Say(ModelResult::Answer("none".into()))
}

/// The AI makes these moves for this message.
fn tell(b: &Bench, message: &str, all: &[(&str, Json)]) {
    b.model.plan([moves("", all)]);
    b.tell(message);
}

/// The whole message is the answer.
fn value(question: i64, value: Json, words: &str) -> (&'static str, Json) {
    let input = json!({ "question": question, "value": value, "words": words });
    ("answer", input)
}

const BOOK: &str = "start_they_want_to_book";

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

#[test]
fn a_bare_yes_is_never_put_to_one_of_two_questions() {
    let b = Bench::new("bare_yes", &two_questions());
    b.tell("oven");
    b.tell("door");
    b.model
        .plan([moves("", &[value(2, json!(true), "yes")]), said_none()]);
    b.tell("yes");
    let texts = b.texts();
    assert_eq!(texts.len(), 3);
    assert_eq!(texts[2], "nowhere");
    assert_eq!(states(&b), ["exact \"oven\": open", "exact \"door\": open"]);
    tell(&b, "the oven is", &[value(1, json!(true), "the oven is")]);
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
    tell(&b, "a table please", &[(BOOK, json!({}))]);
    assert_eq!(b.texts(), ["Which day?"]);
    // Nobody who is not meant by the `for` sees that case, not even the AI.
    let asked = b.model.asked().remove(0);
    let names: Vec<_> = asked.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["answer", "cancel", "open", BOOK]);
    let words = said(&asked).join("\n");
    assert!(!words.contains("only for the staff"), "{words}");
    b.restart_after_a_crash(&booking());
    let price = ("start_they_ask_for_the_price", json!({}));
    tell(&b, "what does it cost", &[price]);
    assert_eq!(b.texts()[1], "Ten");
    tell(&b, "Friday", &[value(1, json!("Friday"), "Friday")]);
    assert_eq!(b.texts()[2], "Booked for Friday");
}

#[test]
fn what_was_not_offered_cannot_be_chosen() {
    let b = Bench::new("not_offered", &booking());
    let staff = || moves("", &[("start_only_for_the_staff", json!({}))]);
    b.model.plan([staff(), staff(), staff(), staff()]);
    b.tell("hm");
    assert_eq!(b.model.asked().len(), 4);
    assert_eq!(b.texts(), ["nowhere"]);
    assert!(states(&b).is_empty());
}

#[test]
fn an_open_case_reminds_and_closes_in_time() {
    const DAY: i64 = 86_400_000;
    let b = Bench::new("closing", &booking());
    tell(&b, "a table please", &[(BOOK, json!({}))]);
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
    tell(&b, "3", &[value(1, json!(3), "3")]);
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
