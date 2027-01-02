//! `if` as a value, and match lines that leave.

use crate::common::*;

const TOP: &str = r#"
type S = Red | Blue(n: Int)
fn size(n: Int) -> Text {
  return if n < 2 { "small" } else if n < 10 { "middle" } else {
    let big = n * 2
    "big {big}"
  }
}
fn name(s: S) -> Text {
  let t = match s {
    Red => return "red at once"
    Blue(n) if n < 0 => fail "No {n}"
    Blue(n) => { let m = n + 1  "blue {m}" }
  }
  return "{t}!"
}
fn half(n: Int) -> Decimal {
  let d: Decimal = if n > 1 { n / 2 } else { 0.5 }
  return d
}
"#;

fn sent(name: &str, lines: &str) -> Vec<String> {
    let on = format!("  on Message(m) {{\n{lines}\n  }}\n");
    let b = Bench::new(name, &(agent(&on) + TOP));
    b.tell("x");
    assert_eq!(b.reports(), [] as [&str; 0]);
    b.texts()
}

#[test]
fn an_if_gives_a_value() {
    let lines = r#"
    send(person, "{size(1)} {size(5)} {size(50)} {half(9)} {half(1)}")
    let l = [1, 2, 3].map(x => if x > 1 { x * 10 } else { 0 })
    let q: Int? = None
    let w = if let Some(x) = q { x } else { 7 }
    send(person, "{l.sum()} {w}")"#;
    assert_eq!(
        sent("if_value", lines),
        ["small middle big 100 4 0.5", "50 7"]
    );
}

#[test]
fn a_line_of_a_match_can_leave() {
    let lines = r#"
    send(person, "{name(Red)} {name(Blue(3))}")
    try { name(Blue(-1)) } except e { send(person, e.why) }
    var t = 0
    for i in 0..5 {
      let z = match i { 1 => continue  3 => break  _ => i }
      t += z
    }
    send(person, "{t}")"#;
    let want = ["red at once blue 4!", "No -1", "2"];
    assert_eq!(sent("match_leaves", lines), want);
}

#[test]
fn a_whole_number_beside_one_with_a_point_is_a_decimal_in_any_order() {
    let lines = r#"
    for n in [1, 2, 3] {
      let a = if n == 1 { 7 } else { 2.5 }
      let b = if n == 1 { 2.5 } else if n == 2 { 7 } else { 9 }
      let c = match n { 1 => 7  2 => 2.5  _ => { let z = n  z } }
      let all: List<Decimal> = [a, b, c]
      send(person, "{a / 2} {b / 2} {c / 2} {all.size}")
    }"#;
    let want = [
        "3.50 1.250 3.50 3",
        "1.250 3.50 1.250 3",
        "1.250 4.50 1.50 3",
    ];
    assert_eq!(sent("decimal_ways", lines), want);
}
