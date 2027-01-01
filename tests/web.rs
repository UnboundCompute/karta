//! The chat page: the real command with `--web`, asked over real connections as the page does.
//! The last tests kill a process around every save of the chat.

mod common;

use common::fakes::{FakeClock, FakeModel};
use common::server::{Reply, Server, chat, say};
use common::{Hold, NEVER, START, agent, compile, folder, point, times, until, until_grouped};
use karta::adapters::{Chat, SendRequest, SendResult};
use karta::engine::{self, Hook, Options};
use karta::webchat::{self, No, WebChat};
use serde_json::{Value as Json, json};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A running `karta run chat.kr --web`. Killed when dropped.
struct Web {
    child: Child,
    out: BufReader<ChildStdout>,
    /// What it printed up to the address.
    said: String,
    port: u16,
    token: String,
}

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_karta"));
    c.args(args)
        .current_dir(dir)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env("KARTA_TEST_KEY", KEY)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

const KEY: &str = "made-up-key-for-tests-0123456789";

/// Writes `chat.kr`, whose model is the given server.
fn program(dir: &Path, server: &Server, lines: &str) {
    let model = format!(
        "openai_compatible(\"{}/v1\", \"test-model\", key: \"KARTA_TEST_KEY\")",
        server.url()
    );
    let text = agent(lines).replace("claude(\"test-model\")", &model);
    std::fs::write(dir.join("chat.kr"), text).unwrap();
}

