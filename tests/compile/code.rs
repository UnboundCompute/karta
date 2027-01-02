//! Mistakes in functions, types, loops and what goes with them.

use super::{case, inside, on, one, top};
use std::path::Path;

use karta::check;
use karta::diag::Source;

use crate::common::*;

#[test]
fn mistakes_in_code() {
    one(
        &top("fn f(x: Int) -> Int { }"),
        "9:4",
        "`f` can end without giving an Int",
    );
    one(
        &top("fn f() { f(1) }"),
        "9:10",
        "`f` takes 0 inputs but 1 is given",
    );
    one(
        &top("fn f(a: Int = \"x\") {}"),
        "9:15",
        "The value of `a` must be an Int",
    );
    one(&top("fn send() {}"), "9:4", "`send` is already in use");
    one(&on("risky()"), "8:1", "There is no function called `risky`");
    one(&on("break"), "8:1", "`break` can only be used in a loop");
    one(&on("while 1 { }"), "8:7", "This condition must be a Bool");
    one(&on("return\nlet a = 1"), "9:1", "This line can never run");
    one(
        &on("let a: Int = \"x\""),
        "8:14",
        "This value must be an Int",
    );
    one(
        &on("let a = {\"a\": 1}\nlet b = a[1]"),
        "9:11",
        "The place in a Map<Text, Int> is a Text",
    );
    one(
        &on("let a = 1.5 + \"x\""),
        "8:9",
        "`+` does not work between a Decimal and a Text",
    );
    one(
        &on("let x = [1].sort(y => y.z)"),
        "8:25",
        "An Int has no field `z`",
    );
    one(&top("type T { next: T }"), "9:6", "No `T` can ever be made");
    one(
        &top("type P { x: Int }\nfn f() { let p = P(x: 1)\np.x = 2 }"),
        "11:1",
        "`p` cannot change",
    );
    one(
        &top("type S = A | B\nfn f(s: S) -> Int { match s { A => { return 1 } } }"),
        "10:21",
        "This `match` does not say what to do with `B`",
    );
    one(
        &top("type A = X | Y\ntype B = X | Z\nfn f() { let a = X }"),
        "11:18",
        "More than one type has `X`",
    );
    one(
        &top("import \"nothing.kr\""),
        "9:8",
        "There is no file `nothing.kr`",
    );
    one(
        &inside("parts Nobody"),
        "8:7",
        "There is no part called `Nobody`",
    );
    one(
        &on("try { } except e { }\nsend(person, e.why)"),
        "9:14",
        "There is no name called `e`",
    );
    one(
        &on("var n = 1\nlet r = parallel for x in [1] { n = 2 }"),
        "9:33",
        "`n` belongs to the code around",
    );
    one(
        &case("let r = parallel for x in [1] { return x }"),
        "8:9",
        "A case cannot pause",
    );
    one(
        &inside("fn w() -> Bool { wait for 1.seconds return true }\nforbid send if w()"),
        "9:16",
        "A rule cannot call `w`, because it can pause",
    );
}

#[test]
fn files_that_import_each_other_in_a_circle_are_an_error() {
    let dir = folder("circle");
    std::fs::write(dir.join("a.kr"), "import \"b.kr\"\n").unwrap();
    std::fs::write(dir.join("b.kr"), "import \"a.kr\"\n").unwrap();
    let got = try_compile("import \"a.kr\"\n", &dir).unwrap_err();
    assert!(got.contains("a.kr") && got.contains("b.kr"), "{got}");
}

#[test]
fn a_mark_at_the_start_of_an_imported_file_is_no_part_of_it() {
    let dir = folder("marked");
    std::fs::write(dir.join("a.kr"), "\u{feff}fn one() -> Int { return 1 }\n").unwrap();
    try_compile("import \"a.kr\"\n", &dir).unwrap();
}

#[test]
fn every_example_compiles() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let mut folders = vec![dir.clone()];
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        // The files of this folder are parts of `parts.kr`.
        if path.is_dir() && !path.ends_with("parts") {
            folders.push(path);
        }
    }
    for folder in folders {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "kr") || path.ends_with("adapter/desk.kr") {
                continue;
            }
            let source = Source {
                name: path.display().to_string(),
                text: std::fs::read_to_string(&path).unwrap(),
            };
            if let Err(e) = check::compile(&source, &folder) {
                panic!("{}", source.render_all(&e));
            }
        }
    }
}

#[test]
fn an_if_that_gives_no_value() {
    let text = "This `if` gives no value when its condition does not hold";
    one(
        &on("let a = if m.text == \"x\" { 1 }\nsend(person, \"{a}\")"),
        "8:9",
        text,
    );
}
