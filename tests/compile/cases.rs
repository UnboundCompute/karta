//! Cases with steps, and questions to people.

use crate::common::*;

fn shop(body: &str) -> String {
    format!(
        "agent Shop(customer: Person) {{
  data Row(n: Int) writer Shop
{body}
  on Message(m) {{ send(customer, \"?\") }}
}}
"
    )
}

fn wrong(body: &str) -> String {
    let dir = folder("cases");
    try_compile(&shop(body), &dir).unwrap_err()
}

#[test]
fn a_case_is_kept_as_its_named_steps() {
    let p = compile(&shop(
        "  case exact \"buy\", \"order\" {
    transaction off
    step n = ask<Int>(customer, \"How many?\", exact: true)
    step last if n > 1 { Row.add(n) } else { send(customer, \"one\") }
  }
  case if message.text.is(\"hello\") { send(customer, \"hello\") }",
    ));
    let cases = &p.agents[0].cases;
    let plans: Vec<_> = cases.iter().filter_map(|c| c.plan.as_ref()).collect();
    assert_eq!(plans.len(), 2);
    assert!(!plans[0].transaction && plans[1].transaction);
    let names: Vec<&str> = plans[0].steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["n", "last"]);
    assert!(plans[1].steps.is_empty());
}

#[test]
fn two_steps_cannot_have_the_same_name() {
    let got = wrong("  case exact \"a\" { step x = 1 step x = 2 }");
    assert!(got.contains("already has a step `x`"), "{got}");
}

#[test]
fn a_word_of_the_language_is_no_step() {
    for rest in ["= 1", "{ }", "if true { }"] {
        let got = wrong(&format!("  case exact \"a\" {{ step match {rest} }}"));
        assert!(got.contains("cannot be called `match`"), "{got}");
    }
}

#[test]
fn a_question_goes_to_a_person_and_has_a_type_that_can_be_read() {
    let got = wrong("  case exact \"a\" { let x = ask<Int>(\"bo\", \"How many?\") }");
    assert!(got.contains("must be a Person"), "{got}");
    // Words that the AI writes need a model.
    let got = wrong("  case exact \"a\" { let x = ask<Int>(customer, \"how many\") }");
    assert!(got.contains("model"), "{got}");
}

#[test]
fn a_cleanup_stands_at_the_end_of_a_case() {
    let p = compile(&shop(
        "  case exact \"a\" { send(customer, \"b\") cleanup { } }",
    ));
    let plan = p.agents[0].cases[0].plan.as_ref().unwrap();
    assert!(plan.cleanup.is_some());
    let got = wrong("  case exact \"a\" { cleanup { } send(customer, \"b\") }");
    assert!(got.contains("`cleanup` cannot stand here"), "{got}");
}
