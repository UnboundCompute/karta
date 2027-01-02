//! What `karta show` draws.

use std::path::Path;

use karta::diag::Source;
use karta::project::Project;
use karta::show::draw;

#[test]
fn a_program_is_drawn_from_the_event_to_what_is_sent() {
    let text = r#"
use chat { Message, send }
fn price(n: Int) -> Int { if n > 9 { return 1 } return 2 }
fn tell_price(p: Person, n: Int) { send(p, "{price(n)}") }
agent Shop(customer: Person) {
  starts and receives Message(m) if m.from == customer
  forbid send(to, _) if to != customer
  case Message(m) if m.text.is("stop") { cancel all handled }
  on Message(m) as sell {
    let n = m.text.size // not shown
    if n > 5 { tell_price(customer, n) } else if n > 3 { send(customer, "short") } else { do nudge(n) }
  }
  work nudge(n: Int) { wait for 2.days send(customer, "Still there?") }
}"#;
    let source = Source {
        name: "shop.kr".into(),
        text: text.into(),
    };
    let drawn = draw(&source, &Project::at(Path::new(".")));
    let wanted = r#"shop.kr

Events
  └─ Message from chat

Shared code
  └─ fn tell_price(p, n)  [4]
     └─ send(p, "{price(n)}")

Agent Shop(customer: Person)  [5]
=================================

Who it is for
  └─ starts and receives Message(m) if m.from == customer

Rules
  └─ forbid send(to, _) if to != customer

When Message arrives, in this order
  ├─ case Message(m) if m.text.is("stop")  [8]
  │  ├─ cancel all
  │  └─ handled
  └─ on Message(m) as sell  [9]
     ├─ if n > 5
     │  └─ tell_price(customer, n)
     ├─ else if n > 3
     │  └─ send(customer, "short")
     └─ else
        └─ do nudge(n)

Work
  └─ work nudge(n)  [13]
     ├─ wait for 2.days
     └─ send(customer, "Still there?")

Timers
  └─ wait for 2.days, in work nudge(n)  [13]
"#;
    assert_eq!(drawn, wanted, "{drawn}");
}

#[test]
fn a_case_is_drawn_step_by_step() {
    let source = Source {
        name: "s.kr".into(),
        text: r#"agent Shop(customer: Person) {
  data Sale(what: Text) writer Shop
  case exact "buy" {
    step what = ask<Text>(customer, "What?", exact: true)
    step save { Sale.add(what) } else { send(customer, "no") } except e { report("{e}") }
    step agree { wait Message(m) if m.text == "go" for 1.hour }
    cleanup { report("over") }
  }
}
every day at "09:00" { report("Good morning") }
"#
        .into(),
    };
    let drawn = draw(&source, &Project::at(Path::new(".")));
    let wanted = r#"s.kr

Events
  └─ Message from chat

Agent Shop(customer: Person)  [1]
=================================

Who it is for
  └─ each Person has one, started by a message

When Message arrives, in this order
  └─ case exact "buy"  [3]
     ├─ step what = ask<Text>(customer, "What?", exact: true)
     ├─ step save
     │  └─ Sale.add(what)
     ├─ else
     │  └─ send(customer, "no")
     ├─ except e
     │  └─ report("{e}")
     ├─ step agree
     │  └─ wait Message(m) if m.text == "go" for 1.hour
     └─ cleanup
        └─ report("over")

Timers
  └─ wait Message(m) if m.text == "go" for 1.hour, in case exact "buy"  [6]

Whole program
=============

Work
  └─ every day at "09:00"  [10]
     └─ report("Good morning")
"#;
    assert_eq!(drawn, wanted, "{drawn}");
}

#[test]
fn a_case_in_a_case_stands_under_it() {
    let source = Source {
        name: "s.kr".into(),
        text: r#"agent Shop(customer: Person) {
  case exact "buy" {
    step what = ask<Text>(customer, "What?", exact: true)
    case exact "price" { send(customer, "ten") }
  }
}
"#
        .into(),
    };
    let drawn = draw(&source, &Project::at(Path::new(".")));
    let place = |line: &str| {
        let found = drawn.lines().find(|l| l.contains(line));
        found.and_then(|l| l.find(line)).expect(&drawn)
    };
    assert!(
        place("case exact \"price\"") > place("case exact \"buy\""),
        "{drawn}"
    );
    assert!(
        place("send(customer, \"ten\")") > place("case exact \"price\""),
        "{drawn}"
    );
}

#[test]
fn a_value_that_is_chosen_is_drawn_as_its_branches() {
    let source = Source {
        name: "s.kr".into(),
        text: r#"use chat { Message, send }
type Part = One | Set(parts: List<Part>)
data Sale { what: Text, parts: Part = One }
agent Shop(customer: Person) {
  starts and receives Message(m) if m.from == customer
  case exact "back" {
    step sale = if message.text == "a" { ask<Sale>(customer, "Which?", exact: true) } else { fail "no" }
  }
  on Message(m) {
    let n = if m.text == "a" { send(customer, "first") 1 } else if m.text == "b" { 5 } else { 2 }
    let quiet = if n > 1 { "x" } else { "y" }
    match n {
      1 => return
      _ => if n > 2 { send(customer, quiet) }
    }
  }
}"#
        .into(),
    };
    let drawn = draw(&source, &Project::at(Path::new(".")));
    let wanted = r#"
  ├─ case exact "back"  [6]
  │  └─ step sale =
  │     ├─ if message.text == "a"
  │     │  └─ ask<Sale>(customer, "Which?", exact: true)
  │     └─ else
  │        └─ fail "no"
  └─ on Message(m)  [9]
     ├─ let n =
     │  ├─ if m.text == "a"
     │  │  └─ send(customer, "first")
     │  ├─ else if m.text == "b"
     │  │  └─ 5
     │  └─ else
     │     └─ 2
     └─ match n
        ├─ 1
        │  └─ return
        └─ _
           └─ if n > 2
              └─ send(customer, quiet)
"#;
    assert!(drawn.contains(wanted), "{drawn}");
}
