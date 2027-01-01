//! What the engine promises, one behaviour a test.

mod common;

use common::fakes::{Fate, Script};
use common::*;
use karta::adapters::{Incoming, ModelResult};
use karta::engine::Hook;
use karta::store::EngineError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const REPLY: &str = "  allow send(to, _) if to == person
  on Message(m) as reply {
    let answer = think<Text>(Context(role, m.text))?
    send(person, answer)?
  }";

fn hang(answer: &str) -> Script {
    Script::Hang(ModelResult::Answer(answer.into()))
}

#[test]
fn the_example_program_answers_and_remembers() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let text = std::fs::read_to_string(folder.join("helper.kr")).unwrap();
    let program = try_compile(&text, &folder).unwrap();
    let b = Bench::new("example", &agent(REPLY));
    b.handle().replace(program).unwrap().unwrap();
    b.model.say(&["Hi Ann", "Fine"]);
    b.tell("hello");
    b.tell("how are you");
    assert_eq!(b.texts(), ["Hi Ann", "Fine"]);
    let asked = b.model.asked();
    assert_eq!(
        asked[1].role,
        "You are a kind helper talking with ann.\nAnswer in one or two short sentences. Say so when you do not know.\n"
    );
    assert_eq!(
        asked[1].parts,
        ["Person: hello\nHelper: Hi Ann\nPerson: how are you"]
    );
    assert_eq!(b.reports(), [""; 0]);
}

#[test]
fn an_event_is_saved_once() {
    let b = Bench::new("once", &agent(REPLY));
    let e = |text: &str| Incoming {
        id: "same".into(),
        from: "ann".into(),
        text: text.into(),
    };
    assert!(b.handle().event(e("hi")).unwrap());
    assert!(!b.handle().event(e("hi")).unwrap());
    b.idle();
    assert_eq!(b.texts().len(), 1);
    assert_eq!(b.reports().len(), 0);
    assert!(!b.handle().event(e("other")).unwrap());
    b.idle();
    assert_eq!(b.texts().len(), 1);
    assert!(b.reports()[0].contains("with other content"));
}

// Limits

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
        b.rows("SELECT id FROM actions WHERE state = 'blocked'")
            .len()
            == 99
    });
    until("sending", || !b.chat.attempts().is_empty());
    assert_eq!(b.chat.attempts().len(), 1);
    b.chat.release();
    b.idle();
    assert_eq!(b.texts(), ["hello"]);
    assert_eq!(b.rows("SELECT action FROM places").len(), 1);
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
    assert!(b.rows("SELECT row FROM data")[0].contains(&format!("free at {want}")));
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

// Rules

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
  case Message(m) if m.text == \"pass\" { Check.set(m.from, true) }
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
        b.rows("SELECT id FROM actions WHERE state = 'asked'").len() == 2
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

// Lost results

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
    assert_eq!(b.rows("SELECT state FROM work"), ["done"]);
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
        b.rows("SELECT state FROM actions") == ["recovering"]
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
    assert_eq!(b.rows("SELECT state FROM actions"), ["unknown"]);
    assert_eq!(b.rows("SELECT row FROM data").len(), 1);
    let n = b.chat.attempts().len();
    b.advance(24 * HOUR);
    b.idle();
    assert_eq!(b.chat.attempts().len(), n);
}

// Stopping

const STOP: &str = "  case Message(m) if m.text.is(\"stop\") { cancel all  handled }\n";

