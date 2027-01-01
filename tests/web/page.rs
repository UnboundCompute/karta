//! What the page says about the agents, and the options of the command.

use std::net::TcpListener;
use std::time::{Duration, Instant};

use serde_json::json;

use super::{ANSWER, ECHO, KEY, Web, command, program};
use crate::common::server::{Reply, Server, chat, say};
use crate::common::{folder, until};

#[test]
fn stop_works_while_the_model_hangs_and_ctrl_c_too() {
    let dir = folder("web-hang");
    let server = Server::start([Reply::Hang]);
    program(&dir, &server, ANSWER);
    let web = Web::start(&dir, &["--people", "Ann, Bob"]);
    web.say("Ann", "hello");
    until("asked", || server.count() == 1);
    assert_eq!(web.person("Ann")["thinking"], true);
    assert_eq!(web.person("Bob")["thinking"], false);
    web.say("Ann", "stop");
    until("it stopped", || web.person("Ann")["thinking"] == false);
    assert_eq!(web.chat("Ann"), [">hello", ">stop"]);
    web.say("Bob", "hello");
    until("asked for bob", || server.count() == 2);
    let since = Instant::now();
    let rest = web.interrupt();
    assert!(since.elapsed() < Duration::from_secs(5));
    assert!(rest.contains("No AI tokens were counted."), "{rest}");
}

#[test]
fn the_reports_say_why_no_answer_came() {
    let dir = folder("web-reports");
    let error = json!({ "error": { "message": KEY } });
    let server = Server::start([chat("yes"), chat("yes"), chat("yes"), say(401, error)]);
    program(&dir, &server, ANSWER);
    let web = Web::start(&dir, &["--people", "Ann"]);
    for n in 1..=2 {
        web.say("Ann", "hello");
        until("answered", || web.chat("Ann").len() == 2 * n);
    }
    assert_eq!(web.reports(false), [""; 0]);
    web.say("Ann", "one too many");
    until("the limit is reported", || {
        web.reports(false)
            .iter()
            .any(|r| r.contains("a limit is reached"))
    });
    web.say("Ann", "now it fails");
    until("the error is reported", || {
        web.reports(false).iter().any(|r| r.contains("401"))
    });
    assert!(
        web.reports(true).iter().any(|r| r.contains("An AI call")),
        "{:?}",
        web.reports(true)
    );
    assert_eq!(web.chat("Ann").len(), 6);
    assert!(!web.state().to_string().contains(KEY));
    drop(web);

    // A message that nothing in the program takes, and one that no agent takes.
    let silent = "  on Message(m) if m.text == \"x\" {}";
    let nobody = "if m.from == person and m.text == \"x\"";
    for (route, why) in [
        (
            "if m.from == person",
            "Nothing took the event \"is anybody there? &lt;\"",
        ),
        (
            nobody,
            "No agent has taken \"is anybody there? &lt;\" from Ann yet",
        ),
    ] {
        let dir = folder("web-silence");
        program(&dir, &server, silent);
        let path = dir.join("chat.kr");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("if m.from == person", route)).unwrap();
        let web = Web::start(&dir, &["--people", "Ann"]);
        web.say("Ann", "is anybody there? &lt;");
        until("the silence is explained", || {
            web.reports(false).iter().any(|r| r == why)
        });
    }
}

#[test]
fn wrong_options_change_nothing() {
    let dir = folder("web-options");
    let server = Server::start([chat("yes")]);
    program(&dir, &server, ECHO);
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    for (args, why) in [
        (
            &["--web", "--port", &port][..],
            "is taken by another program",
        ),
        (&["--web", "--port", "70000"], "--port must be"),
        (&["--web", "--port"], "needs a value"),
        (&["--web", "--port", "0", "--port", "0"], "twice"),
        (&["--web", "--web"], "Usage"),
        (&["--web", "--people", "Ann, ann"], "named twice"),
        (&["--web", "--people", "Ann,,Bob"], "cannot be empty"),
        (&["--web", "--people", "Ann\u{1b}"], "control characters"),
        (&["--port", "0"], "only work together with --web"),
        (&["--people", "Ann"], "only work together with --web"),
        (&["--web", "--host", "0.0.0.0"], "Usage"),
    ] {
        let mut all = vec!["run", "chat.kr"];
        all.extend(args);
        let out = command(&dir, &all).output().unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(!out.status.success() && err.contains(why), "{args:?} {err}");
    }
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    assert_eq!(files.len(), 1, "{files:?}");

    // Without names there are two samples, and the file can be chosen.
    let web = Web::start(&dir, &["--db", "other.db"]);
    assert_eq!(web.state()["people"].as_array().unwrap().len(), 2);
    assert!(dir.join("other.db").is_file() && dir.join("other.db-chat").is_file());
}
