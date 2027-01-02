//! Work that shares a name, and work that does not.

use super::{REPLY, hang};
use crate::common::*;

#[test]
fn queue_runs_one_after_another() {
    let b = Bench::new("queue", &agent(REPLY));
    b.model.plan([hang("first")]);
    b.say("one");
    until("asked", || b.model.asked().len() == 1);
    b.say("two");
    b.say("three");
    until("queued", || {
        b.rows("SELECT id FROM karta_work WHERE state = 'queued'")
            .len()
            == 2
    });
    assert_eq!(b.model.asked().len(), 1);
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["first", "answer to: two", "answer to: three"]);
}

#[test]
fn merge_gives_waiting_events_together() {
    merges("merge", "as reply merge");
}

#[test]
fn merge_needs_no_name() {
    merges("merge unnamed", "merge");
}

fn merges(name: &str, how: &str) {
    let b = Bench::new(
        name,
        &agent(
            &"  allow send(to, _) if to == person
  on Message(ms) HOW {
    let a = think<Text>(Context(\"x\"))?
    var joined = \"\"
    for m in ms { joined = joined + m.text + \";\" }
    send(person, joined)?
  }"
            .replace("HOW", how),
        ),
    );
    b.model.plan([hang("x")]);
    b.say("one");
    until("asked", || b.model.asked().len() == 1);
    for t in ["two", "three", "four"] {
        b.say(t);
    }
    until("queued", || {
        b.rows("SELECT id FROM karta_work WHERE state = 'queued'")
            .len()
            == 3
    });
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["one;", "two;three;four;"]);
}

#[test]
fn interrupt_cancels_busy_work_after_its_first_turn() {
    interrupts("interrupt", "as reply interrupt");
}

#[test]
fn interrupt_needs_no_name() {
    interrupts("interrupt unnamed", "interrupt");
}

fn interrupts(name: &str, how: &str) {
    let b = Bench::new(
        name,
        &agent(
            &"  allow send(to, _) if to == person
  data Log(line: Text) writer Helper keep 7.days
  on Message(m) HOW {
    Log.add(m.text)
    let a = think<Text>(Context(m.text))?
    send(person, a)?
  }"
            .replace("HOW", how),
        ),
    );
    b.model.plan([hang("late 1"), hang("late 2")]);
    b.say("one");
    until("asked", || b.model.asked().len() == 1);
    b.say("two");
    until("two asked", || b.model.asked().len() == 2);
    b.tell("three");
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["answer to: three"]);
    // Every event ran its first turn.
    assert_eq!(b.rows("SELECT line FROM \"Helper.Log\"").len(), 3);
    assert_eq!(
        b.rows("SELECT state FROM karta_work"),
        ["cancelled", "cancelled", "done"]
    );
}

#[test]
fn work_that_waits_leaves_its_name_free_and_wakes_before_new_events() {
    let b = Bench::new(
        "wait",
        &agent(
            "  allow send(to, _) if to == person
  on Message(m) as reply interrupt {
    if m.text == \"slow\" { wait for 10.seconds }
    if m.text == \"think\" { let a = think<Text>(Context(\"x\"))?  send(person, a)? }
    send(person, m.text)
  }",
        ),
    );
    b.tell("slow");
    // The name is free, and an interrupt only cancels work that is busy.
    b.tell("fast");
    assert_eq!(b.texts(), ["fast"]);
    b.advance(10 * SECOND);
    b.idle();
    assert_eq!(b.texts(), ["fast", "slow"]);
}

#[test]
fn different_keys_run_side_by_side() {
    let b = Bench::new(
        "keys",
        &agent(
            "  allow send(to, _) if to == person
  on Message(m) as reply(m.text) {
    let a = think<Text>(Context(m.text))?
    send(person, a)?
  }",
        ),
    );
    b.model.plan([hang("a done")]);
    b.say("a");
    until("asked", || b.model.asked().len() == 1);
    b.say("b");
    until("b answered", || b.texts() == ["answer to: b"]);
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["answer to: b", "a done"]);
}
