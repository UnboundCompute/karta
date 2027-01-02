//! What is taken back together: a case, its branches and the work that it began with `do`.

use super::undone::{ok, paths, program};
use crate::common::fakes::Fate;
use crate::common::server::{Reply, Server};
use crate::common::*;

const STOP: &str = "  on Message(m) if m.text == \"stop\" { cancel all }\n";

fn sorted(mut all: Vec<String>) -> Vec<String> {
    all.sort();
    all
}

#[test]
fn a_cancel_takes_back_what_the_branches_did() {
    let s = Server::start((0..7).map(|_| ok()));
    let lines = format!(
        "{STOP}  case exact \"go\" {{
    step a {{ parallel for n in [1, 2] {{ pay(n)? }}  mail(3)? }}
    step b {{ wait for 1.day }}
  }}"
    );
    let text = program(&s, &lines);
    let mut b = Bench::new("taken-branches", &text);
    b.tell("go");
    b.restart_after_a_crash(&text);
    b.tell("stop");
    let all = paths(&s);
    assert_eq!(all[2], "/mail3");
    assert_eq!(sorted(all[3..].to_vec()), ["/undo1", "/undo2"]);
    assert_eq!(b.reports(), ["`mail` has no `undo`"]);
}

const HELP: &str = "
  work help() { Rec.add(n: 1)  pay(1)?  do more() }
  work more() { Rec.add(n: 2)  pay(2)? }";

fn with_records(server: &Server, lines: &str) -> String {
    format!("data Rec {{ n: Int }}\n{}", program(server, lines))
}

#[test]
fn a_cancel_takes_back_work_begun_with_do() {
    let s = Server::start((0..5).map(|_| ok()));
    let lines = format!(
        "{STOP}  case exact \"go\" {{
    step a {{ pay(0)?  do help() }}
    step b {{ wait for 1.day }}
  }}{HELP}"
    );
    let text = with_records(&s, &lines);
    let mut b = Bench::new("taken-do", &text);
    b.tell("go");
    assert_eq!(b.rows("SELECT n FROM Rec ORDER BY n"), ["1", "2"]);
    b.restart_after_a_crash(&text);
    b.tell("stop");
    assert_eq!(b.rows("SELECT n FROM Rec"), [""; 0]);
    assert_eq!(
        paths(&s),
        ["/pay0", "/pay1", "/pay2", "/undo2", "/undo1", "/undo0"]
    );
    assert_eq!(b.reports(), [""; 0]);
}

#[test]
fn a_caught_failure_takes_back_work_begun_with_do() {
    let s = Server::start((0..4).map(|_| ok()));
    let lines = format!(
        "  on Message(m) {{
    try {{ do help()  wait for 1.minute  fail \"no\" }} except e {{ send(person, e.why) }}
  }}{HELP}"
    );
    let b = Bench::new("taken-try", &with_records(&s, &lines));
    b.tell("go");
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.texts(), ["no"]);
    assert_eq!(b.rows("SELECT n FROM Rec"), [""; 0]);
    assert_eq!(paths(&s), ["/pay1", "/pay2", "/undo2", "/undo1"]);
}

#[test]
fn an_action_under_way_is_undone_before_the_ones_before_it() {
    let s = Server::start([ok(), Reply::Late(300), ok()]);
    let lines = format!("{STOP}  case exact \"go\" {{ step a {{ pay(1)?  pay(2)?  mail(3)? }} }}");
    let b = Bench::new("taken-under-way", &program(&s, &lines));
    b.say("go");
    until("the second is out", || s.count() == 2);
    b.tell("stop");
    until("both are undone", || s.count() == 4);
    assert_eq!(paths(&s), ["/pay1", "/pay2", "/undo2", "/undo1"]);
    b.idle();
    assert_eq!(b.reports(), [""; 0]);
}

#[test]
fn messages_keep_their_order_when_a_result_was_lost() {
    let lines = "  allow send(to, _) if to == person
  on Message(m) { send(person, \"one\")  send(person, \"two\") }";
    let b = Bench::new("taken-order", &agent(lines));
    b.chat.plan(&[Fate::LoseBefore, Fate::LoseBefore]);
    b.tell("go");
    assert_eq!(b.texts(), [""; 0]);
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.texts(), ["one", "two"]);
}

#[test]
fn branches_act_at_the_same_time() {
    let s = Server::start([Reply::Hang]);
    let lines = "  on Message(m) {
    parallel for n in [1, 2] { pay(n)? }
  }";
    let b = Bench::new("taken-same-time", &program(&s, lines));
    b.say("go");
    until("both are out", || s.count() == 2);
}
