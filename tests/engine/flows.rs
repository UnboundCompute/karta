//! Cases that wait for people: what is kept, what is taken back, and what can be done by hand.

use karta::work::{Change, all_flows, entries, waiting_for};

use crate::common::*;

/// An agent without a model, so every question is sent as it is written.
fn shop(body: &str) -> String {
    format!(
        "agent Shop(customer: Person) {{
  data Paid(n: Int) writer Shop keep forever
  case exact \"buy\" {{
{body}
  }}
  on Message(m) {{ send(customer, \"{{Paid.size}} paid\") }}
}}
"
    )
}

const BUY: &str = "    step n = ask<Int>(customer, \"How many?\", exact: true)
    step note { Paid.add(n) send(customer, \"{n} noted\") }
    step ok = ask<Bool>(any of Staff, \"Is {n} fine?\", exact: true)
    step last { if not ok { fail \"not allowed\" } send(customer, \"done\") }";

fn flow(b: &Bench) -> (i64, String, String) {
    let all = b.handle().look(|c| all_flows(c, true).unwrap()).unwrap();
    let f = all.into_iter().next().unwrap();
    (f.id, f.state, f.step)
}

/// The numbers of the open questions, and who got them.
fn questions(b: &Bench) -> Vec<(i64, Vec<String>)> {
    let (id, ..) = flow(b);
    let all = b.handle().look(move |c| waiting_for(c, id).unwrap());
    let all = all.unwrap().into_iter();
    all.map(|(q, people)| (q.id, people)).collect()
}

fn change(b: &Bench, change: Change) -> Result<(), String> {
    let done = b.handle().change_flow(flow(b).0, change).unwrap();
    b.idle();
    done
}

#[test]
fn a_case_goes_on_after_a_restart_without_doing_a_step_twice() {
    let mut b = Bench::new("flow", &shop(BUY));
    b.tell("buy");
    b.tell("3");
    assert_eq!(b.texts(), ["How many?", "Is 3 fine?"]);
    let moved = format!(
        "// more lines\n\n{}",
        shop(&BUY.replace("step last", "step end_it"))
    );
    b.restart(&moved);
    assert_eq!(b.handle().changed.len(), 1);
    b.say_as("bo", "yes");
    b.idle();
    assert_eq!(b.texts()[2..], ["3 noted", "done"]);
    assert_eq!(flow(&b).1, "done");
    b.tell("how many");
    assert_eq!(b.texts()[4], "1 paid");
}

#[test]
fn a_case_that_fails_takes_back_all_and_says_so() {
    let b = Bench::new("reverted", &shop(BUY));
    b.tell("buy");
    b.tell("3");
    b.say_as("bo", "no");
    b.idle();
    let texts = b.texts();
    assert!(!texts.contains(&"3 noted".to_string()), "{texts:?}");
    // They were only asked, so there is nothing to take back from them.
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert_eq!(flow(&b).1, "reverted");
    b.tell("how many");
    assert_eq!(b.texts()[2], "0 paid");
}

#[test]
fn who_was_told_something_hears_that_it_is_not_so() {
    let text = "agent Helper(person: Person) {
  case exact \"go\" {
    step told { say(person, \"It is accepted\", exact: true) }
    step sure = ask<Bool>(person, \"Sure?\", exact: true)
    step last { fail \"no\" }
  }
}
";
    for (i, (yaml, last)) in [
        ("", Some("This could not be completed")),
        (
            "failure_message: That did not work.\n",
            Some("That did not work."),
        ),
        ("failure_message: off\n", None),
        (
            "failure_message: off\nagents: { Helper: { failure_message: on } }\n",
            Some("This could not be completed"),
        ),
        ("agents: { Helper: { failure_message: off } }\n", None),
    ]
    .into_iter()
    .enumerate()
    {
        let b = Bench::config(&format!("after-failure-{i}"), text, yaml);
        b.tell("go");
        b.tell("yes");
        let texts = b.texts();
        assert_eq!(texts[..2], ["It is accepted", "Sure?"]);
        assert_eq!(texts.len(), 2 + usize::from(last.is_some()), "{texts:?}");
        assert!(last.is_none_or(|l| texts[2].starts_with(l)), "{texts:?}");
    }
}

#[test]
fn a_paused_flow_keeps_an_answer_and_goes_on_when_resumed() {
    let b = Bench::new("paused", &shop(BUY));
    b.tell("buy");
    change(&b, Change::Pause).unwrap();
    assert!(change(&b, Change::Pause).is_err());
    b.tell("3");
    assert_eq!(b.texts(), ["How many?"]);
    assert_eq!(flow(&b).1, "paused");
    change(&b, Change::Resume).unwrap();
    assert_eq!(b.texts(), ["How many?", "Is 3 fine?"]);
}

#[test]
fn a_question_can_be_answered_by_hand() {
    let b = Bench::new("by_hand", &shop(BUY));
    b.tell("buy");
    let (q, people) = questions(&b).remove(0);
    assert_eq!(people, ["ann"]);
    let wrong = b.handle().answer(q, "many").unwrap().unwrap_err();
    assert!(wrong.contains("a whole number"), "{wrong}");
    b.handle().answer(q, "5").unwrap().unwrap();
    b.idle();
    assert!(b.handle().answer(q, "6").unwrap().is_err());
    assert_eq!(b.texts(), ["How many?", "Is 5 fine?"]);
    let id = flow(&b).0;
    let given = b.handle().look(move |c| entries(c, id).unwrap()).unwrap();
    assert!(given.iter().any(|e| e.step == "n" && e.kind == "ask"));
}

#[test]
fn a_cancelled_flow_is_taken_back_and_nobody_waits() {
    let b = Bench::new("cancelled", &shop(BUY));
    b.tell("buy");
    b.tell("3");
    change(&b, Change::Cancel).unwrap();
    assert_eq!(flow(&b).1, "cancelled");
    assert!(questions(&b).is_empty());
    assert_eq!(b.texts().len(), 2, "{:?}", b.texts());
    assert!(change(&b, Change::Retry).is_err());
    b.tell("how many");
    assert_eq!(b.texts()[2], "0 paid");
}

#[test]
fn a_failed_flow_can_run_again_and_keeps_the_answers() {
    let mut b = Bench::new(
        "retry",
        &shop(&format!("{BUY}\n    step more {{ fail \"no\" }}")),
    );
    b.tell("buy");
    b.tell("3");
    b.say_as("bo", "yes");
    b.idle();
    assert_eq!(flow(&b).1, "reverted");
    b.restart(&shop(BUY));
    let before = b.texts().len();
    change(&b, Change::Retry).unwrap();
    assert_eq!(b.texts()[before..], ["3 noted", "done"]);
    assert_eq!(flow(&b).1, "done");
    b.tell("how many");
    assert_eq!(b.texts().last().unwrap(), "1 paid");
}

#[test]
fn without_a_transaction_finished_steps_stay() {
    let body = format!("    transaction off\n{BUY}");
    let b = Bench::new("off", &shop(&body));
    b.tell("buy");
    b.tell("3");
    assert_eq!(b.texts(), ["How many?", "3 noted", "Is 3 fine?"]);
    b.say_as("bo", "no");
    b.idle();
    assert_eq!(flow(&b).1, "failed");
    b.tell("how many");
    assert_eq!(b.texts()[3..], ["1 paid"]);
}

#[test]
fn a_failure_can_put_the_question_again() {
    let body = "    step n = ask<Int>(customer, \"How many?\", exact: true)
    step good { if n > 9 { fail \"{n} is too many\" ask customer } Paid.add(n) send(customer, \"ok\") }";
    let b = Bench::new("again", &shop(body));
    b.tell("buy");
    b.tell("12");
    assert_eq!(b.texts().len(), 2);
    assert!(b.texts()[1].contains("12 is too many"), "{:?}", b.texts());
    b.tell("2");
    assert_eq!(b.texts()[2..], ["ok"]);
    assert_eq!(flow(&b).1, "done");
}

#[test]
fn a_list_is_answered_by_hand_in_one_go() {
    let body =
        "    step all_of = ask<List<Bool>>(customer, \"Which?\", [\"tea\", \"milk\"], exact: true)
    step last { send(customer, \"{all_of.size}\") }";
    let model = shop(body).replace(
        "agent Shop(customer: Person) {",
        "model Main = claude(\"test-model\")\nagent Shop(customer: Person) uses model Main {",
    );
    let b = Bench::new("list", &model);
    b.tell("buy");
    assert!(b.texts()[0].contains("2. milk"), "{:?}", b.texts());
    let q = questions(&b)[0].0;
    assert!(b.handle().answer(q, "yes").unwrap().is_err());
    b.handle().answer(q, "yes, no").unwrap().unwrap();
    b.idle();
    assert_eq!(b.texts()[1], "2");
}

const WAITS: &str = "    step a {
      send(customer, \"Write a code\")
      wait Message(m) if m.text.starts_with(\"c\") for 1.hour
      Paid.add(1)
      if m.text == \"c0\" { fail \"wrong code\" }
    }
    step b = ask<Int>(customer, \"How many?\", exact: true)
    cleanup { send(customer, \"Over with {Paid.size}\") }";

#[test]
fn a_case_waits_for_a_message_and_cleans_up_at_its_end() {
    let mut b = Bench::new("flow waits", &shop(WAITS));
    b.tell("buy");
    b.tell("hello");
    assert_eq!(b.texts(), ["Write a code", "0 paid"]);
    // The new condition decides, also for a wait that began before it.
    b.restart(&shop(&WAITS.replace("\"c\")", "\"k\")")));
    b.tell("c1");
    b.tell("k1");
    assert_eq!(b.texts()[2..], ["0 paid", "How many?"]);
    b.tell("3");
    assert_eq!(b.texts()[4..], ["Over with 1"]);
    assert_eq!(flow(&b).1, "done");
}

#[test]
fn a_case_cleans_up_after_it_was_taken_back_or_cancelled() {
    let b = Bench::new("flow cleans", &shop(WAITS));
    b.tell("buy");
    b.tell("c0");
    assert_eq!(flow(&b).1, "reverted");
    assert_eq!(b.texts().last().unwrap(), "Over with 0");

    let b = Bench::new("flow cancelled", &shop(WAITS));
    b.tell("buy");
    b.tell("c1");
    change(&b, Change::Cancel).unwrap();
    assert!(b.texts().contains(&"Over with 0".to_string()));
}

#[test]
fn a_flow_goes_on_once_its_case_is_back() {
    let with = agent(
        "  case exact \"go\" {
    step q = ask<Int>(person, \"How many?\", exact: true)
    step b { send(person, \"got {q}\") }
  }
  on Message(m) { send(person, \"other\") }",
    );
    let without = agent("  on Message(m) { send(person, \"other\") }");
    for early in [true, false] {
        let mut b = Bench::new(&format!("case-back-{early}"), &with);
        b.tell("go");
        b.restart(&without);
        if early {
            b.tell("5");
        }
        b.restart(&with);
        b.idle();
        if !early {
            b.tell("5");
        }
        assert_eq!(b.texts(), ["How many?", "got 5"]);
        assert_eq!(b.rows("SELECT state FROM karta_flows"), ["done"]);
    }
}
