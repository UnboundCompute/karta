//! Finds the moves of an agent in its code.

use serde_json::json;

use super::{Does, Move, Need, Open};
use crate::ai::Shape;
use crate::program::{AgentDef, Case, Code, Op, Plan, Program, Takes, Tool};

/// In the order of the program. Those that begin a case have no name yet.
pub(super) fn all(program: &Program, agent: &AgentDef) -> Vec<Move> {
    let mut found = Found {
        program,
        agent,
        all: Vec::new(),
    };
    for on in &agent.ons {
        for (_, name) in asked(program, &on.code) {
            let open = match on.reply {
                true => Open::Always,
                false => Open::On(on.event.clone()),
            };
            found.add(name, open);
        }
    }
    let plans = || agent.cases.iter().filter_map(|c| c.plan.as_ref());
    for plan in plans() {
        for tool in &plan.tools {
            let steps = tool.sees.iter().filter(|s| s.step && s.used);
            let needs = steps.filter_map(|s| {
                let case = around(plan, s.up, plans().collect::<Vec<_>>().as_slice())?;
                Some(Need {
                    case: case.name.clone(),
                    step: s.name.clone(),
                })
            });
            let of = Some(plan.name.clone());
            let mut one = found.tool(tool, of, Open::Case(plan.name.clone()));
            one.needs = needs.collect();
            found.all.push(one);
        }
        if let Takes::Meaning(text) = &plan.when {
            found.start(plan, text);
        }
    }
    for case in &agent.cases {
        found.steps(case);
    }
    found.all
}

/// The plan that is so many cases further out.
fn around<'p>(plan: &'p Plan, up: usize, all: &[&'p Plan]) -> Option<&'p Plan> {
    (0..up).try_fold(plan, |plan, _| {
        let name = plan.within.as_ref()?;
        all.iter().find(|p| p.name == *name).copied()
    })
}

struct Found<'p> {
    program: &'p Program,
    agent: &'p AgentDef,
    all: Vec<Move>,
}

impl Found<'_> {
    fn tool(&self, tool: &Tool, of: Option<String>, open: Open) -> Move {
        Move {
            name: tool.name.clone(),
            what: tool.what.clone(),
            schema: Shape::of_inputs(&tool.inputs, self.program).schema(),
            does: Does::Tool {
                tool: tool.name.clone(),
                of,
            },
            open: vec![open],
            needs: Vec::new(),
        }
    }

    fn start(&mut self, plan: &Plan, text: &str) {
        let of = |step: &String, case: &String| Need {
            case: case.clone(),
            step: step.clone(),
        };
        let outer = plan.within.as_ref();
        self.all.push(Move {
            name: String::new(),
            what: text.into(),
            schema: Shape::of_details(&plan.details, self.program).schema(),
            does: Does::Start {
                case: plan.name.clone(),
            },
            open: vec![outer.map_or(Open::Always, |name| Open::Case(name.clone()))],
            needs: outer
                .map(|case| plan.needs.iter().map(|s| of(s, case)).collect())
                .unwrap_or_default(),
        });
    }

    /// A tool of the agent, or of a server, that a `tools [...]` names.
    fn add(&mut self, name: &str, open: Open) {
        let does = match name.contains('.') {
            true => Does::Server { tool: name.into() },
            false => Does::Tool {
                tool: name.into(),
                of: None,
            },
        };
        if let Some(m) = self.all.iter_mut().find(|m| m.does == does) {
            // What is always there needs no other place.
            if open == Open::Always {
                m.open = vec![open];
            } else if m.open != [Open::Always] {
                m.open.push(open);
            }
            return;
        }
        let one = match &does {
            Does::Server { tool } => Move {
                name: tool.trim_end_matches('.').replace('.', "-"),
                what: String::new(),
                schema: json!({"type": "object"}),
                does,
                open: vec![open],
                needs: Vec::new(),
            },
            _ => match self.agent.tools.iter().find(|t| t.name == name) {
                Some(t) => self.tool(t, None, open),
                None => return,
            },
        };
        self.all.push(one);
    }

    /// What the steps and instructions of a case name.
    fn steps(&mut self, case: &Case) {
        let Some(plan) = &case.plan else { return };
        let own = |name: &str| self.of_case(plan, name);
        let all: Vec<_> = asked(self.program, &case.code)
            .into_iter()
            .filter(|(_, name)| !own(name))
            .collect();
        for (step, name) in all {
            let case = plan.name.clone();
            self.add(
                name,
                match step {
                    Some(step) => Open::Step {
                        case,
                        step: step.into(),
                    },
                    None => Open::Outside(case),
                },
            );
        }
    }

    /// A tool of this case or of one around it is there all the time that the case is open.
    fn of_case(&self, plan: &Plan, name: &str) -> bool {
        let plans = || self.agent.cases.iter().filter_map(|c| c.plan.as_ref());
        let mut next = Some(plan);
        while let Some(plan) = next {
            if plan.tools.iter().any(|t| t.name == name) {
                return true;
            }
            next = plan
                .within
                .as_ref()
                .and_then(|n| plans().find(|p| p.name == *n));
        }
        false
    }
}

/// The tools that code gives to the AI, each with the step that it does this in.
fn asked<'p>(program: &'p Program, code: &'p Code) -> Vec<(Option<&'p str>, &'p str)> {
    let mut all = Vec::new();
    asked_in(program, code, &mut Vec::new(), &mut all);
    all
}

/// `within` are the functions that lead here. One that calls itself is not looked at again.
fn asked_in<'p>(
    program: &'p Program,
    code: &'p Code,
    within: &mut Vec<usize>,
    all: &mut Vec<(Option<&'p str>, &'p str)>,
) {
    let (mut step, mut end) = (None, 0);
    for (i, op) in code.ops.iter().enumerate() {
        if i >= end {
            step = None;
        }
        match op {
            Op::Step(s) => (step, end) = (Some(s.name.as_str()), s.to),
            Op::Ask(ask) => all.extend(ask.tools.iter().map(|t| (step, t.as_str()))),
            // The branches of a `parallel` are functions of their own.
            Op::Parallel { func, .. } | Op::Call { func, .. } if !within.contains(func) => {
                let mut inner = Vec::new();
                within.push(*func);
                asked_in(program, &program.fns[*func].code, within, &mut inner);
                all.extend(inner.into_iter().map(|(_, t)| (step, t)));
            }
            _ => {}
        }
    }
}