#[test]
fn stop_works_while_the_ai_hangs() {
    let b = Bench::new("stop", &agent(&format!("{STOP}{REPLY}")));
    b.model.plan([hang("too late")]);
    b.say("hi");
    until("asked", || b.model.asked().len() == 1);
    let since = std::time::Instant::now();
    b.tell(" Stop ");
    assert!(since.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(b.rows("SELECT state FROM work"), ["cancelled"]);
    b.model.release();
    until("thrown away", || {
        b.logs()
            .iter()
            .any(|l| l == "A late AI answer was thrown away")
    });
    b.tell("again");
    assert_eq!(b.texts(), ["answer to: again"]);
    assert_eq!(b.rows("SELECT state FROM thinks"), ["dropped", "answered"]);
}

#[test]
fn what_was_just_asked_for_still_happens() {
    let b = Bench::new(
        "just-asked",
        &agent(
            "  allow send(to, _) if to == person
  case Message(m) if m.text == \"stop\" { send(person, \"first\") }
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
        b.rows("SELECT state FROM work ORDER BY id"),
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
fn cancel_name_stops_only_that_name_and_keeps_its_events() {
    let b = Bench::new(
        "cancel-name",
        &agent(
            "  allow send(to, _) if to == person
  case Message(m) if m.text == \"skip\" { cancel reply  handled }
  case Message(m) if m.text == \"one\" { do side() }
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
  case Message(m) if m.text == \"all\" { do slow(m.text) }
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
        ["bye all", "bye self", "bye none", "after none", "slow all"]
    );
    assert_eq!(b.reports(), [""; 0]);
}

// Names

#[test]
fn queue_runs_one_after_another() {
    let b = Bench::new("queue", &agent(REPLY));
    b.model.plan([hang("first")]);
    b.say("one");
    until("asked", || b.model.asked().len() == 1);
    b.say("two");
    b.say("three");
    until("queued", || {
        b.rows("SELECT id FROM work WHERE state = 'queued'").len() == 2
    });
    assert_eq!(b.model.asked().len(), 1);
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["first", "answer to: two", "answer to: three"]);
}

#[test]
fn merge_gives_waiting_events_together() {
    let b = Bench::new(
        "merge",
        &agent(
            "  allow send(to, _) if to == person
  on Message(ms) as reply merge {
    let a = think<Text>(Context(\"x\"))?
    var joined = \"\"
    for m in ms { joined = joined + m.text + \";\" }
    send(person, joined)?
  }",
        ),
    );
    b.model.plan([hang("x")]);
    b.say("one");
    until("asked", || b.model.asked().len() == 1);
    for t in ["two", "three", "four"] {
        b.say(t);
    }
    until("queued", || {
        b.rows("SELECT id FROM work WHERE state = 'queued'").len() == 3
    });
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["one;", "two;three;four;"]);
}

#[test]
fn interrupt_cancels_busy_work_after_its_first_turn() {
    let b = Bench::new(
        "interrupt",
        &agent(
            "  allow send(to, _) if to == person
  data Log(line: Text) writer Helper keep 7.days
  on Message(m) as reply interrupt {
    Log.add(m.text)
    let a = think<Text>(Context(m.text))?
    send(person, a)?
  }",
        ),
    );
    b.model.plan([hang("late 1"), hang("late 2")]);
    b.say("one");
    until("asked", || b.model.asked().len() == 1);
    b.say("two");
    until("two asked", || b.model.asked().len() == 2);
    b.tell("three");
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["answer to: three"]);
    // Every event ran its first turn.
    assert_eq!(b.rows("SELECT row FROM data").len(), 3);
    assert_eq!(
        b.rows("SELECT state FROM work"),
        ["cancelled", "cancelled", "done"]
    );
}

#[test]
fn work_that_waits_leaves_its_name_free_and_wakes_before_new_events() {
    let b = Bench::new(
        "wait",
        &agent(
            "  allow send(to, _) if to == person
  on Message(m) as reply interrupt {
    if m.text == \"slow\" { wait for 10.seconds }
    if m.text == \"think\" { let a = think<Text>(Context(\"x\"))?  send(person, a)? }
    send(person, m.text)
  }",
        ),
    );
    b.tell("slow");
    // The name is free, and an interrupt only cancels work that is busy.
    b.tell("fast");
    assert_eq!(b.texts(), ["fast"]);
    b.advance(10 * SECOND);
    b.idle();
    assert_eq!(b.texts(), ["fast", "slow"]);
}

#[test]
fn different_keys_run_side_by_side() {
    let b = Bench::new(
        "keys",
        &agent(
            "  allow send(to, _) if to == person
  on Message(m) as reply(m.text) {
    let a = think<Text>(Context(m.text))?
    send(person, a)?
  }",
        ),
    );
    b.model.plan([hang("a done")]);
    b.say("a");
    until("asked", || b.model.asked().len() == 1);
    b.say("b");
    until("b answered", || b.texts() == ["answer to: b"]);
    b.model.release();
    b.idle();
    assert_eq!(b.texts(), ["answer to: b", "a done"]);
}

// Cases and errors

#[test]
fn a_failing_case_is_tried_twice_and_keeps_the_event_from_the_ai() {
    let b = Bench::new(
        "bad-case",
        &agent(&format!(
            "  data Log(line: Text) writer Helper keep 7.days
  case Message(m) if m.text == \"bad\" {{ Log.add(\"undone\")  Log.add(\"{{1 / 0}}\") }}
  case Message(m) {{ Log.add(\"other {{m.text}}\") }}
{REPLY}"
        )),
    );
    b.tell("bad");
    b.tell("good");
    assert_eq!(b.texts(), ["answer to: good"]);
    assert_eq!(
        b.rows("SELECT row FROM data"),
        [r#"[{"Text":"other bad"}]"#, r#"[{"Text":"other good"}]"#]
    );
    let reports = b.reports();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].contains("divided by zero"), "{reports:?}");
    assert_eq!(
        b.rows("SELECT outcome FROM events"),
        ["failed", "delivered"]
    );
}

#[test]
fn an_error_undoes_its_turn_and_ends_only_that_work() {
    let b = Bench::new(
        "bad-work",
        &agent(
            "  allow send(to, _) if to == person
  data Log(line: Text) writer Helper keep 7.days
  on Message(m) as reply {
    Log.add(\"kept\")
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
    assert_eq!(b.rows("SELECT row FROM data"), [r#"[{"Text":"kept"}]"#]);
    assert!(b.reports()[0].contains("The work `reply` stopped"));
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
    assert!(b.rows("SELECT row FROM data")[0].contains("\"Int\":1}"));
    b.model.plan([hang("x")]);
    b.say("two");
    until("asked", || b.model.asked().len() == 2);
    b.say("set");
    until("set", || b.rows("SELECT row FROM data")[0].contains("100"));
    b.model.release();
    b.idle();
    assert!(b.rows("SELECT row FROM data")[0].contains("100"));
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
    let used = "SELECT input || ' ' || output FROM usage";
    assert_eq!(b.rows(used), ["10 3"]);
    b.model.release();
    until("counted", || b.rows(used).len() == 2);
    assert_eq!(b.texts(), [""; 0]);
}

#[test]
fn a_saved_ai_call_is_read_in_its_old_and_new_form() {
    use karta::turn::Question;
    let old = Question::read(r#"["Be kind.","Hi"]"#).unwrap();
    assert_eq!((old.role.as_str(), old.parts.len()), ("", 2));
    let new = Question::read(r#"{"role":"Be kind.","parts":["Hi"]}"#).unwrap();
    assert_eq!((new.role.as_str(), new.parts.len()), ("Be kind.", 1));
}

// Agents and events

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

// Owners and versions

#[test]
fn an_old_owner_is_refused() {
    let text = agent(REPLY);
    let mut b = Bench::new("owner", &text);
    b.model.plan([hang("from the old one")]);
    b.say("hi");
    until("asked", || b.model.asked().len() == 1);
    let new = b.open(&text);
    // The new owner asks again, because no answer was saved, and finishes the work.
    new.idle().unwrap();
    assert_eq!(b.texts(), ["answer to: hi"]);
    // Now the old one wakes up with its answer and wants to save it.
    let old = b.take();
    b.model.release();
    let late = Incoming {
        id: "late".into(),
        from: "ann".into(),
        text: "late".into(),
    };
    assert!(old.event(late.clone()).is_err());
    assert!(matches!(old.stop(), Err(EngineError::NotOwner)));
    assert_eq!(b.texts().len(), 1);
    assert!(new.event(late).unwrap());
    new.idle().unwrap();
    assert_eq!(b.texts().len(), 2);
}

#[test]
fn running_work_finishes_on_its_old_code_with_new_rules_for_new_events() {
    let old = agent(
        "  allow send(to, _) if to == person
  on Message(m) as reply { wait for 5.seconds  send(person, \"old {m.text}\")? }",
    );
    let new = agent(
        "  allow send(to, _) if to == person
  on Message(m) as reply { send(person, \"new {m.text}\")? }",
    );
    let mut b = Bench::new("version", &old);
    b.tell("one");
    b.restart(&new);
    b.tell("two");
    b.advance(5 * SECOND);
    b.idle();
    assert_eq!(b.texts(), ["new two", "old one"]);
}

#[test]
fn data_with_saved_records_cannot_change_its_form() {
    let text = |fields: &str, add: &str| {
        agent(&format!(
            "  data Log({fields}) writer Helper keep 7.days
  on Message(m) {{ Log.add({add}) }}"
        ))
    };
    let b = Bench::new("shape", &text("a: Text", "m.text"));
    b.tell("hi");
    let newer = compile(&text("a: Text, b: Int", "m.text, 1"));
    let refused = b.handle().replace(newer).unwrap();
    assert!(refused.unwrap_err().contains("`Helper.Log` has changed"));
    b.tell("still here");
    assert_eq!(b.rows("SELECT row FROM data").len(), 2);
}

#[test]
fn a_long_talk_survives_a_restart_between_all_messages() {
    let text = agent(REPLY);
    let mut b = Bench::new("restart", &text);
    for i in 0..5 {
        b.tell(&format!("m{i}"));
        b.restart(&text);
    }
    assert_eq!(b.texts().len(), 5);
    assert_eq!(b.model.asked().len(), 5);
}

// Steps that are saved together

#[test]
fn a_failing_step_in_a_group_undoes_only_itself() {
    until_grouped(|| {
        let hold = Arc::new(Hold::default());
        let b = Bench::with(
            "group-error",
            &agent(
                "  allow send(to, _) if to == person
  data Log(line: Text) writer Helper keep 7.days
  case Message(m) { do first()  do bad()  do last()  handled }
  work first() { Log.add(\"a\")  send(person, \"a\")? }
  work last() { Log.add(\"b\")  send(person, \"b\")? }
  work bad() { Log.add(\"undone\")  send(person, \"undone\")  Log.add(\"{1 / 0}\") }",
            ),
            Some(hold.hook()),
        );
        b.tell("hi");
        assert_eq!(b.texts(), ["a", "b"]);
        assert_eq!(
            b.rows("SELECT row FROM data"),
            [r#"[{"Text":"a"}]"#, r#"[{"Text":"b"}]"#]
        );
        let states = b.rows("SELECT state FROM work ORDER BY id");
        assert_eq!(states, ["done", "failed", "done"]);
        assert_eq!(b.rows("SELECT action FROM places").len(), 2);
        assert_eq!(b.reports().len(), 1);
        hold.groups().iter().any(|g| {
            let bad = g.iter().position(|s| s == "a failed turn");
            bad.is_some_and(|i| times(&g[..i], "a turn") == 1 && times(&g[i..], "a turn") > 0)
        })
    });
}

#[test]
fn nothing_goes_out_before_its_group_is_saved() {
    let hold = Arc::new(Hold::default());
    let text = agent(
        "  allow send(to, _) if to == person
  case Message(m) { send(person, m.text)  handled }",
    );
    let b = Bench::with("group-out", &text, Some(hold.hook()));
    // A group that is ready, with the event, its answer and the start of the send.
    hold.at("before saving a group");
    std::thread::scope(|s| {
        let told = s.spawn(|| b.say("hi"));
        hold.wait();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!told.is_finished(), "told before it was saved");
        assert!(b.chat.attempts().is_empty(), "sent before it was saved");
        let conn = karta::store::read_only(&b.db).unwrap();
        let sql = "SELECT COUNT(*) FROM events";
        let n: i64 = conn.query_row(sql, [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        hold.go();
    });
    b.idle();
    assert_eq!(b.texts(), ["hi"]);
}

#[test]
fn a_group_that_is_never_saved_leaves_nothing_behind() {
    let text = agent(
        "  allow send(to, _) if to == person
  case Message(m) { send(person, m.text)  handled }",
    );
    // The engine breaks right before it saves the group that starts the send.
    let sending = AtomicBool::new(false);
    let hook: Hook = Arc::new(move |what| match what {
        "before saving a send" => sending.store(true, Ordering::SeqCst),
        "before saving a group" if sending.load(Ordering::SeqCst) => panic!("on purpose"),
        _ => {}
    });
    let mut b = Bench::with("group-lost", &text, Some(hook));
    let e = Incoming {
        id: "e".into(),
        from: "ann".into(),
        text: "hi".into(),
    };
    let told = b.handle().event(e.clone());
    assert!(b.take().stop().is_err());
    assert_eq!(b.chat.attempts().len(), 0);
    b.hook = None;
    b.restart_after_a_crash(&text);
    // If it was told that the event is saved, it is there. If not, it may be sent again.
    if told.is_err() {
        b.handle().event(e).unwrap();
    }
    b.idle();
    assert_eq!(b.texts(), ["hi"]);
    assert_eq!(b.chat.attempts().len(), 1);
}

#[test]
fn a_stop_in_the_same_group_as_a_waiting_send_blocks_it() {
    until_grouped(|| {
        let hold = Arc::new(Hold::default());
        let text = agent(&format!(
            "{STOP}  allow send(to, _) if to == person
  on Message(m) as reply {{ send(person, m.text)? }}"
        ));
        let b = Bench::with("group-stop", &text, Some(hold.hook()));
        // The turn that asks for the send has run, and its group is still open.
        hold.at("before saving a turn");
        std::thread::scope(|s| {
            s.spawn(|| b.say("hi"));
            hold.wait();
            s.spawn(|| b.say("stop"));
            std::thread::sleep(std::time::Duration::from_millis(50));
            hold.go();
        });
        b.idle();
        let groups = hold.groups();
        let together = groups.iter().any(|g| {
            let turn = g.iter().position(|s| s == "a turn");
            turn.is_some_and(|i| times(&g[i..], "an event") == 1)
        });
        if together {
            assert_eq!(b.chat.attempts().len(), 0, "{groups:?}");
            assert_eq!(b.rows("SELECT state FROM work"), ["cancelled"]);
        }
        together
    });
}

#[test]
fn a_saved_stop_blocks_a_send_also_behind_many_events() {
    until_grouped(|| {
        let hold = Arc::new(Hold::default());
        let text = agent(&format!(
            "{STOP}  allow send(to, _) if to == person
  case Message(m) if m.text == \"other\" {{ handled }}
  on Message(m) as reply {{ send(person, m.text)? }}"
        ));
        let b = Bench::with("group-behind", &text, Some(hold.hook()));
        let event = |i: usize, from: &str, text: &str| Incoming {
            id: format!("m{i}"),
            from: from.into(),
            text: text.into(),
        };
        // More than one group can look at, so the stop is saved long before its turn comes.
        let mut all: Vec<_> = (0..200).map(|i| event(i, "bob", "other")).collect();
        all.push(event(200, "ann", "stop"));
        hold.at("before saving a turn");
        std::thread::scope(|s| {
            s.spawn(|| b.say("hi"));
            hold.wait();
            s.spawn(|| b.handle().events(all).unwrap());
            std::thread::sleep(std::time::Duration::from_millis(50));
            hold.go();
        });
        b.idle();
        let together = hold.groups().iter().any(|g| {
            let turn = g.iter().position(|s| s == "a turn");
            turn.is_some_and(|i| times(&g[i..], "an event") == 201)
        });
        if together {
            assert_eq!(b.chat.attempts().len(), 0);
        }
        together
    });
}

#[test]
fn a_limit_holds_inside_a_group() {
    until_grouped(|| {
        let hold = Arc::new(Hold::default());
        let text = agent(
            "  allow send(to, _) if to == person
  on Message(m) as reply { send(person, m.text)? }",
        ) + "forbid send if count(send) >= 3\n";
        let b = Bench::with("group-limit", &text, Some(hold.hook()));
        let event = |i: usize| Incoming {
            id: format!("m{i}"),
            from: format!("person {i}"),
            text: "hi".into(),
        };
        let new = b.handle().events((0..20).map(event).collect()).unwrap();
        assert_eq!(new, [true; 20]);
        b.idle();
        assert_eq!(b.chat.attempts().len(), 3);
        assert_eq!(b.texts().len(), 3);
        assert_eq!(b.rows("SELECT action FROM places").len(), 3);
        assert_eq!(b.reports().len(), 17);
        hold.groups().iter().any(|g| times(g, "a turn") > 3)
    });
}
