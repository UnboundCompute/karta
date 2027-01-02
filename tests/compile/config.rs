//! Mistakes in `config.yaml`.

use karta::settings::read;

use super::*;

#[test]
fn every_mistake_is_found_with_its_line() {
    for (yaml, what) in [
        ("prot: 80\n", "prot"),
        ("port: many\n", "port"),
        ("limits: { ai_tries: -1 }\n", ""),
        ("failure_message: \"\"\n", "has no words"),
        ("failure_message: [a]\n", "One value"),
        ("limits: { ai_times: 1 }\n", "ai_times"),
        (
            "prices: { m: { input: 1 } }\n",
            "needs `input` and `output`",
        ),
        ("port: 1\nport: 2\n", "port"),
        (
            "people: { A: { s: 1 }, B: { s: 1 } }\n",
            "has this ID already",
        ),
    ] {
        let Err(all) = read(yaml) else {
            panic!("this was accepted: {yaml}")
        };
        assert!(
            all.iter().any(|e| format!("{e:?}").contains(what)),
            "{all:?}"
        );
    }
}

#[test]
fn names_and_prices_fit_the_program() {
    let program = compile(&agent(&format!("{SEND}  on Message(m) {{}}")));
    let why = |yaml| settings(yaml).check(&program).unwrap_err();
    assert!(why("agents: { Nobody: { model: Main } }\n").contains("no agent `Nobody`"));
    assert!(why("model: Other\n").contains("no model `Other`"));
    assert!(why("limits: { ai_cost_per_day: 1 }\n").contains("the price of `test-model`"));
    let good = "limits: { ai_cost_per_day: 1 }\nprices: { test-model: { input: 1, output: 2 } }\n";
    assert_eq!(settings(good).check(&program), Ok(()));
}
