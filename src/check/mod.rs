//! Checks names, types and rules, and turns each piece of code into instructions.
//!
//! Both happen in one walk, because choosing an instruction needs the type anyway. After an
//! error the walk goes on with an unknown type that fits everywhere, so one mistake gives one
//! message. A program with any error is thrown away whole.

mod agent;
mod asks;
mod assign;
mod branches;
mod call;
mod called;
mod clock;
mod code;
mod data;
mod deeds;
mod details;
mod expr;
mod fields;
mod filter;
mod flow;
mod fns;
mod gives;
mod matching;
mod maybe;
mod methods;
mod model;
mod names;
mod operators;
mod outside;
mod own;
mod parallel;
mod reach;
mod records;
mod rules;
mod sight;
mod signature;
mod steps;
mod stmt;
mod tell;
mod time;
mod tool;
mod types;
mod uses;
mod whenever;
mod whole;
mod widen;
mod within;
mod words;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::ast::*;
use crate::diag::{Diag, Source, Span};
use crate::import;
use crate::program::{Code, DataDef, FORMAT, Fun, Program};
use crate::project::Project;
use crate::settings::Settings;
use crate::value::Type;
use code::{Flow, Outer};
use data::all_data;
use fns::{Called, FnInfo};
use types::{Decl, UserType};
use whole::Whole;

/// What the built-in chat module offers.
pub fn event_fields(event: &str) -> Option<Vec<(&'static str, Type)>> {
    (event == "Message").then(|| {
        vec![
            ("id", Type::Id),
            ("from", Type::Person),
            ("text", Type::Text),
            ("files", Type::list(Type::File)),
            // The first picture among them.
            ("image", Type::option(Type::Image)),
        ]
    })
}
pub fn action_inputs(action: &str) -> Option<Vec<(&'static str, Type)>> {
    (action == "send").then(|| vec![("to", Type::Person), ("text", Type::Text)])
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
    compile_from(source, &Project::at(folder), settings)
}

/// What walking a program takes in bytes, for the deepest that the parser lets through.
pub const STACK: usize = 64 << 20;

pub fn compile_from(
    source: &Source,
    project: &Project,
    settings: &Settings,
) -> Result<Program, Vec<Diag>> {
    // The parser limits nesting, but what the limit costs in stack depends on the build. A
    // stack of its own makes it safe from every caller, also from a small thread.
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn_scoped(s, || compile_here(source, project, settings))
            .map_err(|e| vec![Diag::new(Span::new(0, 0), format!("Out of memory: {e}"))])?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn compile_here(
    source: &Source,
    project: &Project,
    settings: &Settings,
) -> Result<Program, Vec<Diag>> {
    let loaded = crate::import::load(source, project);
    let mut c = Checker {
        source: &loaded.source,
        places: &loaded.places,
        at: 0,
        at_line: 0,
        at_file: String::new(),
        project,
        settings,
        errors: loaded.errors.clone(),
        case_tools: Vec::new(),
        texts: Vec::new(),
        used: BTreeSet::new(),
        data: Vec::new(),
        writers: Vec::new(),
        agent: None,
        place: Place::Rule,
        lambda: 0,
        code: Code::default(),
        scopes: Vec::new(),
        home: String::new(),
        types: BTreeMap::new(),
        loops: BTreeSet::new(),
        in_type: false,
        variants: BTreeMap::new(),
        fns: Vec::new(),
        calls: Vec::new(),
        flow: Flow::default(),
        outer: Vec::new(),
        known: outside::Known::default(),
        peers: Vec::new(),
    };
    let mut program = c.file(&loaded.file);
    program.name.clone_from(&source.name);
    let mut errors = c.errors;
    if errors.is_empty() {
        return Ok(program);
    }
    errors.sort_by_key(|e| e.span.start);
    errors.dedup_by(|a, b| a.span == b.span && a.message == b.message);
    errors.truncate(30);
    Err(errors.into_iter().map(|e| loaded.place(e)).collect())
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
    /// The condition of a `whenever`: data, and nothing that changes by itself.
    Watch,
    Case,
    Work,
    /// The body of a function. What it does is checked where it is called.
    Fn,
    /// The code of an action or a webhook. It reaches other services and nothing else.
    Outside,
}

struct Var {
    name: String,
    slot: usize,
    ty: Type,
    mutable: bool,
    /// A needed detail of a case. Cases that began before it was written do not have it.
    given: bool,
}

struct AgentInfo {
    name: String,
    key: (String, Type),
    start: Option<(Name, Type)>,
    has_model: bool,
    has_role: bool,
    works: Vec<(String, Vec<Type>)>,
    work_names: BTreeSet<String>,
}

/// An input of a function, or a field of a type.
#[derive(Clone)]
struct Param<'a> {
    name: String,
    ty: Type,
    default: Option<&'a Expr>,
}

