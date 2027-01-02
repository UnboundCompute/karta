//! Cases that begin with details.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use karta::program::Program;
use karta::records::outside::Outsides;
use karta::settings::Settings;
use karta::store::EngineError;
use karta::work::{Desk, Programs, Spot, Start};
use rusqlite::Connection;
use serde_json::{Value as Json, json};

use crate::common::*;

const SHOP: &str = "model Main = claude(\"test-model\")
agent Shop(customer: Person) uses model Main {
  case exact \"hi\" { step x { send(customer, \"hello\") } }
  case \"money back\" (item: Text, n: Int?) {
    unique item
    step one { send(customer, \"start {item}\") }
    step hold { wait for 1.hours }
    step two { send(customer, \"end {item} {n.or(0)}\") }
  }
}
";

struct Kept(Arc<Program>);
impl Programs for Kept {
    fn get(&self, _: &Connection, _: &str) -> Result<Arc<Program>, EngineError> {
        Ok(self.0.clone())
    }
}

/// Begins the case for the first message, as the AI would with this input.
fn begin(b: &Bench, input: Json) -> Result<i64, String> {
    let program = Arc::new(compile(SHOP));
    let started = b.handle().look(move |tx| {
        let sql = "SELECT agent, event, turn, program FROM karta_work
                   WHERE flow IS NOT NULL ORDER BY id LIMIT 1";
        let (agent, event, turn, hash): (i64, i64, i64, String) = tx
            .query_row(sql, [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        let desk = Desk {
            tx,
            programs: &Kept(program.clone()),
            newest: &program,
            outside: &Outsides::default(),
            now: START,
            stop: &AtomicBool::new(false),
            settings: &Settings::default(),
            spot: &Spot::default(),
        };
        let mut plans = program.agents[0]
            .cases
            .iter()
            .filter_map(|c| c.plan.as_ref());
        let plan = plans.find(|p| !p.details.is_empty()).unwrap();
        let start = Start {
            agent,
            plan,
            event,
            turn,
            program: &program,
            hash: &hash,
            outer: None,
        };
        let details = desk.read_details(&program, plan, &input)?;
        desk.start_case(start, &details).unwrap()
    });
    let started = started.unwrap();
    b.handle().wake();
    started
}

#[test]
fn details_are_there_after_a_restart() {
    let mut b = Bench::new("begun", SHOP);
    b.tell("hi");
    begin(&b, json!({ "item": "cup", "n": 2 })).unwrap();
    b.idle();
    b.restart(SHOP);
    b.advance(2 * HOUR);
    b.idle();
    assert_eq!(b.texts(), ["hello", "start cup", "end cup 2"]);
}

#[test]
fn a_case_that_cannot_begin_says_why() {
    let b = Bench::new("refused", SHOP);
    b.tell("hi");
    let why = |input| begin(&b, input).unwrap_err();
    assert!(why(json!({})).contains("cannot begin without `item`"));
    assert!(why(json!({ "item": "cup", "m": 1 })).contains("no detail called `m`"));
    assert!(why(json!({ "item": "cup", "n": "x" })).contains("whole number"));
    // What is optional may be left out.
    begin(&b, json!({ "item": "cup" })).unwrap();
    assert!(why(json!({ "item": "cup", "n": 1 })).contains("already open with the same `item`"));
    begin(&b, json!({ "item": "pan" })).unwrap();
}

#[test]
fn a_case_without_a_detail_that_it_needs_says_so() {
    let b = Bench::new("without", SHOP);
    b.tell("hi");
    begin(&b, json!({ "item": "cup" })).unwrap();
    b.handle()
        .look(|c| {
            let sql = "UPDATE karta_flows SET details = NULL";
            c.execute(sql, []).unwrap();
        })
        .unwrap();
    b.advance(2 * HOUR);
    b.idle();
    assert!(b.reports()[0].contains("This case has no value for `item`"));
}
