//! Actions, webhooks and tools written in the program.

use super::{errors, on, one, top};
use crate::common::*;

#[test]
fn a_secret_cannot_leave_through_a_result_or_a_text() {
    one(
        &top("\naction a() -> Text { return secret(\"KEY_A\") }"),
        "10:29",
        "What this gives must be a Text, not a text with a secret",
    );
    one(
        &top("\naction a() { fail \"no {secret(\"KEY_A\")}\" }"),
        "10:19",
        "The reason after `fail` must be a Text, not a text with a secret",
    );
    let text =
        "\naction a() { http.get(\"http://x\", headers: { A: \"Bearer {secret(\"KEY_A\")}\" })? }";
    compile(&top(text));
}

#[test]
fn the_web_is_reached_only_from_an_action() {
    let got = errors(&on("let r = http.get(\"http://x\")?"));
    assert!(
        got.contains("`http` can only be used in an `action`"),
        "{got}"
    );
}

#[test]
fn the_code_of_an_action_must_give_its_result() {
    one(
        &top("\naction a() -> Text { let b = 1 }"),
        "10:8",
        "This code can end without giving its result",
    );
}

#[test]
fn names_that_are_built_in_stay_so() {
    one(
        &top("\naction run() { }"),
        "10:8",
        "`run` is built in already",
    );
}

#[test]
fn a_webhook_gives_its_own_event() {
    let got = errors(&top("\nevent E(x: Id) from webhook \"/x\" { return 5 }
event F(x: Id) from webhook \"/x\" { return F(x: body[\"id\"].id) }
event G(x: Id) from webhook \"/api/x\" { return G(x: body[\"id\"].id) }"));
    for part in [
        "What this gives must be",
        "Another event already comes from this path",
        "The chat page uses this path",
    ] {
        assert!(got.contains(part), "no `{part}` in\n{got}");
    }
}

#[test]
fn an_adapter_is_a_plain_file() {
    let dir = folder("adapter");
    let text = "type Level = Low | High
data Ticket { by: Person  open: Bool = true }
fn word(l: Level) -> Text { return match l { Low => \"low\"  High => \"high\" } }
event Called(id: Id, by: Person) from webhook \"/calls\" signed hmac(\"X-Sign\", secret(\"KEY_A\")) {
  return Called(id: body[\"id\"].id, by: Person(\"desk\", body[\"by\"].id))
}
action ring(to: Person) { http.post(\"http://127.0.0.1:1/ring\", form: { to: to.id_in(\"desk\") })? }
tool raise(ticket: Ticket, level: Level) -> Text \"Raises a ticket\" { return word(level) }
";
    std::fs::write(dir.join("desk.kr"), text).unwrap();
    let main = "import \"desk.kr\"
model Main = claude(\"test-model\")
agent Help(you: Person) uses model Main {
  starts and receives Called(c) if c.by == you
  on Called(c) as help {
    let t = Ticket.add(by: you)
    think<Text>(Context(t), tools: [raise])?
    ring(you)?
  }
}
";
    try_compile(main, &dir).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn an_action_does_not_reach_data_through_a_function() {
    let got = errors(&top("\ndata Note { text: Text }
fn stored() -> Int { return Note.size }
action a() -> Int { return stored() }"));
    assert!(got.contains("`stored`"), "{got}");
}
