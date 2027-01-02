//! Mistakes that the checker must catch.

use super::{SEND, case, errors, inside, on, one, top};
use crate::common::*;

#[test]
fn unknown_names_and_fields() {
    one(
        &on("send(person, nobody)?"),
        "8:14",
        "There is no name called `nobody`",
    );
    one(
        &on("sned(person, \"a\")"),
        "8:1",
        "There is no function called `sned`",
    );
    one(
        &inside("forbid sned"),
        "8:8",
        "There is no action called `sned`",
    );
    one(
        &inside("forbid send(to, _) if to.age == 5"),
        "8:26",
        "A Person has no field `age`",
    );
    one(
        &inside("forbid send if count(send, who: person) > 3"),
        "8:28",
        "`send` has no input called `who`",
    );
    one(
        &on("let a = \"{nobody}\""),
        "8:11",
        "There is no name called `nobody`",
    );
}

#[test]
fn wrong_types_and_numbers_of_inputs() {
    one(&on("send(person)?"), "8:1", "`send` takes 2 inputs but 1");
    one(
        &on("send(\"ann\", \"a\")?"),
        "8:6",
        "The input `to` must be a Person",
    );
    one(
        &inside("forbid send(to, _) if to == 5"),
        "8:23",
        "A Person can never equal an Int",
    );
    one(
        &inside("forbid send if count(send, to: 5) > 3"),
        "8:32",
        "The input `to` must be a Person",
    );
    one(&on("if 5 { }"), "8:4", "This condition must be a Bool");
    one(&on("let a = \"x\" + 5"), "8:9", "`+` does not work between");
    one(
        &on("match send(person, \"a\") { Unknown => {} }"),
        "8:1",
        "This `match` does not say what to do with",
    );
    one(&on("let a = 1\na = 2"), "9:1", "`a` cannot change");
}

#[test]
fn a_case_cannot_pause() {
    one(
        &case("let a = think<Text>(Context(m.text))?"),
        "8:9",
        "A case cannot pause, so `think`",
    );
    one(
        &case("wait for 3.seconds"),
        "8:1",
        "A case cannot pause, so `wait`",
    );
    for line in [
        "let r = send(person, \"x\")",
        "send(person, \"x\")?",
        "match send(person, \"x\") { _ => {} }",
    ] {
        let got = errors(&case(line));
        assert!(got.contains("cannot use the result of `send`"), "{got}");
    }
}

#[test]
fn an_event_needs_someone_who_handles_it() {
    one(
        &agent(SEND),
        "4:23",
        "Nothing in `Helper` handles `Message`",
    );
}

#[test]
fn only_the_writer_writes() {
    let program = "use chat { Message, send }
keep history 30.days
data Log(line: Text) writer Clerk keep 7.days
agent Clerk(person: Person) {
  starts and receives Message(m) if m.from == person and m.text == \"a\"
  on Message(m) { Log.add(m.text) }
}
agent Reader(person: Person) {
  starts and receives Message(m) if m.from == person and m.text == \"b\"
  on Message(m) { Log.add(m.text) }
}
";
    one(program, "10:19", "`Reader` may not write `Log`");
}

#[test]
fn duplicate_names() {
    let data = "data A(x: Text) writer Helper keep forever\n";
    one(&top(&data.repeat(2)), "10:6", "`A` is already defined");
    let twice =
        "type P = Two(a: Int, b: Int)\nfn f(p: P) -> Int { match p { Two(x, x) => return x } }";
    assert!(errors(&top(twice)).contains("`x` is already defined"));
    one(
        &inside("work w() {}\nwork w() {}"),
        "9:6",
        "`w` is already defined",
    );
    one(
        &inside("data D(x: Text, x: Text) writer Helper keep forever"),
        "8:17",
        "`x` is already defined",
    );
    let agents = agent("  on Message(m) {}");
    let twice = format!("{agents}{}", agents.split_once("days\n").unwrap().1);
    assert!(errors(&twice).contains("`Helper` is already defined"));
}

#[test]
fn a_rule_keeps_the_key_of_the_agent_in_reach() {
    let rule = inside("allow send(person, _) if person == person");
    assert!(errors(&rule).contains("`person` is the key of this agent"));
}

#[test]
fn a_rule_or_a_condition_draws_no_random_number() {
    one(
        &inside("forbid send if random(1, 2) == 1"),
        "8:16",
        "A rule cannot draw a random number",
    );
    one(
        &inside("on Message(m) if random(1, 2) == 1 { }"),
        "8:18",
        "A condition cannot draw a random number",
    );
    one(
        &on("let a = random(6)"),
        "8:9",
        "`random` takes two whole numbers",
    );
}

#[test]
fn a_wrong_form_of_a_time_is_found_early() {
    one(
        &on("let a = now.format(\"%H %\")"),
        "8:20",
        "`%H %` is no form of a time",
    );
    one(
        &on("let a = Time(2026, 1)"),
        "8:9",
        "A `Time` is made of a year, a month and a day",
    );
}

#[test]
fn a_mark_at_the_start_of_a_file_is_no_part_of_it() {
    one(
        &format!("\u{feff}{}", on("let a = b")),
        "8:9",
        "There is no name",
    );
    one("\u{feff}agents", "1:1", "Expected");
}

#[test]
fn a_value_that_may_be_missing_is_called_as_it_is_written() {
    one(
        &on("let a: Int = [1].first"),
        "8:14",
        "This value must be an Int, not an Int?",
    );
}

#[test]
fn a_case_says_what_its_message_is_called() {
    let got = errors(&inside(
        "case if message.text == \"a\" { send(person, m.text) }",
    ));
    assert!(
        got.contains("The message is called `message` here"),
        "{got}"
    );
}
