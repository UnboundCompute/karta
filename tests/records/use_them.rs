//! Adding, finding, changing and removing.

use super::{last, shop};
use crate::common::*;

const ORDER: &str = "data Order {
  customer: Person
  count: Int = 1
  note: Text?
  unique customer, note
}";

#[test]
fn a_record_is_a_row_that_can_be_changed_and_removed() {
    let b = Bench::new(
        "row",
        &shop(
            ORDER,
            &[
                (
                    "add",
                    "let o = Order.add(customer: customer)
                     let same = o
                     o.change(count: 2, note: \"n\")
                     send(customer, \"{same.count} {same.note} {o.id}\")",
                ),
                ("twice", "Order.add(customer: customer, note: \"n\")"),
                (
                    "log",
                    "for c in Order.first?.changes() { send(customer, \"{c.new?.count} {c.old == None}\") }",
                ),
                (
                    "remove",
                    "Order.first?.remove()  send(customer, \"{Order.size}\")",
                ),
            ],
        ),
    );
    b.tell("add");
    assert_eq!(last(&b), "2 Some(n) 1");
    assert_eq!(
        b.rows("SELECT customer || count || note || version FROM \"Order\""),
        ["ann2n2"]
    );
    b.tell("twice");
    assert_eq!(b.reports().len(), 1);
    assert_eq!(b.rows("SELECT count(*) FROM \"Order\""), ["1"]);
    b.tell("log");
    assert_eq!(b.texts()[1..], ["1 true", "2 false"]);
    b.tell("remove");
    assert_eq!(last(&b), "0");
}

#[test]
fn conditions_give_the_same_in_sql_and_in_the_engine() {
    let b = Bench::new(
        "where",
        &shop(
            "data N { n: Int\n t: Text }",
            &[
                (
                    "add",
                    "N.add(n: 3, t: \"c\")  N.add(n: 1, t: \"'; DROP TABLE N; --\")  N.add(n: 2, t: \"B\")",
                ),
                (
                    "ask",
                    "let sql = N.where(o => o.n > 1 and o.t != \"c\")
                     let engine = N.where(o => o.n + 0 > 1 and o.t != \"c\")
                     let bad = N.where(o => o.t == \"'; DROP TABLE N; --\")
                     let sorted = N.sort(o => o.n).first?
                     send(customer, \"{sql == engine} {sql.size} {bad.size} {sorted.n} {N.last?.n}\")",
                ),
            ],
        ),
    );
    b.tell("add");
    b.tell("ask");
    assert_eq!(last(&b), "true 1 1 1 2");
}

#[test]
fn a_record_that_others_point_to_stays() {
    let b = Bench::new(
        "pointers",
        &shop(
            "data Product { name: Text }\ndata Item { product: Product }",
            &[
                ("add", "Item.add(product: Product.add(name: \"old\"))"),
                ("rename", "Product.first?.change(name: \"new\")"),
                ("show", "send(customer, Item.first?.product.name)"),
                ("remove", "Product.first?.remove()"),
            ],
        ),
    );
    b.tell("add");
    b.tell("rename");
    b.tell("show");
    assert_eq!(last(&b), "new");
    b.tell("remove");
    assert_eq!(b.reports().len(), 1);
    assert_eq!(b.rows("SELECT count(*) FROM Product"), ["1"]);
}

#[test]
fn work_that_holds_a_record_goes_on_after_a_restart() {
    let text = shop(
        "data A { n: Int }",
        &[(
            "go",
            "let a = A.add(n: 1)
             wait for 5.seconds
             a.change(n: 2)
             send(customer, \"{a.n}\")",
        )],
    );
    let mut b = Bench::new("held", &text);
    b.tell("go");
    b.restart(&text);
    b.advance(5 * SECOND);
    b.idle();
    assert_eq!(b.texts(), ["2"]);
}

#[test]
fn keep_deletes_what_is_old_unless_something_points_to_it() {
    let b = Bench::new(
        "keep",
        &shop(
            "data A { n: Int\n keep 2.hours }\ndata B { a: A }",
            &[("add", "A.add(n: 1)  B.add(a: A.add(n: 2))")],
        ),
    );
    b.tell("add");
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.rows("SELECT n FROM A"), ["1", "2"]);
    b.advance(2 * HOUR);
    b.idle();
    assert_eq!(b.rows("SELECT n FROM A"), ["2"]);
}
