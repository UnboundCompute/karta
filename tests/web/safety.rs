//! Requests from other sites, broken ones and harmful text.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::json;

use super::{ECHO, Web, program, raw, request};
use crate::common::server::{Server, chat};
use crate::common::{folder, until};

#[test]
fn other_websites_are_refused() {
    let dir = folder("web-safe");
    let server = Server::start([chat("yes")]);
    program(&dir, &server, ECHO);
    let web = Web::start(&dir, &["--people", "Ann"]);
    let (port, host) = (web.port, web.host());
    let origin = format!("http://{host}");
    let json_type = ("Content-Type", "application/json");
    let body = json!({ "name": "Eve" }).to_string();
    let token = ("X-Karta-Token", web.token.as_str());
    let status = |line: &str, headers: &[(&str, &str)], body: &str| {
        let got = request(port, line, headers, body).unwrap();
        assert!(!got.head.contains("access-control"), "{}", got.head);
        if got.status != 200 {
            assert!(!got.body.contains(&web.token) && !got.body.contains("Ann"));
        }
        got.status
    };
    let right = ("Host", host.as_str());
    let state = "GET /api/state";
    let add = "POST /api/people";

    // A name that somebody points at this machine.
    for wrong in [
        "evil.example",
        &format!("evil.example:{port}"),
        "127.0.0.1:1",
        "",
    ] {
        for line in ["GET /", "GET /app.js", state] {
            assert_eq!(status(line, &[("Host", wrong), token], ""), 403, "{wrong}");
        }
    }
    assert_eq!(status(state, &[token], ""), 403);
    assert_eq!(status(state, &[right, right, token], ""), 400);
    // Another page in the same browser, also one from another port here.
    for wrong in [
        "http://evil.example",
        "null",
        "http://127.0.0.1:1",
        &format!("https://{host}"),
    ] {
        let headers = [right, ("Origin", wrong), token, json_type];
        assert_eq!(status(state, &headers, ""), 403);
        assert_eq!(status(add, &headers, &body), 403);
    }
    assert_eq!(status(add, &[right, token, json_type], &body), 403);
    // No token, or a wrong one.
    let good = ("Origin", origin.as_str());
    let other = "0".repeat(64);
    for wrong in [
        vec![],
        vec![("X-Karta-Token", "")],
        vec![("X-Karta-Token", other.as_str())],
    ] {
        let with = |more: &[(&'static str, &str)]| -> u16 {
            let mut headers: Vec<(&str, &str)> = vec![right, good, json_type];
            headers.extend(more.iter().copied());
            headers.extend(wrong.iter().copied());
            let get = status(state, &headers, "");
            assert_eq!(status("GET /api/messages?person=1", &headers, ""), get);
            assert_eq!(status("POST /api/send", &headers, &body), get);
            assert_eq!(status("POST /api/seen", &headers, &body), get);
            assert_eq!(status(add, &headers, &body), get);
            get
        };
        assert_eq!(with(&[]), 403);
    }
    // What a form can send.
    let form = ("Content-Type", "text/plain");
    assert_eq!(status(add, &[right, good, token, form], &body), 415);
    assert_eq!(status("OPTIONS /api/people", &[right, good], ""), 403);
    assert_eq!(status("GET /api/people", &[right, good, token], ""), 405);
    assert_eq!(status("GET /../Cargo.toml", &[right], ""), 404);
    // Nobody was added by any of this, and with everything right it works.
    assert_eq!(web.state()["people"].as_array().unwrap().len(), 1);
    assert_eq!(status(add, &[right, good, token, json_type], &body), 200);

    for path in ["/", "/app.js", "/app.css", "/icon.svg", "/nothing"] {
        let head = web.plain(path).head;
        for line in [
            "content-security-policy: default-src 'none'; script-src 'self';",
            "frame-ancestors 'none'",
            "x-content-type-options: nosniff",
            "x-frame-options: deny",
            "cross-origin-resource-policy: same-origin",
            "cache-control: no-store",
        ] {
            assert!(head.contains(line), "{path} {line}: {head}");
        }
        assert!(!head.contains("unsafe"), "{head}");
    }
    // Nothing in the page comes from elsewhere or stands in line.
    let page = web.plain("/").body;
    assert!(!page.contains("://") && !page.contains("style="));
    assert!(!page.contains(" onclick") && !page.contains(" onload"));
    assert_eq!(page.matches("<script").count(), 1);
    assert!(!web.plain("/app.css").body.contains("url("));

    // It can only be reached from this machine.
    let list = Command::new("lsof")
        .args(["-nP", "-a", "-p", &web.child.id().to_string(), "-iTCP"])
        .output();
    if let Ok(list) = list {
        let list = String::from_utf8(list.stdout).unwrap();
        for line in list.lines().filter(|l| l.contains("LISTEN")) {
            assert!(line.contains("127.0.0.1:"), "{line}");
        }
    }
}

#[test]
fn html_stays_text() {
    let dir = folder("web-html");
    let server = Server::start([chat("yes")]);
    program(&dir, &server, ECHO);
    let web = Web::start(&dir, &["--people", "Ann"]);
    let name = "<img src=x onerror=a>";
    let text = "<script>alert(1)</script>\n&amp; \"quoted\"";
    assert_eq!(
        web.post("/api/people", &json!({ "name": name })).status,
        200
    );
    web.say(name, text);
    until("answered", || web.chat(name).len() == 2);
    assert_eq!(web.chat(name), [format!(">{text}"), format!("got {text}")]);
    let host = web.host();
    let headers = [("Host", host.as_str()), ("X-Karta-Token", &web.token)];
    let got = request(web.port, "GET /api/state", &headers, "").unwrap();
    assert!(got.head.contains("content-type: application/json"));
    // The script has no way to turn text into HTML.
    let script = web.plain("/app.js").body;
    for way in [
        "innerHTML",
        "outerHTML",
        "insertAdjacent",
        "document.write",
        "eval(",
        "DOMParser",
    ] {
        assert!(!script.contains(way), "{way}");
    }
}

#[test]
fn big_slow_and_broken_requests_hurt_nobody() {
    let dir = folder("web-slow");
    let server = Server::start([chat("yes")]);
    program(&dir, &server, ECHO);
    let web = Web::start(&dir, &["--people", "Ann"]);
    let host = web.host();
    let status = |text: String| raw(web.port, text.as_bytes()).map(|g| g.status);
    let get = format!("GET / HTTP/1.1\r\nHost: {host}\r\n");
    assert_eq!(
        status(format!("{get}X: {}\r\n\r\n", "a".repeat(20_000))),
        Some(431)
    );
    assert_eq!(
        status(format!("{get}{}\r\n", "X: a\r\n".repeat(80))),
        Some(431)
    );
    assert_eq!(
        status(format!("{get}Content-Length: 70000\r\n\r\n")),
        Some(413)
    );
    let huge = format!("{get}Content-Length: 999999999999999999999999\r\n\r\n");
    assert_eq!(status(huge), Some(413));
    assert_eq!(
        status(format!("{get}Content-Length: +1\r\n\r\na")),
        Some(400)
    );
    let chunked = format!("{get}Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n");
    assert_eq!(status(chunked), Some(411));
    assert_eq!(status("\u{1}\u{2}\r\n\r\n".into()), Some(400));

    // One that sends a letter now and then is cut off after a fixed time all the same.
    let mut drip = TcpStream::connect(("127.0.0.1", web.port)).unwrap();
    drip.write_all(get.as_bytes()).unwrap();
    let mut reader = drip.try_clone().unwrap();
    let since = Instant::now();
    let slow = std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = reader.read_to_end(&mut all);
        (since.elapsed(), String::from_utf8(all).unwrap())
    });
    while !slow.is_finished() {
        let _ = drip.write_all(b"X");
        std::thread::sleep(Duration::from_millis(100));
    }
    let (took, answer) = slow.join().unwrap();
    assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
    assert!(
        took > Duration::from_secs(4) && took < Duration::from_secs(8),
        "{took:?}"
    );

    // Many that say nothing. Others are served at once.
    let silent: Vec<TcpStream> = (0..150)
        .map(|_| TcpStream::connect(("127.0.0.1", web.port)).unwrap())
        .collect();
    let since = Instant::now();
    web.say("Ann", "still there?");
    until("answered", || web.chat("Ann").len() == 2);
    assert!(
        since.elapsed() < Duration::from_secs(3),
        "{:?}",
        since.elapsed()
    );
    drop(silent);
}
