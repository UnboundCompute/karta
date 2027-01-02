//! One AI call that answers, starts, uses tools and talks.

use karta::adapters::{ModelRequest, ModelResult, Round};
use serde_json::{Value as Json, json};

use crate::common::fakes::{Script, moves, said};
use crate::common::*;

const SHOP: &str = "  tool hours() -> Text \"When it is open\" { return \"9 to 5\" }
  case exact \"stop\" { send(person, \"stopped\") }
  case \"they want a refund\" {
    step sure = ask<Bool>(person, \"Sure?\", exact: true)
    step a { send(person, \"refund {sure}\") }
    case \"they ask how long\" { send(person, \"two days\") }
  }
  case \"they want a visit\" {
    step gift = ask<Bool>(person, \"A gift?\", exact: true)
    step a { send(person, \"gift {gift}\") }
  }
  case \"they report a fault\" { fail \"no workshop\" }
  reply tools [hours]";

const REFUND: &str = "start_they_want_a_refund";
const VISIT: &str = "start_they_want_a_visit";

fn text(words: &str) -> Script {
    Script::Say(ModelResult::Answer(words.into()))
}

fn answer(question: i64, value: Json, words: &str) -> (&'static str, Json) {
    let input = json!({ "question": question, "value": value, "words": words });
    ("answer", input)
}

fn bench(name: &str) -> Bench {
    Bench::new(name, &agent(SHOP))
}

/// Both cases are open, and each has asked its question.
fn both(name: &str) -> Bench {
    let b = bench(name);
    b.model
        .plan([moves("", &[(REFUND, json!({})), (VISIT, json!({}))])]);
    b.tell("a refund and a visit");
    assert_eq!(b.texts(), ["Sure?", "A gift?"]);
    b
}

/// What the AI was told about its moves in this call.
fn told(asked: &ModelRequest) -> Vec<(String, bool)> {
    match asked.rounds.last() {
        Some(Round::Results(all)) => all.iter().map(|(_, t, bad)| (t.clone(), *bad)).collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn one_message_starts_two_cases_and_the_text_goes_out() {
    let b = bench("loop-two");
    let all = [(REFUND, json!({})), (VISIT, json!({}))];
    b.model.plan([moves("Gladly, both.", &all)]);
    b.tell("a refund and a visit");
    assert_eq!(b.texts(), ["Gladly, both.", "Sure?", "A gift?"]);
    assert_eq!(b.model.asked().len(), 1);
}

#[test]
fn an_answer_and_a_start_fit_in_one_message() {
    let b = bench("loop-mixed");
    b.model.plan([
        moves("", &[(REFUND, json!({}))]),
        moves(
            "",
            &[answer(1, json!(true), "I am sure"), (VISIT, json!({}))],
        ),
    ]);
    b.tell("a refund");
    b.tell("yes, I am sure, and a visit please");
    assert_eq!(b.texts(), ["Sure?", "refund true", "A gift?"]);
}

#[test]
fn a_result_of_a_tool_goes_back_and_the_text_before_it_is_dropped() {
    let b = bench("loop-tool");
    b.model.plan([
        moves("I will look", &[("hours", json!({}))]),
        text("We are open from 9 to 5"),
    ]);
    b.tell("when are you open");
    assert_eq!(b.texts(), ["We are open from 9 to 5"]);
    assert_eq!(told(&b.model.asked()[1]), [("9 to 5".into(), false)]);
}

#[test]
fn a_bare_word_answers_none_of_two_questions_also_if_the_ai_guesses() {
    let b = both("loop-bare");
    b.model.plan([
        moves("Noted!", &[answer(2, json!(true), "yes")]),
        text("The refund or the gift?"),
    ]);
    b.tell("yes");
    let (why, is_bad) = told(&b.model.asked()[2]).remove(0);
    assert!(
        why.contains("more than one open question") && is_bad,
        "{why}"
    );
    assert_eq!(b.texts()[2..], ["The refund or the gift?"]);
}

#[test]
fn a_bare_word_is_an_answer_if_the_chat_says_to_what() {
    let b = both("loop-chat");
    b.model.plan([
        text("Gifts are wrapped in paper, do you want that?"),
        moves("", &[answer(2, json!(true), "Gifts are wrapped")]),
        moves("", &[answer(2, json!(true), "a gift is free")]),
        text("Is it about the gift?"),
        moves("", &[answer(2, json!(true), "yes")]),
        moves("", &[answer(2, json!(true), "about the gift")]),
    ]);
    b.tell("how do you wrap");
    b.tell("yes");
    assert_eq!(b.texts()[3..], ["Is it about the gift?"]);
    b.tell("yes");
    assert_eq!(b.texts()[4..], ["gift true"]);
}

#[test]
fn a_refused_move_goes_back_with_the_reason() {
    let b = both("loop-refused");
    b.model.plan([
        moves(
            "Done!",
            &[
                answer(1, json!("often"), "for sure"),
                answer(9, json!(true), "for sure"),
                answer(1, json!(true), "I do want it"),
            ],
        ),
        moves("", &[answer(1, json!(true), "for sure")]),
    ]);
    b.tell("the refund, for sure");
    let told = told(&b.model.asked()[2]);
    assert!(told.iter().all(|(_, is_bad)| *is_bad), "{told:?}");
    assert_eq!(b.texts()[2..], ["refund true"]);
}

#[test]
fn refusals_without_end_stop_with_a_report() {
    let b = both("loop-endless");
    b.model
        .plan((0..9).map(|_| moves("", &[answer(9, json!(true), "what")])));
    b.tell("hm, what now");
    assert_eq!(b.model.asked().len(), 1 + 4);
    assert_eq!(b.reports().len(), 1);
}

#[test]
fn only_the_case_in_use_shows_its_inner_cases() {
    let b = both("loop-use");
    b.model.plan([
        moves("", &[("open", json!({ "case": 1 }))]),
        moves("", &[("start_they_ask_how_long", json!({}))]),
    ]);
    b.tell("about the refund, how long does it take");
    let has = |asked: &ModelRequest| {
        let mut names = asked.tools.iter().map(|t| t.name.as_str());
        names.any(|n| n == "start_they_ask_how_long")
    };
    let asked = b.model.asked();
    assert!(!has(&asked[1]) && has(&asked[2]));
    assert_eq!(b.texts()[2..], ["two days"]);
}

#[test]
fn one_case_that_fails_leaves_the_others() {
    let b = bench("loop-fails");
    let all = [("start_they_report_a_fault", json!({})), (VISIT, json!({}))];
    b.model.plan([moves("", &all)]);
    b.tell("it is broken, and a visit please");
    assert!(b.texts().contains(&"A gift?".to_string()));
    assert!(b.reports()[0].contains("no workshop"));
}

#[test]
fn saved_moves_run_once_after_a_crash() {
    let mut b = bench("loop-crash");
    let all = [(REFUND, json!({})), ("hours", json!({}))];
    b.model.plan([moves("", &all), text("From 9 to 5")]);
    b.tell("a refund, and when are you open");
    b.restart_after_a_crash(&agent(SHOP));
    b.idle();
    assert_eq!(b.texts(), ["Sure?", "From 9 to 5"]);
    assert_eq!(b.model.asked().len(), 2);
}

#[test]
fn nothing_of_another_person_is_told() {
    let b = both("loop-others");
    b.model.plan([text("Hello")]);
    b.say_as("bob", "hello");
    b.idle();
    let words = said(&b.model.asked()[1]).join("\n");
    assert!(
        !words.contains("Sure?") && !words.contains("refund and"),
        "{words}"
    );
}
