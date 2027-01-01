//! A program that changes its `data`, and files that an older karta made.

use karta::records::migrate::{Done, migrate};

use super::shop;
use crate::common::*;

const OLD: &str = "data A { name: Text\n n: Int }";

fn with(data: &str) -> String {
    shop(data, &[("add", "A.add(name: \"x\", n: 7)")])
}

/// A file with one record in the old form.
fn filled(name: &str) -> Bench {
    let mut b = Bench::new(name, &with(OLD));
    b.tell("add");
    b.take().stop().unwrap();
    b
}

#[test]
fn new_and_renamed_fields_are_taken_over() {
    let mut b = filled("grow");
    let new = "data A { title: Text was name\n n: Text\n more: Int = 5\n note: Text? }";
    b.restart_after_a_crash(&shop(new, &[]));
    assert_eq!(
        b.rows("SELECT title || n || more || (note IS NULL) FROM A"),
        ["x751"]
    );
}

#[test]
fn what_would_be_lost_needs_a_yes() {
    let b = filled("lose");
    let new = compile(&shop("data A { name: Text }", &[]));
    let why = match karta::engine::start(&b.db, new, b.options()) {
        Ok(_) => panic!("it started"),
        Err(e) => e.to_string(),
    };
    assert!(why.contains("karta migrate"), "{why}");
    let new = compile(&shop("data A { name: Text }", &[]));
    let run = |yes| migrate(&b.db, &new, START, |_| yes).unwrap();
    assert!(matches!(run(false), Done::Left));
    assert!(matches!(run(true), Done::Changed));
    assert!(matches!(run(true), Done::Fits));
}

#[test]
fn a_new_rule_must_hold_for_what_is_saved() {
    let b = Bench::new("unique", &with(OLD));
    b.tell("add");
    b.tell("add");
    let new = compile(&shop("data A { name: Text\n n: Int\n unique name }", &[]));
    assert!(b.handle().replace(new).unwrap().is_err());
    b.tell("add");
    assert_eq!(b.rows("SELECT count(*) FROM A"), ["3"]);
}
