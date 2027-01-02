//! The details that the AI gives to a case must come from the person or from a tool.

use karta::adapters::{ModelResult, Round};
use serde_json::{Value as Json, json};

use crate::common::fakes::{Script, moves};
use crate::common::*;

const TABLE: &str = "start_they_want_a_table";

fn program() -> String {
    agent(
        "  data Room(name: Text) writer Helper
  case exact \"rooms\" { Room.add(\"garden\") Room.add(\"hall\") }
  case \"they want a table\" (day: Text, note: Text?) {
    step a { send(person, \"{day}, {note.or(\"no note\")}\") }
  }
  case \"they want a room\" (room: Room) {
    step a { send(person, \"{room.name}\") }
  }
  tool all() -> List<Room> \"all rooms\" { return Room.all }
  reply tools [all]",
    )
}

fn text(words: &str) -> Script {
    Script::Say(ModelResult::Answer(words.into()))
}

fn table(day: Json, note: Json, words: Json) -> (&'static str, Json) {
    (TABLE, json!({ "day": day, "note": note, "words": words }))
}

fn told(b: &Bench) -> Vec<(String, bool)> {
    match b
        .model
        .asked()
        .last()
        .and_then(|a| a.rounds.last().cloned())
    {
        Some(Round::Results(all)) => all.into_iter().map(|(_, t, bad)| (t, bad)).collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn two_starts_with_different_details_are_two_cases() {
    let b = Bench::new("given-two", &program());
    let day = |d: &str| table(json!(d), json!(null), json!({ "day": d, "note": null }));
    b.model
        .plan([moves("", &[day("Friday"), day("Monday"), day("Friday")])]);
    b.tell("a table on Friday and one on Monday");
    assert_eq!(b.texts(), ["Friday, no note", "Monday, no note"]);
}

#[test]
fn what_nobody_said_is_left_out_or_missing() {
    let b = Bench::new("given-words", &program());
    b.model.plan([
        moves(
            "",
            &[table(
                json!("2027-01-08"),
                json!("by the window"),
                json!({ "day": "next Friday", "note": "near a window" }),
            )],
        ),
        text("Done."),
        moves(
            "",
            &[table(
                json!("Sunday"),
                json!(null),
                json!({ "day": "Sunday" }),
            )],
        ),
        text("Which day?"),
    ]);
    b.tell("a table for next friday");
    let (note, is_bad) = told(&b).remove(0);
    assert!(note.contains("`note`") && !is_bad, "{note}");
    assert!(b.texts().contains(&"2027-01-08, no note".to_string()));
    b.tell("and another table");
    let (why, is_bad) = told(&b).remove(0);
    assert!(why.contains("without `day`") && is_bad, "{why}");
}

#[test]
fn a_record_is_found_and_not_guessed() {
    let b = Bench::new("given-record", &program());
    b.tell("rooms");
    let room = || ("start_they_want_a_room", json!({ "room": 2 }));
    b.model.plan([
        moves("", &[room()]),
        moves("", &[("all", json!({}))]),
        moves("", &[room()]),
    ]);
    b.tell("the hall please");
    assert_eq!(b.texts(), ["hall"]);
}

#[test]
fn a_record_of_somebody_else_looks_like_none() {
    let b = Bench::new(
        "given-theirs",
        &agent(
            "  data Bike { owner: Person  name: Text }
  case exact \"setup\" { Bike.add(Person(\"zoe\"), \"racer\") }
  case \"they want a repair\" (bike: Bike) { step a { send(person, \"{bike.name}\") } }
  reply",
        ),
    );
    b.tell("setup");
    let start = |bike: i64| moves("", &[("start_they_want_a_repair", json!({ "bike": bike }))]);
    b.model.plan([start(1), text("No."), start(9), text("No.")]);
    b.tell("repair bike 1");
    let (theirs, is_bad) = told(&b).remove(0);
    assert!(is_bad);
    b.tell("repair bike 9");
    let (none, _) = told(&b).remove(0);
    assert_eq!(theirs.replace('1', "9"), none);
    assert!(!b.texts().contains(&"racer".to_string()));
}
