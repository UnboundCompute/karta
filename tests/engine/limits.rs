//! `limit`: how many places there are, and when one comes free.

use crate::common::fakes::Fate;
use crate::common::*;

#[test]
fn a_limit_for_the_whole_program_lets_one_of_100_agents_through() {
    let text = agent(
        "  allow send(to, _) if to == person
  on Message(m) as reply { send(person, \"hello\")? }",
    ) + "forbid send if count(send) >= 1\n";
    let b = Bench::new("limit-all", &text);
    // The first one stays on its way, so the others meet a place that is only reserved.
    b.chat.plan(&[Fate::Hang]);
    let gate = std::sync::Barrier::new(100);
    std::thread::scope(|s| {
        for i in 0..100 {
            let (b, gate) = (&b, &gate);
            s.spawn(move || {
                gate.wait();
                b.say_as(&format!("person {i}"), "hi");
            });
        }
    });
    until("99 blocked", || {
        b.rows("SELECT id FROM karta_actions WHERE state = 'blocked'")
            .len()
            == 99
    });
    until("sending", || !b.chat.attempts().is_empty());
    assert_eq!(b.chat.attempts().len(), 1);
    b.chat.release();
    b.idle();
    assert_eq!(b.texts(), ["hello"]);
    assert_eq!(b.rows("SELECT action FROM karta_places").len(), 1);
    assert_eq!(b.reports().len(), 99);
    assert!(b.reports()[0].contains("waiting does not help"));
}

#[test]
fn a_limit_inside_an_agent_lets_one_of_100_through() {
    let text = agent(
        "  allow send(to, _) if to == person
  forbid send if count(send) >= 1
  on Message(m) as reply(m.id) { send(person, \"hello\")? }",
    );
    let b = Bench::new("limit-one", &text);
    std::thread::scope(|s| {
        for _ in 0..100 {
            s.spawn(|| b.say("hi"));
        }
    });
    b.idle();
    assert_eq!(b.texts(), ["hello"]);
    // The limit is for one agent. Another person has another one.
    b.say_as("bob", "hi");
    b.idle();
    assert_eq!(b.texts().len(), 2);
}

#[test]
fn a_hundred_sends_in_one_turn_share_one_place() {
    let text = agent(
        "  allow send(to, _) if to == person
  forbid send if count(send) >= 1
  case Message(m) {
    let ten = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
    for a in ten { for b in ten { send(person, \"{a} {b}\") } }
    handled
  }",
    );
    let b = Bench::new("limit-turn", &text);
    b.tell("go");
    assert_eq!(b.texts(), ["1 1"]);
    assert_eq!(b.reports().len(), 99);
}

#[test]
fn a_place_with_a_time_comes_free() {
    let text = agent(
        "  allow send(to, _) if to == person
  forbid send if count(send, to: person, in: 1.hour) >= 2
  data Saw(line: Text) writer Helper keep 7.days
  on Message(m) as reply {
    match send(person, m.text) {
      Blocked(Limit(Some(t))) => Saw.add(\"free at {t}\")
      Blocked(Limit(None)) => Saw.add(\"never\")
      Blocked(Rule) => Saw.add(\"rule\")
      _ => {}
    }
  }",
    );
    let b = Bench::new("limit-time", &text);
    b.tell("1");
    b.advance(60 * SECOND);
    b.tell("2");
    b.tell("3");
    assert_eq!(b.texts(), ["1", "2"]);
    // The first place ends one hour after the start.
    let want = karta::value::show_time(START + HOUR);
    assert!(b.rows("SELECT line FROM \"Helper.Saw\"")[0].contains(&format!("free at {want}")));
    b.advance(HOUR - 60 * SECOND - 1);
    b.tell("4");
    b.advance(1);
    b.tell("5");
    b.tell("6");
    assert_eq!(b.texts(), ["1", "2", "5"]);
}

#[test]
fn a_rule_wins_over_a_limit() {
    let text = agent(
        "  allow send(to, _) if to == person
  forbid send if count(send, in: 1.hour) >= 1
  forbid send(_, text) if text.has(\"secret\")
  on Message(m) as reply { send(person, m.text)? }",
    );
    let b = Bench::new("rule-wins", &text);
    b.tell("hi");
    b.tell("secret");
    assert_eq!(b.texts(), ["hi"]);
    assert!(
        b.logs()
            .iter()
            .any(|l| l.contains("was blocked by the rules"))
    );
}

#[test]
fn a_certain_failure_gives_its_place_back_and_an_unknown_one_does_not() {
    let text = agent(
        "  allow send(to, _) if to == person
  forbid send if count(send) >= 1
  on Message(m) as reply { send(person, m.text)? }",
    );
    let b = Bench::new("give-back", &text);
    b.chat.plan(&[Fate::Fail, Fate::LoseBefore]);
    b.tell("1");
    b.say("2");
    until("lost", || b.chat.attempts().len() == 2);
    b.idle();
    b.tell("3");
    // The second is not known to have failed, so it still holds the only place.
    assert_eq!(b.chat.attempts().len(), 2);
    b.advance(SECOND);
    b.idle();
    assert_eq!(b.texts(), ["2"]);
}
