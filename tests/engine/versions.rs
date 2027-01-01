//! Restarts, a second owner and a changed program.

use karta::adapters::Incoming;
use karta::store::EngineError;

use super::{REPLY, hang};
use crate::common::*;

#[test]
fn an_old_owner_is_refused() {
    let text = agent(REPLY);
    let mut b = Bench::new("owner", &text);
    b.model.plan([hang("from the old one")]);
    b.say("hi");
    until("asked", || b.model.asked().len() == 1);
    let new = b.open(&text);
    // The new owner asks again, because no answer was saved, and finishes the work.
    new.idle().unwrap();
    assert_eq!(b.texts(), ["answer to: hi"]);
    // Now the old one wakes up with its answer and wants to save it.
    let old = b.take();
    b.model.release();
    let late = Incoming {
        id: "late".into(),
        from: "ann".into(),
        text: "late".into(),
    };
    assert!(old.event(late.clone()).is_err());
    assert!(matches!(old.stop(), Err(EngineError::NotOwner)));
    assert_eq!(b.texts().len(), 1);
    assert!(new.event(late).unwrap());
    new.idle().unwrap();
    assert_eq!(b.texts().len(), 2);
}

#[test]
fn running_work_finishes_on_its_old_code_with_new_rules_for_new_events() {
    let old = agent(
        "  allow send(to, _) if to == person
  on Message(m) as reply { wait for 5.seconds  send(person, \"old {m.text}\")? }",
    );
    let new = agent(
        "  allow send(to, _) if to == person
  on Message(m) as reply { send(person, \"new {m.text}\")? }",
    );
    let mut b = Bench::new("version", &old);
    b.tell("one");
    b.restart(&new);
    b.tell("two");
    b.advance(5 * SECOND);
    b.idle();
    assert_eq!(b.texts(), ["new two", "old one"]);
}

#[test]
fn saved_records_must_fit_a_new_program() {
    let text = |fields: &str, add: &str| {
        agent(&format!(
            "  data Log({fields}) writer Helper keep 7.days
  on Message(m) {{ Log.add({add}) }}"
        ))
    };
    let b = Bench::new("shape", &text("a: Text", "m.text"));
    b.tell("hi");
    let newer = compile(&text("a: Text, b: Int", "m.text, 1"));
    let refused = b.handle().replace(newer).unwrap();
    let why = refused.unwrap_err();
    assert!(why.contains("Helper.Log") && why.contains("`b`"), "{why}");
    b.tell("still here");
    assert_eq!(b.rows("SELECT a FROM \"Helper.Log\"").len(), 2);
}

#[test]
fn a_long_talk_survives_a_restart_between_all_messages() {
    let text = agent(REPLY);
    let mut b = Bench::new("restart", &text);
    for i in 0..5 {
        b.tell(&format!("m{i}"));
        b.restart(&text);
    }
    assert_eq!(b.texts().len(), 5);
    assert_eq!(b.model.asked().len(), 5);
}
