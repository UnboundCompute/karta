//! What the compiler refuses, and how it says so.

mod any_input;
mod cases;
mod code;
#[path = "../common/mod.rs"]
mod common;
mod config;
mod details;
mod mistakes;
mod models;
mod outside;
mod roles;
mod sorting;
mod texts;
mod time;
mod tools;
mod unsupported;

use std::path::Path;

use common::*;

const SEND: &str = "  allow send(to, _) if to == person\n";

/// The text of all errors, or a failure if there are none.
fn errors(program: &str) -> String {
    match try_compile(program, Path::new(env!("CARGO_MANIFEST_DIR"))) {
        Ok(_) => panic!("this was accepted:\n{program}"),
        Err(e) => e,
    }
}

/// Everything around the lines is correct, so all errors come from them.
fn on(lines: &str) -> String {
    agent(&format!("{SEND}  on Message(m) as reply {{\n{lines}\n  }}"))
}
fn case(lines: &str) -> String {
    agent(&format!("{SEND}  case Message(m) {{\n{lines}\n  }}"))
}
fn inside(lines: &str) -> String {
    agent(&format!("{SEND}  on Message(m) {{}}\n{lines}"))
}
fn top(lines: &str) -> String {
    agent(&format!("{SEND}  on Message(m) {{}}")) + lines + "\n"
}

/// One program with a mistake, and what must be said about it: `line:column` and the start
/// of the sentence.
fn one(program: &str, place: &str, text: &str) {
    let got = errors(program);
    assert!(
        got.contains(&format!("error: {text}")) && got.contains(&format!("test.kr:{place}\n")),
        "wanted {place} {text}, got\n{got}"
    );
    assert_eq!(got.matches("error: ").count(), 1, "{got}");
}
