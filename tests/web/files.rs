//! Pictures and files that a person sends with a message.

use serde_json::{Value as Json, json};

use super::{Web, program};
use crate::common::server::{Server, chat};
use crate::common::{folder, until};

/// The first bytes of a PNG, which is all that Karta looks at.
const PNG: &str = "iVBORw0KGgo=";

const PROGRAM: &str = "
  allow send(to, _) if to == person
  case Message(m) if m.text.is(\"count\") {
    send(person, \"{m.files.size} files, {m.image}\")  handled
  }
  on Message(m) as look {
    send(person, think<Text>(Context(m.text, m.files))?)
  }";

fn send(web: &Web, client: &str, text: &str, files: &Json) -> u16 {
    let body = json!({ "person": web.id("Ann"), "client": client, "text": text, "files": files });
    web.post("/api/send", &body).status
}

fn texts(web: &Web) -> Vec<String> {
    let page = web.get(&format!("/api/messages?person={}", web.id("Ann")));
    let all = page["messages"].as_array().unwrap().iter();
    all.map(|m| m["text"].as_str().unwrap().into()).collect()
}

#[test]
fn files_go_with_a_message_and_to_the_ai() {
    let dir = folder("web-files");
    let server = Server::start([chat("a picture")]);
    program(&dir, &server, PROGRAM);
    let web = Web::start(&dir, &["--people", "Ann"]);
    let picture = json!([{ "name": "a/cat.png", "data": PNG }]);
    assert_eq!(send(&web, "client-count", "count", &picture), 200);
    until("the count", || {
        texts(&web).contains(&"1 files, Some(cat.png)".into())
    });
    // The same once more is the same message. With other files it is not.
    assert_eq!(send(&web, "client-count", "count", &picture), 200);
    assert_eq!(send(&web, "client-count", "count", &json!([])), 409);

    // A picture needs no words.
    assert_eq!(send(&web, "client-only", "", &picture), 200);
    until("the answer", || texts(&web).contains(&"a picture".into()));
    assert!(server.requests()[0].body.to_string().contains(PNG));
}

#[test]
fn files_that_cannot_be_used_are_refused() {
    let dir = folder("web-files-wrong");
    let server = Server::start([]);
    program(&dir, &server, PROGRAM);
    let web = Web::start(&dir, &["--people", "Ann"]);
    let one = json!({ "name": "a.png", "data": PNG });
    for files in [
        json!([{ "name": "a.zip", "data": "UEsDBAD/" }]),
        json!([{ "name": "a.png", "data": "?" }]),
        json!([{ "name": "a.png" }]),
        json!(vec![one; 6]),
        json!("a.png"),
    ] {
        assert_eq!(send(&web, "client-wrong", "count", &files), 400, "{files}");
    }
    assert_eq!(send(&web, "client-empty", " ", &json!([])), 400);
    assert!(texts(&web).is_empty());
}
