//! Details of a case, its own tools, and the list of all that the AI can do.

use karta::moves::{Does, Open, moves, start_of};
use serde_json::json;

use crate::common::*;

fn shop(body: &str) -> String {
    format!(
        "model Main = claude(\"test-model\")
type Found {{
  cause: Text \"what went wrong\"
  times: Int?
}}
agent Shop(customer: Person) uses model Main {{
  tool orders() -> Text \"their orders\" {{ return \"none\" }}
  reply tools [orders]
{body}
}}
"
    )
}

/// The only mistake is this one.
fn wrong(body: &str, text: &str) {
    let got = try_compile(&shop(body), &folder("details")).unwrap_err();
    assert!(got.contains(text), "wanted {text}, got\n{got}");
    assert_eq!(got.matches("error: ").count(), 1, "{got}");
}

const STEP: &str = "step x { send(customer, \"a\") }";

#[test]
fn only_a_case_by_meaning_has_details() {
    wrong(
        &format!("case exact \"a\" (n: Int) {{ {STEP} }}"),
        "Only a case that the AI finds by its meaning",
    );
    wrong(
        &format!("case \"a\" if 1 == 1 (n: Int) {{ {STEP} }}"),
        "stand before its `if`",
    );
    wrong(&format!("case \"a\" () {{ {STEP} }}"), "hold no details");
    wrong(
        &format!("case \"a\" (n: Int = 3) {{ {STEP} }}"),
        "no default",
    );
}

#[test]
fn a_detail_has_its_type_in_the_case_and_in_those_inside() {
    compile(&shop(
        "case \"a\" (n: Int, more: Int?) {
           step x { if let Some(m) = more { send(customer, \"{n + m}\") } }
           case \"b\" (k: Int) { step y { send(customer, \"{n + k}\") } }
         }",
    ));
    wrong(
        "case \"a\" (n: Int?) { step x { send(customer, \"{n + 1}\") } }",
        "does not work between an Int? and an Int",
    );
    wrong(
        &format!("case \"a\" (n: Int) if n > 1 {{ {STEP} }}"),
        "There is no name called `n`",
    );
    wrong(
        &format!("case \"a\" (n: Int) {{ step n = 1 {STEP} }}"),
        "already has a detail `n`",
    );
    wrong(
        &format!("case \"a\" (n: Int) {{ {STEP} case \"b\" (n: Int) {{ {STEP} }} }}"),
        "around this one already has a detail `n`",
    );
}

#[test]
fn unique_names_details_of_its_case() {
    let p = compile(&shop(&format!(
        "case \"a\" (n: Int, t: Text) {{ unique n, t {STEP} }}"
    )));
    let plan = p.agents[0].cases[0].plan.as_ref().unwrap();
    assert_eq!(plan.unique, [["n", "t"]]);
    wrong(
        &format!("case \"a\" (n: Int) {{ unique m {STEP} }}"),
        "no detail called `m`",
    );
    wrong("on Message(m) { unique n }", "only be used in a case");
}

#[test]
fn two_moves_that_are_seen_together_have_two_names() {
    let tool = |name: &str| format!("tool {name}() -> Text \"b\" {{ return \"a\" }}");
    let (two, orders, open) = (tool("two"), tool("orders"), tool("open"));
    wrong(
        &format!("case \"a\" {{ {orders} {STEP} }}"),
        "has the same name",
    );
    wrong(
        &format!("case \"a\" {{ {two} {two} {STEP} }}"),
        "has the same name",
    );
    wrong(
        &format!("case \"a\" {{ {two} {STEP} case \"b\" {{ {two} {STEP} }} }}"),
        "has the same name",
    );
    wrong(
        &format!("case \"a\" {{ {open} {STEP} }}"),
        "already has a move called `open`",
    );
    // Two cases side by side are never confused.
    compile(&shop(&format!(
        "case \"a\" {{ {two} {STEP} }} case \"b\" {{ {two} {STEP} }}"
    )));
    wrong(
        &format!("case \"a\" {{ {two} {STEP} }} case \"b\" {{ step y = \"q\" tools [two] }}"),
        "no tool called `two`",
    );
}

#[test]
fn a_step_finds_a_text_or_what_the_writer_says() {
    compile(&shop(
        "case \"a\" {
           step why = \"find out why\" tools [orders]
           step more: Found = \"find out more than {why}\" tools [orders]
           step tell { send(customer, \"{why} {more.cause}\") }
         }",
    ));
    wrong(
        "case \"a\" { step n: Int = \"find out\" }",
        "Only a step in which the AI finds something",
    );
}

const ALL: &str = "case \"they want money back\" (found: Found, n: Int? \"how many\") {
    step price = 21
    tool past(a: Int) -> Text \"what they paid\" { return \"{price} {a}\" }
    step why = \"find out why\" tools [past]
    case \"they want to swap\" (size: Int) { step y { send(customer, \"{size}\") } }
  }";

#[test]
fn the_moves_are_all_that_the_ai_can_do_and_where() {
    let p = compile(&shop(ALL));
    let all = moves(&p, "Shop");
    assert_eq!(all, moves(&compile(&shop(ALL)), "Shop"));
    let one = |name: &str| all.iter().find(|m| m.name == name).unwrap();
    assert_eq!(one("orders").open, [Open::Always]);
    let start = one("start_they_want_money_back");
    assert_eq!(start.open, [Open::Always]);
    let Does::Start { case } = &start.does else {
        panic!("{start:?}");
    };
    assert_eq!(start_of(&all, case).unwrap().name, start.name);
    let fields = &start.schema["properties"];
    assert_eq!(fields["n"]["description"], json!("how many"));
    let cause = &fields["found"]["properties"]["cause"];
    assert_eq!(cause["description"], json!("what went wrong"));
    let inner = one("start_they_want_to_swap");
    assert_eq!(inner.open, [Open::Case(case.clone())]);
    let past = one("past");
    assert!(past.open.contains(&Open::Case(case.clone())), "{past:?}");
    assert_eq!(past.needs.len(), 1);
    assert_eq!(past.needs[0].step, "price");
}
