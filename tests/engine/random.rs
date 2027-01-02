//! Random numbers, and that a case keeps the ones it drew.

use crate::common::{Bench, agent};

#[test]
fn both_ends_of_a_range_can_come() {
    let b = Bench::new(
        "random_range",
        &agent(
            "on Message(m) if m.text == \"go\" {
  var seen = [0, 0, 0, 0]
  for i in 1..200 { seen[random(1, 3)] += 1 }
  let none: List<Int> = []
  send(person, \"{seen[0]} {seen[1] > 0} {seen[2] > 0} {seen[3] > 0} {seen.sum}\")
  send(person, \"{random(5, 5)} {[7].random.or(0)} {none.random.is_none}\")
}
on Message(m) if m.text == \"wrong\" { send(person, \"{random(6, 1)}\") }",
        ),
    );
    b.tell("go");
    assert_eq!(b.texts(), ["0 true true true 200", "5 7 true"]);
    b.tell("wrong");
    assert!(b.reports()[0].contains("must not be larger than the second"));
}

#[test]
fn a_changed_program_does_not_draw_again() {
    let text = |word: &str| {
        agent(&format!(
            "case exact \"go\" {{
  let n = random(1, 1000000000)
  let one = [1, 2, 3, 4, 5, 6, 7, 8, 9].random.or(0)
  send(person, \"{{n}} {{one}}\")
  wait 1.hour
  send(person, \"{word}{{n}} {{one}}\")
}}"
        ))
    };
    let mut b = Bench::new("random_kept", &text(""));
    b.tell("go");
    b.restart(&text("again "));
    b.advance(3_600_000);
    let texts = b.texts();
    assert_eq!(texts[1], format!("again {}", texts[0]));
}
