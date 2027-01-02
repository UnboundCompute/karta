//! A question whose answer is a saved record.

use serde_json::json;

use crate::common::fakes::{moves, said};
use crate::common::*;
use crate::last;

const ORDERS: &str = "data Order {
  customer: Person
  what: Text
  code: private Text = \"sesame99\"
  seen by customer
}
";

fn program(more: &str) -> String {
    ORDERS.to_string()
        + &agent(&format!(
            "  allow send(_, _)
  case exact \"refund\" {{
    step order = ask<Order>(person, \"Which order?\", exact: true)
    step b {{ send(person, \"refund {{order.what}}\") }}
  }}
  on Message(m) {{ if m.text.starts_with(\"buy\") {{ let _ = Order.add(customer: m.from, what: m.text) }} }}
{more}"
        ))
}

fn orders(b: &Bench) {
    b.tell("buy tea");
    b.say_as("somebody else", "buy milk");
    b.idle();
    b.tell("buy cake");
    b.tell("refund");
}

#[test]
fn a_typed_id_is_an_answer_without_an_ai() {
    let b = Bench::new(
        "asked_id",
        &program("")
            .replace(" uses model Main", "")
            .replace("role \"Be kind.\"", ""),
    );
    orders(&b);
    for (said, now) in [
        ("2", "Which order?"),
        ("77", "Which order?"),
        ("#3", "refund buy cake"),
    ] {
        b.tell(said);
        assert_eq!(last(&b), now, "{said}");
    }
}

#[test]
fn the_ai_chooses_from_the_records_that_the_person_may_see() {
    let b = Bench::new("asked_list", &program(""));
    orders(&b);
    b.model.plan([moves(
        "",
        &[("answer", json!({ "question": 1, "value": 1 }))],
    )]);
    b.tell("the tea");
    assert_eq!(last(&b), "refund buy tea");
    let asked = b.model.asked().pop().expect("one question");
    let all = said(&asked).join("\n");
    assert!(all.contains("id: 3, ") && all.contains("id: 1, "), "{all}");
    assert!(!all.contains("milk") && !all.contains("sesame99"), "{all}");
}

#[test]
fn a_record_given_by_hand_must_be_one_that_the_person_may_see() {
    let b = Bench::new("asked_hand", &program(""));
    orders(&b);
    for (said, why) in [("the tea", "the id of one Order"), ("2", "no such record")] {
        let wrong = b.handle().answer(1, said).unwrap().unwrap_err();
        assert!(wrong.contains(why), "{wrong}");
    }
    b.handle().answer(1, "3").unwrap().unwrap();
    b.idle();
    assert_eq!(last(&b), "refund buy cake");
}
