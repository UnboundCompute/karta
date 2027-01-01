//! Records, tools, actions and the AI in one program.

use karta::adapters::{Call, Calls, Round};
use serde_json::{Value as Json, json};

use super::*;
use crate::common::fakes::said;
use crate::common::server::{Server, say};

const SHOP: &str = "
type Size = Small | Large(units: Int)
data Order {
  customer: Person
  size:     Size
  phone:    private Text
  paid:     Bool = false
  seen by customer, Staff
  fn total() -> Int { return match this.size { Small => 1  Large(n) => n } }
}
";

const TOOLS: &str = "
  tool place(size: Size, phone: Text) -> Order \"Places an order\" {
    return Order.add(customer: person, size: size, phone: phone)
  }
  tool pay(order: Order) -> Text \"Pays an order\" {
    order.change(paid: true)
    if order.total() > 5 { fail \"too much\" }
    return \"paid {order.total()}, call {order.phone}\"
  }
  on Message(m) if m.text.is(\"add\") as adding {
    Order.add(customer: person, size: Small, phone: \"+1 555 0100\")
  }
  on Message(m) if m.text.is(\"state\") as state {
    for o in Order.all { send(person, \"{o.size} {o.paid}\") }
  }
  reply tools [place, pay]";

fn shop() -> String {
    agent(TOOLS) + SHOP
}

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

fn answer(text: &str) -> Script {
    Script::Say(ModelResult::Answer(text.into()))
}

fn told(b: &Bench) -> Vec<(String, bool)> {
    match b.model.asked().pop().unwrap().rounds.pop() {
        Some(Round::Results(all)) => all.into_iter().map(|(_, t, bad)| (t, bad)).collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_tool_takes_a_record_and_a_failed_one_changes_nothing() {
    let b = Bench::new("joined-tools", &shop());
    let large = json!({ "kind": "Large", "value": 9 });
    b.model.plan([
        calls(&[("place", json!({ "size": large, "phone": "5" }))]),
        calls(&[("pay", json!({ "order": 1 }))]),
        answer("sorry"),
    ]);
    b.tell("go");
    let (why, bad) = told(&b).remove(0);
    assert!(bad && why.contains("too much"), "{why}");
    b.tell("state");
    assert_eq!(b.texts(), ["sorry", "Large(9) false"]);
}

#[test]
fn a_record_of_somebody_else_is_not_there_for_a_tool() {
    let b = Bench::new("joined-hidden", &shop());
    b.say_as("cy", "add");
    b.idle();
    b.model.plan([
        calls(&[
            ("pay", json!({ "order": 1 })),
            ("pay", json!({ "order": 2 })),
        ]),
        answer("no"),
    ]);
    b.tell("go");
    for (n, (why, bad)) in told(&b).into_iter().enumerate() {
        let missing = format!("no `Order` with the id {}", n + 1);
        assert!(bad && why.contains(&missing), "{why}");
    }
}

#[test]
fn the_ai_never_sees_a_private_value() {
    let b = Bench::new("joined-private", &shop());
    b.tell("add");
    b.model.plan([
        calls(&[("pay", json!({ "order": 1 }))]),
        answer("I call [phone 1]"),
    ]);
    b.tell("go");
    assert_eq!(told(&b)[0].0, "paid 1, call [phone 1]");
    assert_eq!(b.texts(), ["I call +1 555 0100"]);
    for request in b.model.asked() {
        assert!(said(&request).iter().all(|t| !t.contains("555")));
    }
}

#[test]
fn the_code_of_an_action_uses_types_functions_and_records() {
    let s = Server::start([say(200, json!({ "id": "r1" }))]);
    let text = shop().replace(
        "  reply tools",
        "  on Message(m) if m.text.is(\"charge\") as charging {
    for n in [1, 0] {
      match charge(Order.first?, Large(n)) {
        Done(id)    => send(person, id)
        Failed(why) => send(person, why)
        _           => send(person, \"?\")
      }
    }
  }
  reply tools",
    ) + &format!(
        "fn units(size: Size) -> Int {{ return match size {{ Small => 1  Large(n) => n }} }}
action charge(order: Order, size: Size) -> Text {{
  if units(size) <= 0 {{ fail \"nothing to pay\" }}
  let r = http.post(\"{}/charges\", json: {{ order: order.id, phone: order.phone, units: units(size) }})?
  return \"{{r.json[\"id\"].text}} for {{order.customer}}\"
}}
",
        s.url()
    );
    let b = Bench::new("joined-action", &text);
    b.tell("add");
    b.tell("charge");
    assert_eq!(b.texts(), ["r1 for ann", "nothing to pay"]);
    let body = json!({ "order": 1, "phone": "+1 555 0100", "units": 1 });
    assert_eq!(s.requests()[0].body, body);
}

#[test]
fn old_history_goes_when_its_time_is_over() {
    let b = Bench::new("joined-history", &shop());
    b.tell("state");
    b.tell("add");
    assert_eq!(b.rows("SELECT count(*) FROM karta_events"), ["2"]);
    b.advance(31 * 24 * HOUR);
    b.idle();
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.rows("SELECT count(*) FROM karta_events"), ["0"]);
    // Records have a time of their own.
    b.tell("state");
    assert_eq!(b.texts().pop().unwrap(), "Small false");
}
