//! The loop in which the AI uses tools.

use karta::adapters::{Call, Calls, Round};
use serde_json::{Value as Json, json};

use super::*;

const TOOLS: &str = "  allow send(to, _) if to == person
  allow pay(n) if n < 10
  forbid secret if true
  tool look(n: Int) -> Int \"Looks\" { return n + 1 }
  tool pay(n: Int) -> Text \"Pays\" { return \"paid {n}\" }
  tool secret() -> Text \"Hidden\" { return \"x\" }
  tool slow() -> Text \"Waits\" {
    wait for 1.hours
    return \"late\"
  }
  reply tools [look, pay, secret, slow]";

fn calls(all: &[(&str, Json)]) -> Script {
    let calls = all.iter().enumerate().map(|(i, (name, input))| Call {
        id: format!("t{i}"),
        name: (*name).into(),
        input: input.clone(),
    });
    Script::Say(ModelResult::Calls(Calls {
        service: "test".into(),
        raw: Json::Null,
        text: String::new(),
        calls: calls.collect(),
    }))
}

fn say(text: &str) -> Script {
    Script::Say(ModelResult::Answer(text.into()))
}

/// What the AI was told about its tools in the last call.
fn told(b: &Bench) -> Vec<(String, bool)> {
    match b.model.asked().pop().unwrap().rounds.pop() {
        Some(Round::Results(all)) => all.into_iter().map(|(_, t, bad)| (t, bad)).collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn tools_run_in_order_and_rules_hold_for_them() {
    let b = Bench::new("tools", &agent(TOOLS));
    let all = [
        ("look", json!({ "n": 1 })),
        ("pay", json!({ "n": 5 })),
        ("pay", json!({ "n": 50 })),
        ("look", json!({ "n": "x" })),
        ("nope", json!({})),
    ];
    b.model.plan([calls(&all), say("done")]);
    b.tell("go");
    assert_eq!(b.texts(), ["done"]);
    let told = told(&b);
    assert_eq!(told[0], ("2".into(), false));
    assert_eq!(told[1], ("paid 5".into(), false));
    assert!(told[2].0.contains("do not allow") && told[2].1);
    assert!(told[3].0.contains("whole number") && told[3].1);
    assert!(told[4].0.contains("no tool called") && told[4].1);
    let shown = &b.model.asked()[0].tools;
    let names: Vec<&str> = shown.iter().map(|t| &*t.name).collect();
    assert_eq!(names, ["look", "pay", "slow"]);
}

#[test]
fn a_finished_tool_is_not_repeated_after_a_crash() {
    let mut b = Bench::new("tools-crash", &agent(TOOLS));
    let all = [("pay", json!({ "n": 5 })), ("slow", json!({}))];
    b.model.plan([calls(&all), say("done")]);
    b.tell("go");
    b.restart_after_a_crash(&agent(TOOLS));
    b.advance(3600 * SECOND);
    b.idle();
    assert_eq!(b.texts(), ["done"]);
    assert_eq!(b.model.asked().len(), 2);
    assert_eq!(told(&b), [("paid 5".into(), false), ("late".into(), false)]);
    let calls = b.rows("SELECT tool || ' ' || state FROM karta_calls ORDER BY id");
    assert_eq!(calls, ["pay given", "slow given"]);
}

#[test]
fn karta_keeps_the_chat_for_reply() {
    let b = Bench::config("tools-chat", &agent(TOOLS), "chat_context: 2\n");
    b.model.say(&["one", "two", "three"]);
    for text in ["a", "b", "c"] {
        b.tell(text);
    }
    let asked = b.model.asked();
    let last = common::fakes::said(&asked[2]).join("\n");
    assert!(last.contains("ann: b\nYour answer: two"), "{last}");
    assert!(!last.contains("one") && last.ends_with('c'), "{last}");
}

#[test]
fn a_wrong_form_is_asked_for_again() {
    let b = Bench::config(
        "forms",
        &agent(
            "  allow send(to, _) if to == person
  on Message(m) as a {
    match think<List<Int>>(Context(m.text)) {
      Answer(all) => send(person, \"{all}\")
      _ => send(person, \"no\")
    }
  }",
        ),
        "limits: { ai_tries: 2 }\n",
    );
    b.model.say(&["hm", r#"{"answer":[1,2]}"#, "hm", "hm"]);
    b.tell("x");
    b.tell("y");
    assert_eq!(b.texts(), ["[1, 2]", "no"]);
    assert_eq!(b.model.asked().len(), 4);
}

#[test]
fn a_limit_of_money_stops_ai_calls_for_the_day() {
    let yaml =
        "limits: { ai_cost_per_day: 0.00001 }\nprices: { test-model: { input: 1, output: 1 } }\n";
    let b = Bench::config("money", &agent(REPLY), yaml);
    b.tell("x");
    b.tell("y");
    assert_eq!(b.model.asked().len(), 1);
    assert!(b.reports()[0].contains("ai_cost_per_day"));
    b.advance(86_400 * SECOND);
    b.tell("z");
    assert_eq!(b.model.asked().len(), 2);
}
