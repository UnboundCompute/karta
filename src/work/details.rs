//! What was filled in when a case began. It is saved with the flow, so that the case goes the
//! same way each time that it runs again.

use rusqlite::{OptionalExtension, params};
use serde_json::Value as Json;

use super::{Desk, LIVE, Res};
use crate::ai::Shape;
use crate::program::{Plan, Program, Tool};
use crate::store::{json, unjson};
use crate::turn::fits;
use crate::value::{Type, Value};

/// Details by their names. Those that were not given are missing.
pub type Given = Vec<(String, Value)>;

/// A case that is to begin.
#[derive(Clone, Copy)]
pub struct Start<'a> {
    pub agent: i64,
    pub plan: &'a Plan,
    /// The message and the turn that begin it.
    pub event: i64,
    pub turn: i64,
    /// The program of the plan, and its hash.
    pub program: &'a Program,
    pub hash: &'a str,
    /// The flow of the case around it, with the person whom it is about.
    pub outer: Option<(i64, &'a str)>,
}

impl Desk<'_> {
    /// Begins a case with these details and gives the id of its flow, or says to the AI why
    /// it cannot begin. Then nothing is saved. Whoever calls this has checked its `for` and
    /// `if`, and that the steps that it needs of the case around it have a value.
    pub fn start_case(&self, s: Start, details: &[(String, Value)]) -> Res<Result<i64, String>> {
        let details = match complete(s.plan, s.program, details) {
            Ok(all) => all,
            Err(why) => return Ok(Err(why)),
        };
        if let Some(why) = self.is_taken(s.agent, s.plan, &details)? {
            return Ok(Err(why));
        }
        let on = (s.event, s.turn);
        let flow = self.begin_flow(s.agent, &s.plan.name, on, s.hash, s.outer)?;
        if !details.is_empty() {
            self.tx
                .prepare_cached("UPDATE karta_flows SET details = ?2 WHERE id = ?1")?
                .execute(params![flow, json(&details)])?;
        }
        Ok(Ok(flow))
    }

    /// The details in what the AI wrote, or what it must do better. Says all that is missing
    /// at once. If a record is there and may be seen is not checked here.
    pub fn read_details(
        &self,
        program: &Program,
        plan: &Plan,
        input: &Json,
    ) -> Result<Given, String> {
        let there: Vec<&str> = plan.details.iter().map(|d| d.name.as_str()).collect();
        let none = serde_json::Map::new();
        let fields = input.as_object().unwrap_or(&none);
        if let Some(other) = fields.keys().find(|k| !there.contains(&k.as_str())) {
            return Err(unknown(plan, other));
        }
        let is_there = |name: &str| fields.get(name).is_some_and(|v| !v.is_null());
        missing(plan, is_there)?;
        // An AI may leave out what is optional.
        let all = plan.details.iter().map(|d| {
            let v = fields.get(&d.name).cloned().unwrap_or(Json::Null);
            (d.name.clone(), v)
        });
        let input = Json::Object(all.collect());
        let shape = Shape::of_details(&plan.details, program);
        match shape.read(&input, "input", &self.zone()) {
            Ok(Value::Record(all)) => Ok(all),
            Ok(_) => Ok(Vec::new()),
            Err(why) => Err(format!("The details are wrong. {why}")),
        }
    }

    /// Nothing for a case that began without any, also in a file of an older version.
    pub fn details_of(&self, flow: i64) -> Res<Given> {
        let saved: Option<Option<String>> = self
            .tx
            .prepare_cached("SELECT details FROM karta_flows WHERE id = ?1")?
            .query_row([flow], |r| r.get(0))
            .optional()?;
        saved.flatten().map_or(Ok(Vec::new()), |s| unjson(&s))
    }

    /// One detail as the code of the case gets it. `up` is how many cases further out it
    /// belongs. Is `Unit` if a case that needs it has none.
    pub(crate) fn detail(
        &self,
        flow: i64,
        (name, ty, up): (&str, &Type, usize),
        program: &Program,
    ) -> Res<Value> {
        let mut saved = None;
        if let Some(flow) = self.further_out(flow, up)? {
            let all = self.details_of(flow)?;
            saved = all.into_iter().find(|(n, _)| n == name).map(|(_, v)| v);
        }
        Ok(match saved.filter(|v| fits(v, ty, program)) {
            Some(v) => v,
            None if matches!(ty, Type::Option(_)) => Value::none(),
            None => Value::Unit,
        })
    }

    /// The flow whose `cleanup` this work is.
    pub(crate) fn flow_of_work(&self, work: Option<i64>) -> Res<Option<i64>> {
        let found: Option<Option<i64>> = self
            .tx
            .prepare_cached("SELECT flow FROM karta_work WHERE id = ?1")?
            .query_row([work], |r| r.get(0))
            .optional()?;
        Ok(found.flatten())
    }

    fn further_out(&self, flow: i64, up: usize) -> Res<Option<i64>> {
        let mut flow = Some(flow);
        for _ in 0..up {
            let Some(inner) = flow else { break };
            flow = self.outer_of(inner)?;
        }
        Ok(flow)
    }

    /// A tool with this name of the case of this flow or of one around it, with the flow that
    /// it belongs to.
    pub(crate) fn case_tool<'p>(
        &self,
        program: &'p Program,
        kind: &str,
        (flow, name): (i64, &str),
    ) -> Res<Option<(&'p Tool, i64)>> {
        let cases = program.agent(kind).map_or(&[][..], |a| &a.cases);
        let mut next = Some(flow);
        while let Some(id) = next {
            let Some(flow) = self.flow(id)? else { break };
            let mut plans = cases.iter().filter_map(|c| c.plan.as_ref());
            if let Some(plan) = plans.find(|p| p.name == flow.name)
                && let Some(tool) = plan.tools.iter().find(|t| t.name == name)
            {
                return Ok(Some((tool, id)));
            }
            next = self.outer_of(id)?;
        }
        Ok(None)
    }

    /// What the function of a case tool gets after the inputs of the AI, or why the tool is
    /// not open yet.
    pub(crate) fn seen_by(
        &self,
        tool: &Tool,
        flow: i64,
        program: &Program,
    ) -> Res<Result<Vec<Value>, String>> {
        let mut all = Vec::new();
        for s in &tool.sees {
            if !s.step {
                all.push(self.detail(flow, (&s.name, &s.ty, s.up), program)?);
                continue;
            }
            let saved = match self.further_out(flow, s.up)? {
                Some(flow) => self.kept(flow, &s.name, "value", 0)?,
                None => None,
            };
            match saved.filter(|v| fits(v, &s.ty, program)) {
                Some(v) => all.push(v),
                None if s.used => {
                    return Ok(Err(format!(
                        "`{}` cannot be used yet: the step `{}` has no value",
                        tool.name, s.name
                    )));
                }
                None => all.push(Value::Unit),
            }
        }
        Ok(Ok(all))
    }

    /// An open case of this kind with the same values, whoever it is with. The AI hears only
    /// that there is one.
    fn is_taken(&self, agent: i64, plan: &Plan, details: &Given) -> Res<Option<String>> {
        if plan.unique.is_empty() {
            return Ok(None);
        }
        let open: Vec<i64> = self
            .tx
            .prepare_cached(&format!(
                "SELECT f.id FROM karta_flows f JOIN karta_agents a ON a.id = f.agent
                 WHERE f.name = ?2 AND f.state IN {LIVE}
                   AND a.kind = (SELECT kind FROM karta_agents WHERE id = ?1)
                 ORDER BY f.id"
            ))?
            .query_map(params![agent, plan.name], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for flow in open {
            let other = self.details_of(flow)?;
            for names in &plan.unique {
                // What was not given is like nothing else.
                let same = names.iter().all(|n| {
                    let mine = value(details, n);
                    mine.is_some() && mine == value(&other, n)
                });
                if same {
                    let names: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
                    let names = names.join(" and ");
                    return Ok(Some(format!(
                        "A case like this is already open with the same {names}, so a second one cannot begin"
                    )));
                }
            }
        }
        Ok(None)
    }
}