const ANSWER: &str = "
  allow send(to, _) if to == person
  forbid send if count(send, in: 1.hour) >= 2
  case Message(m) if m.text.is(\"stop\") { cancel all  handled }
  on Message(m) as reply {
    let answer = think<Text>(Context(role, m.text))?
    send(person, answer)?
  }";

const ECHO: &str = "
  allow send(to, _) if to == person
  case Message(m) { send(person, \"got {m.text}\")  handled }";

struct Got {
    status: u16,
    head: String,
    body: String,
}

impl Got {
    fn json(&self) -> Json {
        serde_json::from_str(&self.body).unwrap()
    }
}

/// Sends exactly these bytes and reads the answer. `None` if there is none.
fn raw(port: u16, bytes: &[u8]) -> Option<Got> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    // It may be refused before everything is written.
    let _ = s.write_all(bytes);
    let mut all = Vec::new();
    let _ = s.read_to_end(&mut all);
    let all = String::from_utf8(all).unwrap();
    let (head, body) = all.split_once("\r\n\r\n")?;
    let status = head.split(' ').nth(1)?.parse().ok()?;
    Some(Got {
        status,
        head: head.to_lowercase(),
        body: body.into(),
    })
}

fn request(port: u16, line: &str, headers: &[(&str, &str)], body: &str) -> Option<Got> {
    let mut text = format!("{line} HTTP/1.1\r\n");
    for (name, value) in headers {
        text += &format!("{name}: {value}\r\n");
    }
    if !body.is_empty() {
        text += &format!("Content-Length: {}\r\n", body.len());
    }
    raw(port, format!("{text}\r\n{body}").as_bytes())
}

impl Web {
    fn start(dir: &Path, more: &[&str]) -> Web {
        let mut args = vec!["run", "chat.kr", "--web", "--port", "0"];
        args.extend(more);
        let mut child = command(dir, &args).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let (mut said, mut port) = (String::new(), None);
        while port.is_none() {
            let mut line = String::new();
            if out.read_line(&mut line).unwrap() == 0 {
                let mut err = String::new();
                child.stderr.take().unwrap().read_to_string(&mut err).ok();
                panic!("it did not start: {said} {err}");
            }
            said += &line;
            port = line
                .strip_prefix("Open http://127.0.0.1:")
                .and_then(|l| l.split('/').next()?.parse().ok());
        }
        let mut web = Web {
            child,
            out,
            said,
            port: port.unwrap(),
            token: String::new(),
        };
        let page = web.plain("/").body;
        let (_, rest) = page.split_once("name=\"karta-token\" content=\"").unwrap();
        web.token = rest.split('"').next().unwrap().into();
        assert_eq!(web.token.len(), 64);
        web
    }

    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    fn plain(&self, path: &str) -> Got {
        let line = format!("GET {path}");
        request(self.port, &line, &[("Host", &self.host())], "").unwrap()
    }

    fn try_post(&self, path: &str, body: &Json) -> Option<Got> {
        let host = self.host();
        let origin = format!("http://{host}");
        let headers = [
            ("Host", host.as_str()),
            ("Origin", &origin),
            ("X-Karta-Token", &self.token),
            ("Content-Type", "application/json"),
        ];
        request(
            self.port,
            &format!("POST {path}"),
            &headers,
            &body.to_string(),
        )
    }

    fn post(&self, path: &str, body: &Json) -> Got {
        self.try_post(path, body).unwrap()
    }

    fn get(&self, path: &str) -> Json {
        let host = self.host();
        let headers = [("Host", host.as_str()), ("X-Karta-Token", &self.token)];
        let got = request(self.port, &format!("GET {path}"), &headers, "").unwrap();
        assert_eq!(got.status, 200, "{}", got.body);
        got.json()
    }

    fn state(&self) -> Json {
        self.get("/api/state")
    }

    fn person(&self, name: &str) -> Json {
        let state = self.state();
        let mut people = state["people"].as_array().unwrap().iter();
        people.find(|p| p["name"] == name).unwrap().clone()
    }

    fn id(&self, name: &str) -> i64 {
        self.person(name)["id"].as_i64().unwrap()
    }

    fn say(&self, name: &str, text: &str) -> i64 {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let client = format!("client-{}", COUNT.fetch_add(1, Ordering::SeqCst));
        let body = json!({ "person": self.id(name), "client": client, "text": text });
        let got = self.post("/api/send", &body);
        assert_eq!(got.status, 200, "{}", got.body);
        got.json()["seq"].as_i64().unwrap()
    }

    /// The chat of a person, with `>` before what they typed.
    fn chat(&self, name: &str) -> Vec<String> {
        let page = self.get(&format!("/api/messages?person={}", self.id(name)));
        let all = page["messages"].as_array().unwrap().iter();
        all.map(|m| {
            let mark = if m["mine"] == true { ">" } else { "" };
            format!("{mark}{}", m["text"].as_str().unwrap())
        })
        .collect()
    }

    fn reports(&self, notes: bool) -> Vec<String> {
        let state = self.state();
        let all = state["reports"].as_array().unwrap().iter();
        all.filter(|r| r["note"] == notes)
            .map(|r| r["text"].as_str().unwrap().to_string())
            .collect()
    }

    /// Ctrl-C. Gives the rest of the output.
    fn interrupt(mut self) -> String {
        let pid = self.child.id().to_string();
        let sent = Command::new("kill").args(["-INT", &pid]).status().unwrap();
        assert!(sent.success());
        let mut rest = String::new();
        self.out.read_to_string(&mut rest).unwrap();
        assert!(self.child.wait().unwrap().success(), "{rest}");
        rest
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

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

/// Several people type at the same moment, while the file is held by one of them.
fn typed_together(chat: &WebChat, hold: &Hold, first: &'static str) -> Vec<Result<i64, No>> {
    let ids = chat.people().unwrap();
    hold.at(first);
    std::thread::scope(|s| {
        let one = s.spawn(|| chat.accept(ids[0].id, "client-first", "first"));
        hold.wait();
        let type_it = |i: usize| {
            // Every third one uses the ID of another message, and is refused.
            let client = match i % 3 {
                0 => "client-first".into(),
                _ => format!("client-{i}"),
            };
            chat.accept(ids[i % ids.len()].id, &client, &format!("text {i}"))
        };
        let rest: Vec<_> = (1..10).map(|i| s.spawn(move || type_it(i))).collect();
        std::thread::sleep(Duration::from_millis(50));
        hold.at("before saving a group of the chat");
        hold.go();
        hold.wait();
        // Nothing of the open group can be seen, and nobody was told.
        let seen = |p: &webchat::Person| chat.after(p.id, 0).unwrap().messages.len();
        let seen: usize = ids.iter().map(seen).sum();
        let done = rest.iter().filter(|t| t.is_finished()).count();
        assert!(done <= seen, "{done} were told, {seen} are saved");
        hold.go();
        let all = std::iter::once(one).chain(rest);
        all.map(|t| t.join().unwrap()).collect()
    })
}

#[test]
fn a_refused_write_undoes_only_itself() {
    until_grouped(|| {
        let hold = Arc::new(Hold::default());
        let file = folder("web-group").join("chat");
        let chat = WebChat::open(&file, None, false, Some(hold.hook())).unwrap();
        // All others wait until the first one is saved, and then share a group.
        let results = typed_together(&chat, &hold, "after saving a group of the chat");
        for (i, r) in results.iter().enumerate() {
            match i {
                3 | 6 | 9 => assert!(matches!(r, Err(No::Clash(_))), "{i}"),
                _ => assert!(r.is_ok(), "{i}"),
            }
        }
        let people = chat.people().unwrap();
        let all = people.iter().map(|p| chat.after(p.id, 0).unwrap());
        assert_eq!(all.flat_map(|m| m.messages).count(), 7);
        let groups = hold.groups();
        groups.iter().any(|g| times(g, "a typed message") > 3)
    });
}

#[test]
fn a_group_of_the_chat_that_is_never_saved_is_confirmed_to_nobody() {
    let broken = AtomicBool::new(false);
    let hook: Hook = Arc::new(move |what| {
        if what == "before saving a group of the chat" && !broken.swap(true, Ordering::SeqCst) {
            // So that the others are waiting by then.
            std::thread::sleep(Duration::from_millis(50));
            panic!("on purpose");
        }
    });
    let file = folder("web-group-lost").join("chat");
    let chat = WebChat::open(&file, None, false, Some(hook)).unwrap();
    let id = chat.people().unwrap()[0].id;
    let told: Vec<bool> = std::thread::scope(|s| {
        let chat = &chat;
        let type_it = |i| move || chat.accept(id, &format!("client-{i}"), "hi").is_ok();
        let all: Vec<_> = (0..8).map(|i| s.spawn(type_it(i))).collect();
        all.into_iter().map(|t| t.join().unwrap_or(false)).collect()
    });
    assert!(told.contains(&false));
    let saved = chat.after(id, 0).unwrap().messages;
    for (i, told) in told.into_iter().enumerate() {
        let client = Some(format!("client-{i}"));
        assert_eq!(saved.iter().any(|m| m.client == client), told, "{i}");
    }
}

// Crashes

const FOLDER: &str = "KARTA_WEB_FOLDER";
const POINT: &str = "KARTA_WEB_POINT";
const SCRIPT: [(&str, &str); 5] = [
    ("Ann", "one"),
    ("Bob", "two"),
    ("Ann", "three"),
    ("Ann", "four"),
    ("Bob", "five"),
];

/// Not a test of its own: the process that gets killed. Does nothing in a normal run.
#[test]
fn child() {
    let Ok(dir) = std::env::var(FOLDER) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let (die_at, kind) = point(&std::env::var(POINT).unwrap());
    // The lock is kept while dying, so no other thread gets past its own next point.
    let count = Mutex::new(0);
    let hook: Hook = Arc::new(move |what| {
        let mut n = count.lock().unwrap();
        println!("\nPOINT {what}");
        if kind.as_ref().is_some_and(|k| k != what) {
            return;
        }
        *n += 1;
        if *n == die_at {
            println!("\nDIE");
            loop {
                std::thread::park();
            }
        }
    });
    let people = webchat::names("Ann, Bob").unwrap();
    let file = dir.join("state.db-chat");
    let chat = WebChat::open(&file, Some(&people), false, Some(hook.clone())).unwrap();
    let chat = Arc::new(chat);
    let options = Options {
        chat: chat.clone(),
        model: Arc::new(FakeModel::default()),
        clock: Arc::new(FakeClock::new(START)),
        full_sync: false,
        hook: Some(hook),
    };
    let handle = engine::start(&dir.join("state.db"), compile(&agent(ECHO)), options).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| chat.hand_over(&handle).unwrap());
        let ids = chat.people().unwrap();
        // The page sends again whatever was not confirmed, so from the start here.
        for (i, (who, text)) in SCRIPT.iter().enumerate() {
            let id = ids.iter().find(|p| p.name == *who).unwrap().id;
            chat.accept(id, &format!("client-{i}"), text).unwrap();
            println!("\nACCEPTED {i}");
        }
        let answers = || {
            let all = ids.iter().map(|p| chat.after(p.id, 0).unwrap());
            all.flat_map(|p| p.messages).filter(|m| !m.mine).count()
        };
        until("all answers", || answers() == SCRIPT.len());
        handle.idle().unwrap();
        chat.close();
    });
    handle.stop().unwrap();
    println!("\nFINISHED");
}

/// Runs the child until it finishes or dies. Gives the points it passed, and if it died.
fn run(dir: &Path, die_at: &str) -> (Vec<String>, bool) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture", "--test-threads=1"])
        .env(FOLDER, dir)
        .env(POINT, die_at)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut points, mut accepted, mut end) = (Vec::new(), BTreeSet::new(), None);
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        if let Some(what) = line.strip_prefix("POINT ") {
            points.push(what.to_string());
        } else if let Some(i) = line.strip_prefix("ACCEPTED ") {
            accepted.insert(i.parse::<usize>().unwrap());
        } else if line == "DIE" {
            child.kill().unwrap();
            end = Some(true);
            break;
        } else if line == "FINISHED" {
            end = Some(false);
        }
    }
    child.wait().unwrap();
    // Whatever the page was told is there, whenever the process dies.
    if !accepted.is_empty() {
        let typed = column(dir, "-chat", "SELECT text FROM messages WHERE mine");
        for i in accepted {
            assert!(typed.contains(&SCRIPT[i].1.to_string()), "{i} {typed:?}");
        }
    }
    (points, end.expect("the child neither finished nor died"))
}

