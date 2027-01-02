//! A service names a saved record by its id.

use super::{Web, request};
use crate::common::{folder, until};

const SHOP: &str = "use chat { Message, send }
data Order { what: Text  customer: Person  seen by customer }
event Paid(order: Id, note: Text?) from webhook \"/paid\" { return Paid(order: body[\"order\"].id) }
event Packed(order: Order) from webhook \"/packed\" { return Packed(order: body[\"order\"].id) }
agent Books(k: Id) {
  starts and receives Paid(x) if x.order == k
  on Paid(x) {
    match Order.get(x.order) {
      Some(o) => report(\"paid {o.what}\")
      None => report(\"no order {x.order}\")
    }
  }
}
agent Post(k: Person) {
  starts and receives Packed(x) if x.order.customer == k
  on Packed(x) { report(\"packed {x.order.what}\") }
}
agent Shop(k: Person) {
  starts and receives Message(m) if m.from == k
  on Message(m) { let _ = Order.add(what: m.text, customer: k) report(\"added\") }
}
";

#[test]
fn an_id_from_a_service_finds_the_record() {
    let dir = folder("hook-records");
    std::fs::write(dir.join("chat.kr"), SHOP).unwrap();
    let web = Web::start(&dir, &[]);
    web.say("Ann", "tea");
    until("added", || web.reports(false).len() == 1);
    let status = |path: &str, body: &str| {
        let got = request(
            web.port,
            &format!("POST {path}"),
            &[("Host", "x.example")],
            body,
        );
        got.unwrap().status
    };
    assert_eq!(status("/paid", r#"{"order":"1"}"#), 200);
    until("paid", || {
        web.reports(false).iter().any(|r| r.ends_with(": paid tea"))
    });
    assert_eq!(status("/paid", r#"{"order":"x7"}"#), 200);
    until("unknown", || {
        web.reports(false)
            .iter()
            .any(|r| r.ends_with(": no order x7"))
    });
    assert_eq!(status("/packed", r#"{"order":1}"#), 200);
    until("packed", || {
        web.reports(false)
            .iter()
            .any(|r| r.ends_with(": packed tea"))
    });
    assert_eq!(status("/packed", r#"{"order":"x7"}"#), 400);
}

const PARTS: &str = "use chat { Message }
event Paid(id: Text, note: Text?, n: Int?, who: Person?, all: Json?) from webhook \"/paid\" {
  if body.has(\"test\") { return }
  return Paid(id: body[\"id\"].text, note: body[\"note\"].text, n: body[\"list\"][1].int,
    who: body[\"who\"][\"id\"].text, all: body[\"all\"])
}
agent Books(k: Text) {
  starts and receives Paid(x) if x.id == k
  on Paid(x) { report(\"{x.id} {x.note} {x.n} {x.who} {x.all}\") }
}
";

#[test]
fn an_optional_field_may_be_missing_in_what_a_service_sends() {
    let dir = folder("hook-parts");
    std::fs::write(dir.join("chat.kr"), PARTS).unwrap();
    let web = Web::start(&dir, &[]);
    let status = |body: &str| {
        let host = [("Host", "x.example")];
        let got = request(web.port, "POST /paid", &host, body);
        got.unwrap().status
    };
    assert_eq!(status(r#"{"id":"a"}"#), 200);
    assert_eq!(status(r#"{"id":"b","note":null,"list":[1]}"#), 200);
    assert_eq!(
        status(r#"{"id":"c","note":"x","list":[1,2],"who":{"id":"kim"},"all":3}"#),
        200
    );
    assert_eq!(status(r#"{"test":1}"#), 200);
    // What is there must still be of the right kind, and what is needed must be there.
    assert_eq!(status(r#"{"id":"d","list":[1,"two"]}"#), 400);
    assert_eq!(status(r#"{"note":"x"}"#), 400);
    let lines = || web.reports(false).join("\n");
    until("the events", || lines().contains("c Some(x)"));
    let got = lines();
    for line in [
        "a None None None None",
        "b None None None None",
        "c Some(x) Some(2) Some(kim) Some(3)",
    ] {
        assert!(got.contains(line), "{got}");
    }
}
