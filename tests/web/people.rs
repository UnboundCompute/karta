//! People and their messages.

use karta::adapters::{Chat, SendRequest, SendResult};
use karta::webchat;
use karta::webchat::WebChat;
use serde_json::json;

use super::{ANSWER, ECHO, KEY, Web, program};
use crate::common::server::{Server, chat};
use crate::common::{folder, until};

#[test]
fn two_people_never_see_each_other_and_history_stays() {
    let dir = folder("web-two");
    let server = Server::start([chat("first answer"), chat("second answer")]);
    program(&dir, &server, ANSWER);
    let web = Web::start(&dir, &["--people", "Ann, Bob"]);
    assert!(web.said.contains("Model Main: test-model."), "{}", web.said);
    web.say("Ann", "secret of ann");
    until("ann has an answer", || web.chat("Ann").len() == 2);
    web.say("Bob", "secret of bob");
    until("bob has an answer", || web.chat("Bob").len() == 2);
    let ann = [">secret of ann", "first answer"];
    let bob = [">secret of bob", "second answer"];
    assert_eq!(web.chat("Ann"), ann);
    assert_eq!(web.chat("Bob"), bob);

    // Answers count as unread until they were looked at, and never more than there are.
    let person = web.person("Ann");
    assert_eq!(person["unread"], 1);
    assert_eq!(person["last"]["text"], "first answer");
    let seen = json!({ "person": person["id"], "upto": 1_i64 << 40 });
    assert_eq!(web.post("/api/seen", &seen).status, 200);
    assert_eq!(web.person("Ann")["unread"], 0);
    assert_eq!(web.person("Bob")["unread"], 1);

    // Only what is new is sent again.
    let state = web.state();
    assert_eq!(state["file"], "chat.kr");
    assert_eq!(
        state["models"],
        json!([{ "name": "Main", "model": "test-model" }])
    );
    let rev = state["rev"].as_str().unwrap();
    let (id, last) = (person["id"].clone(), person["last"]["seq"].clone());
    let path = format!("/api/state?rev={rev}&person={id}&after={last}");
    let same = json!({ "rev": rev, "new": { "messages": [], "more": false } });
    assert_eq!(web.get(&path), same);

    // Neither the key nor the folder is in anything that the page gets.
    let everything = format!("{state}{}{}", web.plain("/").body, web.said);
    assert!(!everything.contains(KEY));
    assert!(!state.to_string().contains(dir.to_str().unwrap()));

    let old_token = web.token.clone();
    let rest = web.interrupt();
    assert!(
        rest.contains("Model Main used 24 tokens in and 10 out, in 2 calls."),
        "{rest}"
    );
    let web = Web::start(&dir, &[]);
    assert_ne!(web.token, old_token);
    assert_eq!(web.chat("Ann"), ann);
    assert_eq!(web.chat("Bob"), bob);
    web.say("Ann", "again");
    until("ann has another answer", || web.chat("Ann").len() == 4);
    assert_eq!(server.count(), 3);
}

#[test]
fn a_retry_gives_one_message() {
    let dir = folder("web-retry");
    let server = Server::start([chat("yes")]);
    program(&dir, &server, ECHO);
    let web = Web::start(&dir, &["--people", "Ann, Bob"]);
    let ann = web.id("Ann");
    let body = json!({ "person": ann, "client": "client-same", "text": "once" });
    let first = web.post("/api/send", &body).json();
    // At the same time and later.
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| assert_eq!(web.post("/api/send", &body).json(), first));
        }
    });
    until("answered", || web.chat("Ann").len() == 2);
    assert_eq!(web.post("/api/send", &body).json(), first);
    for other in [
        json!({ "person": ann, "client": "client-same", "text": "other" }),
        json!({ "person": web.id("Bob"), "client": "client-same", "text": "once" }),
    ] {
        assert_eq!(web.post("/api/send", &other).status, 409);
    }
    web.say("Ann", "twice");
    until("answered again", || web.chat("Ann").len() == 4);
    assert_eq!(
        web.chat("Ann"),
        [">once", "got once", ">twice", "got twice"]
    );

    for (wrong, status) in [
        (
            json!({ "person": ann, "client": "client-1", "text": " \n" }),
            400,
        ),
        (json!({ "person": ann, "client": "x", "text": "a" }), 400),
        (
            json!({ "person": 99, "client": "client-2", "text": "a" }),
            400,
        ),
        (
            json!({ "person": ann, "client": "client-3", "text": "a".repeat(8001) }),
            400,
        ),
        (json!({ "person": ann }), 400),
    ] {
        assert_eq!(web.post("/api/send", &wrong).status, status, "{wrong}");
    }
}

