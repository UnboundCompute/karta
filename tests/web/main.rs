//! The chat page: the real command with `--web`, asked over real connections as the page does.

#[path = "../common/mod.rs"]
mod common;
mod crash;
mod files;
mod flows;
mod groups;
mod hook_records;
mod hooks;
mod page;
mod people;
mod safety;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value as Json, json};

use common::agent;
use common::server::Server;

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
