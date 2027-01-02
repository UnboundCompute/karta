//! What an error undoes, and what goes on after it.

use karta::adapters::ModelResult;

use super::{REPLY, hang};
use crate::common::fakes::Script;
use crate::common::*;

const NOTE: &str = "SELECT value FROM \"Helper.Note\"";

#[test]
fn a_failing_case_is_tried_twice_and_keeps_the_event_from_the_ai() {
    let b = Bench::new(
        "bad-case",
        &agent(&format!(
            "  data Log(line: Text) writer Helper keep 7.days
  case Message(m) if m.text == \"bad\" {{ Log.add(\"undone\")  Log.add(\"{{1 / 0}}\") }}
  case Message(m) {{ Log.add(\"other {{m.text}}\")  continue }}
{REPLY}"
        )),
    );
    b.tell("bad");
    b.tell("good");
    assert_eq!(b.texts(), ["answer to: good"]);
    assert_eq!(
        b.rows("SELECT line FROM \"Helper.Log\""),
        ["other bad", "other good"]
    );
    let reports = b.reports();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].contains("divided by zero"), "{reports:?}");
    assert_eq!(
        b.rows("SELECT outcome FROM karta_events"),
        ["failed", "delivered"]
    );
}

#[test]
fn an_error_undoes_its_block_and_ends_only_that_work() {
    let b = Bench::new(
        "bad-work",
        &agent(
            "  allow send(to, _) if to == person
  data Log(line: Text) writer Helper keep 7.days
  on Message(m) as reply {
    Log.add(\"earlier\")
    let a = think<Text>(Context(m.text))?
    Log.add(\"undone\")
    send(person, \"never\")
    if m.text == \"bad\" { let x = 1 / 0  Log.add(\"{x}\") }
    send(person, a)?
  }",
        ),
    );
    b.tell("bad");
    assert_eq!(b.chat.attempts().len(), 0);
    assert_eq!(b.rows("SELECT line FROM \"Helper.Log\""), [""; 0]);
    assert!(b.reports()[0].contains("The work `reply` stopped"));
    assert!(b.reports()[0].ends_with("What it had done was taken back"));
    b.tell("good");
    assert_eq!(b.texts(), ["never", "answer to: good"]);
}

#[test]
fn a_long_loop_is_stopped_and_stop_still_works() {
    let mut body = String::from("var n = 0\n let ten = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]\n");
    let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    for n in names {
        body += &format!("for {n} in ten {{ ");
    }
    body += "n = n + 1";
    body += &" }".repeat(names.len());
    let b = Bench::new(
        "loop",
        &agent(&format!(
            "  allow send(to, _) if to == person
  case Message(m) if m.text == \"stop\" {{ send(person, \"stopped\")  handled }}
  on Message(m) as reply {{ {body}\n send(person, \"{{n}}\")? }}"
        )),
    );
    b.say("go");
    b.tell("stop");
    assert_eq!(b.texts(), ["stopped"]);
    assert!(
        b.reports()[0].contains("A turn must be short"),
        "{:?}",
        b.reports()
    );
}

#[test]
fn a_value_changed_by_others_since_it_was_read_is_a_conflict() {
    let b = Bench::new(
        "conflict",
        &agent(
            "  data Note(name: Text key, value: Int) writer Helper keep forever
  case Message(m) if m.text == \"set\" { Note.set(\"n\", 100)  handled }
  on Message(m) as reply {
    let old = match Note.get(\"n\") { Some(r) => r.value  None => 0 }
    let a = think<Text>(Context(m.text))?
    if m.text == \"again\" { let seen = Note.get(\"n\") }
    Note.set(\"n\", old + 1)
  }",
        ),
    );
    b.tell("one");
    assert_eq!(b.rows(NOTE), ["1"]);
    b.model.plan([hang("x")]);
    b.say("two");
    until("asked", || b.model.asked().len() == 2);
    b.say("set");
    until("set", || b.rows(NOTE) == ["100"]);
    b.model.release();
    b.idle();
    assert!(b.rows(NOTE) == ["100"]);
    assert!(b.reports()[0].contains("Conflict"), "{:?}", b.reports());
}

#[test]
fn an_ai_failure_ends_the_work_and_is_reported() {
    let b = Bench::new("ai-fails", &agent(REPLY));
    b.model
        .plan([Script::Say(ModelResult::Refused), hang("too late")]);
    b.tell("hi");
    assert!(b.reports()[0].contains("was refused by the AI"));
    b.say("slow");
    until("asked", || b.model.asked().len() == 2);
    // The time limit of the model is five minutes, and it gets a little more to say so.
    b.advance(300 * SECOND);
    b.handle().look(|_| ()).unwrap();
    assert_eq!(b.reports().len(), 1);
    b.advance(5 * SECOND);
    b.idle();
    assert!(b.reports()[1].contains("took too long"));
    // Its answer comes too late to be used, but it was paid for.
    let used = "SELECT input || ' ' || output FROM karta_usage";
    assert_eq!(b.rows(used), ["10 3"]);
    b.model.release();
    until("counted", || b.rows(used).len() == 2);
    assert_eq!(b.texts(), [""; 0]);
}

#[test]
fn a_saved_ai_call_is_read_in_its_old_and_new_form() {
    use karta::ai::Question;
    let old = Question::read(r#"["Be kind.","Hi"]"#).unwrap();
    assert_eq!((old.role.as_str(), old.parts.len()), ("", 2));
    let new = Question::read(r#"{"role":"Be kind.","parts":["Hi"]}"#).unwrap();
    assert_eq!((new.role.as_str(), new.parts.len()), ("Be kind.", 1));
}

#[test]
fn a_report_says_where_it_failed_and_the_writer_sees_only_why() {
    let b = Bench::new(
        "errors_place",
        "use chat { Message, send }
fn half(n: Int) -> Int {
  let all = 10
  return all / n
}
agent Shop(person: Person) {
  starts and receives Message(m) if m.from == person
  allow send(_, _)
  on Message(m) if m.text == \"caught\" { try { let _ = half(0) } except e { send(person, e.why) } }
  on Message(m) { let _ = half(0) }
}
",
    );
    b.tell("caught");
    assert_eq!(b.texts(), ["A number was divided by zero"]);
    b.tell("go");
    let reports = b.reports();
    assert!(
        reports[0].contains("divided by zero (") && reports[0].contains(", line 4)"),
        "{reports:?}"
    );
}
