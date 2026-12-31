//! The real `karta` command, with its real console and database file.

mod common;

use common::folder;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Runs the command in a folder. Gives its output, its errors, and if it was happy.
fn karta(dir: &Path, args: &[&str], input: &str) -> (String, String, bool) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_karta"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The command may end without reading its input.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child.wait_with_output().unwrap();
    let text = |b| String::from_utf8(b).unwrap();
    (text(out.stdout), text(out.stderr), out.status.success())
}

fn example() -> String {
    format!("{}/examples/helper.kr", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn the_example_runs_and_stops_and_keeps_its_file_here() {
    let dir = folder("cli");
    let file = example();
    let (out, err, ok) = karta(&dir, &["run", &file], "hello\n");
    assert!(ok, "{err}");
    assert!(out.contains("NO REAL AI IS CONNECTED"), "{out}");
    assert!(out.contains("[to you] I hear you."), "{out}");
    assert!(dir.join("helper.db").is_file());

    let (out, _, ok) = karta(&dir, &["run", &file], "stop\n");
    assert!(ok);
    assert!(!out.contains("[to you]"), "{out}");

    // The limit of the program holds across runs: one place was used before.
    let many = "hello\n".repeat(25);
    let (out, _, ok) = karta(&dir, &["run", &file], &many);
    assert!(ok);
    assert_eq!(out.matches("[to you]").count(), 19, "{out}");
    assert!(out.contains("6 new in the report queue"), "{out}");
    let (out, _, ok) = karta(&dir, &["reports", "--db", "helper.db"], "");
    assert!(ok);
    assert_eq!(out.matches("Blocked(Limit(Some(").count(), 6, "{out}");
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
    let (out, _, ok) = karta(&dir, &["run", "echo.kr", "--db", "x.db"], evil);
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
    assert!(out.contains("enforced  line 9    allow send(to, _) if to == person"));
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
