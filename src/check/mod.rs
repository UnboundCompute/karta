//! Checks names, types and rules, and turns each piece of code into instructions.
//!
//! Both happen in one walk, because choosing an instruction needs the type anyway. After an
//! error the walk goes on with an unknown type that fits everywhere, so one mistake gives one
//! message. A program with any error is thrown away whole.

mod agent;
mod call;
mod code;
mod data;
mod expr;
mod matching;
mod methods;
mod model;
mod names;
mod rules;
mod stmt;
mod tool;
mod words;

use std::collections::BTreeSet;
use std::path::Path;

use crate::ast::*;
use crate::diag::{Diag, Source, Span};
use crate::program::*;
use crate::settings::Settings;
use crate::value::Type;

/// What the built-in chat module offers.
pub fn event_fields(event: &str) -> Option<Vec<(&'static str, Type)>> {
    (event == "Message").then(|| {
        vec![
            ("id", Type::Id),
            ("from", Type::Person),
            ("text", Type::Text),
        ]
    })
}
pub fn action_inputs(action: &str) -> Option<Vec<(&'static str, Type)>> {
    (action == "send").then(|| vec![("to", Type::Person), ("text", Type::Text)])
}

fn event_type(event: &str) -> Type {
    match event_fields(event) {
        Some(fs) => Type::Record(
            event.into(),
            fs.into_iter().map(|(n, t)| (n.into(), t)).collect(),
        ),
        None => Type::Any,
    }
}

/// Builds a program from source text. Role files are looked up from `folder`.
pub fn compile(source: &Source, folder: &Path) -> Result<Program, Vec<Diag>> {
    compile_with(source, folder, &Settings::default())
}

/// The settings give the types of `Config` values, the names of groups and who has a model.
/// Nothing of their content goes into the program.
pub fn compile_with(
    source: &Source,
    folder: &Path,
    settings: &Settings,
) -> Result<Program, Vec<Diag>> {
    // The parser limits nesting, but what the limit costs in stack depends on the build. A
    // stack of its own makes it safe from every caller, also from a small thread.
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(16 << 20)
            .spawn_scoped(s, || compile_here(source, folder, settings))
            .map_err(|e| vec![Diag::new(Span::new(0, 0), format!("Out of memory: {e}"))])?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn compile_here(source: &Source, folder: &Path, settings: &Settings) -> Result<Program, Vec<Diag>> {
    let (file, errors) = crate::parser::parse(&source.text);
    let mut c = Checker {
        source,
        folder,
        settings,
        errors,
        used: BTreeSet::new(),
        data: Vec::new(),
        writers: Vec::new(),
        agent: None,
        place: Place::Rule,
        lambda: 0,
        gives: None,
        tools: Vec::new(),
        code: Code::default(),
        scopes: Vec::new(),
    };
    let program = c.file(&file);
    let mut errors = c.errors;
    if errors.is_empty() {
        return Ok(program);
    }
    errors.sort_by_key(|e| e.span.start);
    errors.dedup_by(|a, b| a.span == b.span && a.message == b.message);
    errors.truncate(30);
    Err(errors)
}

/// Where code stands, which decides what it may do.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// `allow` and `forbid`.
    Rule,
    /// A `receives` condition or the text of a role: only its own names.
    Plain(&'static str),
    /// The condition of an `on`. May read data.
    Condition,
    Case,
    Work,
}

struct Var {
    name: String,
    slot: usize,
    ty: Type,
    mutable: bool,
}

struct AgentInfo {
    name: String,
    key: (String, Type),
    start: Option<(Name, Type)>,
    has_model: bool,
    has_role: bool,
    allowed: BTreeSet<String>,
    works: Vec<(String, Vec<Type>)>,
    work_names: BTreeSet<String>,
    tools: Vec<ToolType>,
}

#[derive(Clone)]
struct ToolType {
    name: String,
    inputs: Vec<(String, Type)>,
}

struct Checker<'a> {
    source: &'a Source,
    folder: &'a Path,
    settings: &'a Settings,
    errors: Vec<Diag>,
    used: BTreeSet<String>,
    data: Vec<DataDef>,
    writers: Vec<Vec<String>>,
    agent: Option<AgentInfo>,
    place: Place,
    lambda: usize,
    /// What `return` gives, in a tool that gives something.
    gives: Option<Type>,
    /// The tools of all agents, for the rules of the whole program.
    tools: Vec<ToolType>,
    code: Code,
    scopes: Vec<Vec<Var>>,
}

