//! Commands reach the program that owns the file, or the file itself if none does.

mod common;

use common::Bench;
use karta::command::{Ask, Did, Listener, give};
use karta::engine;
use karta::work::{Change, all_flows};

const SHOP: &str = r#"agent Shop(customer: Person) {
  case exact "buy" {
    step what = ask<Text>(customer, "What?", exact: true)
    step last { send(customer, "sold {what}") }
  }
}"#;

fn state(b: &Bench) -> String {
    let conn = karta::store::read_only(&b.db).unwrap();
    all_flows(&conn, true).unwrap()[0].state.clone()
}

#[test]
fn a_running_program_takes_commands_and_a_file_takes_them_when_it_is_gone() {
    let mut b = Bench::new("commands", SHOP);
    b.say_as("ana", "buy");
    b.handle().idle().unwrap();
    b.take().stop().unwrap();

    let commands = Listener::open().unwrap();
    let place = commands.place().unwrap();
    let program = common::compile(SHOP);
    let handle = engine::start_at(&b.db, program, b.options(), Some(&place)).unwrap();
    commands.serve(handle.door()).unwrap();
    let pause = Ask::Flow(1, Change::Pause);
    assert_eq!(give(&b.db, &pause), Ok(Did::Now));
    assert!(give(&b.db, &pause).unwrap_err().contains("is paused"));
    assert_eq!(state(&b), "paused");
    handle.stop().unwrap();

    // The port still answers, but its engine is gone.
    assert_eq!(give(&b.db, &Ask::Flow(1, Change::Resume)), Ok(Did::Now));
    let answer = Ask::Answer(1, "tea".into());
    assert_eq!(give(&b.db, &answer), Ok(Did::Now));
    assert!(give(&b.db, &answer).is_err());
    b.restart_after_a_crash(SHOP);
    b.handle().idle().unwrap();
    assert_eq!(state(&b), "done");
}

#[test]
fn a_cancel_without_a_program_is_the_first_thing_of_the_next_run() {
    let mut b = Bench::new("commands", SHOP);
    b.say_as("ana", "buy");
    b.handle().idle().unwrap();
    b.take().stop().unwrap();
    assert!(give(&b.db, &Ask::Flow(9, Change::Cancel)).is_err());
    let cancel = Ask::Flow(1, Change::Cancel);
    assert_eq!(give(&b.db, &cancel), Ok(Did::AtStart));
    assert_eq!(state(&b), "open");
    b.restart_after_a_crash(SHOP);
    assert_eq!(state(&b), "cancelled");
    let conn = karta::store::read_only(&b.db).unwrap();
    assert!(engine::to_cancel(&conn).unwrap().is_empty());
}

#[test]
fn a_time_answered_without_a_program_is_in_the_zone_that_the_program_had() {
    let text = r#"model Main = claude("test-model")
agent Shop(customer: Person) uses model Main {
  case exact "buy" {
    step when = ask<Time>(customer, "When?", exact: true)
    step days = ask<List<Time>>(customer, "Which?", exact: true)
    step last { send(customer, "{when.hour} {when} {days.join("; ")}") }
  }
}"#;
    let mut b = Bench::config("commands", text, "time_zone: Europe/Berlin\n");
    b.say_as("ana", "buy");
    b.handle().idle().unwrap();
    b.take().stop().unwrap();
    let when = Ask::Answer(1, "2027-07-01 10:00".into());
    assert_eq!(give(&b.db, &when), Ok(Did::Now));
    b.restart_after_a_crash(text);
    b.handle().idle().unwrap();
    b.take().stop().unwrap();
    let days = Ask::Answer(2, "2027-01-01 10:00, 2027-01-01T10:00Z".into());
    assert_eq!(give(&b.db, &days), Ok(Did::Now));
    b.restart_after_a_crash(text);
    b.handle().idle().unwrap();
    assert_eq!(
        b.texts().last().unwrap(),
        "10 2027-07-01 10:00:00 +02:00 2027-01-01 10:00:00 +01:00; 2027-01-01 11:00:00 +01:00"
    );
}

#[test]
fn the_flows_say_which_parts_of_a_list_are_answered() {
    let text = r#"agent Cafe(guest: Person) {
  case exact "extras" {
    step all_of = ask<List<Bool>>(guest, "Which?", ["milk", "sugar", "ice"], exact: true)
    step last { send(guest, "{all_of}") }
  }
}"#;
    let mut b = Bench::new("commands-parts", text);
    b.say_as("ana", "extras");
    b.handle().idle().unwrap();
    b.say_as("ana", "1. yes, 3. no");
    b.handle().idle().unwrap();
    b.take().stop().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_karta"))
        .args(["flows", "--db"])
        .arg(&b.db)
        .output()
        .unwrap();
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(out.contains("answered: 1, 3, still open: 2"), "{out}");
}
