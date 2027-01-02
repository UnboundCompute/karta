//! What a caught failure does to actions that are done already.

use serde_json::json;

use crate::common::server::{Reply, Server, say};
use crate::common::*;

pub(super) fn program(server: &Server, lines: &str) -> String {
    format!(
        "action pay(n: Int) -> Text within 5.seconds keyed {{
  http.post(\"{0}/pay{{n}}\", json: {{ n: n }})?
  return \"r\"
}} undo {{ http.post(\"{0}/undo{{n}}\", json: {{ n: n }})? }}
action mail(n: Int) -> Text within 5.seconds {{
  http.post(\"{0}/mail{{n}}\", json: {{ n: n }})?
  return \"r\"
}}
agent Helper(person: Person) {{\n{lines}\n}}\n",
        server.url()
    )
}

pub(super) fn ok() -> Reply {
    say(200, json!({}))
}

pub(super) fn paths(s: &Server) -> Vec<String> {
    let path = |p: String| p.split(' ').nth(1).unwrap_or_default().to_string();
    s.requests().into_iter().map(|r| path(r.path)).collect()
}

#[test]
fn a_try_undoes_its_actions_before_the_next_one_goes_out() {
    let s = Server::start((0..7).map(|_| ok()));
    let lines = "  on Message(m) {
    try { pay(1)?  pay(2)?  mail(3)?  mail(4)?  fail \"no\" } except e { send(person, e.why) }
    pay(1)?
  }";
    let b = Bench::new("undo-in-try", &program(&s, lines));
    b.tell("go");
    b.idle();
    assert_eq!(
        paths(&s),
        [
            "/pay1", "/pay2", "/mail3", "/mail4", "/undo2", "/undo1", "/pay1"
        ]
    );
    assert_eq!(b.reports(), ["`mail` has no `undo`"]);
}

#[test]
fn a_step_with_except_undoes_its_actions_once_after_a_crash() {
    let s = Server::start([ok(), Reply::Close, ok()]);
    let lines = "  case exact \"go\" {
    step a { pay(1)?  fail \"no\" } except e { send(person, e.why) }
  }";
    let text = program(&s, lines);
    let mut b = Bench::new("undo-in-step", &text);
    b.tell("go");
    b.restart_after_a_crash(&text);
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.texts(), ["no"]);
    assert_eq!(paths(&s), ["/pay1", "/undo1", "/undo1"]);
    assert_eq!(b.rows("SELECT undo FROM karta_action_code"), ["done"]);
}
