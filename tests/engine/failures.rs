//! `fail`, `try` and what is taken back.

use crate::common::*;

const NOTES: &str = "agent Helper(person: Person) {
  data Note(id: Int key, text: Text)
  case Message(m) if m.text == \"stop\" { cancel all  send(person, \"stopped {Note.size}\")  handled }
  on Message(m) {
    Note.set(1, \"old\")
    try {
      Note.set(1, \"new\")
      Note.set(2, \"two\")
      wait for 5.seconds
      send(person, \"never sent\")
      fail \"no\"
    } except e { send(person, \"{e.why} {Note.all}\") }
  }
}
";

#[test]
fn a_try_takes_back_what_earlier_turns_have_saved() {
    let mut b = Bench::new("try-after-a-crash", NOTES);
    b.tell("go");
    assert_eq!(b.rows("SELECT key FROM karta_data").len(), 2);
    b.restart_after_a_crash(NOTES);
    b.advance(5 * SECOND);
    b.idle();
    assert_eq!(b.texts(), ["no id: 1, text: old"]);
    assert_eq!(b.rows("SELECT what FROM karta_undo").len(), 0);
}

#[test]
fn a_cancel_takes_back_an_open_try() {
    let b = Bench::new("try-cancelled", NOTES);
    b.tell("go");
    b.tell("stop");
    assert_eq!(b.texts(), ["stopped 1"]);
    assert_eq!(b.rows("SELECT what FROM karta_undo").len(), 0);
}

#[test]
fn wrong_calculations_are_failures() {
    let wrong = [
        ("1 / (n - 1)", "divided by zero"),
        ("9223372036854775807 + n", "too large"),
        ("[1, 2][n + 5]", "There is no place 6"),
        ("down(n)", "without an end"),
        ("\"x\".repeat(n * 999999999999)", "too large"),
    ];
    let tries: String = wrong
        .iter()
        .map(|(e, _)| {
            format!("try {{ send(person, \"{{{e}}}\") }} except e {{ send(person, e.why) }}\n")
        })
        .collect::<String>()
        .replace("\"x\"", "x");
    let text = format!(
        "fn down(n: Int) -> Int {{ return down(n + 1) }}
agent Helper(person: Person) {{ on Message(m) {{ let n = 1  let x = \"x\"\n{tries} }} }}\n"
    );
    let b = Bench::new("wrong-calculations", &text);
    b.tell("go");
    let got = b.texts();
    assert_eq!(got.len(), wrong.len());
    for (got, (_, want)) in got.iter().zip(wrong) {
        assert!(got.contains(want), "{got}");
    }
}