struct Checker<'a> {
    source: &'a Source,
    places: &'a [import::At],
    /// The place in the text that is looked at, for the lines in reports.
    at: usize,
    at_line: usize,
    at_file: String,
    project: &'a Project,
    settings: &'a Settings,
    errors: Vec<Diag>,
    /// The tools of the cases that are checked now.
    case_tools: Vec<details::CaseTool>,
    /// The texts for the AI on fields of types.
    texts: Vec<crate::program::Note>,
    used: BTreeSet<String>,
    data: Vec<DataDef>,
    writers: Vec<Vec<String>>,
    agent: Option<AgentInfo>,
    place: Place,
    lambda: usize,
    code: Code,
    scopes: Vec<Vec<Var>>,
    /// The agent whose own names can be used, also before its code is checked.
    home: String,
    types: BTreeMap<String, UserType<'a>>,
    /// The types that hold themselves.
    loops: BTreeSet<String>,
    /// The fields of a type are being read.
    in_type: bool,
    /// The types that have a variant of this name.
    variants: BTreeMap<String, Vec<String>>,
    fns: Vec<FnInfo<'a>>,
    calls: Vec<Called>,
    flow: Flow,
    /// Code around the body of a `parallel for` that is being built.
    outer: Vec<Outer>,
    known: outside::Known,
    peers: Vec<tell::Peer>,
}

impl<'a> Checker<'a> {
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

    fn file(&mut self, file: &'a File) -> Program {
        self.uses(file);
        if let [_, (again, _), ..] = file.history.as_slice() {
            self.wrong(*again, "`keep history` is written twice");
        }
        let mut names: Vec<&Name> = Vec::new();
        names.extend(file.models.iter().map(|m| &m.name));
        names.extend(file.data.iter().map(|d| &d.name));
        names.extend(file.agents.iter().map(|a| &a.name));
        names.extend(
            file.agents
                .iter()
                .flat_map(|a| &a.items.data)
                .map(|d| &d.name),
        );
        names.extend(file.parts.iter().map(|p| &p.name));
        names.extend(file.types.iter().map(|t| &t.name));
        names.extend(file.fns.iter().map(|f| &f.name));
        names.extend(file.outside.names());
        let shared: Vec<&str> = file
            .data
            .iter()
            .map(|d| d.name.text.as_str())
            .chain(file.agents.iter().map(|a| a.name.text.as_str()))
            .chain(file.models.iter().map(|m| m.name.text.as_str()))
            .chain(file.types.iter().map(|t| t.name.text.as_str()))
            .collect();
        for n in &names {
            self.free_to_call(n);
            if self.used.contains(&n.text) {
                self.wrong(n.span, format!("`{}` is already in use", n.text));
            }
        }
        self.unique(
            file.models
                .iter()
                .map(|m| &m.name)
                .chain(file.data.iter().map(|d| &d.name))
                .chain(file.agents.iter().map(|a| &a.name))
                .chain(file.parts.iter().map(|p| &p.name))
                .chain(file.types.iter().map(|t| &t.name))
                .chain(file.fns.iter().map(|f| &f.name))
                .chain(file.outside.names()),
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
        let agents: Vec<Whole> = file.agents.iter().map(|a| self.whole(file, a)).collect();
        self.peers = tell::peers(file, &agents);
        for w in &agents {
            self.unique(w.data.iter().map(|(_, d)| &d.name));
            for (_, d) in &w.data {
                if shared.contains(&d.name.text.as_str()) {
                    self.wrong(d.name.span, format!("`{}` is already defined", d.name.text));
                }
            }
        }
        for t in &file.types {
            self.add_type(t.name.text.clone(), Decl::Type(t));
        }
        let data = all_data(file, &agents);
        for (d, agent) in &data {
            let name = agent.map_or(d.name.text.clone(), |a| format!("{a}.{}", d.name.text));
            self.add_type(name, Decl::Data);
        }
        self.find_loops();
        self.known(&file.outside);
        let names: Vec<&str> = file.agents.iter().map(|a| a.name.text.as_str()).collect();
        self.data_names(&data);
        for (i, (d, agent)) in data.iter().enumerate() {
            self.data_def(i, d, *agent, &names);
        }
        let (shared, own) = self.signatures(file, &agents);
        self.check_types();
        self.field_texts(&file.types);
        self.can_be_made();
        for t in &shared {
            self.compile_fn(t);
        }
        let outside = self.outside(&file.outside);
        let forbids = file.forbids.iter().map(|r| self.rule(r)).collect();
        let defs = agents
            .iter()
            .zip(&own)
            .map(|(w, t)| self.agent(w, t))
            .collect();
        self.overlaps(&agents);
        self.check_calls();
        let types = self.own_types();
        let notes = std::mem::take(&mut self.texts);
        let mut program = Program {
            format: FORMAT,
            name: self.source.name.clone(),
            models,
            data: std::mem::take(&mut self.data),
            types,
            notes,
            forbids,
            agents: defs,
            outside,
            history: file.history.first().and_then(|(_, time)| *time),
            fns: std::mem::take(&mut self.fns)
                .into_iter()
                .map(|f| Fun {
                    name: f.name,
                    params: f.params.into_iter().map(|p| (p.name, p.ty)).collect(),
                    gives: f.gives,
                    code: f.code,
                })
                .collect(),
        };
        self.watched(file, &mut program);
        program
    }

    /// The line of a place in its own file.
    fn line(&self, at: usize) -> usize {
        import::find(self.places, at).line(at)
    }

    /// A path written at this place, as seen from the folder of the program.
    fn path(&self, at: usize, path: &str) -> String {
        import::find(self.places, at).path(path)
    }
}
