//! Numbers with a point in the fields of records.

use rusqlite::Connection;

use super::{last, shop};
use crate::common::*;

const PRICE: &str = "type Status = Open | Paid(by: Text)
data P { name: Text  price: Decimal = 1  tax: Decimal? = 1.5  status: Status = Open  unique price }";

const LINES: &[(&str, &str)] = &[
    (
        "add",
        "P.add(name: \"a\")  P.add(name: \"b\", price: 10)  P.add(name: \"c\", price: 9.50, tax: 2)
         P.last?.change(tax: 3)
         send(customer, \"{P.last?.price} {P.last?.tax} {P.first?.status}\")",
    ),
    ("twice", "P.add(name: \"d\", price: 9.5)"),
    (
        "ask",
        "let ten = 10
         let same = P.where(p => p.price == ten or p.price == 1.0)
         send(customer, \"{P.where(p => p.price > 9.5).size} {P.where(p => p.price < 10).size} {same.size}\")",
    ),
];

#[test]
fn they_are_plain_numbers_in_the_file_and_compare_as_numbers() {
    let b = Bench::new("decimals", &shop(PRICE, LINES));
    b.tell("add");
    assert_eq!(last(&b), "9.50 Some(3) Open");
    assert_eq!(
        b.rows("SELECT price || ' ' || tax FROM P"),
        ["1 1.5", "10 1.5", "9.50 3"]
    );
    b.tell("ask");
    assert_eq!(last(&b), "1 2 2");
    b.tell("twice");
    assert_eq!(b.rows("SELECT count(*) FROM P"), ["3"]);
}

#[test]
fn an_older_file_is_changed_over() {
    let text = shop(PRICE, LINES);
    let mut b = Bench::new("old-decimals", &text);
    b.tell("add");
    let path = b.db.clone();
    drop(b.take());
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "UPDATE P SET price = '{\"Decimal\":\"' || price || '\"}',
               tax = '{\"Variant\":[\"Some\",{\"Decimal\":\"' || tax || '\"}]}';
             UPDATE P SET tax = '{\"Variant\":[\"None\",null]}' WHERE name = 'a';
             DELETE FROM karta_meta WHERE name = 'plain_numbers'",
        )
        .unwrap();
    b.restart(&text);
    assert_eq!(
        b.rows("SELECT price || ' ' || coalesce(tax, 'none') FROM P"),
        ["1 none", "10 1.5", "9.50 3"]
    );
    b.tell("ask");
    assert_eq!(last(&b), "1 2 2");
}
