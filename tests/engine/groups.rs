//! Steps that are saved together.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use karta::adapters::Incoming;
use karta::engine::Hook;

use super::stopping::STOP;
use crate::common::*;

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
            b.rows("SELECT row FROM karta_data"),
            [r#"[{"Text":"a"}]"#, r#"[{"Text":"b"}]"#]
        );
        let states = b.rows("SELECT state FROM karta_work ORDER BY id");
        assert_eq!(states, ["done", "failed", "done"]);
        assert_eq!(b.rows("SELECT action FROM karta_places").len(), 2);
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
        let sql = "SELECT COUNT(*) FROM karta_events";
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
            assert_eq!(b.rows("SELECT state FROM karta_work"), ["cancelled"]);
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
        assert_eq!(b.rows("SELECT action FROM karta_places").len(), 3);
        assert_eq!(b.reports().len(), 17);
        hold.groups().iter().any(|g| times(g, "a turn") > 3)
    });
}
