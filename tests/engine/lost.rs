//! Sends whose result never came.

use super::REPLY;
use crate::common::fakes::Fate;
use crate::common::*;

#[test]
fn a_lost_result_is_sent_again_with_the_same_key_and_bytes() {
    let b = Bench::new("lost", &agent(REPLY));
    b.chat
        .plan(&[Fate::LoseAfter, Fate::LoseBefore, Fate::Fail, Fate::Deliver]);
    b.tell("hi");
    for _ in 0..3 {
        b.advance(10 * SECOND);
        b.idle();
    }
    let attempts = b.chat.attempts();
    assert_eq!(attempts.len(), 4);
    for a in &attempts {
        assert_eq!((&a.key, &a.bytes), (&attempts[0].key, &attempts[0].bytes));
    }
    assert_eq!(b.texts(), ["answer to: hi"]);
    assert_eq!(b.rows("SELECT state FROM karta_work"), ["done"]);
    assert_eq!(b.reports().len(), 0);
}

#[test]
fn a_send_that_hangs_counts_as_lost() {
    let b = Bench::new("hang-send", &agent(REPLY));
    b.chat.plan(&[Fate::Hang]);
    b.say("hi");
    until("sending", || b.chat.attempts().len() == 1);
    b.advance(10 * SECOND);
    until("lost", || {
        b.rows("SELECT state FROM karta_actions") == ["recovering"]
    });
    b.advance(SECOND);
    b.idle();
    assert_eq!(b.chat.attempts().len(), 2);
    assert_eq!(b.texts().len(), 1);
    // The first attempt now arrives after all, and the service ignores it.
    b.chat.release();
    b.idle();
    assert_eq!(b.texts().len(), 1);
}

#[test]
fn recovery_gives_up_after_a_day() {
    let b = Bench::new(
        "give-up",
        &agent(
            "  allow send(to, _) if to == person
  data Saw(line: Text) writer Helper keep 7.days
  on Message(m) as reply {
    match send(person, m.text) { Unknown => Saw.add(\"unknown\")  _ => {} }
  }",
        ),
    );
    b.chat.plan(&vec![Fate::LoseBefore; 500]);
    b.tell("hi");
    for _ in 0..150 {
        b.advance(600 * SECOND);
        b.idle();
    }
    assert_eq!(b.rows("SELECT state FROM karta_actions"), ["unknown"]);
    assert_eq!(b.rows("SELECT line FROM \"Helper.Saw\"").len(), 1);
    let n = b.chat.attempts().len();
    b.advance(24 * HOUR);
    b.idle();
    assert_eq!(b.chat.attempts().len(), n);
}
