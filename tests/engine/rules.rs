//! `allow` and `forbid`, also when they change while something waits.

use crate::common::fakes::Fate;
use crate::common::*;

#[test]
fn nothing_is_sent_without_a_fitting_allow() {
    let text = agent(
        "  allow send(to, _) if to == person and not m_is_bad(to)
  on Message(m) as reply { send(person, m.text)? }",
    );
    // A name that does not exist is a mistake, not a rule that is left out.
    assert!(try_compile(&text, std::path::Path::new(".")).is_err());
    let text = agent(
        "  allow send(to, _) if 1 / 0 == 1
  on Message(m) as reply { send(person, m.text)? }",
    );
    let b = Bench::new("allow-error", &text);
    b.tell("hi");
    assert_eq!(b.chat.attempts().len(), 0);
}

#[test]
fn an_error_in_a_forbid_forbids() {
    let text = agent(
        "  data Check(who: Person key, passed: Bool) writer Helper keep forever
  allow send(to, _) if to == person
  forbid send(to, _) if not Check.get(to).passed
  case Message(m) if m.text == \"pass\" { Check.set(m.from, true)  continue }
  on Message(m) as reply { send(person, m.text)? }",
    );
    let b = Bench::new("forbid-error", &text);
    b.tell("hi");
    assert_eq!(b.chat.attempts().len(), 0);
    b.tell("pass");
    assert_eq!(b.texts(), ["pass"]);
}

#[test]
fn a_rule_changed_while_an_action_waits_is_applied_when_it_is_sent() {
    let lines = "  allow send(to, _) if to == person
  case Message(m) { send(person, m.text) handled }";
    let b = Bench::new("rule-change", &agent(lines));
    b.chat.plan(&[Fate::Hang]);
    b.say("one");
    until("sending", || b.chat.attempts().len() == 1);
    b.say("two");
    b.say("three");
    until("asked", || {
        b.rows("SELECT id FROM karta_actions WHERE state = 'asked'")
            .len()
            == 2
    });
    let newer = agent(lines) + "forbid send(_, text) if text == \"two\"\n";
    b.handle().replace(compile(&newer)).unwrap().unwrap();
    b.chat.release();
    b.idle();
    assert_eq!(b.texts(), ["one", "three"]);
    assert_eq!(
        b.reports(),
        ["`send` was blocked by the rules: one forbids it, or none allows it"]
    );
}

#[test]
fn a_rule_changed_after_a_lost_result_stops_the_resend() {
    let lines = "  allow send(to, _) if to == person
  case Message(m) { send(person, m.text) handled }";
    let b = Bench::new("rule-resend", &agent(lines));
    b.chat.plan(&[Fate::LoseBefore]);
    b.tell("one");
    let newer = agent(lines) + "forbid send\n";
    b.handle().replace(compile(&newer)).unwrap().unwrap();
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.chat.attempts().len(), 1);
    assert!(b.reports()[0].starts_with("`send` may or may not have happened"));
}

#[test]
fn say_gives_what_became_of_it() {
    let b = Bench::new(
        "say-value",
        "agent Helper(person: Person) {
  allow send(to, t) if not t.contains(\"bad\")
  on Message(m) {
    match say(person, m.text, exact: true) {
      Done(s) => report(\"done\")
      _ => report(\"not sent\")
    }
    say(person, \"more\", exact: true)
  }
}
",
    );
    b.tell("good");
    b.tell("bad");
    assert_eq!(b.texts(), ["good", "more", "more"]);
    assert_eq!(b.reports(), ["done", "not sent"]);
}
