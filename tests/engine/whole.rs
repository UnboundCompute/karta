//! An `on`, `every` or `whenever` is done as a whole or not at all.

use super::undone::{ok, paths, program};
use crate::common::server::{Reply, Server};
use crate::common::*;

const SORRY: &str = "This could not be completed";

fn with_records(server: &Server, lines: &str) -> String {
    format!("data Rec {{ n: Int }}\n{}", program(server, lines))
}

/// Waits in the middle, dies there, and fails in the end.
fn failed(name: &str, line: &str) -> (Bench, Server) {
    let s = Server::start((0..8).map(|_| ok()));
    let lines = format!(
        "  on Message(m) as go {{
    {line}
    Rec.add(n: 1)
    pay(1)?
    parallel for n in [2] {{ pay(n)?  Rec.add(n: n) }}
    mail(3)?
    send(person, \"booked\")
    wait for 1.hour
    pay(4)?
    send(person, \"never\")
    fail \"no\"
  }}"
    );
    let text = with_records(&s, &lines);
    let mut b = Bench::new(name, &text);
    b.tell("go");
    assert_eq!(b.texts(), ["booked"]);
    b.restart_after_a_crash(&text);
    b.advance(HOUR);
    b.idle();
    b.idle();
    (b, s)
}

#[test]
fn a_failed_on_is_taken_back() {
    let (b, s) = failed("whole-fails", "");
    assert_eq!(b.rows("SELECT n FROM Rec"), [""; 0]);
    let all = paths(&s);
    assert_eq!(all[..4], ["/pay1", "/pay2", "/mail3", "/pay4"]);
    assert_eq!(all[4..], ["/undo4", "/undo2", "/undo1"]);
    let texts = b.texts();
    assert_eq!(texts.len(), 2);
    assert!(texts[1].starts_with(SORRY));
    let reports = b.reports();
    assert_eq!(reports[0], "`mail` has no `undo`");
    assert!(reports[1].contains("The work `go` stopped: no"));
    assert_eq!(b.rows("SELECT what FROM karta_undo"), [""; 0]);
}

#[test]
fn without_a_transaction_an_on_keeps_what_it_did() {
    let (b, s) = failed("whole-off", "transaction off");
    assert_eq!(b.rows("SELECT n FROM Rec ORDER BY n"), ["1", "2"]);
    assert_eq!(paths(&s).len(), 4);
    // The last message belongs to the turn that failed.
    assert_eq!(b.texts(), ["booked"]);
    assert_eq!(b.reports().len(), 1);
}

#[test]
fn an_undo_goes_on_after_a_crash() {
    let s = Server::start([ok(), ok(), Reply::Close, ok(), ok()]);
    let lines = "  on Message(m) { Rec.add(n: 1)  pay(1)?  pay(2)?  fail \"no\" }";
    let text = with_records(&s, lines);
    let mut b = Bench::new("whole-undo-crash", &text);
    b.tell("go");
    b.restart_after_a_crash(&text);
    b.advance(HOUR);
    b.idle();
    assert_eq!(paths(&s), ["/pay1", "/pay2", "/undo2", "/undo2", "/undo1"]);
    assert_eq!(b.rows("SELECT n FROM Rec"), [""; 0]);
}

#[test]
fn messages_wait_for_the_end_of_an_on() {
    let s = Server::start([ok(), Reply::Hang]);
    let lines = "  on Message(m) { send(person, \"one\")  pay(1)?  send(person, \"two\") pay(2)? }";
    let b = Bench::new("whole-held", &program(&s, lines));
    b.say("go");
    until("the second is out", || s.count() == 2);
    assert_eq!(b.texts(), [""; 0]);
    let s = Server::start([ok()]);
    let lines = "  on Message(m) { send(person, \"one\")  pay(1)?  send(person, \"two\") }";
    let b = Bench::new("whole-sent", &program(&s, lines));
    b.tell("go");
    assert_eq!(b.texts(), ["one", "two"]);
}

#[test]
fn a_wait_in_a_loop_lets_messages_go() {
    let b = Bench::new(
        "whole-loop",
        &agent(
            "  on Message(m) {
    var n = 0
    while true { n += 1  send(person, \"{n}\")  wait for 1.hour }
  }",
        ),
    );
    b.tell("go");
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.texts(), ["1", "2"]);
}

#[test]
fn a_cancel_takes_back_an_on_and_tells_its_people() {
    let s = Server::start((0..2).map(|_| ok()));
    let lines = "  case exact \"stop\" { cancel all  send(person, \"off\") }
  on Message(m) as go {
    Rec.add(n: 1)
    pay(1)?
    send(person, \"booked\")
    wait for 1.hour
    cleanup { send(person, \"clean\") }
  }";
    let b = Bench::new("whole-cancel", &with_records(&s, lines));
    b.tell("go");
    b.tell("stop");
    b.idle();
    assert_eq!(paths(&s), ["/pay1", "/undo1"]);
    assert_eq!(b.rows("SELECT n FROM Rec"), [""; 0]);
    let texts = b.texts();
    assert_eq!(texts[..2], ["booked", "off"]);
    assert!(texts[2].starts_with(SORRY));
    assert_eq!(texts[3..], ["clean"]);
}

#[test]
fn a_whenever_that_is_taken_back_does_not_start_itself_again() {
    let s = Server::start((0..2).map(|_| ok()));
    let lines = "  on Message(m) { Rec.add(n: 9) }
  whenever Rec as r if r.n > 5 { r.change(n: 0)  pay(1)?  fail \"no\" }";
    let b = Bench::new("whole-whenever", &with_records(&s, lines));
    b.tell("go");
    b.idle();
    assert_eq!(paths(&s), ["/pay1", "/undo1"]);
    assert_eq!(b.rows("SELECT n FROM Rec"), ["9"]);
    assert_eq!(b.reports().len(), 1);
}
