//! Mistakes in what waits, repeats, watches data or talks to another agent.

use super::{errors, on, top};

fn says(program: &str, text: &str) {
    let got = errors(program);
    assert!(got.contains(text), "wanted {text}, got\n{got}");
}

#[test]
fn times() {
    says(&top("every 0.hours { }"), "must be more than zero");
    says(&top("every day at \"9\" { }"), "This is not a time of day");
    says(
        &top("every 1.hour { wait Message(m) }"),
        "No event comes to what stands at the top",
    );
    says(
        &on("if true { cleanup { } }"),
        "`cleanup` cannot stand here",
    );
}

#[test]
fn conditions_on_data() {
    says(&top("whenever 1 == 2 { }"), "reads no data");
    let got = errors(&top("whenever Ordr as o if o.x == 1 { }"));
    assert!(got.contains("no data called `Ordr`"), "{got}");
    assert_eq!(got.matches("error: ").count(), 1, "{got}");
}

#[test]
fn agents() {
    says(&on("start Nobody(\"x\")"), "no agent called `Nobody`");
    says(
        &on("start Helper(5)"),
        "The key of `Helper` must be a Person",
    );
    says(
        &on("ask Helper(person), \"x\""),
        "Nothing looks at the answer",
    );
    let event = "\nevent Ping(n: Int)\n";
    says(
        &(on("tell Helper(person), Ping(n: 1)") + event),
        "Nothing in `Helper` handles `Ping`",
    );
}