fn column(dir: &Path, file: &str, sql: &str) -> Vec<String> {
    let conn = karta::store::read_only(&dir.join(format!("state.db{file}"))).unwrap();
    let mut stmt = conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

fn check(dir: &Path, about: &str) {
    for name in ["Ann", "Bob"] {
        let sql = |mine: &str| {
            format!(
                "SELECT m.text FROM messages m JOIN people p ON p.id = m.person
                 WHERE p.name = '{name}' AND {mine} ORDER BY seq"
            )
        };
        let mine = SCRIPT.iter().filter(|(n, _)| *n == name);
        let want: Vec<String> = mine.map(|(_, t)| (*t).into()).collect();
        assert_eq!(column(dir, "-chat", &sql("mine")), want, "{about}");
        // An answer whose sending was cut off is sent again a second later, and the next one
        // does not wait for it. So after a kill only the number of answers is certain.
        let mut want: Vec<String> = want.iter().map(|t| format!("got {t}")).collect();
        let mut got = column(dir, "-chat", &sql("NOT mine"));
        want.sort();
        got.sort();
        assert_eq!(got, want, "{about}");
    }
    let open = "SELECT text FROM messages WHERE NOT taken";
    assert!(column(dir, "-chat", open).is_empty(), "{about}");
    let states = column(dir, "", "SELECT stage || outcome FROM events");
    assert_eq!(states, ["donehandled"; 5], "{about}");
}

#[test]
fn killed_at_every_point_of_the_chat() {
    let dir = folder("web-crash-none");
    let (points, died) = run(&dir, NEVER);
    assert!(!died);
    check(&dir, "no crash");
    let all: BTreeSet<String> = points.into_iter().collect();
    for kind in [
        "before saving a typed message",
        "after saving a typed message",
        "before handing over",
        "after handing over",
        "before saving that it was taken",
        "after saving that it was taken",
        "before saving a delivery",
        "after saving a delivery",
        "before saving a group of the chat",
        "after saving a group of the chat",
        "before sending",
        "after sending",
    ] {
        assert!(all.contains(kind), "no point {kind}");
    }
    let next = AtomicUsize::new(1);
    let seen = Mutex::new((0, BTreeSet::new()));
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::SeqCst);
                    let dir = folder("web-crash");
                    // First every kind by its name, because which writes share a group is not
                    // the same in every run. Then one point after another.
                    let name = all.iter().nth(n - 1).map(|kind| format!("1 {kind}"));
                    let count = n.saturating_sub(all.len()).to_string();
                    let (points, died) = run(&dir, &name.unwrap_or(count));
                    if !died {
                        return;
                    }
                    let last = points.last().unwrap().clone();
                    // Once more in the middle of putting things right.
                    run(&dir, &(1 + n % 11).to_string());
                    run(&dir, NEVER);
                    check(&dir, &format!("point {n}, {last}"));
                    std::fs::remove_dir_all(&dir).unwrap();
                    let mut seen = seen.lock().unwrap();
                    seen.0 += 1;
                    seen.1.insert(last);
                }
            });
        }
    });
    let (n, died) = seen.into_inner().unwrap();
    println!("killed at {n} points of {} kinds", died.len());
    let missed: Vec<_> = all.difference(&died).collect();
    assert!(missed.is_empty(), "never died at {missed:?}");
}