#[test]
fn names_are_checked() {
    let dir = folder("web-names");
    let server = Server::start([chat("yes")]);
    program(&dir, &server, ECHO);
    let web = Web::start(&dir, &["--people", " Ann ,  Bob   B. "]);
    let names = || -> Vec<String> {
        let state = web.state();
        let people = state["people"].as_array().unwrap().iter();
        people.map(|p| p["name"].as_str().unwrap().into()).collect()
    };
    assert_eq!(names(), ["Ann", "Bob B."]);
    let long = "x".repeat(41);
    for (name, status) in [
        ("", 400),
        (" \t ", 400),
        ("\u{200d}", 400),
        ("a\nb", 400),
        ("a\u{0}", 400),
        ("Ann\u{200b}", 400),
        ("\u{202e}nnA", 400),
        (&long, 400),
        ("Ann", 409),
        (" ANN ", 409),
        ("An\u{200d}n", 409),
        ("bob b.", 409),
    ] {
        let got = web.post("/api/people", &json!({ "name": name }));
        assert_eq!(got.status, status, "{name:?} {}", got.body);
    }
    assert_eq!(names(), ["Ann", "Bob B."]);
    let got = web.post("/api/people", &json!({ "name": "  Zoë \u{1f600} " }));
    assert_eq!(got.status, 200);
    assert_eq!(names()[2], "Zoë \u{1f600}");
    web.say("Zoë \u{1f600}", "hi");
    until("answered", || web.chat("Zoë \u{1f600}").len() == 2);
}

#[test]
fn a_message_to_a_stranger_can_be_read() {
    let dir = folder("web-stranger");
    let server = Server::start([chat("yes")]);
    program(&dir, &server, ECHO);
    let letter = |key: &str, to: &str| SendRequest {
        key: key.into(),
        bytes: json!({ "to": to, "text": "please look" })
            .to_string()
            .into_bytes(),
    };
    {
        let people = webchat::names("Ann").unwrap();
        let chat = WebChat::open(&dir.join("chat.db-chat"), Some(&people), false, None).unwrap();
        assert_eq!(chat.send(&letter("k1", "Kim")), SendResult::Done);
        for impossible in ["", "not\na name", " Kim", "K\u{200b}im"] {
            let result = chat.send(&letter("k2", impossible));
            let failed = matches!(
                result,
                SendResult::Failed {
                    every_attempt: true,
                    ..
                }
            );
            assert!(failed, "{impossible:?} {result:?}");
        }
    }
    let web = Web::start(&dir, &[]);
    assert_eq!(web.state()["people"].as_array().unwrap().len(), 2);
    assert_eq!(web.chat("Kim"), ["please look"]);
    let kim = web.person("Kim");
    assert_eq!((&kim["member"], &kim["unread"]), (&json!(false), &json!(1)));
    let say = json!({ "person": kim["id"], "client": "client-kim", "text": "ok" });
    assert_eq!(web.post("/api/send", &say).status, 400);
    // Adding the name opens the same chat.
    let got = web.post("/api/people", &json!({ "name": "Kim" }));
    assert_eq!(got.json()["id"], kim["id"]);
    assert_eq!(web.person("Kim")["member"], true);
    assert_eq!(web.post("/api/send", &say).status, 200);
    until("answered", || web.chat("Kim").len() == 3);
}

#[test]
fn long_chats_come_in_parts() {
    let dir = folder("web-long");
    let people = webchat::names("Ann").unwrap();
    let chat = WebChat::open(&dir.join("chat"), Some(&people), false, None).unwrap();
    let ann = chat.people().unwrap()[0].id;
    for n in 1..=120 {
        chat.accept(ann, &format!("client-{n}"), &format!("{n}"))
            .unwrap();
    }
    let texts = |p: &webchat::Messages| -> Vec<i64> {
        p.messages.iter().map(|m| m.text.parse().unwrap()).collect()
    };
    let last = chat.before(ann, i64::MAX).unwrap();
    assert_eq!(texts(&last), (71..=120).collect::<Vec<_>>());
    assert!(last.more);
    let first = chat.before(ann, last.messages[0].seq - 49).unwrap();
    assert_eq!(texts(&first), (1..=21).collect::<Vec<_>>());
    assert!(!first.more);
    let next = chat.after(ann, 0).unwrap();
    assert_eq!(texts(&next), (1..=50).collect::<Vec<_>>());
    assert!(next.more);
}

/// The key promise itself, across two runs of the chat.
#[test]
fn one_key_gives_one_message() {
    let dir = folder("web-key");
    let open = || WebChat::open(&dir.join("chat"), None, false, None).unwrap();
    let request = SendRequest {
        key: "k1".into(),
        bytes: br#"{"to":"Alex","text":"hi"}"#.to_vec(),
    };
    for _ in 0..3 {
        let chat = open();
        assert_eq!(chat.send(&request), SendResult::Done);
        assert_eq!(chat.send(&request), SendResult::Done);
        let alex = chat.people().unwrap().remove(0);
        assert_eq!((alex.name.as_str(), alex.unread), ("Alex", 1));
    }
}

#[test]
fn a_goodbye_stays_until_it_is_read() {
    let dir = folder("web-goodbye");
    let server = Server::start([chat("yes")]);
    program(
        &dir,
        &server,
        "
  on Message(m) if m.text == \"bye\" { send(person, \"Goodbye\") forget(person) }
  on Message(m) { send(person, \"hi\") }",
    );
    let web = Web::start(&dir, &["--people", "Ann"]);
    web.say("Ann", "hello");
    until("the first answer", || web.chat("Ann").len() == 2);
    web.say("Ann", "bye");
    until("the rest is gone", || web.chat("Ann") == ["Goodbye"]);
    let person = web.person("Ann");
    let seen = json!({ "person": person["id"], "upto": person["last"]["seq"] });
    web.post("/api/seen", &seen);
    assert!(web.chat("Ann").is_empty());
}
