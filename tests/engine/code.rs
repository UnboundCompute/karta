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
fn words_of_the_language_are_names_where_nothing_else_is_meant() {
    let top = "type Box { count: Int, if: Text, fn: Int }
fn twice(count: Int) -> Int { return count * 2 }
fn tell(start: Text) -> Text { return \"told {start}\" }
fn max(a: Int, b: Int) -> Int { return 42 }";
    let lines = "let count = 3
var start = 1
start += 1
var tell = [1]
tell[0] = 4
let b = Box(count: count, if: \"x\", fn: 2)
let end = b.count + b.fn
send(person, \"{b.if} {start} {twice(count)} {tell.sum} {end} {max(1, 2)}\")
send(person, \"{[1, 2].map(end => end + 1).sum}\")";
    assert_eq!(sent("soft_words", top, lines), ["x 2 6 4 5 42", "5"]);
    let lines = "send(person, tell(\"me\"))";
    assert_eq!(sent("soft_words_2", top, lines), ["told me"]);
}

#[test]
fn a_long_sum_is_no_nesting() {
    let sum = |term: &str| [term; 500].join(" + ");
    let lines = format!(
        "let n = 2\nsend(person, \"{{{}}}\")\nlet t = {}\nsend(person, \"{{t.size}}\")",
        sum("n"),
        sum("\"ab\""),
    );
    assert_eq!(sent("long_sum", "", &lines), ["1000", "1000"]);
}

#[test]
fn a_long_choice_is_no_nesting() {
    let more: Vec<String> = (1..150)
        .map(|n| format!(" else if m.text.size == {n} {{ send(person, \"is {n}\") }}"))
        .collect();
    let lines = format!(
        "if m.text == \"\" {{ send(person, \"empty\") }}{}",
        more.concat()
    );
    assert_eq!(sent("long_choice", "", &lines), ["is 7"]);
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

#[test]
fn a_list_in_a_text_takes_one_line() {
    let top = "type Row { a: Int, b: List<Int> }\n";
    let lines = "let l = [1, 2]
    send(person, \"{l} {[l]}\")
    send(person, \"{[Row(a: 1, b: l)]}\")
    let map = {\"a\": 1, \"b\": 2}
    let t = \"{map}, {l}\"
    send(person, t)
    send(person, l.join(\" \"))";
    assert_eq!(
        sent("line", top, lines),
        [
            "1, 2 [1, 2]",
            "(a: 1, b: [1, 2])",
            "a: 1, b: 2, 1, 2",
            "1 2"
        ]
    );
}