#[test]
fn the_real_command_survives_kills_at_any_moment() {
    let dir = folder("web-kill");
    let server = Server::start([chat("yes")]);
    program(&dir, &server, ECHO);
    let rounds = 15;
    let mut sent = 0;
    for round in 0..rounds {
        let mut web = Web::start(&dir, &["--people", "Ann"]);
        let ann = web.id("Ann");
        let pid = web.child.id().to_string();
        let killer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(7 * round));
            Command::new("kill").args(["-KILL", &pid]).status().unwrap();
        });
        // As the page does: the next one only after this one was confirmed.
        loop {
            let body = json!({ "person": ann, "client": format!("client-{sent}"), "text": format!("m{sent}") });
            match web.try_post("/api/send", &body) {
                Some(got) => assert_eq!(got.status, 200, "{}", got.body),
                None => break,
            }
            sent += 1;
        }
        killer.join().unwrap();
        web.child.wait().unwrap();
    }
    let web = Web::start(&dir, &[]);
    let ann = web.id("Ann");
    let body =
        json!({ "person": ann, "client": format!("client-{sent}"), "text": format!("m{sent}") });
    assert_eq!(web.post("/api/send", &body).status, 200);
    println!("{} messages and {rounds} kills", sent + 1);
    let all = || {
        let (mut typed, mut got, mut after) = (Vec::new(), Vec::new(), 0);
        loop {
            let page = web.get(&format!("/api/state?person={ann}&after={after}"));
            for m in page["new"]["messages"].as_array().unwrap() {
                after = m["seq"].as_i64().unwrap();
                let list = if m["mine"] == true {
                    &mut typed
                } else {
                    &mut got
                };
                list.push(m["text"].as_str().unwrap().to_string());
            }
            if page["new"]["more"] == false {
                return (typed, got);
            }
        }
    };
    until("everything is answered", || all().1.len() > sent);
    std::thread::sleep(Duration::from_millis(200));
    let (typed, mut got) = all();
    let want: Vec<String> = (0..=sent).map(|n| format!("m{n}")).collect();
    assert_eq!(typed, want);
    let mut want: Vec<String> = want.iter().map(|m| format!("got {m}")).collect();
    want.sort();
    got.sort();
    assert_eq!(got, want);
}
