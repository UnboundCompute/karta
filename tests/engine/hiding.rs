//! An inner name hides the outer one with the same name.

use crate::common::*;

#[test]
fn an_inner_name_hides_the_outer_one() {
    let on = r#"
  on Message(m) {
    let x = 1
    let x = x + 1
    if x > 1 { let m = "a" send(person, "{m}{x}") }
    let size = size(m.text) + 5
    for x in [7] { let x = "<{x}>" send(person, "{x} {size}") }
    var n = 1
    if x == 2 { var n = 5 n += 1 send(person, "{n}") }
    n += 1
    let r = parallel for x in [1] { let y = x + n let x = y * 2 return x }
    send(person, "{x} {n} {r[0] == Done(6)} {m.text}")
  }"#;
    let text = agent(on) + "\nfn size(t: Text) -> Int { return t.size }\n";
    let b = Bench::new("hiding", &text);
    b.tell("hey");
    assert_eq!(b.texts(), ["a2", "<7> 8", "6", "2 2 true hey"]);
}

#[test]
fn a_step_saves_each_of_two_values_with_one_name() {
    let on = r#"
  case exact "go" {
    var n = 1
    var n = n + 10
    step one { n += 1 }
    wait Message(x)
    send(person, "{n}")
  }"#;
    let text = agent(on);
    let mut b = Bench::new("hiding_steps", &text);
    b.tell("go");
    b.restart(&text);
    b.tell("on");
    assert_eq!(b.texts(), ["12"]);
}
