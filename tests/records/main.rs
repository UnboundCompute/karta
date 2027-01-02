//! Saved records: what a program can do with them, and what happens to them over time.

mod asked;
#[path = "../common/mod.rs"]
mod common;
mod decimals;
mod mistakes;
mod outside;
mod people;
mod shape;
mod use_them;

use common::*;

/// An agent for each person. Each pair is the exact words of a message and what is done then.
fn shop(data: &str, cases: &[(&str, &str)]) -> String {
    let mut text = format!(
        "use chat {{ Message, send }}
keep history 30.days
{data}
agent Shop(customer: Person) {{
  starts and receives Message(m) if m.from == customer
  allow send(_, _)
"
    );
    for (i, (words, lines)) in cases.iter().enumerate() {
        text.push_str(&format!(
            "  on Message(m) if m.text.is(\"{words}\") as work{i} {{ {lines} }}\n"
        ));
    }
    if cases.is_empty() {
        text.push_str("  on Message(m) {}\n");
    }
    text + "}\n"
}

/// What was sent last.
fn last(b: &Bench) -> String {
    b.texts().pop().unwrap_or_default()
}
