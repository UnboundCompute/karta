//! Tables that another program made, here in another SQLite file.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{last, shop};
use crate::common::server::{Server, say};
use crate::common::*;

/// A file with a table. Its path can be given to a program as an absolute one.
fn file(name: &str) -> PathBuf {
    let path = folder(name).join("shop.sqlite");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer TEXT NOT NULL,
           count INT NOT NULL CHECK (count >= 0), due DATETIME, price DECIMAL(10,2), extra TEXT DEFAULT 'kept')",
    )
    .unwrap();
    path
}

fn rows(path: &PathBuf) -> Vec<String> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut stmt = conn
        .prepare("SELECT customer || count || extra FROM orders ORDER BY id")
        .unwrap();
    let rows = stmt.query_map([], |r| r.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

fn program(variable: &str) -> String {
    shop(
        &format!(
            "data Order in db(\"{variable}\", table: \"orders\") {{
  customer: Person
  count: Int
  due: Time?
  price: Decimal?
}}
data Log {{ order: Order }}"
        ),
        &[
            (
                "add",
                "let o = Order.add(customer: customer, count: 1, due: now, price: 2.25)
                 o.change(count: 2)
                 Log.add(order: o)",
            ),
            (
                "see",
                "send(customer, \"{Order.where(o => o.count > 1).size} {Log.first?.order.due != None} {Log.first?.order.price? * 2}\")",
            ),
            ("hi", "send(customer, \"hi\")"),
            (
                "bad",
                "Order.add(customer: customer, count: 5)  Order.add(customer: customer, count: 0 - 1)",
            ),
        ],
    )
}

#[test]
fn a_database_that_is_not_there_is_an_error_at_the_start() {
    let program = compile(&program("KARTA_TEST_NO_SUCH_DATABASE"));
    let b = Bench::new("no-outside", &shop("", &[]));
    let why = match b.handle().replace(program) {
        Ok(Err(why)) => why,
        other => panic!("{other:?}"),
    };
    assert!(why.contains("KARTA_TEST_NO_SUCH_DATABASE"), "{why}");
}

const CHILD: &str = "KARTA_TEST_SHOP_DB";

/// Runs the test of this name again in a process that has the address, because this one
/// cannot change its own environment without unsafe code.
fn in_child(test: &str, path: &PathBuf) {
    let done = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture"])
        .env(CHILD, path)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}{}",
        String::from_utf8_lossy(&done.stdout),
        String::from_utf8_lossy(&done.stderr)
    );
}

#[test]
fn an_id_that_is_a_text_must_be_written() {
    let Some(path) = std::env::var_os(CHILD) else {
        let path = folder("text-id").join("shop.sqlite");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE goods (id VARCHAR(9) PRIMARY KEY, name TEXT)")
            .unwrap();
        return in_child("outside::an_id_that_is_a_text_must_be_written", &path);
    };
    drop(path);
    let goods = format!("data Goods in db(\"{CHILD}\", table: \"goods\") {{ name: Text }}");
    let b = Bench::new("text-id-run", &shop("", &[]));
    let why = match b.handle().replace(compile(&shop(&goods, &[]))) {
        Ok(Err(why)) => why,
        other => panic!("{other:?}"),
    };
    assert!(why.contains("Add the field `id: Text` to `Goods`"), "{why}");
}

#[test]
fn records_live_in_the_table_of_another_program() {
    let Some(path) = std::env::var_os(CHILD) else {
        let path = file("outside");
        return in_child(
            "outside::records_live_in_the_table_of_another_program",
            &path,
        );
    };
    let path = PathBuf::from(path);
    let b = Bench::new("outside-run", &program(CHILD));
    b.tell("add");
    b.tell("see");
    assert_eq!(last(&b), "1 true 4.50");
    b.tell("bad");
    assert_eq!(b.reports().len(), 1);
    assert_eq!(rows(&path), ["ann2kept"]);
}

#[test]
fn a_stop_between_the_two_commits_loses_nothing_and_doubles_nothing() {
    let Some(path) = std::env::var_os(CHILD) else {
        let path = file("between");
        return in_child(
            "outside::a_stop_between_the_two_commits_loses_nothing_and_doubles_nothing",
            &path,
        );
    };
    let path = PathBuf::from(path);
    for point in ["after saving a group", "before saving changes outside"] {
        let before = rows(&path).len();
        // Before the first turn there is nothing of the other file to save.
        let turned = AtomicBool::new(false);
        let hook = move |what: &str| {
            if what == "before saving a turn" {
                turned.store(true, Ordering::SeqCst);
            }
            let here = what == point && turned.load(Ordering::SeqCst);
            assert!(!here, "the engine dies here");
        };
        let mut b = Bench::with("between-run", &program(CHILD), Some(Arc::new(hook)));
        b.say("add");
        until("dead", || b.handle().idle().is_err());
        drop(b.take());
        b.hook = None;
        b.restart_after_a_crash(&program(CHILD));
        b.idle();
        assert_eq!(rows(&path).len(), before + 1, "{point}");
        assert_eq!(b.rows("SELECT count(*) FROM karta_outside"), ["0"]);
    }
}

