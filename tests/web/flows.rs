//! The open flows on the page, the buttons and the quotes. No AI is asked for any of it.

use serde_json::{Value as Json, json};

use super::{Web, program};
use crate::common::server::Server;
use crate::common::{folder, until};

const CASES: &str = "
  allow send(to, _) if to == person
  case exact \"milk\" {
    step want = ask<Bool>(person, \"Milk in it?\", exact: true)
    send(person, \"milk is {want}\")
  }
  case exact \"seat\" {
    step want = ask<Bool>(person, \"By the window?\", exact: true)
    send(person, \"window is {want}\")
  }
  case Message(m) { send(person, \"got {m.text}\")  handled }";

fn open(web: &Web, name: &str) -> Json {
    web.get(&format!("/api/state?person={}&after=0", web.id(name)))
}

fn count(state: &Json, what: &str) -> usize {
    state[what].as_array().unwrap().len()
}

fn reply(web: &Web, name: &str, client: &str, text: &str, about: &Json) -> u16 {
    let body = json!({ "person": web.id(name), "client": client, "text": text, "about": about });
    web.post("/api/send", &body).status
}

#[test]
fn a_button_answers_the_question_it_stands_under() {
    let dir = folder("web-flows");
    let server = Server::start([]);
    program(&dir, &server, CASES);
    let web = Web::start(&dir, &["--people", "Ann, Bob"]);
    web.say("Ann", "milk");
    until("the first question", || {
        count(&open(&web, "Ann"), "asks") == 1
    });
    let milk = open(&web, "Ann")["asks"][0].clone();
    web.say("Ann", "seat");
    until("both questions", || count(&open(&web, "Ann"), "asks") == 2);

    // Nobody sees or quotes what belongs to another.
    let bob = open(&web, "Bob");
    assert_eq!((count(&bob, "flows"), count(&bob, "asks")), (0, 0));
    assert_eq!(reply(&web, "Bob", "client-of-bob", "yes", &milk), 400);

    // The older of two open questions, and the same press once more.
    assert_eq!(reply(&web, "Ann", "client-press", "no", &milk), 200);
    assert_eq!(reply(&web, "Ann", "client-press", "no", &milk), 200);
    assert_eq!(reply(&web, "Ann", "client-press", "no", &Json::Null), 409);
    until("the answer", || web.chat("Ann").len() == 6);
    assert_eq!(web.chat("Ann")[4..], [">no", "milk is false"]);
    let page = web.get(&format!("/api/messages?person={}", web.id("Ann")));
    assert_eq!(page["messages"][4]["quote"], "Milk in it?");

    // A quote of a question that has its answer does not answer the other one.
    assert_eq!(reply(&web, "Ann", "client-late", "yes", &milk), 200);
    until("a plain message", || web.chat("Ann").len() == 8);
    assert_eq!(web.chat("Ann")[7], "got yes");
    assert_eq!(count(&open(&web, "Ann"), "flows"), 1);
    assert!(server.count() == 0);
}

#[test]
fn only_the_person_of_a_flow_can_change_it() {
    let dir = folder("web-flow-change");
    let server = Server::start([]);
    program(&dir, &server, CASES);
    let web = Web::start(&dir, &["--people", "Ann, Bob"]);
    web.say("Ann", "milk");
    until("the flow", || count(&open(&web, "Ann"), "flows") == 1);
    let flow = open(&web, "Ann")["flows"][0].clone();
    assert_eq!(
        (&flow["step"], &flow["state"]),
        (&json!("want"), &json!("open"))
    );
    let change = |name: &str, what: &str| {
        let body = json!({ "person": web.id(name), "flow": flow["id"], "change": what });
        web.post("/api/flow", &body).status
    };
    assert_eq!(change("Bob", "cancel"), 404);
    assert_eq!(change("Ann", "retry"), 400);
    assert_eq!(change("Ann", "pause"), 200);
    assert_eq!(open(&web, "Ann")["flows"][0]["state"], "paused");
    assert_eq!(change("Ann", "pause"), 409);
    assert_eq!(change("Ann", "resume"), 200);
    assert_eq!(change("Ann", "cancel"), 200);
    until("no flow", || count(&open(&web, "Ann"), "flows") == 0);
}

#[test]
fn a_question_about_a_list_says_which_parts_are_answered() {
    let dir = folder("web-flow-parts");
    let server = Server::start([]);
    let lines = "
  allow send(to, _) if to == person
  case exact \"extras\" {
    step want = ask<List<Bool>>(person, \"Which?\", [\"milk\", \"sugar\", \"ice\"], exact: true)
    send(person, \"{want}\")
  }";
    program(&dir, &server, lines);
    let web = Web::start(&dir, &["--people", "Ann, Bob"]);
    web.say("Ann", "extras");
    until("the question", || count(&open(&web, "Ann"), "lists") == 1);
    let list = open(&web, "Ann")["lists"][0].clone();
    assert_eq!(
        (&list["done"], &list["open"]),
        (&json!([]), &json!([1, 2, 3]))
    );

    web.say("Ann", "2. yes");
    until("the part", || {
        open(&web, "Ann")["lists"][0]["done"] == json!([2])
    });
    let now = open(&web, "Ann")["lists"][0].clone();
    assert_eq!((&now["seq"], &now["open"]), (&list["seq"], &json!([1, 3])));
    assert_eq!(count(&open(&web, "Bob"), "lists"), 0);

    web.say("Ann", "1. no, 3. no");
    until("the whole answer", || {
        count(&open(&web, "Ann"), "lists") == 0
    });
}