impl Checker<'_> {
    fn error(&mut self, d: Diag) -> Type {
        self.errors.push(d);
        Type::Any
    }

    fn wrong(&mut self, span: Span, message: impl Into<String>) -> Type {
        self.error(Diag::new(span, message))
    }

    fn wrong_hint(
        &mut self,
        span: Span,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Type {
        self.error(Diag::new(span, message).hint(hint))
    }

    fn file(&mut self, file: &File) -> Program {
        self.uses(file);
        if let [_, again, ..] = file.history.as_slice() {
            self.wrong(*again, "`keep history` is written twice");
        }
        let mut names: Vec<&Name> = Vec::new();
        names.extend(file.models.iter().map(|m| &m.name));
        names.extend(file.data.iter().map(|d| &d.name));
        names.extend(file.agents.iter().map(|a| &a.name));
        names.extend(file.agents.iter().flat_map(|a| &a.data).map(|d| &d.name));
        let shared: Vec<&str> = file
            .data
            .iter()
            .map(|d| d.name.text.as_str())
            .chain(file.agents.iter().map(|a| a.name.text.as_str()))
            .chain(file.models.iter().map(|m| m.name.text.as_str()))
            .collect();
        for n in &names {
            self.free_name(n);
            if self.used.contains(&n.text) {
                self.wrong(n.span, format!("`{}` is already in use", n.text));
            }
        }
        self.unique(
            file.models
                .iter()
                .map(|m| &m.name)
                .chain(file.data.iter().map(|d| &d.name))
                .chain(file.agents.iter().map(|a| &a.name)),
        );
        let models = file.models.iter().filter_map(|m| self.model(m)).collect();
        for m in file.agents.iter().filter_map(|a| a.model.as_ref()) {
            if file.lost_model || file.models.iter().any(|d| d.name.text == m.text) {
                continue;
            }
            let hint = if file.models.is_empty() {
                format!(
                    "Add a line at the top: `model {} = claude(\"claude-opus-5-6\")`",
                    m.text
                )
            } else {
                let names = file.models.iter().map(|d| format!("`{}`", d.name.text));
                format!("It has {}", names.collect::<Vec<_>>().join(", "))
            };
            self.wrong_hint(
                m.span,
                format!("The program has no model called `{}`", m.text),
                hint,
            );
        }
        for a in &file.agents {
            self.unique(a.data.iter().map(|d| &d.name));
            for d in &a.data {
                if shared.contains(&d.name.text.as_str()) {
                    self.wrong(d.name.span, format!("`{}` is already defined", d.name.text));
                }
            }
        }
        let agents: Vec<&str> = file.agents.iter().map(|a| a.name.text.as_str()).collect();
        for d in &file.data {
            self.data_def(d, None, &agents);
        }
        for a in &file.agents {
            for d in &a.data {
                self.data_def(d, Some(&a.name.text), &agents);
            }
        }
        self.tools = file
            .agents
            .iter()
            .flat_map(|a| self.tool_types(a))
            .collect();
        let forbids = file.forbids.iter().map(|r| self.rule(r)).collect();
        let agents: Vec<AgentDef> = file.agents.iter().map(|a| self.agent(a)).collect();
        if file.agents.is_empty() && self.errors.is_empty() {
            self.wrong(Span::default(), "The program has no agent");
        }
        self.overlaps(file);
        for (module, names) in &file.uses {
            for n in names.iter().filter(|_| module.text == "chat") {
                let taken = file
                    .agents
                    .iter()
                    .any(|a| a.routes.iter().any(|r| r.pattern.event.text == n.text));
                if event_fields(&n.text).is_some() && !taken && !file.agents.is_empty() {
                    self.wrong_hint(
                        n.span,
                        format!("No agent receives `{}`, so nothing handles it", n.text),
                        "Add `receives` to an agent, or remove it from `use`",
                    );
                }
            }
        }
        Program {
            format: FORMAT,
            name: self.source.name.clone(),
            models,
            data: std::mem::take(&mut self.data),
            forbids,
            agents,
        }
    }

    fn uses(&mut self, file: &File) {
        for (module, names) in &file.uses {
            if module.text != "chat" {
                self.wrong_hint(
                    module.span,
                    format!("The module `{}` is not supported yet", module.text),
                    "Only the built-in `chat` can be used, with `Message` and `send`",
                );
                // Its names are taken as known, so that one missing module gives one error.
                continue;
            }
            for n in names {
                if event_fields(&n.text).is_none() && action_inputs(&n.text).is_none() {
                    self.wrong_hint(
                        n.span,
                        format!("`chat` has nothing called `{}`", n.text),
                        "It offers `Message` and `send`",
                    );
                } else if !self.used.insert(n.text.clone()) {
                    self.wrong(n.span, format!("`{}` is used twice", n.text));
                }
            }
        }
    }
}
