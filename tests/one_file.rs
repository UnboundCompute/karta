//! `karta build`: a program that runs without `karta` and without its own files.

mod common;

use common::folder;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn run(program: &Path, dir: &Path, args: &[&str], input: &str) -> (String, String, bool) {
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child.wait_with_output().unwrap();
    let text = |b| String::from_utf8(b).unwrap();
    (text(out.stdout), text(out.stderr), out.status.success())
}

#[test]
fn a_built_file_needs_nothing_else() {
    let (source, place) = (folder("build-source"), folder("build-place"));
    let write = |name: &str, text: &str| std::fs::write(source.join(name), text).unwrap();
    write(
        "main.kr",
        "import \"more.kr\"\nagent Shop(customer: Person) { parts Hi }",
    );
    write(
        "more.kr",
        "part Hi(customer: Person) { on Message(m) { send(customer, \"{Config.word} {m.text}\") } }",
    );
    write("config.yaml", "values:\n  word: inside\n");
    let karta = Path::new(env!("CARGO_BIN_EXE_karta"));
    let built = place.join("shop");
    let name = built.to_str().unwrap();
    let (out, err, ok) = run(karta, &source, &["build", "main.kr", "-o", name], "");
    assert!(ok && out.contains("Inside: main.kr, more.kr"), "{out}{err}");
    std::fs::remove_dir_all(&source).unwrap();

    let (out, err, ok) = run(&built, &place, &[], "one\n");
    assert!(ok && out.contains("[to you] inside one"), "{out}{err}");
    std::fs::write(place.join("config.yaml"), "values:\n  word: beside\n").unwrap();
    let (out, err, ok) = run(&built, &place, &["--db", "b.db"], "two\n");
    assert!(ok && out.contains("[to you] beside two"), "{out}{err}");
    let (_, err, ok) = run(&built, &place, &["check", "main.kr"], "");
    assert!(!ok && err.contains("This file runs main.kr"), "{err}");

    // Nothing that it did not make is written over.
    let (out, err, _) = run(karta, &place, &["build", "x.kr", "-o", "config.yaml"], "");
    assert!(err.contains("Cannot read x.kr"), "{out}{err}");
}
