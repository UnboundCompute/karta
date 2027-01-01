//! What this version does not do is an error, and never ignored.

use super::{case, errors, inside, on, top};

#[test]
fn every_unsupported_feature_is_an_error() {
    let not_yet = [
        // Safety first: none of these may be read and then ignored.
        inside("forbid send(_, text from untrusted)"),
        inside("forbid send(_, text) from untrusted"),
        inside("forbid send from untrusted"),
        top("forbid send from untrusted"),
        inside("allow send(_, _) needs approval from person"),
        inside("allow send(_, _) if true needs approval"),
        inside("budget 5.dollars"),
        top("budget 5.dollars a day"),
        inside("allow send(_, _) if asker == person"),
        inside("allow send(_, _) as service"),
        inside("allow box.run(_)"),
        inside("allow send, send if true"),
        inside("deadline 3.days"),
        top("trusted { }"),
        inside("data D(x: Text @readers(person)) writer Helper keep forever"),
        top("judge Angry(text: Text) -> Bool { \"x\" }"),
        inside("judge Angry(text: Text) -> Bool { \"x\" }"),
        case("if m.text is Angry { handled }"),
        inside("goal finish { }"),
        top("part Talk { }"),
        inside("parts { Talk }"),
        top("import \"x.kr\""),
        "use mail { Mail }\n".to_string() + &on(""),
        top("adapter sms { }"),
        top("event Ping(x: Text)"),
        top("action pay(x: Text)"),
        top("type T = Text"),
        top("fn f(x: Int) -> Int { x }"),
        top("whenever 3 > 2 { }"),
        inside("whenever 3 > 2 { }"),
        top("every 1.day { }"),
        inside("every 1.day { }"),
        on("box Shell { }"),
        on("stream Text { }"),
        on("later 3.days { }"),
        on("start Other(person)"),
        on("tell Other(person) Ping()"),
        on("end"),
        on("fail \"x\""),
        on("close finish"),
        on("parallel { }"),
        on("let a = compute { 1 }"),
        on("decide x { }"),
        on("while true { }"),
        on("cleanup { }"),
        on("suppress 5.minutes"),
        on("forget person"),
        on("let a = release(m.text)"),
        on("let a = endorse(m.text)"),
        on("let a = $5"),
        on("let a = 1.5"),
        on("wait for Message(x)"),
        on("let a = think<Text>(Context(m.text), tools: [send])?"),
        on("let a = think<Text>(Context(m.text), max: 5)?"),
    ];
    for program in &not_yet {
        let got = errors(program);
        assert!(got.contains("not supported yet"), "{program}\n{got}");
    }
}

#[test]
fn a_rule_that_is_not_understood_is_never_dropped() {
    for rule in [
        "forbid *",
        "forbid",
        "forbid send else ask",
        "forbid send unless true",
        "forbid send if",
        "forbid send if true or",
        "forbid send(_, _) touches files",
        "forbid send(_, _, _)",
        "forbid send(_, \"secret\")",
        "forbid send true",
        "forbid \"send\"",
        "forbids send",
        "Forbid send",
        "allow send(_, _) if count(send, in: soon) < 3",
        "allow send(_, _) if to == person",
    ] {
        errors(&inside(&format!("  {rule}")));
        errors(&top(rule));
    }
    let got = errors(&top("allow send(_, _)"));
    assert!(got.contains("only be written inside an agent"), "{got}");
}
