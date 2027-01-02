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
