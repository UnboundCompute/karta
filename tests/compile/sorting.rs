//! Cases by meaning, cases in cases, instructions in quotes, and the times of a case.

use crate::common::*;
use karta::program::Takes;

fn wrong(lines: &str) -> String {
    try_compile(&agent(lines), &folder("sorting")).unwrap_err()
}

#[test]
fn cases_in_cases_are_kept_under_the_names_of_both() {
    let p = compile(&agent(
        "  case \"they want to book\" for Staff if message.text != \"\" {
    remember 7.days
    remind 1.day, 3.days
    step a = ask<Int>(person, \"how many\")
    \"Find out what they like.\" tools [] until a > 2
    case exact \"price\", \"cost\" { send(person, \"{a} times ten\") }
  }",
    ));
    let plans: Vec<_> = p.agents[0]
        .cases
        .iter()
        .filter_map(|c| c.plan.as_ref())
        .collect();
    let names: Vec<&str> = plans.iter().map(|p| p.name.as_str()).collect();
    let outer = "they want to book";
    assert!(names.contains(&outer));
    let inner = plans
        .iter()
        .find(|p| matches!(p.when, Takes::Exact(_)))
        .unwrap();
    assert_eq!(inner.name, format!("{outer} > exact \"price\", \"cost\""));
    assert_eq!(inner.within.as_deref(), Some(outer));
    // It can only begin once that step is done.
    assert_eq!(inner.needs, ["a"]);
}

#[test]
fn mistakes_say_how_to_write_it() {
    for (lines, why) in [
        (
            "  case exact \"a\" { step n = ask<Int>(person, \"How many?\")
              case exact \"b\" { send(person, \"{n}\") } }",
            "it can never be used",
        ),
        ("  case \"a\" for 3 { }", "`for` needs a person"),
        ("  case \"a {person}\" { }", "must be a fixed text"),
        ("  case \"a\" { } case \"a\" { }", "the same as the one"),
        (
            "  case \"a\" { if true { case \"b\" { } } }",
            "at the top of another case",
        ),
        ("  case \"a\" { case Message(m) { } }", "is about a message"),
        ("  case \"a\" { remind 3 }", "Each time after `remind`"),
        (
            "  on Message(m) { remember 1.day }",
            "can only be used in a case",
        ),
        (
            "  on Message(m) { if 1 == 1 { transaction off } }",
            "is for the whole block",
        ),
        (
            "  on Message(m) { }  work go() { transaction off }",
            "can only be used in a case, an `on`",
        ),
    ] {
        let got = wrong(lines);
        assert!(got.contains(why), "{lines}\n{got}");
    }
}
