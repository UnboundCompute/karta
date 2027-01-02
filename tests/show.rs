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

/// Each line of this program that does something stands in the drawing, and the others do not.
#[test]
fn nothing_that_does_something_is_left_out() {
    let text = r#"use chat { Message, send }
event Broken(what: Text)
action pay(n: Int) -> Int check { return http.get("http://127.0.0.1:1/paid")?.json["n"].int } {
  let r = http.post("http://127.0.0.1:1/pay", json: { n: n })?
  return r.json["n"].int
}
data Note { of: Person, text: Text }
data Level(of: Person key, n: Int)
fn leave(p: Person) { forget(p) }
fn start_helper(p: Person) { start Helper("{p}") }
fn larger(a: Int, b: Int) -> Int { if a > b { return a } return b }
agent Helper(name: Text) {
  on Broken(b) { report(b.what) }
  on Message(m) { send(m.from, "{larger(m.text.size, 2)}") }
}
agent Shop(customer: Person) {
  starts and receives Message(m) if m.from == customer
  case exact "sale" {
    transaction off
    step what = ask<Text>(customer, "What?", exact: true)
    step check { if what == "no" { fail "not this" ask customer } }
  }
  case Message(m) if m.text == "bye" { leave(customer) cancel all handled }
  on Message(m) as sell {
    start_helper(customer)
    tell Helper("main"), Broken(what: m.text)
    do tally(3)
    cancel tally
    cancel
  }
  work tally(n: Int) {
    var left = n
    while left > 0 { left -= 1 if left == 7 { break } }
    for x in [1, 2, 3] {
      if x == 2 { continue }
      Level.set(of: customer, n: x)
    }
    let told = ask Helper("main"), "how many"
    let paid = pay(n)?
    File.write("a.txt", "{paid}")?
    let day = run("date")?
    if ask<Bool>(customer, "Sure?", exact: true) { left = 2 }
    for note in Note.where(o => o.of == customer) {
      note.change(text: "new")
      note.remove()
    }
    try { send(customer, "{larger(1, 2)}") } except e { fail "{e}" }
  }
}
"#;
    let source = Source {
        name: "s.kr".into(),
        text: text.into(),
    };
    let drawn = draw(&source, &Project::at(Path::new(".")));
    for line in [
        "forget(p)",
        "leave(customer)",
        "start Helper(\"{p}\")",
        "start_helper(customer)",
        "tell Helper(\"main\"), Broken(what: m.text)",
        "do tally(3)",
        "cancel tally",
        "cancel",
        "cancel all",
        "handled",
        "transaction off",
        "fail \"not this\" ask customer",
        "check",
        "return http.get(\"http://127.0.0.1:1/paid\")?.json[\"n\"].int",
        "continue",
        "Level.set(of: customer, n: x)",
        "let told = ask Helper(\"main\"), \"how many\"",
        "let paid = pay(n)?",
        "File.write(\"a.txt\", \"{paid}\")?",
        "let day = run(\"date\")?",
        "if ask<Bool>(customer, \"Sure?\", exact: true)",
        "note.change(text: \"new\")",
        "note.remove()",
        "fail \"{e}\"",
    ] {
        let found = drawn.lines().any(|l| {
            let shown = l.trim_start_matches([' ', '│', '├', '└', '─']);
            shown == line
        });
        assert!(found, "{line} is missing in\n{drawn}");
    }
    for quiet in ["fn larger", "while", "break", "left = 2"] {
        assert!(!drawn.contains(quiet), "{quiet} is in\n{drawn}");
    }
}
