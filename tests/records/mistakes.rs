//! What the compiler refuses in `data` and where it is used.

use std::path::Path;

use super::shop;
use crate::common::*;

fn refused(data: &str, lines: &str, text: &str) {
    let program = shop(data, &[("x", lines)]);
    let got = match try_compile(&program, Path::new(".")) {
        Ok(_) => panic!("this was accepted:\n{program}"),
        Err(e) => e,
    };
    assert!(got.contains(text), "wanted {text}, got\n{got}");
    assert_eq!(got.matches("error: ").count(), 1, "{got}");
}

#[test]
fn names_must_work_as_tables_and_columns() {
    refused(
        "data A { Count: Int\n count: Int }",
        "",
        "`Count` and `count` would be the same column",
    );
    refused(
        "data A { n: Int }\ndata a { n: Int }",
        "",
        "`A` and `a` would be the same table",
    );
    refused(
        "data karta_work { n: Int }",
        "",
        "Karta needs the name `karta_work` for itself",
    );
    refused(
        "data A { id: Int\n n: Int }",
        "",
        "Every record has `id` already",
    );
}

#[test]
fn the_lines_of_a_data_must_fit_its_fields() {
    refused("data A { n: Int\n unique x }", "", "There is no field `x`");
    refused(
        "data A { n: Int\n seen by n }",
        "",
        "The field `n` holds no person",
    );
    refused(
        "data A { ok: private Bool }",
        "",
        "Only a Text, a Person, an Id or an Int can be `private`",
    );
    refused(
        "data A { n: Int = \"a\" }",
        "",
        "The default must be an Int, not a Text",
    );
}

#[test]
fn records_are_used_by_their_fields() {
    let data = "data A { n: Int\n t: Text = \"a\" }";
    refused(data, "A.add(t: \"x\")", "The new `A` needs `n`");
    refused(
        data,
        "let a = A.add(n: 1)\n a.change(x: 2)",
        "`A` has no field `x`",
    );
    refused(
        data,
        "let all = A.where(o => o.x > 1)",
        "An A has no field `x`",
    );
    refused(
        data,
        "let all = A.where(o => o.n)",
        "This test must be a Bool, not an Int",
    );
}

#[test]
fn a_table_of_another_program_has_limits() {
    refused(
        "data A in db(\"X\") { n: Int\n keep 3.days }",
        "",
        "`keep` does not work with a table that Karta did not make",
    );
    refused(
        "data A in db(\"X\") { n: List<Int> }",
        "",
        "A table that Karta did not make cannot hold List<Int>",
    );
}
