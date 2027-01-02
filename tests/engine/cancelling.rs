//! A person who does not want an open case any more.

use karta::adapters::{ModelResult, Round};
use serde_json::{Value as Json, json};

use crate::common::fakes::{Script, moves};
use crate::common::*;

const TABLE: &str = "start_they_want_a_table";
const REPAIR: &str = "start_they_need_a_repair";

fn program() -> String {
    agent(
        "  data Booking(day: Text) writer Helper
  case \"they want a table\" (day: Text) {
    unique day
    step save { Booking.add(day) }
    step sure = ask<Bool>(\"bo\", \"Is {day} free?\", exact: true)
    step end { send(person, \"See you on {day}\") }
    cleanup { report(\"over: {day}\") }
  }
  case \"they need a repair\" (what: Text) {
    cancel off
    step time = ask<Text>(person, \"When can we come for the {what}?\", exact: true)
  }
  reply",
    )
}

fn text(words: &str) -> Script {
    Script::Say(ModelResult::Answer(words.into()))
}

fn table(day: &str) -> (&'static str, Json) {
    (TABLE, json!({ "day": day, "words": { "day": day } }))
}

fn cancel(case: i64) -> (&'static str, Json) {
    ("cancel", json!({ "case": case }))
}

fn states(b: &Bench) -> Vec<String> {
    b.rows("SELECT state FROM karta_flows ORDER BY id")
}

fn bookings(b: &Bench) -> Vec<String> {
    b.rows("SELECT day FROM \"Helper.Booking\" ORDER BY id")
}

/// Why the first move of the last round was refused.
fn refusal(b: &Bench) -> String {
    match b
        .model
        .asked()
        .last()
        .and_then(|a| a.rounds.last().cloned())
    {
        Some(Round::Results(all)) => all
            .into_iter()
            .filter(|(_, _, bad)| *bad)
            .map(|(_, t, _)| t)
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_case_that_waits_for_somebody_else_is_cancelled() {
    let b = Bench::new("cancel", &program());
    b.model.plan([
        moves("", &[table("Friday")]),
        moves("It is cancelled.", &[cancel(1)]),
    ]);
    b.tell("a table on Friday");
    assert_eq!(bookings(&b), ["Friday"]);
    b.tell("no, leave it");
    assert_eq!(states(&b), ["cancelled"]);
    assert!(bookings(&b).is_empty());
    assert!(b.texts().contains(&"It is cancelled.".to_string()));
    assert_eq!(b.reports(), ["over: Friday"]);
    let open = b.rows("SELECT count(*) FROM karta_asked WHERE state = 'open'");
    assert_eq!(open, ["0"]);
}

#[test]
fn a_cancel_and_a_new_start_fit_in_one_answer() {
    let mut b = Bench::new("cancel-anew", &program());
    b.model.plan([
        moves("", &[table("Friday")]),
        // The start stands first, and is made last.
        moves("", &[table("Friday"), cancel(1)]),
    ]);
    b.tell("a table on Friday");
    b.tell("begin again with Friday, please");
    b.restart_after_a_crash(&program());
    b.idle();
    assert_eq!(states(&b), ["cancelled", "open"]);
    assert_eq!(bookings(&b), ["Friday"]);
}

#[test]
fn a_case_with_cancel_off_stays_and_is_not_started_beside_itself() {
    let b = Bench::new("cancel-off", &program());
    let repair = |what: &str| (REPAIR, json!({ "what": what, "words": { "what": what } }));
    b.model.plan([
        moves("", &[repair("door")]),
        moves("", &[cancel(1), repair("lamp"), table("Monday")]),
        text("That case has to stay."),
    ]);
    b.tell("my door is broken");
    b.tell("not the door, the lamp, and a table on Monday");
    let why = refusal(&b);
    assert!(why.contains("`cancel off`"), "{why}");
    assert!(
        why.contains("the cancel in the same answer failed"),
        "{why}"
    );
    assert_eq!(states(&b), ["open", "open"]);
    assert_eq!(bookings(&b), ["Monday"]);
}

#[test]
fn nobody_cancels_the_case_of_another_person() {
    let b = Bench::new("cancel-other", &program());
    b.model.plan([moves("", &[table("Friday")])]);
    b.tell("a table on Friday");
    b.model
        .plan([moves("", &[cancel(1)]), text("You have nothing open.")]);
    b.say_as("cy", "cancel it");
    b.idle();
    assert!(refusal(&b).contains("no open case 1 of this person"));
    assert_eq!(states(&b), ["open"]);
}
