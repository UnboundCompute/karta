//! What a "stop" ends, and what it leaves alone.

use super::{REPLY, hang};
use crate::common::fakes::Fate;
use crate::common::*;

pub(super) const STOP: &str = "  case Message(m) if m.text.is(\"stop\") { cancel all  handled }\n";

#[test]
fn stop_works_while_the_ai_hangs() {
    let b = Bench::new("stop", &agent(&format!("{STOP}{REPLY}")));
    b.model.plan([hang("too late")]);
    b.say("hi");
    until("asked", || b.model.asked().len() == 1);
    let since = std::time::Instant::now();
    b.tell(" Stop ");
    assert!(since.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(b.rows("SELECT state FROM karta_work"), ["cancelled"]);
    b.model.release();
    until("thrown away", || {
        b.logs()
            .iter()
            .any(|l| l == "A late AI answer was thrown away")
    });
    b.tell("again");
    assert_eq!(b.texts(), ["answer to: again"]);
    assert_eq!(
        b.rows("SELECT state FROM karta_thinks"),
        ["dropped", "answered"]
    );
}

#[test]
fn what_was_just_asked_for_still_happens() {
    let b = Bench::new(
        "just-asked",
        &agent(
            "  allow send(to, _) if to == person
  case Message(m) if m.text == \"stop\" { send(person, \"first\")  continue }
  case Message(m) if m.text == \"stop\" { send(person, \"bye\")  cancel all  do after()  handled }
  on Message(m) as reply { wait for 5.seconds  send(person, m.text)? }
  work after() { send(person, \"after\")? }",
        ),
    );
    b.tell("one");
    b.tell("two");
    b.tell("stop");
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.texts(), ["first", "bye", "after"]);
}

#[test]
fn cancel_all_drops_unsent_actions_and_earlier_events_but_not_later_ones() {
    let b = Bench::new("drops", &agent(&format!("{STOP}{REPLY}")));
    b.model.plan([hang("late")]);
    b.say("one");
    until("asked", || b.model.asked().len() == 1);
    for t in ["two", "stop", "three"] {
        b.say(t);
    }
    b.idle();
    assert_eq!(b.texts(), ["answer to: three"]);
    b.model.release();
    assert_eq!(
        b.rows("SELECT state FROM karta_work ORDER BY id"),
        ["cancelled", "dropped", "done"]
    );
}

#[test]
fn a_cancelled_action_with_a_lost_result_is_not_sent_again() {
    let b = Bench::new("cancel-lost", &agent(&format!("{STOP}{REPLY}")));
    b.chat.plan(&[Fate::LoseBefore]);
    b.tell("hi");
    b.tell("stop");
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.chat.attempts().len(), 1);
    assert!(b.reports()[0].contains("may or may not have happened"));
}

#[test]
fn a_cancelled_action_that_still_finishes_is_not_reported() {
    let b = Bench::new("cancel-late", &agent(&format!("{STOP}{REPLY}")));
    b.chat.plan(&[Fate::LoseBefore, Fate::Hang]);
    b.tell("hi");
    b.advance(SECOND);
    until("sent again", || b.chat.attempts().len() == 2);
    b.say("stop");
    until("cancelled", || {
        b.rows("SELECT stop FROM karta_actions") == ["1"]
    });
    b.chat.release();
    b.idle();
    assert_eq!(b.texts().len(), 1);
    assert_eq!(b.reports(), [""; 0]);
}

#[test]
fn cancel_name_stops_only_that_name_and_keeps_its_events() {
    let b = Bench::new(
        "cancel-name",
        &agent(
            "  allow send(to, _) if to == person
  case Message(m) if m.text == \"skip\" { cancel reply  handled }
  case Message(m) if m.text == \"one\" { do side()  continue }
  work side() { wait for 1.seconds  send(person, \"side\")? }
  on Message(m) as reply {
    let a = think<Text>(Context(m.text))?
    send(person, a)?
  }",
        ),
    );
    b.model.plan([hang("late")]);
    b.say("one");
    until("asked", || b.model.asked().len() == 1);
    b.say("two");
    b.tell("skip");
    b.advance(SECOND);
    b.idle();
    assert_eq!(b.texts(), ["answer to: two", "side"]);
}

#[test]
fn work_can_stop_itself_and_everything_else() {
    let b = Bench::new(
        "stop-inside",
        &agent(
            "  allow send(to, _) if to == person
  case Message(m) if m.text == \"first\" { do slow(m.text)  handled }
  case Message(m) if m.text == \"all\" { do slow(m.text)  continue }
  on Message(m) as reply {
    send(person, \"bye {m.text}\")
    if m.text == \"all\" { cancel all }
    if m.text == \"self\" { cancel }
    send(person, \"after {m.text}\")
  }
  work slow(t: Text) { wait for 5.seconds  send(person, \"slow {t}\") }",
        ),
    );
    b.tell("first");
    b.tell("all");
    b.tell("self");
    b.tell("none");
    b.advance(HOUR);
    b.idle();
    // What a case asked for because of the same event is spared, and older work is not.
    assert_eq!(
        b.texts(),
        [
            "bye all",
            "after all",
            "bye self",
            "bye none",
            "after none",
            "slow all"
        ]
    );
    assert_eq!(b.reports(), [""; 0]);
}
