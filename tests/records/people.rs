//! `seen by`, `private`, `forget` and taking back.

use karta::program::Program;
use karta::records::outside::Outsides;
use karta::settings::Settings;
use karta::store::EngineError;
use karta::turn::Undo;
use karta::work::{Desk, Programs};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::{last, shop};
use crate::common::*;

const CASE: &str = "data Case {
  who: Person
  phone: private Text
  seen by who, Staff
}
data Note { case: Case\n text: Text }
data Team { members: List<Person> }";

const ADD: &str = "let c = Case.add(who: customer, phone: \"+1 555 0100 200\")
  Note.add(case: c, text: \"n\")
  Team.add(members: [customer])";

#[test]
fn a_record_is_seen_by_those_it_names() {
    let b = Bench::new(
        "seen",
        &shop(
            CASE,
            &[
                ("add", ADD),
                (
                    "see",
                    "send(customer, \"{Case.size} {Case.all.size} {Case.where(c => c.phone != \"\").size} {Case.get(1) == None}\")",
                ),
                ("follow", "send(customer, Note.first?.case.phone)"),
            ],
        ),
    );
    b.tell("add");
    for (person, want) in [
        ("ann", "1 1 1 false"),
        ("bo", "1 1 1 false"),
        ("cy", "0 0 0 true"),
    ] {
        b.say_as(person, "see");
        b.idle();
        assert_eq!(last(&b), want, "{person}");
    }
    b.say_as("cy", "follow");
    b.idle();
    assert_eq!(b.texts().len(), 3);
    assert_eq!(b.reports().len(), 1);
}

#[test]
fn the_ai_gets_stand_ins_for_private_values() {
    let text = format!(
        "use chat {{ Message, send }}
keep history 30.days
model Main = claude(\"test-model\")
{CASE}
agent Shop(customer: Person) uses model Main {{
  starts and receives Message(m) if m.from == customer
  role \"Be kind.\"
  allow send(_, _)
  on Message(m) as reply {{
    let c = Case.add(who: customer, phone: \"+1 555 0100 200\")
    send(customer, think<Text>(Context(role, \"Call {{c.phone}}\"))?)?
  }}
}}"
    );
    let b = Bench::new("private", &text);
    b.model.say(&["I call [phone 1]"]);
    b.tell("hi");
    let asked = format!("{:?}", b.model.asked()[0].parts);
    assert!(
        asked.contains("[phone 1]") && !asked.contains("0100"),
        "{asked}"
    );
    assert_eq!(b.texts(), ["I call +1 555 0100 200"]);
}

#[test]
fn forget_deletes_a_person_everywhere() {
    let b = Bench::new(
        "forget",
        &shop(CASE, &[("add", ADD), ("go", "forget(customer)")]),
    );
    b.say_as("bo", "add");
    b.tell("add");
    b.tell("go");
    b.idle();
    assert_eq!(b.rows("SELECT who FROM \"Case\""), ["bo"]);
    assert_eq!(b.rows("SELECT count(*) FROM Note"), ["1"]);
    assert_eq!(
        b.rows("SELECT members FROM Team"),
        [r#"{"List":[{"Person":"bo"}]}"#, r#"{"List":[]}"#]
    );
    for sql in [
        "SELECT count(*) FROM karta_events WHERE sender = 'ann'",
        "SELECT count(*) FROM karta_agents WHERE key LIKE '%ann%'",
        "SELECT count(*) FROM karta_changes WHERE agent LIKE '%ann%' OR person = 'ann'
           OR old LIKE '%ann%' OR new LIKE '%ann%'",
    ] {
        assert_eq!(b.rows(sql), ["0"], "{sql}");
    }
}

#[test]
fn what_was_told_to_an_agent_forgets_the_person_too() {
    let b = Bench::new(
        "forget-told",
        "data Friend { who: Person }
event Note(t: Text)
agent Helper(person: Person) {
  on Note(n) { report(\"n\") }
  on Message(m) if m.text == \"forget\" { forget(person) }
  on Message(m) if m.text == \"ann\" {
    for f in Friend.all { tell Helper(f.who), Note(t: \"hello\") }
  }
  on Message(m) if m.text == \"add\" { Friend.add(who: person) }
  on Message(m) { tell Helper(person), Note(t: \"lives in Goa\") }
}
",
    );
    b.tell("add");
    b.tell("note");
    b.say_as("bo", "ann");
    b.say_as("bo", "note");
    b.tell("forget");
    b.idle();
    let named = "SELECT count(*) FROM karta_events
                 WHERE sender = 'ann' OR target LIKE '%ann%' OR payload LIKE '%ann%'";
    // Only the word that bo typed.
    assert_eq!(b.rows(named), ["1"]);
    assert_eq!(
        b.rows("SELECT count(*) FROM karta_events WHERE payload LIKE '%Goa%'"),
        ["1"]
    );
}

struct NoPrograms;
impl Programs for NoPrograms {
    fn get(&self, _: &rusqlite::Connection, _: &str) -> Result<Arc<Program>, EngineError> {
        Err(EngineError::NotOwner)
    }
}

#[test]
fn work_is_taken_back_except_what_others_changed_since() {
    let text = shop(
        "data A { n: Int }",
        &[
            ("old", "A.add(n: 1)  A.add(n: 2)"),
            (
                "mine",
                "for a in A.all { a.change(n: a.n + 10) }  A.add(n: 3)",
            ),
            ("other", "A.first?.change(n: 50)"),
        ],
    );
    let mut b = Bench::new("undo", &text);
    b.tell("old");
    b.tell("mine");
    b.tell("other");
    b.take().stop().unwrap();
    let conn = rusqlite::Connection::open(&b.db).unwrap();
    let (program, outside) = (compile(&text), Outsides::new(&b.db, 0));
    let desk = Desk {
        tx: &conn,
        programs: &NoPrograms,
        newest: &program,
        stop: &AtomicBool::new(false),
        settings: &Settings::default(),
        outside: &outside,
        now: START,
        spot: &Default::default(),
    };
    let work = "SELECT work FROM karta_changes WHERE new LIKE '%\"Int\":3%'";
    let work: i64 = conn.query_row(work, [], |r| r.get(0)).unwrap();
    let mut stmt = conn
        .prepare("SELECT seq FROM karta_changes WHERE work = ?1 ORDER BY seq")
        .unwrap();
    let changes = stmt.query_map([work], |r| r.get(0)).unwrap();
    for (n, seq) in changes.enumerate() {
        let n = i64::try_from(n).unwrap();
        desk.note(work, n, &Undo::Row(seq.unwrap())).unwrap();
    }
    let take_back = || desk.take_back_all(1, work).unwrap().left;
    let left = take_back();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].contains("somebody else"), "{left:?}");
    let rows = "SELECT group_concat(n) FROM (SELECT n FROM A ORDER BY id)";
    let now = || conn.query_row(rows, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(now(), "50,2");
    take_back();
    assert_eq!(now(), "50,2");
}
