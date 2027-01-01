//! Answers that are sent while they are written.

use super::*;

const STREAM: &str = "  allow send(to, _) if to == person
  on Message(m) as a {
    send(person, think<Stream<Text>>(Context(m.text)))
  }";

#[test]
fn a_stream_is_sent_once_as_a_whole() {
    let mut b = Bench::new("stream", &agent(STREAM));
    b.model.plan([
        hang("never used"),
        Script::Say(ModelResult::Answer("all of it".into())),
    ]);
    b.say("x");
    until("asked", || b.model.asked().len() == 1);
    assert_eq!(b.texts(), [""; 0]);
    b.restart_after_a_crash(&agent(STREAM));
    until("sent", || b.texts() == ["all of it"]);
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["all of it"]);
}
