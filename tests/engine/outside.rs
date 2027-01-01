//! Actions written in Karta, against a service that loses results.

use crate::common::server::{Reply, Server, say};
use crate::common::*;
use serde_json::json;

fn program(server: &Server, policy: &str, rest: &str) -> String {
    let lines = "  allow order
  allow send
  on Message(m) as reply {
    match order(m.text) {
      Done(v) => send(person, \"done {v}\")
      Blocked(why) => send(person, \"blocked\")
      Failed(why) => send(person, \"failed {why}\")
      Unknown => send(person, \"unknown\")
    }
  }";
    agent(lines)
        + &format!(
            "action order(what: Text) -> Text within 5.seconds {policy} {{
  let r = http.post(\"{0}/new\", json: {{ what: what }}, headers: {{ \"Idempotency-Key\": key }})?
  if r.status == 409 {{ fail \"sold out\" }}
  return r.json[\"id\"].text
}} {rest}
",
            server.url()
        )
}

fn made() -> Reply {
    say(200, json!({ "id": "r1" }))
}

#[test]
fn a_result_comes_back() {
    let s = Server::start([made()]);
    let b = Bench::new("own-action", &program(&s, "", ""));
    b.tell("tea");
    assert_eq!(b.texts(), ["done r1"]);
    assert_eq!(s.requests()[0].body, json!({ "what": "tea" }));
}

#[test]
fn a_sure_failure_is_failed() {
    let s = Server::start([say(409, json!({}))]);
    let b = Bench::new("own-failed", &program(&s, "", ""));
    b.tell("tea");
    assert_eq!(b.texts(), ["failed sold out"]);
}

#[test]
fn a_lost_result_is_unknown_without_a_policy() {
    let s = Server::start([Reply::Close, made()]);
    let b = Bench::new("own-unknown", &program(&s, "", ""));
    b.tell("tea");
    assert_eq!(b.texts(), ["unknown"]);
    assert_eq!(s.count(), 1);
}

#[test]
fn a_keyed_action_is_sent_again_with_the_same_key() {
    let s = Server::start([Reply::Close, made()]);
    let b = Bench::new("own-keyed", &program(&s, "keyed", ""));
    b.tell("tea");
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.texts(), ["done r1"]);
    let keys: Vec<_> = s
        .requests()
        .iter()
        .map(|r| r.header("idempotency-key").unwrap().to_string())
        .collect();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0], keys[1]);
}

#[test]
fn undo_runs_once_however_often_it_is_asked() {
    let s = Server::start([made()]);
    let undo = format!("undo {{ http.delete(\"{}/{{result}}\")? }}", s.url());
    let b = Bench::new("own-undo", &program(&s, "", &undo));
    b.tell("tea");
    let id: i64 = b.rows("SELECT id FROM karta_actions WHERE action = 'order'")[0]
        .parse()
        .unwrap();
    for _ in 0..2 {
        b.handle().undo(id).unwrap().unwrap();
        b.idle();
    }
    let paths: Vec<_> = s.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, ["POST /new HTTP/1.1", "DELETE /r1 HTTP/1.1"]);
    assert!(b.handle().undo(999).unwrap().is_err());
}
