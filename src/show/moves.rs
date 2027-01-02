//! What the AI of an agent is told and can do, in plain words.

use std::collections::BTreeMap;
use std::fmt::Write;

use super::flow::{self, Flow, Node};
use crate::ast::Role;
use crate::moves::{CANCEL, Does, Move, Open, moves};
use crate::program::{AgentDef, Plan, Program};
use crate::project::Project;
use crate::value::Type;

/// The role as it is written, and all lines of its file.
pub(super) fn told(flow: &Flow, role: &Role, project: &Project) -> Node {
    match role {
        Role::Text(e) => Node::leaf(flow.in_full(e.span)),
        Role::File {
            path, path_span, ..
        } => {
            let path = flow.path(path_span.start, path);
            let text = project.read(&path).map(|f| f.text).unwrap_or_default();
            let lines = text.lines().filter(|l| !l.trim().is_empty());
            Node::new(format!("the file {path}"), lines.map(Node::leaf).collect())
        }
    }
}

/// The moves of all agents, each at every place where it is open.
pub fn can_do(program: &Program) -> String {
    let mut out = String::new();
    for agent in &program.agents {
        let all = moves(program, &agent.name);
        let mut places: BTreeMap<&Open, Vec<Node>> = BTreeMap::new();
        for m in &all {
            for open in &m.open {
                let node = Node::leaf(line(agent, m));
                places.entry(open).or_default().push(node);
            }
        }
        if places.is_empty() {
            continue;
        }
        if let Some(cancel) = cancel(agent) {
            places.entry(&Open::Always).or_default().push(cancel);
        }
        let title = format!("What the AI of {} can do, and when", agent.name);
        let _ = writeln!(out, "\n{title}\n{}", "=".repeat(title.chars().count()));
        let places = places
            .into_iter()
            .map(|(o, kids)| Node::new(place(o), kids));
        flow::write(&mut out, &places.collect::<Vec<_>>(), "  ");
    }
    crate::diag::clean(&out)
}

fn place(open: &Open) -> String {
    match open {
        Open::Always => "always".into(),
        Open::On(event) => format!("while an `on {event}` runs"),
        Open::Case(case) => format!("while the case \"{case}\" is open"),
        Open::Outside(case) => {
            format!("while the case \"{case}\" is at an instruction outside of its steps")
        }
        Open::Step { case, step } => {
            format!("while the case \"{case}\" is at its step `{step}`")
        }
    }
}

/// `photo(thing: Thing): a photo of it, once the step `seen` has a value`
fn line(agent: &AgentDef, m: &Move) -> String {
    let plans = || agent.cases.iter().filter_map(|c| c.plan.as_ref());
    let plan = |name: &String| plans().find(|p| p.name == *name);
    let mut text = match &m.does {
        Does::Start { case } => {
            let details = plan(case).map_or(String::new(), details);
            format!("{}({details}): begin the case \"{}\"", m.name, m.what)
        }
        Does::Server { tool } if tool.ends_with('.') => {
            format!("all tools of {}", tool.trim_end_matches('.'))
        }
        Does::Server { tool } => format!("{}: the tool {tool}", m.name),
        Does::Tool { tool, of } => {
            let tools = of
                .as_ref()
                .and_then(plan)
                .map_or(&agent.tools, |p| &p.tools);
            let tool = tools.iter().find(|t| t.name == *tool);
            let inputs = tool.map_or(&[][..], |t| &t.inputs);
            let inputs: Vec<String> = inputs.iter().map(|(n, ty)| input(n, ty, None)).collect();
            format!("{}({}): {}", m.name, inputs.join(", "), m.what)
        }
    };
    let steps: Vec<String> = m.needs.iter().map(|n| format!("`{}`", n.step)).collect();
    if !steps.is_empty() {
        let (step, has) = match steps.len() {
            1 => ("step", "has"),
            _ => ("steps", "have"),
        };
        let _ = write!(
            text,
            ", once the {step} {} {has} a value",
            steps.join(" and ")
        );
    }
    text
}

/// Which cases a person can end by a message.
fn cancel(agent: &AgentDef) -> Option<Node> {
    let plans = || agent.cases.iter().filter_map(|c| c.plan.as_ref());
    plans().next()?;
    let kept = plans().filter(|p| p.no_cancel);
    let kept: Vec<String> = kept.map(|p| format!("\"{}\"", p.name)).collect();
    let but = match kept.is_empty() {
        true => String::new(),
        false => format!(", but not {} (`cancel off`)", kept.join(" or ")),
    };
    let text = format!("{CANCEL}(case): end an open case of the person{but}");
    Some(Node::leaf(text))
}

fn details(plan: &Plan) -> String {
    let all = plan.details.iter();
    let all = all.map(|d| input(&d.name, &d.ty, d.what.as_deref()));
    all.collect::<Vec<_>>().join(", ")
}

fn input(name: &str, ty: &Type, what: Option<&str>) -> String {
    let what = what.map_or(String::new(), |w| format!(" \"{w}\""));
    format!("{name}: {}{what}", ty.show())
}