/// A given detail, if it is not empty.
fn value<'v>(all: &'v [(String, Value)], name: &str) -> Option<&'v Value> {
    let (_, v) = all.iter().find(|(n, _)| n == name)?;
    (*v != Value::none()).then_some(v)
}

/// The details in the order of the case, with `None` for those that may be missing.
fn complete(plan: &Plan, program: &Program, given: &[(String, Value)]) -> Result<Given, String> {
    if let Some((name, _)) = given
        .iter()
        .find(|(n, _)| plan.details.iter().all(|d| d.name != *n))
    {
        return Err(unknown(plan, name));
    }
    let find = |name: &str| given.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    missing(plan, |name| find(name).is_some())?;
    let mut all = Vec::new();
    for d in &plan.details {
        let v = find(&d.name).cloned().unwrap_or_else(Value::none);
        if !fits(&v, &d.ty, program) {
            let name = &d.name;
            return Err(format!("`{name}` must be {}", d.ty.show()));
        }
        all.push((d.name.clone(), v));
    }
    Ok(all)
}

fn missing(plan: &Plan, is_there: impl Fn(&str) -> bool) -> Result<(), String> {
    let needed = plan.details.iter().filter(|d| d.is_needed());
    let all: Vec<String> = needed
        .filter(|d| !is_there(&d.name))
        .map(|d| match &d.what {
            Some(what) => format!("`{}` ({what})", d.name),
            None => format!("`{}`", d.name),
        })
        .collect();
    match all.is_empty() {
        true => Ok(()),
        false => Err(format!(
            "The case cannot begin without {}",
            all.join(" and ")
        )),
    }
}

fn unknown(plan: &Plan, name: &str) -> String {
    let all: Vec<&str> = plan.details.iter().map(|d| d.name.as_str()).collect();
    match all.is_empty() {
        true => format!("This case takes no details, and `{name}` was given"),
        false => format!(
            "This case has no detail called `{name}`. It has: {}",
            all.join(", ")
        ),
    }
}
