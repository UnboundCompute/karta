//! Agents that start, tell and ask each other.

use crate::common::*;

const PROGRAM: &str = "event Add(n: Int)
data Sum(n: Int)
agent Desk(person: Person) {
  starts and receives Message(m) if m.from == person
  on Message(m) if m.text == \"add\" {
    tell Adder(\"a\"), Add(n: 1)
    tell Adder(\"a\"), Add(n: 2)
  }
  on Message(m) if m.text == \"undo\" {
    try { tell Adder(\"a\"), Add(n: 9) fail \"oh\" } except e { }
  }
  on Message(m) {
    match ask Adder(\"a\"), m.text {
      Done(t) => send(person, t)
      Failed(e) => send(person, \"no: {e}\")
    }
  }
}
agent Adder(name: Text) {
  forbid send(_, t) if t == \"bad\"
  on Add(a) { Sum.add(n: a.n) }
  on Message(m) if m.text == \"late\" { wait for 1.hour send(m.from, \"at last\") }
  on Message(m) if m.text == \"bad\" { send(m.from, \"bad\") }
  on Message(m) if m.text == \"nothing\" { }
  on Message(m) if m.text == \"again\" {
    match ask Adder(name), \"again\" { Done(t) => send(m.from, t) Failed(e) => send(m.from, e) }
  }
  on Message(m) { send(m.from, \"{Sum.size} sums\") }
}
";

#[test]
fn what_is_told_arrives_once() {
    let mut b = Bench::new("told", PROGRAM);
    b.tell("add");
    b.tell("undo");
    b.restart(PROGRAM);
    b.idle();
    assert_eq!(b.rows("SELECT n FROM Sum ORDER BY n"), ["1", "2"]);
    b.tell("how many");
    assert_eq!(b.texts(), ["2 sums"]);
}

#[test]
fn an_answer_can_come_after_a_restart() {
    let mut b = Bench::new("ask", PROGRAM);
    b.tell("late");
    b.restart(PROGRAM);
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.texts(), ["at last"]);
    assert_eq!(b.rows("SELECT work FROM karta_asks").len(), 0);
}

#[test]
fn a_question_without_an_answer_says_why() {
    let b = Bench::new("ask-fails", PROGRAM);
    b.tell("nothing");
    b.tell("bad");
    b.tell("again");
    let texts = b.texts();
    assert!(texts[0].contains("without an answer"), "{texts:?}");
    assert!(texts[1].contains("blocked by the rules"), "{texts:?}");
    assert!(texts[2].contains("This is question 101"), "{texts:?}");
}

#[test]
fn a_case_tells_and_asks_an_agent_only_once() {
    let program = format!(
        "{}\n  case exact \"both\" {{
    step told {{ tell Adder(\"a\"), Add(n: 1) }}
    step sums = (ask Adder(\"a\"), \"how many\")?
    step n = ask<Int>(person, \"{{sums}}. And you?\", exact: true)
    send(person, \"{{sums}}, {{n}}\")
  }}\n  on Message(m) if m.text == \"add\" {{{}",
        PROGRAM
            .split_once("  on Message(m) if m.text == \"add\" {")
            .unwrap()
            .0,
        PROGRAM
            .split_once("  on Message(m) if m.text == \"add\" {")
            .unwrap()
            .1,
    );
    let mut b = Bench::new("told by a case", &program);
    b.tell("both");
    assert_eq!(b.texts(), ["1 sums. And you?"]);
    b.restart(&program);
    b.tell("5");
    assert_eq!(b.texts()[1..], ["1 sums, 5"]);
}
