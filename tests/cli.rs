//! The real `karta` command, with its real console and database file.

mod common;

use common::server::{Reply, Server, chat, say};
use common::{folder, until};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Made up. The program below names the variable.
const KEY: &str = "made-up-key-for-tests-0123456789";
const VARIABLE: &str = "KARTA_TEST_KEY";

/// Starts the command in a folder. It gets no key unless a test gives one.
fn start(dir: &Path, args: &[&str], keys: &[(&str, &str)]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_karta"))
        .args(args)
        .current_dir(dir)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove(VARIABLE)
        // Nobody listens there. A proxy from the environment must not be used.
        .env("ALL_PROXY", "http://127.0.0.1:1")
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("http_proxy", "http://127.0.0.1:1")
        .envs(keys.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// Waits for the end. Gives the output, the errors, and if the command was happy.
fn finish(child: Child) -> (String, String, bool) {
    let out = child.wait_with_output().unwrap();
    let text = |b| String::from_utf8(b).unwrap();
    (text(out.stdout), text(out.stderr), out.status.success())
}

fn karta_with(
    dir: &Path,
    args: &[&str],
    keys: &[(&str, &str)],
    input: &str,
) -> (String, String, bool) {
    let mut child = start(dir, args, keys);
    // The command may end without reading its input.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    finish(child)
}

fn karta(dir: &Path, args: &[&str], input: &str) -> (String, String, bool) {
    karta_with(dir, args, &[], input)
}

/// Puts the example into the folder, with its model on the given server.
fn example_at(dir: &Path, server: &Server, more: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::copy(
        root.join("prompts/helper.txt"),
        dir.join("prompts/helper.txt"),
    )
    .unwrap();
    let text = std::fs::read_to_string(root.join("helper.kr")).unwrap();
    let line = "model Main = claude(\"claude-opus-5-6\")";
    assert!(text.contains(line));
    let new = format!(
        "model Main = openai_compatible(\"{}/v1\", \"test-model\"{more})",
        server.url()
    );
    std::fs::write(dir.join("helper.kr"), text.replace(line, &new)).unwrap();
}

/// Is the text in any file of the folder?
fn on_disk(dir: &Path, text: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|f| {
        let path = f.unwrap().path();
        if path.is_dir() {
            return on_disk(&path, text);
        }
        let bytes = std::fs::read(path).unwrap();
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    })
}

fn example() -> String {
    format!("{}/examples/helper.kr", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn the_example_runs_and_stops_and_keeps_its_file_here() {
    let dir = folder("cli");
    let server = Server::start([chat("I hear you.")]);
    example_at(&dir, &server, "");
    let file = "helper.kr";
    let (out, err, ok) = karta(&dir, &["run", file], "hello\n");
    assert!(ok, "{err}");
    let host = server.url().replace("http://", "");
    let line = format!("Model Main: test-model. Messages are sent to {host}, with no key.");
    assert!(out.contains(&line), "{out}");
    assert!(out.contains("[to you] I hear you."), "{out}");
    assert!(
        out.contains("Model Main used 12 tokens in and 5 out, in 1 call."),
        "{out}"
    );
    let asked = server.requests().remove(0).body;
    assert_eq!(asked["messages"][1]["content"], "Person: hello");
    assert!(dir.join("helper.db").is_file());

    let (out, _, ok) = karta(&dir, &["run", file], "stop\n");
    assert!(ok);
    assert!(!out.contains("[to you]"), "{out}");
    assert!(out.contains("No AI tokens were counted."), "{out}");

    // The limit of the program holds across runs: one place was used before.
    let many = "hello\n".repeat(25);
    let (out, _, ok) = karta(&dir, &["run", file], &many);
    assert!(ok);
    assert_eq!(out.matches("[to you]").count(), 19, "{out}");
    assert!(out.contains("6 new in the report queue"), "{out}");
    let (out, _, ok) = karta(&dir, &["reports", "--db", "helper.db"], "");
    assert!(ok);
    assert_eq!(
        out.matches("was blocked: a limit is reached until 2")
            .count(),
        6,
        "{out}"
    );
}

#[test]
fn text_cannot_control_the_terminal() {
    let dir = folder("cli-clean");
    let program = common::agent(
        "  allow send(to, _) if to == person
  case Message(m) { send(person, m.text)  report(m.text) }",
    );
    std::fs::write(dir.join("echo.kr"), program).unwrap();
    let evil = "a\u{1b}[31mb\u{7}c\u{8}\u{9b}2Jd\u{202e}e\r\n";
    let (out, _, ok) = karta_with(
        &dir,
        &["run", "echo.kr", "--db", "x.db"],
        &[("ANTHROPIC_API_KEY", KEY)],
        evil,
    );
    assert!(ok);
    let (reports, _, _) = karta(&dir, &["reports", "--db", "x.db"], "");
    for text in [&out, &reports] {
        assert!(text.contains('a') && text.contains('e'), "{text:?}");
        let bad = |c: char| (c.is_control() && c != '\n') || c == '\u{202e}';
        assert!(!text.contains(bad), "{text:?}");
    }
    assert!(!dir.join("echo.db").exists());
}

#[test]
fn check_shows_rules_or_mistakes() {
    let dir = folder("cli-check");
    let (out, _, ok) = karta(&dir, &["check", &example()], "");
    assert!(ok);
    assert!(out.contains("enforced  line 10   allow send(to, _) if to == person"));
    assert!(out.contains("guidance"));

    std::fs::write(dir.join("bad.kr"), "agent A(x: Text) { budget 5 }").unwrap();
    for command in ["check", "run"] {
        let (_, err, ok) = karta(&dir, &[command, "bad.kr"], "");
        assert!(!ok);
        assert!(
            err.contains("bad.kr:1:20") && err.contains("mistakes found"),
            "{err}"
        );
    }
    assert!(!dir.join("bad.db").exists());
}

#[test]
fn a_file_without_an_agent_can_be_checked_but_not_run() {
    let dir = folder("library");
    let text = "fn twice(n: Int) -> Int { return n * 2 }\n";
    std::fs::write(dir.join("numbers.kr"), text).unwrap();
    // The settings are for the program that uses it.
    std::fs::write(
        dir.join("config.yaml"),
        "agents: { Shop: { model: Main } }\n",
    )
    .unwrap();
    let (out, err, ok) = karta(&dir, &["check", "numbers.kr"], "");
    assert!(ok, "{err}");
    assert!(out.contains("It has no agent"), "{out}");
    let (_, err, ok) = karta(&dir, &["run", "numbers.kr"], "");
    assert!(!ok && err.contains("has no agent"), "{err}");
}

#[test]
fn wrong_use_gives_a_plain_message() {
    let dir = folder("cli-use");
    std::fs::write(
        dir.join("no.db"),
        "this is not a database, but it is long enough",
    )
    .unwrap();
    for args in [
        &["check", "none.kr"][..],
        &["reports", "--db", "none.db"],
        &["reports", "--db", "no.db"],
        &["run", &example(), "--db", "no.db"],
        &["fly"],
        &[],
    ] {
        let (_, err, ok) = karta(&dir, args, "");
        assert!(
            !ok && !err.is_empty() && !err.contains("panicked"),
            "{args:?} {err}"
        );
    }
    assert!(!dir.join("none.db").exists());
}

#[test]
fn a_missing_key_stops_the_start() {
    let dir = folder("cli-key");
    let (out, err, ok) = karta(&dir, &["run", &example()], "hello\n");
    assert!(!ok);
    assert!(err.contains("ANTHROPIC_API_KEY is not set"), "{err}");
    assert!(!out.contains("Type a message"), "{out}");
    for bad in ["", "two words"] {
        let keys = [("ANTHROPIC_API_KEY", bad)];
        let (_, err, ok) = karta_with(&dir, &["run", &example()], &keys, "hello\n");
        assert!(!ok && !err.contains("two words"), "{err}");
    }
    assert!(!dir.join("helper.db").exists());
    // With a key it starts, and says where messages go. None is written, so none is sent.
    let keys = [("ANTHROPIC_API_KEY", KEY)];
    let (out, err, ok) = karta_with(&dir, &["run", &example()], &keys, "");
    assert!(ok, "{err}");
    assert!(
        out.contains("claude-opus-5-6. Messages are sent to api.anthropic.com, with the key in ANTHROPIC_API_KEY."),
        "{out}"
    );
    assert!(!out.contains(KEY) && !on_disk(&dir, KEY));
    // A key for one service is not taken for another.
    let text = std::fs::read_to_string(example()).unwrap();
    let text = text.replace("claude(\"claude-opus-5-6\")", "openai(\"gpt-6-luna\")");
    example_at(&dir, &Server::start([]), "");
    std::fs::write(dir.join("helper.kr"), text).unwrap();
    let (_, err, ok) = karta_with(&dir, &["run", "helper.kr"], &keys, "");
    assert!(!ok && err.contains("OPENAI_API_KEY is not set"), "{err}");
    let keys = [("OPENAI_API_KEY", KEY)];
    let (out, err, ok) = karta_with(&dir, &["run", "helper.kr"], &keys, "");
    assert!(ok, "{err}");
    assert!(
        out.contains("sent to api.openai.com, with the key in OPENAI_API_KEY."),
        "{out}"
    );
}

#[test]
fn a_key_never_leaves_the_request() {
    let dir = folder("cli-leak");
    let error = json!({ "error": { "type": KEY, "code": KEY, "message": KEY } });
    let server = Server::start([
        say(401, error.clone()),
        say(500, error),
        Reply::Say(
            302,
            format!("location: http://127.0.0.1:1/{KEY}\r\n"),
            KEY.into(),
        ),
        Reply::Raw(format!("{KEY}\r\n\r\n").into_bytes()),
        chat(&format!("Your key is {KEY}")),
    ]);
    example_at(&dir, &server, &format!(", key: \"{VARIABLE}\""));
    let mut child = start(&dir, &["run", "helper.kr"], &[(VARIABLE, KEY)]);
    let mut input = child.stdin.take().unwrap();
    // One after the other: a new message would cancel the answer to the one before.
    for (text, seen) in [("one", 1), ("two", 3), ("three", 4), ("four", 5)] {
        writeln!(input, "{text}").unwrap();
        until("asked", || server.count() == seen);
        std::thread::sleep(Duration::from_millis(300));
    }
    drop(input);
    let (out, err, ok) = finish(child);
    assert!(ok, "{err}");
    assert!(out.contains("[to you] Your key is [hidden]"), "{out}");
    let bearer = format!("Bearer {KEY}");
    for r in server.requests() {
        assert_eq!(r.header("authorization"), Some(bearer.as_str()));
    }
    let (reports, _, _) = karta(&dir, &["reports", "--db", "helper.db"], "");
    for what in ["error 401", "another address", "could not be read"] {
        assert!(reports.contains(what), "{reports}");
    }
    for text in [&out, &err, &reports] {
        assert!(!text.contains(KEY), "{text}");
    }
    assert!(on_disk(&dir, VARIABLE), "the search itself does not work");
    assert!(!on_disk(&dir, KEY));
}

#[test]
fn stop_works_while_the_ai_hangs() {
    let dir = folder("cli-hang");
    let server = Server::start([Reply::Hang]);
    example_at(&dir, &server, "");
    let since = Instant::now();
    let mut child = start(&dir, &["run", "helper.kr"], &[]);
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "hello").unwrap();
    until("asked", || server.count() == 1);
    writeln!(input, "stop").unwrap();
    drop(input);
    let (out, err, ok) = finish(child);
    assert!(ok, "{err}");
    assert!(!out.contains("[to you]"), "{out}");
    // Far below the five minutes that the model may take.
    assert!(since.elapsed() < Duration::from_secs(20));
    assert_eq!(server.count(), 1);
}

#[test]
fn a_pasted_key_is_not_shown() {
    let dir = folder("cli-paste");
    let text = common::agent("  on Message(m) {}").replace(
        "claude(\"test-model\")",
        &format!("openai_compatible(\"https://example.com\", \"m\", key: \"{KEY}\")"),
    );
    std::fs::write(dir.join("bad.kr"), text).unwrap();
    for command in ["check", "run"] {
        let (out, err, ok) = karta(&dir, &[command, "bad.kr"], "");
        assert!(!ok);
        assert!(err.contains("not the key itself"), "{err}");
        assert!(
            !err.contains("made-up") && !out.contains("made-up"),
            "{err}"
        );
    }
}
