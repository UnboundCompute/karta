//! What the engine promises, one behaviour a test.

mod agents;
mod begun;
mod branches;
mod cancelling;
mod code;
#[path = "../common/mod.rs"]
mod common;
mod errors;
mod failures;
mod flows;
mod given;
mod gone;
mod groups;
mod hiding;
mod joined;
mod limits;
mod long;
mod looped;
mod lost;
mod names;
mod outside;
mod passed_on;
mod picking;
mod random;
mod rules;
mod sorting;
mod stopping;
mod streams;
mod taken;
mod time;
mod told;
mod tools;
mod trees;
mod undone;
mod unsorted;
mod versions;
mod whole;

use karta::adapters::{Incoming, ModelResult};

use common::fakes::Script;
use common::*;

const REPLY: &str = "  allow send(to, _) if to == person
  on Message(m) as reply {
    let answer = think<Text>(Context(role, m.text))?
    send(person, answer)?
  }";

fn hang(answer: &str) -> Script {
    Script::Hang(ModelResult::Answer(answer.into()))
}

#[test]
fn the_example_program_answers_and_remembers() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let text = std::fs::read_to_string(folder.join("helper.kr")).unwrap();
    let program = try_compile(&text, &folder).unwrap();
    let b = Bench::new("example", &agent(REPLY));
    b.handle().replace(program).unwrap().unwrap();
    b.model.say(&["Hi Ann", "Fine"]);
    b.tell("hello");
    b.tell("how are you");
    assert_eq!(b.texts(), ["Hi Ann", "Fine"]);
    let asked = b.model.asked();
    assert_eq!(
        asked[1].role,
        "You are a kind helper talking with ann.\nAnswer in one or two short sentences. Say so when you do not know.\n"
    );
    assert_eq!(
        common::fakes::said(&asked[1]),
        ["Person: hello\nHelper: Hi Ann\nPerson: how are you"]
    );
    assert_eq!(b.reports(), [""; 0]);
}

#[test]
fn an_event_is_saved_once() {
    let b = Bench::new("once", &agent(REPLY));
    let e = |text: &str| Incoming {
        id: "same".into(),
        from: "ann".into(),
        text: text.into(),
    };
    assert!(b.handle().event(e("hi")).unwrap());
    assert!(!b.handle().event(e("hi")).unwrap());
    b.idle();
    assert_eq!(b.texts().len(), 1);
    assert_eq!(b.reports().len(), 0);
    assert!(!b.handle().event(e("other")).unwrap());
    b.idle();
    assert_eq!(b.texts().len(), 1);
    assert!(b.reports()[0].contains("with other content"));
}
