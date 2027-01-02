//! Functions, types, loops and values in running programs.

use crate::common::*;

/// What the lines of an `on` send, with these definitions around them.
fn sent(name: &str, top: &str, lines: &str) -> Vec<String> {
    let text =
        format!("{top}\nagent Helper(person: Person) {{\n  on Message(m) {{\n{lines}\n  }}\n}}\n");
    let b = Bench::new(name, &text);
    b.tell("b a ccc");
    assert_eq!(b.reports(), [] as [&str; 0]);
    b.texts()
}

#[test]
fn the_smallest_program_answers_only_its_person() {
    assert_eq!(sent("smallest", "", "send(person, \"hi\")"), ["hi"]);
}

#[test]
fn functions_call_each_other_and_themselves() {
    let top = "fn fact(n: Int) -> Int { if n <= 1 { return 1 } return n * fact(n - 1) }
fn add(a: Int, b: Int = 10) -> Int { return a + b }";
    let lines = "send(person, \"{fact(10)} {add(1)} {add(1, b: 2)}\")";
    assert_eq!(sent("functions", top, lines), ["3628800 11 3"]);
}

#[test]
fn types_have_methods_and_variants() {
    let top = "type Cart { items: List<Decimal> fn total() -> Decimal { return this.items.sum } }
type Size = Small | Large(extra: Int)
fn show(s: Size) -> Text { match s { Small => { return \"s\" } Large(n) => { return \"l{n}\" } } }";
    let lines = "let c = Cart(items: [0.1, 0.2])
send(person, \"{c.total()} {show(Small)} {show(Large(extra: 3))}\")";
    assert_eq!(sent("types", top, lines), ["0.3 s l3"]);
}

#[test]
fn loops_maps_and_lists() {
    let lines = "var i = 0
var out: List<Int> = []
while true { i += 1  if i == 2 { continue }  if i > 4 { break }  out += [i] }
var ages = { \"ann\": 3 }
ages[\"bob\"] = 1
ages[\"bob\"] += 1
send(person, \"{out.sum} {out[1]} {ages[\"bob\"]} {ages.get(\"cy\").or(0)}\")
send(person, m.text.split(\" \").sort(w => w.size).join(\"-\"))";
    assert_eq!(sent("loops", "", lines), ["8 3 2 0", "b-a-ccc"]);
}

#[test]
fn a_function_pauses_in_the_middle_and_goes_on_after_a_crash() {
    let text = "fn inner(n: Int) -> Int { wait for 5.seconds return n * 2 }
fn outer() -> Int { var sum = 0  for i in [1, 2] { sum += inner(i) }  return sum }
agent Helper(person: Person) { on Message(m) { send(person, \"{outer()}\") } }
";
    let mut b = Bench::new("pause-in-a-function", text);
    b.tell("go");
    for _ in 0..2 {
        assert_eq!(b.texts(), [] as [&str; 0]);
        b.restart_after_a_crash(text);
        b.advance(5 * SECOND);
        b.idle();
    }
    assert_eq!(b.texts(), ["6"]);
}

#[test]
fn branches_give_their_results_in_order_and_fail_alone() {
    let text = "agent Helper(person: Person) {
  data Seen(n: Int)
  on Message(m) {
    let r = parallel for n in [3, 2, 1] {
      Seen.add(n)
      wait for 1.seconds
      if n == 2 { fail \"two\" }
      return n * 10
    }
    send(person, \"{r[0]} {r[1]} {r[2]} {Seen.size}\")
  }
}
";
    let mut b = Bench::new("branches", text);
    b.tell("go");
    b.restart_after_a_crash(text);
    b.advance(SECOND);
    b.idle();
    assert_eq!(b.texts(), ["Done(30) Failed(two) Done(10) 2"]);
}

#[test]
fn parts_make_one_agent_from_several_files() {
    let dir = folder("parts-program");
    std::fs::write(
        dir.join("talk.kr"),
        "part Talk(who: Person) { on Message(m) { Log.add(m.text) send(who, \"{Log.size}\") } }",
    )
    .unwrap();
    let text = "import \"talk.kr\"
agent Helper(person: Person) { parts Talk  data Log(line: Text) }
";
    let b = Bench::new("parts", "agent Helper(person: Person) { on Message(m) {} }");
    let program = try_compile(text, &dir).unwrap();
    b.handle().replace(program).unwrap().unwrap();
    b.tell("a");
    b.tell("b");
    assert_eq!(b.texts(), ["1", "2"]);
}

#[test]
fn work_that_forgets_its_person_goes_on_with_its_branches() {
    let b = Bench::new(
        "forget-branch",
        "agent Helper(person: Person) {
  on Message(m) {
    send(person, \"Goodbye\")
    parallel for x in [1, 2] {
      if x == 1 { forget(person) } else { send(person, \"branch\") }
    }
    send(person, \"end\")
  }
}
",
    );
    b.tell("bye");
    assert_eq!(b.texts(), ["Goodbye", "branch", "end"]);
}
