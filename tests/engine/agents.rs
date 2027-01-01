//! Which agent gets an event, and what happens to one that nobody takes.

use crate::common::*;

#[test]
fn a_starting_event_makes_one_agent_and_a_repeat_is_ignored() {
    let text = "use chat { Message, send }
keep history 30.days
agent Order(code: Text) {
  starts on Message(o) if o.text == code
  allow send(to, _) if to == o.from
  on Message(m) { send(o.from, \"started {code}\")? }
}
";
    let b = Bench::new("starts", text);
    b.tell("a1");
    b.tell("a1");
    b.say_as("bob", "a1");
    b.idle();
    assert_eq!(b.texts(), ["started a1"]);
    assert_eq!(b.reports().len(), 1);
    assert!(b.reports()[0].contains("from bob"));
}

#[test]
fn an_event_no_agent_takes_is_held_for_an_hour_and_then_reported() {
    let text = "use chat { Message, send }
keep history 30.days
agent Room(person: Person) {
  starts and receives Message(m) if m.from == person and m.text == \"open\"
  receives Message(m) if m.from == person
  allow send(to, _) if to == person
  on Message(m) { send(person, m.text)? }
}
";
    let b = Bench::new("held", text);
    b.tell("early");
    b.say_as("bob", "lost");
    b.idle();
    assert_eq!(b.texts().len(), 0);
    b.tell("open");
    let mut texts = b.texts();
    texts.sort();
    assert_eq!(texts, ["early", "open"]);
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.reports(), ["No agent took the event e1 from bob"]);
}