#[test]
fn others_go_on_while_a_database_is_locked() {
    let Some(path) = std::env::var_os(CHILD) else {
        let path = file("locked");
        return in_child("outside::others_go_on_while_a_database_is_locked", &path);
    };
    let path = PathBuf::from(path);
    let b = Bench::new("locked-run", &program(CHILD));
    b.tell("add");
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    b.say("add");
    b.say("see");
    b.say_as("bo", "hi");
    until("an answer for the other one", || b.texts() == ["hi"]);
    assert_eq!(rows(&path).len(), 1);
    other.execute_batch("COMMIT").unwrap();
    b.idle();
    // The second message of the same person has waited for the first.
    assert_eq!(last(&b), "2 true");
    assert_eq!(rows(&path), ["ann2kept", "ann2kept"]);
    assert_eq!(b.rows("SELECT count(*) FROM karta_outside"), ["0"]);
}

#[test]
fn a_caught_failure_takes_back_rows_and_actions_while_a_database_is_locked() {
    let Some(path) = std::env::var_os(CHILD) else {
        let path = file("taken-back");
        return in_child(
            "outside::a_caught_failure_takes_back_rows_and_actions_while_a_database_is_locked",
            &path,
        );
    };
    let path = PathBuf::from(path);
    let s = Server::start((0..3).map(|_| say(200, serde_json::json!({}))));
    let action = format!(
        "action pay() -> Text within 5.seconds keyed {{
  http.post(\"{0}/pay\", json: {{ n: 1 }})?
  return \"r\"
}} undo {{ http.post(\"{0}/undo\", json: {{ n: 1 }})? }}\n",
        s.url()
    );
    let data = format!(
        "data Order in db(\"{CHILD}\", table: \"orders\") {{ customer: Person  count: Int }}\n{action}"
    );
    let lines = "try { Order.add(customer: customer, count: 8)  pay()?  fail \"no\" }
      except e { send(customer, \"{e.why} {Order.size}\") }
      pay()?
      Order.add(customer: customer, count: 2)";
    let b = Bench::new("taken-back-run", &shop(&data, &[("go", lines)]));
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    b.say("go");
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(s.requests().is_empty());
    other.execute_batch("COMMIT").unwrap();
    b.idle();
    assert_eq!(b.texts(), ["no 0"]);
    assert_eq!(rows(&path), ["ann2kept"]);
    let paths: Vec<String> = s.requests().into_iter().map(|r| r.path).collect();
    let paths: Vec<&str> = paths.iter().filter_map(|p| p.split(' ').nth(1)).collect();
    assert_eq!(paths, ["/pay", "/undo", "/pay"]);
}

#[test]
fn a_program_starts_while_its_database_is_locked_and_looks_at_the_tables_later() {
    let Some(path) = std::env::var_os(CHILD) else {
        let path = file("locked-start");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("ALTER TABLE orders RENAME COLUMN price TO cost")
            .unwrap();
        return in_child(
            "outside::a_program_starts_while_its_database_is_locked_and_looks_at_the_tables_later",
            &path,
        );
    };
    let other = rusqlite::Connection::open(PathBuf::from(path)).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let b = Bench::new("locked-start-run", &program(CHILD));
    b.say_as("bo", "hi");
    until("an answer", || b.texts() == ["hi"]);
    let reports = b.reports();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].contains("as soon as it answers"), "{reports:?}");

    other.execute_batch("COMMIT").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(6));
    b.tell("hi");
    until("a report of the table", || b.reports().len() == 2);
    assert!(b.reports()[1].contains("has no column `price`"));
    b.tell("add");
    assert_eq!(b.reports().len(), 3);

    // Once somebody has mended the table, nobody has to start the program again.
    other
        .execute_batch("ALTER TABLE orders RENAME COLUMN cost TO price")
        .unwrap();
    b.tell("add");
    b.tell("see");
    assert_eq!(last(&b), "1 true 4.50");
}

#[test]
fn a_column_that_would_round_a_number_refuses_it() {
    let Some(path) = std::env::var_os(CHILD) else {
        let path = file("rounded");
        return in_child(
            "outside::a_column_that_would_round_a_number_refuses_it",
            &path,
        );
    };
    let path = PathBuf::from(path);
    let data = format!(
        "data Order in db(\"{CHILD}\", table: \"orders\") {{ customer: Person  count: Int  price: Decimal }}"
    );
    let add = "Order.add(customer: customer, count: 1, price: 12345678901234567.89)";
    let program = shop(
        &data,
        &[
            ("add", add),
            (
                "change",
                "let o = Order.add(customer: customer, count: 2, price: 9.50)
                 o.change(price: 0.1234567890123456789)",
            ),
            (
                "fits",
                "let o = Order.add(customer: customer, count: 3, price: 123456789.25)
                 send(customer, \"{o.price}\")",
            ),
        ],
    );
    let b = Bench::new("rounded-run", &program);
    b.tell("add");
    b.tell("change");
    let reports = b.reports();
    assert_eq!(reports.len(), 2);
    let why = "can only keep 12345678901234567.89 as 12345678901234568";
    assert!(reports[0].contains(why), "{reports:?}");
    assert!(rows(&path).is_empty());
    b.tell("fits");
    assert_eq!(last(&b), "123456789.25");
    assert_eq!(rows(&path), ["ann3kept"]);
}
