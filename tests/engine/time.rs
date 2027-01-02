//! Work that waits for events, comes again, follows data and cleans up.

use crate::common::*;

fn desk(lines: &str) -> String {
    format!(
        "data Item(name: Text, left: Int)
agent Desk(person: Person) {{
  starts and receives Message(m) if m.from == person
{lines}
}}
"
    )
}

const ORDER: &str = "  on Message(m) if m.text == \"order\" as order {
    try {
      wait Message(code) if code.text.size == 4 for 1.hour
      send(person, \"code {code.text}\")
    } except e { send(person, \"too late\") }
    wait 2.days
    send(person, \"shipped\")
    cleanup { send(person, \"clean\") }
  }
  on Message(m) if m.text == \"stop\" { cancel order }
  on Message(m) { send(person, \"other {m.text}\") }";

#[test]
fn a_wait_takes_only_the_event_that_fits() {
    let text = desk(ORDER);
    let mut b = Bench::new("wait", &text);
    b.tell("order");
    b.tell("no");
    b.restart(&text);
    b.tell("1234");
    b.advance(48 * HOUR);
    b.idle();
    assert_eq!(b.texts(), ["other no", "code 1234", "shipped", "clean"]);
}

#[test]
fn a_wait_ends_after_its_time_and_a_cancelled_work_cleans_up() {
    let b = Bench::new("wait-late", &desk(ORDER));
    b.tell("order");
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.texts(), ["too late"]);
    b.tell("stop");
    b.advance(72 * HOUR);
    b.idle();
    assert_eq!(b.texts(), ["too late", "clean"]);
}

#[test]
fn times_that_were_missed_run_once() {
    let text = desk("  on Message(m) { Item.add(name: m.text, left: 5) }")
        + "every 1.hour { report(\"{Item.size} items\") }\n";
    let mut b = Bench::new("every", &text);
    b.tell("tea");
    b.advance(HOUR);
    b.idle();
    assert_eq!(b.reports(), ["1 items"]);
    b.advance(5 * HOUR);
    b.restart(&text);
    b.idle();
    assert_eq!(b.reports().len(), 2);
}

#[test]
fn a_condition_runs_its_work_when_it_becomes_true() {
    let text = desk(
        "  on Message(m) if m.text == \"more\" { for i in Item.all { i.change(left: 9) } }
  on Message(m) {
    let found = Item.all
    if found.is_empty { Item.add(name: \"tea\", left: 2) }
    for i in found { i.change(left: i.left - 1) }
  }",
    ) + "whenever Item as i if i.left < 2 { report(\"{i.name} is low\") }
whenever Item.size > 0 { report(\"there is something\") }
";
    let mut b = Bench::new("whenever", &text);
    b.tell("a");
    assert_eq!(b.reports(), ["there is something"]);
    b.tell("a");
    b.tell("a");
    b.restart(&text);
    b.idle();
    assert_eq!(b.reports(), ["there is something", "tea is low"]);
    b.tell("more");
    for _ in 0..8 {
        b.tell("a");
    }
    assert_eq!(b.reports().len(), 3);
}

#[test]
fn old_work_that_no_event_started_goes_with_the_history() {
    let text = desk("  on Message(m) {}") + "keep history 1.day\nevery 1.hour { report(\"x\") }\n";
    let mut b = Bench::new("alone", &text);
    b.advance(HOUR);
    b.idle();
    const ENDED: &str = "SELECT COUNT(*) FROM karta_work WHERE id = 1";
    assert_eq!(b.rows(ENDED), ["1"]);
    b.advance(2 * HOUR);
    b.idle();
    b.advance(48 * HOUR);
    b.restart(&text);
    b.idle();
    assert_eq!(b.rows(ENDED), ["0"]);
}

#[test]
fn a_time_has_parts_and_a_text_in_the_zone_of_the_settings() {
    let b = Bench::config(
        "time_parts",
        &agent(
            "on Message(m) {
  let t = Time(2026, 7, 31, 9, 5)
  send(person, \"{t.year} {t.month} {t.day} {t.hour} {t.minute} {t.second} {t.weekday}\")
  send(person, \"{t} {t.format(\"%d.%m.%Y %H:%M\")} {Time(2026, 1, 1)}\")
  for x in [\"2026-07-01 10:00\", \"2026-07-01T10:00Z\", \"2026-02-30\"] {
    send(person, \"{x.to_time}\")
  }
  send(person, \"{\"1.3.2026\".to_time(\"%d.%m.%Y\")} {\"x\".to_time(\"%d.%m.%Y\").is_none}\")
}",
        ),
        "time_zone: Europe/Berlin\n",
    );
    b.tell("go");
    assert_eq!(
        b.texts(),
        [
            "2026 7 31 9 5 0 friday",
            "2026-07-31 09:05:00 +02:00 31.07.2026 09:05 2026-01-01 00:00:00 +01:00",
            "Some(2026-07-01 10:00:00 +02:00)",
            "Some(2026-07-01 12:00:00 +02:00)",
            "None",
            "Some(2026-03-01 00:00:00 +01:00) true",
        ]
    );
}

#[test]
fn a_time_of_the_ai_without_an_offset_is_in_the_zone_of_the_settings() {
    let b = Bench::config(
        "time_thought",
        &agent(
            "on Message(m) {
  let t = think<Time>(Context(m.text))?
  send(person, \"{t.hour} {t}\")
  let all = think<List<Time>>(Context(t))?
  send(person, all.join(\", \"))
}",
        ),
        "time_zone: Europe/Berlin\n",
    );
    b.model.say(&[
        r#"{"answer": "2026-07-01T10:00"}"#,
        r#"{"answer": ["2026-07-01T10:00Z", "2026-01-01 10:00"]}"#,
    ]);
    b.tell("when");
    assert_eq!(
        b.texts(),
        [
            "10 2026-07-01 10:00:00 +02:00",
            "2026-07-01 12:00:00 +02:00, 2026-01-01 10:00:00 +01:00",
        ]
    );
    let asked = b.model.asked();
    let seen = fakes::said(&asked[1]).join("\n");
    assert!(seen.contains("2026-07-01 10:00:00 +02:00"), "{seen}");
}

#[test]
fn a_time_that_no_calendar_has_is_an_error() {
    let b = Bench::new(
        "time_wrong",
        &agent("on Message(m) { send(person, \"{Time(2026, 2, 30)}\") }"),
    );
    b.tell("go");
    assert!(b.reports()[0].contains("There is no `Time(2026, 2, 30)`"));
}
