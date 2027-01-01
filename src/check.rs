//! Checks names, types and rules, and turns each piece of code into instructions.
//!
//! Both happen in one walk, because choosing an instruction needs the type anyway. After an
//! error the walk goes on with an unknown type that fits everywhere, so one mistake gives one
//! message. A program with any error is thrown away whole.

use crate::ast::{self, *};
use crate::diag::{Diag, Source, Span};
use crate::parser::{reserved, unit_ms, unsupported};
use crate::program::{self, *};
use crate::value::{Type, Value};
use crate::{model, prompt, secret};
use std::collections::BTreeSet;
use std::path::Path;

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
    // The parser limits nesting, but what the limit costs in stack depends on the build. A
    // stack of its own makes it safe from every caller, also from a small thread.
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(16 << 20)
            .spawn_scoped(s, || compile_here(source, folder))
            .map_err(|e| vec![Diag::new(Span::new(0, 0), format!("Out of memory: {e}"))])?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn compile_here(source: &Source, folder: &Path) -> Result<Program, Vec<Diag>> {
    let (file, errors) = crate::parser::parse(&source.text);
    let mut c = Checker {
        source,
        folder,
        errors,
        used: BTreeSet::new(),
        data: Vec::new(),
        writers: Vec::new(),
        agent: None,
        place: Place::Rule,
        lambda: 0,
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
}

struct Checker<'a> {
    source: &'a Source,
    folder: &'a Path,
    errors: Vec<Diag>,
    used: BTreeSet<String>,
    data: Vec<DataDef>,
    writers: Vec<Vec<String>>,
    agent: Option<AgentInfo>,
    place: Place,
    lambda: usize,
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

    // The whole file

    fn file(&mut self, file: &File) -> Program {
        self.uses(file);
        match file.history.as_slice() {
            [] => {
                self.wrong_hint(
                    Span::default(),
                    "The program does not say how long to keep its history",
                    "Add a line such as `keep history 30.days`",
                );
            }
            [_] => {}
            [_, again, ..] => {
                self.wrong(*again, "`keep history` is written twice");
            }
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

    /// Errors here never repeat a value: it may be a key in the wrong place.
    fn model(&mut self, m: &ModelDecl) -> Option<ModelDef> {
        let before = self.errors.len();
        let provider = m.provider.text.as_str();
        // A service with a fixed address has a fixed variable for its key too.
        let fixed = match provider {
            "claude" => Some((Provider::Claude, model::CLAUDE_KEY, "claude-opus-5-6")),
            "openai" => Some((Provider::OpenAi, model::OPENAI_KEY, "gpt-6-luna")),
            "openai_compatible" => None,
            _ => {
                self.wrong_hint(
                    m.provider.span,
                    "This version does not know this provider of models",
                    "Use `claude(\"model\")`, `openai(\"model\")` or `openai_compatible(\"address\", \"model\")`",
                );
                return None;
            }
        };
        let mut plain = Vec::new();
        let mut key = fixed.as_ref().map(|f| f.1.to_string());
        let mut max_tokens = if fixed.is_some() { 16_000 } else { 4096 };
        let mut timeout = 5 * 60_000;
        let mut seen = BTreeSet::new();
        for s in &m.settings {
            let Some(name) = &s.name else {
                plain.push(s);
                continue;
            };
            if !seen.insert(&name.text) {
                self.wrong(name.span, "This setting is written twice");
                continue;
            }
            match (name.text.as_str(), &s.value) {
                ("max_tokens", Literal::Number(n)) => {
                    max_tokens = *n;
                    if !(1..=1_000_000).contains(n) {
                        self.wrong(s.span, "`max_tokens` must be from 1 to 1000000");
                    }
                }
                ("max_tokens", _) => {
                    self.wrong_hint(
                        s.span,
                        "`max_tokens` must be a whole number",
                        "Write `max_tokens: 4000`, for example",
                    );
                }
                ("timeout", Literal::Time(ms)) => {
                    timeout = *ms;
                    if !(1000..=3_600_000).contains(ms) {
                        self.wrong(s.span, "`timeout` must be from 1 second to 1 hour");
                    }
                }
                ("timeout", _) => {
                    self.wrong_hint(
                        s.span,
                        "`timeout` must be a length of time",
                        "Write `timeout: 2.minutes`, for example",
                    );
                }
                ("key", _) if fixed.is_some() => {
                    let variable = fixed.as_ref().map_or("", |f| f.1);
                    self.wrong_hint(
                        name.span,
                        format!("`{provider}` takes no `key`"),
                        format!("It always uses the key in the environment variable {variable}"),
                    );
                }
                ("key", Literal::Text(v)) if secret::is_variable(v) => key = Some(v.clone()),
                ("key", _) => {
                    self.wrong_hint(
                        s.span,
                        "`key` must be the name of an environment variable, not the key itself",
                        "Write a name in capitals, such as `key: \"MY_KEY\"`. If a real key was written here, replace it: it has been in a file",
                    );
                }
                _ => {
                    self.wrong_hint(
                        name.span,
                        "A model has no setting with this name",
                        if fixed.is_some() {
                            "The settings are `max_tokens` and `timeout`"
                        } else {
                            "The settings are `key`, `max_tokens` and `timeout`"
                        },
                    );
                }
            }
        }
        let (wanted, hint) = if let Some((_, _, example)) = &fixed {
            (1, format!("Write `{provider}(\"{example}\")`, for example"))
        } else {
            (
                2,
                "Write `openai_compatible(\"https://host/v1\", \"model\")`, for example".into(),
            )
        };
        if plain.len() != wanted {
            let message = if fixed.is_some() {
                format!("`{provider}` takes one text: the name of a model")
            } else {
                "`openai_compatible` takes two texts: an address and the name of a model".into()
            };
            self.wrong_hint(m.provider.span, message, hint);
            return None;
        }
        let mut texts = Vec::new();
        for s in &plain {
            match &s.value {
                Literal::Text(t) => texts.push((t.as_str(), s.span)),
                Literal::Mixed => {
                    self.wrong_hint(
                        s.span,
                        "This must be a plain text, with no value in it",
                        "Write it out in full. Write {{ to get a brace in the text",
                    );
                }
                _ => {
                    self.wrong_hint(s.span, "This must be a text", hint.clone());
                }
            }
        }
        let provider = match (fixed, texts.first()) {
            (Some((provider, ..)), _) => provider,
            (None, Some((url, span))) => {
                let url = url.trim_end_matches('/');
                if let Err((message, hint)) = model::address(url) {
                    self.wrong_hint(*span, message, hint);
                }
                Provider::OpenAiCompatible(url.into())
            }
            (None, None) => return None,
        };
        let (name, span) = *texts.last()?;
        let fits = (1..=200).contains(&name.len()) && name.chars().all(|c| c.is_ascii_graphic());
        if !fits || secret::looks_like_key(name) {
            self.wrong_hint(span, "This cannot be the name of a model", hint);
        }
        (self.errors.len() == before).then(|| ModelDef {
            name: m.name.text.clone(),
            provider,
            model: name.into(),
            key,
            max_tokens,
            timeout,
        })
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

    fn unique<'n>(&mut self, names: impl Iterator<Item = &'n Name>) {
        let mut seen = BTreeSet::new();
        for n in names {
            if !seen.insert(&n.text) {
                self.wrong(n.span, format!("`{}` is already defined", n.text));
            }
        }
    }

    fn free_name(&mut self, n: &Name) {
        if reserved(&n.text) {
            self.wrong(
                n.span,
                format!(
                    "`{}` is a word of the language and cannot be a name",
                    n.text
                ),
            );
        }
    }

    fn type_of(&mut self, t: &TypeName) -> Type {
        let simple = match t.name.text.as_str() {
            "List" | "Option" => {
                let Some(of) = &t.of else {
                    return self.wrong_hint(
                        t.name.span,
                        format!("`{}` must say of what", t.name.text),
                        format!("Write `{}<Text>`, for example", t.name.text),
                    );
                };
                let inner = self.type_of(of);
                let ty = if t.name.text == "List" {
                    Type::list(inner)
                } else {
                    Type::option(inner)
                };
                return self.sized(ty, t.name.span);
            }
            "Text" => Type::Text,
            "Int" => Type::Int,
            "Bool" => Type::Bool,
            "Duration" => Type::Duration,
            "Time" => Type::Time,
            "Person" => Type::Person,
            "Id" => Type::Id,
            "Money" => return self.wrong(t.name.span, "Money is not supported yet"),
            "Stream" => return self.wrong(t.name.span, "Streams are not supported yet"),
            other => {
                return self.wrong_hint(
                    t.name.span,
                    format!("There is no type `{other}`"),
                    "The types are Text, Int, Bool, Duration, Time, Person, Id, List and Option",
                );
            }
        };
        if t.of.is_some() {
            return self.wrong(t.name.span, format!("`{}` takes no `<...>`", t.name.text));
        }
        simple
    }

    fn sized(&mut self, ty: Type, span: Span) -> Type {
        let (depth, parts) = ty.size();
        if depth > 12 || parts > 500 {
            return self.wrong(span, "This value has too many levels or parts");
        }
        ty
    }

    fn data_def(&mut self, d: &ast::Data, agent: Option<&str>, agents: &[&str]) {
        let mut fields = Vec::new();
        let mut key = None;
        self.unique(d.fields.iter().map(|(n, _, _)| n));
        for (i, (n, t, is_key)) in d.fields.iter().enumerate() {
            fields.push((n.text.clone(), self.type_of(t)));
            if *is_key && key.replace(i).is_some() {
                self.wrong(n.span, "Data with more than one `key` is not supported yet");
            }
        }
        if fields.is_empty() {
            self.wrong(d.name.span, "Data needs at least one field");
        }
        if !d.has_keep {
            self.wrong_hint(
                d.name.span,
                format!("`{}` does not say how long it is kept", d.name.text),
                "End it with `keep 7.days`, for example, or `keep forever`",
            );
        }
        if d.writers.is_empty() {
            self.wrong_hint(
                d.name.span,
                format!("`{}` does not say who may write it", d.name.text),
                "Add `writer` and the name of an agent, before `keep`",
            );
        }
        for w in &d.writers {
            if !agents.contains(&w.text.as_str()) {
                self.wrong(w.span, format!("There is no agent `{}`", w.text));
            } else if agent.is_some_and(|a| a != w.text) {
                self.wrong_hint(
                    w.span,
                    "Data inside an agent can only be written by that agent",
                    "Move the data outside the agent to share it",
                );
            }
        }
        self.unique(d.writers.iter());
        self.data.push(DataDef {
            name: agent.map_or(d.name.text.clone(), |a| format!("{a}.{}", d.name.text)),
            fields,
            key,
            private: agent.is_some(),
        });
        self.writers
            .push(d.writers.iter().map(|w| w.text.clone()).collect());
    }

    /// One event goes to one agent. Two kinds of agent may only receive the same event when
    /// their conditions compare the same field with different fixed values.
    fn overlaps(&mut self, file: &File) {
        for (i, a) in file.agents.iter().enumerate() {
            for b in &file.agents[i + 1..] {
                for ra in &a.routes {
                    for rb in &b.routes {
                        if ra.pattern.event.text == rb.pattern.event.text
                            && !fixed_values(ra).iter().any(|(f, v)| {
                                fixed_values(rb).iter().any(|(g, w)| f == g && v != w)
                            })
                        {
                            self.wrong_hint(
                                rb.span,
                                format!(
                                    "`{}` and `{}` could both receive the same `{}`",
                                    a.name.text, b.name.text, ra.pattern.event.text
                                ),
                                "Compare the same field with a different fixed text in each. Sending one event to several agents is not supported yet",
                            );
                        }
                    }
                }
            }
        }
    }

    // One agent

    fn agent(&mut self, a: &ast::Agent) -> AgentDef {
        let key_type = self.type_of(&a.key.1);
        if !matches!(key_type, Type::Person | Type::Id | Type::Text | Type::Any) {
            self.wrong(
                a.key.1.name.span,
                "The key of an agent must be a Person, an Id or a Text",
            );
        }
        self.free_name(&a.key.0);
        // The starting event is known for the agent's whole life only if there is one way to
        // start, and that way is not repeated.
        let starts: Vec<&ast::Route> = a
            .routes
            .iter()
            .filter(|r| r.kind != RouteKind::Receives)
            .collect();
        let start = match starts.as_slice() {
            [r] if r.kind == RouteKind::StartsOn => r
                .pattern
                .bind
                .clone()
                .map(|n| (n, event_type(&r.pattern.event.text))),
            _ => None,
        };
        if starts.is_empty() {
            self.wrong_hint(
                a.name.span,
                format!("Nothing ever starts `{}`", a.name.text),
                "Add a line with `starts on` or `starts and receives`",
            );
        }
        let handler_names = a.ons.iter().filter_map(|o| o.name.as_ref()).map(|n| &n.0);
        for n in handler_names.clone() {
            self.free_name(n);
        }
        self.unique(a.works.iter().map(|w| &w.name));
        let mut works = Vec::new();
        for w in &a.works {
            self.free_name(&w.name);
            self.unique(w.params.iter().map(|(n, _)| n));
            let types = w.params.iter().map(|(_, t)| self.type_of(t)).collect();
            works.push((w.name.text.clone(), types));
        }
        let work_names = handler_names
            .chain(a.works.iter().map(|w| &w.name))
            .map(|n| n.text.clone())
            .collect();
        if let [_, again, ..] = a.roles.as_slice() {
            let span = match again {
                Role::Text(e) => e.span,
                Role::File { path_span, .. } => *path_span,
            };
            self.wrong(span, "This agent already has a `role`");
        }
        self.agent = Some(AgentInfo {
            name: a.name.text.clone(),
            key: (a.key.0.text.clone(), key_type.clone()),
            start,
            has_model: a.model.is_some(),
            has_role: !a.roles.is_empty(),
            allowed: a
                .rules
                .iter()
                .filter(|r| r.allow)
                .map(|r| r.action.text.clone())
                .collect(),
            works,
            work_names,
        });
        self.agent_events(a);
        let routes = a.routes.iter().map(|r| self.route(r)).collect();
        let role = a.roles.first().map(|r| self.role(r));
        let rules = a.rules.iter().map(|r| self.rule(r)).collect();
        let cases = a.cases.iter().map(|c| self.case(c)).collect();
        let ons = a
            .ons
            .iter()
            .enumerate()
            .map(|(i, o)| self.on(i, o))
            .collect();
        let works = a.works.iter().map(|w| self.work(w)).collect();
        self.agent = None;
        AgentDef {
            name: a.name.text.clone(),
            key: (a.key.0.text.clone(), key_type),
            model: a.model.as_ref().map(|m| m.text.clone()),
            routes,
            role,
            rules,
            cases,
            ons,
            works,
        }
    }

    fn agent_events(&mut self, a: &ast::Agent) {
        let patterns = || {
            let cases = a.cases.iter().map(|c| &c.pattern);
            cases.chain(a.ons.iter().map(|o| &o.pattern))
        };
        for r in &a.routes {
            let e = &r.pattern.event;
            if self.event(e) && !patterns().any(|p| p.event.text == e.text) {
                self.wrong_hint(
                    e.span,
                    format!("Nothing in `{}` handles `{}`", a.name.text, e.text),
                    format!("Add a `case {0}(...)` or an `on {0}(...)`", e.text),
                );
            }
        }
        for p in patterns() {
            let e = &p.event;
            if self.event(e) && !a.routes.iter().any(|r| r.pattern.event.text == e.text) {
                self.wrong_hint(
                    e.span,
                    format!("`{}` does not receive `{}`", a.name.text, e.text),
                    format!("Add a line `receives {}(...) if ...`", e.text),
                );
            }
        }
    }

    fn event(&mut self, n: &Name) -> bool {
        if self.used.contains(&n.text) && event_fields(&n.text).is_some() {
            return true;
        }
        self.unknown(n.span, &n.text, "event");
        false
    }

    fn unknown(&mut self, span: Span, name: &str, what: &str) -> Type {
        if let Some(message) = unsupported(name) {
            return self.wrong(span, message);
        }
        let d = Diag::new(span, format!("There is no {what} called `{name}` here"));
        let d = if event_fields(name).is_some() || action_inputs(name).is_some() {
            d.hint(format!("Add it at the top: `use chat {{ {name} }}`"))
        } else if self
            .data
            .iter()
            .any(|d| d.name.ends_with(&format!(".{name}")))
        {
            d.hint(format!(
                "`{name}` belongs to one agent. Move it outside the agent to share it"
            ))
        } else {
            match self.closest(name) {
                Some(near) => d.hint(format!("Did you mean `{near}`?")),
                None => d,
            }
        };
        self.error(d)
    }

    fn closest(&self, name: &str) -> Option<String> {
        let vars = self.scopes.iter().flatten().map(|v| v.name.clone());
        let data = self.data.iter().map(|d| d.name.clone());
        let used = self.used.iter().cloned();
        vars.chain(data)
            .chain(used)
            .filter(|n| near(n, name))
            .min_by_key(|n| n.len().abs_diff(name.len()))
    }

    // Pieces of code

    /// Starts a new piece of code. The agent's key and starting event are always in scope.
    fn begin(&mut self, place: Place) {
        self.place = place;
        self.lambda = 0;
        self.code = Code {
            ops: Vec::new(),
            slots: FIRST_SLOT,
        };
        let mut base = Vec::new();
        if let Some(a) = &self.agent {
            base.push(Var {
                name: a.key.0.clone(),
                slot: KEY_SLOT,
                ty: a.key.1.clone(),
                mutable: false,
            });
            if let Some((n, t)) = &a.start {
                base.push(Var {
                    name: n.text.clone(),
                    slot: START_SLOT,
                    ty: t.clone(),
                    mutable: false,
                });
            }
        }
        self.scopes = vec![base];
    }

    fn finish(&mut self) -> Code {
        self.scopes.clear();
        std::mem::take(&mut self.code)
    }

    fn op(&mut self, op: Op) -> usize {
        self.code.ops.push(op);
        self.code.ops.len() - 1
    }
    fn here(&self) -> usize {
        self.code.ops.len()
    }
    fn patch(&mut self, at: usize) {
        let to = self.here();
        match &mut self.code.ops[at] {
            Op::Jump(t)
            | Op::JumpIfFalse(t)
            | Op::JumpKeep { to: t, .. }
            | Op::Each { end: t, .. }
            | Op::Match { fail: t, .. }
            | Op::Next { end: t, .. } => *t = to,
            other => unreachable!("not a jump: {other:?}"),
        }
    }
    fn slot(&mut self) -> usize {
        self.code.slots += 1;
        self.code.slots - 1
    }

    fn declare(&mut self, n: &Name, ty: Type, mutable: bool) -> usize {
        self.free_name(n);
        let taken = self.scopes.iter().flatten().any(|v| v.name == n.text)
            || self.used.contains(&n.text)
            || self.find_data(&n.text).is_some();
        if taken {
            self.wrong_hint(
                n.span,
                format!("`{}` is already defined", n.text),
                "Two things with one name are easy to mix up. Choose another name",
            );
        }
        let slot = self.slot();
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(Var {
                name: n.text.clone(),
                slot,
                ty,
                mutable,
            });
        }
        slot
    }

    /// The event is always the first value after the fixed ones, named or not.
    fn bind_event(&mut self, p: &EventPattern, ty: Type) {
        match &p.bind {
            Some(n) => {
                self.declare(n, ty, false);
            }
            None => {
                self.slot();
            }
        }
    }

    fn route(&mut self, r: &ast::Route) -> program::Route {
        let what = "The condition of `receives`";
        let ty = event_type(&r.pattern.event.text);
        let is_start = r.kind == RouteKind::StartsOn;
        let (key_name, key_type) = self
            .agent
            .as_ref()
            .map(|a| a.key.clone())
            .unwrap_or((String::new(), Type::Any));
        // `starts on X(x)` names the starting event itself, so the name is not declared twice.
        let start = if is_start {
            self.agent.as_mut().and_then(|a| a.start.take())
        } else {
            None
        };
        let mut parts = Vec::new();
        if let Some(c) = &r.cond {
            conjuncts(c, &mut parts);
        }
        // The key must come from the event alone. The starting event is known only once the
        // agent is found, so it cannot help to find it.
        let started = self.agent.as_ref().and_then(|a| a.start.as_ref());
        let started = started.map_or(String::new(), |(n, _)| n.text.clone());
        let alone = |e: &Expr| !mentions(e, &key_name) && !mentions(e, &started);
        let key_expr = parts.iter().find_map(|e| match &e.kind {
            ExprKind::Bin(BinOp::Eq, a, b) => {
                match (is_name(a, &key_name), is_name(b, &key_name)) {
                    (false, true) if alone(a) => Some(&**a),
                    (true, false) if alone(b) => Some(&**b),
                    _ => None,
                }
            }
            _ => None,
        });
        self.begin(Place::Plain(what));
        self.bind_event(&r.pattern, ty.clone());
        match key_expr {
            Some(e) => {
                let before = self.errors.len();
                let t = self.expr(e);
                // The whole condition is checked below and would repeat the same errors.
                self.errors.truncate(before);
                if !t.fits(&key_type) {
                    self.wrong(
                        e.span,
                        format!("This must be the agent's key, a {}", key_type.show()),
                    );
                }
            }
            None => {
                let event = &r.pattern.event.text;
                self.wrong_hint(
                    r.span,
                    format!("This line does not say which agent an event belongs to: nothing fixes `{key_name}`"),
                    format!(
                        "Add a condition that ends in `== {key_name}`, such as `if m.from == {key_name}` for `{event}(m)`"
                    ),
                );
            }
        }
        let key = self.finish();
        self.begin(Place::Plain(what));
        self.bind_event(&r.pattern, ty);
        self.condition(r.cond.as_ref());
        let cond = self.finish();
        if let (Some(a), Some(s)) = (self.agent.as_mut(), start) {
            a.start = Some(s);
        }
        program::Route {
            kind: r.kind,
            event: r.pattern.event.text.clone(),
            key,
            cond,
        }
    }

    /// Leaves true or false on the stack. A missing condition is true.
    fn condition(&mut self, cond: Option<&Expr>) {
        match cond {
            Some(e) => self.want(e, &Type::Bool, "This condition"),
            None => {
                self.op(Op::Const(Value::Bool(true)));
            }
        }
    }

    fn role(&mut self, r: &Role) -> Code {
        self.begin(Place::Plain("A role"));
        match r {
            Role::Text(e) => self.want(e, &Type::Text, "A role"),
            Role::File {
                path,
                path_span,
                values,
            } => {
                self.unique(values.iter().map(|(n, _)| n));
                let pieces = prompt::load(self.folder, path).and_then(|t| prompt::split(&t));
                let pieces = match pieces {
                    Ok(p) => p,
                    Err(message) => {
                        self.wrong(*path_span, message);
                        return self.finish();
                    }
                };
                for (n, e) in values {
                    if !pieces
                        .iter()
                        .any(|p| matches!(p, prompt::Piece::Name(m) if *m == n.text))
                    {
                        self.wrong_hint(
                            n.span,
                            format!("The file `{path}` never uses `{{{}}}`", n.text),
                            "Remove it here, or use it in the file",
                        );
                        self.expr(e);
                    }
                }
                let count = pieces.len();
                for p in pieces {
                    match p {
                        prompt::Piece::Plain(s) => {
                            self.op(Op::Const(Value::Text(s)));
                        }
                        prompt::Piece::Name(m) => match values.iter().find(|(n, _)| n.text == m) {
                            Some((_, e)) => {
                                let t = self.expr(e);
                                self.showable(&t, e.span);
                            }
                            None => {
                                self.wrong_hint(
                                    *path_span,
                                    format!("The file `{path}` uses `{{{m}}}`, which is not given"),
                                    format!("Add `{m}: ...` after the path, or write {{{{ in the file for a plain brace"),
                                );
                            }
                        },
                    }
                }
                self.op(Op::Join(count));
            }
        }
        self.finish()
    }

    fn rule(&mut self, r: &ast::Rule) -> program::Rule {
        self.begin(Place::Rule);
        let mut inputs = Vec::new();
        let action = &r.action.text;
        match action_inputs(action).filter(|_| self.used.contains(action)) {
            None => {
                self.unknown(r.action.span, action, "action");
                for n in r.params.iter().flatten().flatten() {
                    self.declare(n, Type::Any, false);
                }
            }
            Some(expected) => {
                if let Some(params) = &r.params {
                    if params.len() != expected.len() {
                        self.input_count(r.action.span, action, &expected, params.len());
                    }
                    for (i, p) in params.iter().enumerate() {
                        let ty = expected.get(i).map_or(Type::Any, |(_, t)| t.clone());
                        inputs.push(p.as_ref().map(|n| self.declare(n, ty, false)));
                    }
                }
            }
        }
        self.condition(r.cond.as_ref());
        let cond = self.finish();
        program::Rule {
            allow: r.allow,
            action: action.clone(),
            inputs,
            cond,
            text: self.source.text[r.span.start..r.span.end].to_string(),
            line: self.source.line_col(r.span.start).0,
        }
    }

    fn input_count(&mut self, span: Span, name: &str, wanted: &[(&str, Type)], got: usize) {
        let list: Vec<&str> = wanted.iter().map(|(n, _)| *n).collect();
        self.wrong_hint(
            span,
            format!(
                "`{name}` takes {} but {got} {} given",
                plural(wanted.len(), "input"),
                if got == 1 { "is" } else { "are" }
            ),
            format!("Its inputs are: {}", list.join(", ")),
        );
    }

    fn case(&mut self, c: &ast::Case) -> program::Case {
        self.begin(Place::Case);
        self.bind_event(&c.pattern, event_type(&c.pattern.event.text));
        self.condition(c.cond.as_ref());
        let skip = self.op(Op::JumpIfFalse(0));
        self.block(&c.body);
        self.patch(skip);
        self.op(Op::Return);
        program::Case {
            event: c.pattern.event.text.clone(),
            code: self.finish(),
            text: self.source.text[c.span.start..c.span.end].to_string(),
            line: self.source.line_col(c.span.start).0,
        }
    }

    fn on(&mut self, index: usize, o: &ast::On) -> program::On {
        let event = event_type(&o.pattern.event.text);
        self.begin(Place::Condition);
        self.bind_event(&o.pattern, event.clone());
        self.condition(o.cond.as_ref());
        let cond = self.finish();
        let key = o.name.as_ref().and_then(|n| n.1.as_ref()).map(|e| {
            self.begin(Place::Plain("The key of a name"));
            self.bind_event(&o.pattern, event.clone());
            let t = self.expr(e);
            self.showable(&t, e.span);
            self.finish()
        });
        self.begin(Place::Work);
        let given = if o.policy == Policy::Merge {
            Type::list(event)
        } else {
            event
        };
        self.bind_event(&o.pattern, given);
        self.block(&o.body);
        self.op(Op::Return);
        program::On {
            event: o.pattern.event.text.clone(),
            cond,
            // A handler without a name of its own is named after its event and place, which
            // cannot clash with a name in the code.
            name: o.name.as_ref().map_or_else(
                || format!("on {} #{}", o.pattern.event.text, index + 1),
                |n| n.0.text.clone(),
            ),
            key,
            policy: o.policy,
            code: self.finish(),
        }
    }

    fn work(&mut self, w: &ast::Work) -> program::Work {
        let types: Vec<Type> = self
            .agent
            .iter()
            .flat_map(|a| &a.works)
            .find(|(n, _)| *n == w.name.text)
            .map(|(_, t)| t.clone())
            .unwrap_or_default();
        self.begin(Place::Work);
        let mut params = Vec::new();
        for (i, (n, _)) in w.params.iter().enumerate() {
            let ty = types.get(i).cloned().unwrap_or(Type::Any);
            self.declare(n, ty.clone(), false);
            params.push((n.text.clone(), ty));
        }
        self.block(&w.body);
        self.op(Op::Return);
        program::Work {
            name: w.name.text.clone(),
            params,
            code: self.finish(),
        }
    }

    // Statements

    /// Says whether the block always leaves early.
    fn block(&mut self, b: &Block) -> bool {
        self.scopes.push(Vec::new());
        let mut left = false;
        for s in &b.stmts {
            if left {
                self.wrong(s.span, "This line can never run");
                break;
            }
            left = self.stmt(s);
        }
        self.scopes.pop();
        left
    }

    fn stmt(&mut self, s: &Stmt) -> bool {
        match &s.kind {
            StmtKind::Let {
                name,
                mutable,
                value,
            } => {
                let t = self.value(value);
                let slot = self.declare(name, t, *mutable);
                self.op(Op::Store(slot));
            }
            StmtKind::Assign { name, value } => {
                let t = self.value(value);
                let found = self
                    .scopes
                    .iter_mut()
                    .flatten()
                    .find(|v| v.name == name.text);
                let (slot, old, mutable) = match found {
                    Some(v) => (v.slot, v.ty.clone(), v.mutable),
                    None => {
                        self.unknown(name.span, &name.text, "name");
                        return false;
                    }
                };
                if !mutable {
                    self.wrong_hint(
                        name.span,
                        format!("`{}` cannot change", name.text),
                        "Define it with `var` instead of `let`",
                    );
                } else if !t.fits(&old) {
                    self.wrong(
                        value.span,
                        format!("`{}` holds {}, not {}", name.text, a(&old), a(&t)),
                    );
                } else if let Some(v) = self
                    .scopes
                    .iter_mut()
                    .flatten()
                    .find(|v| v.name == name.text)
                {
                    v.ty = old.join(t);
                }
                self.op(Op::Store(slot));
            }
            StmtKind::If { cond, then, other } => {
                self.condition(Some(cond));
                let skip = self.op(Op::JumpIfFalse(0));
                let mut left = self.block(then);
                match other {
                    Some(b) => {
                        let end = self.op(Op::Jump(0));
                        self.patch(skip);
                        left &= self.block(b);
                        self.patch(end);
                    }
                    None => {
                        self.patch(skip);
                        left = false;
                    }
                }
                return left;
            }
            StmtKind::For { name, list, body } => {
                let item = match self.value(list) {
                    Type::List(t) => *t,
                    Type::Any => Type::Any,
                    other => self.wrong(
                        list.span,
                        format!("`for` needs a list, and this is {}", a(&other)),
                    ),
                };
                let (list_slot, index) = (self.slot(), self.slot());
                self.op(Op::Store(list_slot));
                self.op(Op::Const(Value::Int(0)));
                self.op(Op::Store(index));
                self.scopes.push(Vec::new());
                let slot = self.declare(name, item, false);
                let top = self.op(Op::Next {
                    list: list_slot,
                    index,
                    item: slot,
                    end: 0,
                });
                self.block(body);
                self.op(Op::Jump(top));
                self.patch(top);
                self.scopes.pop();
            }
            StmtKind::Return => {
                self.op(Op::Return);
                return true;
            }
            StmtKind::Wait(e) => {
                self.pauses(s.span, "wait");
                self.want(e, &Type::Duration, "The time to wait");
                self.op(Op::Wait);
            }
            StmtKind::CancelAll => {
                self.op(Op::CancelAll);
            }
            StmtKind::CancelName(n) => {
                let known = self
                    .agent
                    .as_ref()
                    .is_some_and(|a| a.work_names.contains(&n.text));
                if !known {
                    self.wrong_hint(
                        n.span,
                        format!("No work is called `{}`", n.text),
                        "`cancel` takes the name after `as`, or the name of a `work`",
                    );
                }
                self.op(Op::CancelName(n.text.clone()));
            }
            StmtKind::CancelSelf => {
                if self.place == Place::Case {
                    self.wrong_hint(
                        s.span,
                        "`cancel` alone stops the work it is in, and a case is not work",
                        "Write `cancel all`, or `cancel` and a name",
                    );
                }
                self.op(Op::CancelSelf);
                return true;
            }
            StmtKind::Handled => {
                if self.place != Place::Case {
                    self.wrong(s.span, "`handled` can only be used in a case");
                }
                self.op(Op::Handled);
            }
            StmtKind::Do { name, args } => {
                let works = self.agent.iter().flat_map(|a| &a.works);
                let found = works
                    .enumerate()
                    .find(|(_, (n, _))| *n == name.text)
                    .map(|(i, (_, t))| (i, t.clone()));
                let Some((work, types)) = found else {
                    self.wrong_hint(
                        name.span,
                        format!("There is no work called `{}`", name.text),
                        "`do` starts something written as `work NAME(...) { ... }` in this agent",
                    );
                    return false;
                };
                if types.len() != args.len() {
                    self.wrong(
                        name.span,
                        format!(
                            "`{}` takes {} but {} given",
                            name.text,
                            plural(types.len(), "input"),
                            args.len()
                        ),
                    );
                }
                for (i, e) in args.iter().enumerate() {
                    let ty = types.get(i).cloned().unwrap_or(Type::Any);
                    self.want(e, &ty, "This input");
                }
                self.op(Op::Do {
                    work,
                    inputs: args.len(),
                });
            }
            StmtKind::Expr(e) => return self.discard(e) == Type::Never,
        }
        false
    }

    /// An expression used as a statement. An action here is asked for without waiting for its
    /// result.
    fn discard(&mut self, e: &Expr) -> Type {
        let t = match &e.kind {
            ExprKind::Call(f, args) if self.as_action(f).is_some() => self.action(f, args, false),
            ExprKind::Match(subject, arms) => self.match_expr(e.span, subject, arms, false),
            ExprKind::Think(..) => {
                self.expr(e);
                self.wrong_hint(
                    e.span,
                    "The answer of this AI call is not used",
                    "Keep it: `let answer = think<Text>(...)?`",
                )
            }
            ExprKind::Call(..) | ExprKind::Try(_) => self.expr(e),
            _ => {
                let before = self.errors.len();
                let t = self.expr(e);
                if self.errors.len() == before {
                    self.wrong(e.span, "This line does nothing");
                }
                t
            }
        };
        if let ExprKind::Call(f, _) = &e.kind
            && !matches!(t, Type::Unit | Type::Any)
        {
            self.wrong(f.span, "The value this gives is not used");
        }
        self.op(Op::Pop);
        t
    }

    // Expressions. Each leaves exactly one value on the stack.

    fn want(&mut self, e: &Expr, ty: &Type, what: &str) {
        let t = self.expr(e);
        if !t.fits(ty) {
            self.wrong(e.span, format!("{what} must be {}, not {}", a(ty), a(&t)));
        }
    }

    /// An expression that must give something.
    fn value(&mut self, e: &Expr) -> Type {
        match self.expr(e) {
            Type::Unit => self.wrong(e.span, "This gives no value"),
            t => t,
        }
    }

    fn showable(&mut self, t: &Type, span: Span) {
        if matches!(
            t,
            Type::Unit | Type::Context | Type::Think(_) | Type::Action(_)
        ) {
            self.wrong_hint(
                span,
                format!("{} cannot be put in a text", capital(&a(t))),
                "Use `?` or `match` to get the value first",
            );
        }
    }

    fn pauses(&mut self, span: Span, what: &str) {
        if self.lambda > 0 {
            self.wrong(span, format!("`{what}` cannot be used inside `=>`"));
            return;
        }
        match self.place {
            Place::Work => {}
            Place::Case => {
                self.wrong_hint(
                    span,
                    format!("A case cannot pause, so `{what}` cannot be used in it"),
                    "Put it in a `work`, and start that with `do`",
                );
            }
            _ => {
                self.wrong(span, format!("A condition cannot use `{what}`"));
            }
        }
    }

    fn changes(&mut self, span: Span, what: &str) {
        if self.lambda > 0 || !matches!(self.place, Place::Case | Place::Work) {
            self.wrong(span, format!("A condition cannot {what}"));
        }
    }

    fn find_var(&self, name: &str) -> Option<(usize, Type)> {
        self.scopes
            .iter()
            .flatten()
            .find(|v| v.name == name)
            .map(|v| (v.slot, v.ty.clone()))
    }

    fn find_data(&self, name: &str) -> Option<usize> {
        let private = self.agent.as_ref().map(|a| format!("{}.{name}", a.name));
        self.data
            .iter()
            .position(|d| d.name == name || Some(&d.name) == private.as_ref())
    }

    fn as_data(&self, e: &Expr) -> Option<usize> {
        match &e.kind {
            ExprKind::Name(n) if self.find_var(n).is_none() => self.find_data(n),
            _ => None,
        }
    }

    fn as_action(&self, f: &Expr) -> Option<&'static str> {
        match &f.kind {
            ExprKind::Name(n) if n == "send" => Some("send"),
            _ => None,
        }
    }

    fn expr(&mut self, e: &Expr) -> Type {
        let t = self.expr_inner(e);
        self.sized(t, e.span)
    }

    fn expr_inner(&mut self, e: &Expr) -> Type {
        match &e.kind {
            ExprKind::Int(n) => {
                self.op(Op::Const(Value::Int(*n)));
                Type::Int
            }
            ExprKind::Bool(b) => {
                self.op(Op::Const(Value::Bool(*b)));
                Type::Bool
            }
            ExprKind::Text(parts) => {
                if let [Part::Plain(s)] = parts.as_slice() {
                    self.op(Op::Const(Value::Text(s.clone())));
                    return Type::Text;
                }
                for p in parts {
                    match p {
                        Part::Plain(s) => {
                            self.op(Op::Const(Value::Text(s.clone())));
                        }
                        Part::Value(v) => {
                            let t = self.expr(v);
                            self.showable(&t, v.span);
                        }
                    }
                }
                self.op(Op::Join(parts.len()));
                Type::Text
            }
            ExprKind::Name(n) => self.name(n, e.span),
            ExprKind::List(items) => {
                let mut ty = Type::Any;
                for i in items {
                    let t = self.value(i);
                    if t.fits(&ty) {
                        ty = ty.join(t);
                    } else {
                        self.wrong(i.span, format!("This list holds {}, not {}", a(&ty), a(&t)));
                    }
                }
                self.op(Op::List(items.len()));
                Type::list(ty)
            }
            ExprKind::Record(fields) => {
                self.unique(fields.iter().map(|(n, _)| n));
                let types = fields
                    .iter()
                    .map(|(n, e)| (n.text.clone(), self.value(e)))
                    .collect();
                self.op(Op::Record(
                    fields.iter().map(|(n, _)| n.text.clone()).collect(),
                ));
                Type::Record(String::new(), types)
            }
            ExprKind::Field(of, name) => self.field(of, name),
            ExprKind::Call(f, args) => self.call(e.span, f, args),
            ExprKind::Lambda(..) => {
                self.op(Op::Const(Value::Unit));
                self.wrong(
                    e.span,
                    "`=>` can only be used in `any`, `all`, `filter` or `map`",
                )
            }
            ExprKind::Bin(op, l, r) => self.binary(*op, l, r),
            ExprKind::Not(x) => {
                self.want(x, &Type::Bool, "What `not` is applied to");
                self.op(Op::Not);
                Type::Bool
            }
            ExprKind::Neg(x) => {
                let t = self.expr(x);
                self.op(Op::Neg);
                if !matches!(t, Type::Int | Type::Duration | Type::Any) {
                    return self.wrong(x.span, format!("`-` cannot be applied to {}", a(&t)));
                }
                t
            }
            ExprKind::Try(x) => {
                let t = self.expr(x);
                self.op(Op::Try);
                match t {
                    Type::Option(t) | Type::Action(t) | Type::Think(t) => *t,
                    Type::Any => Type::Any,
                    other => self.wrong(
                        x.span,
                        format!(
                            "`?` needs something that can go wrong, and this is {}",
                            a(&other)
                        ),
                    ),
                }
            }
            ExprKind::Think(ty, args) => self.think(e.span, ty, args),
            ExprKind::Match(subject, arms) => self.match_expr(e.span, subject, arms, true),
        }
    }

    fn name(&mut self, n: &str, span: Span) -> Type {
        if let Some((slot, ty)) = self.find_var(n) {
            self.op(Op::Load(slot));
            return ty;
        }
        match n {
            "now" => {
                self.op(Op::Now);
                match self.place {
                    Place::Rule => self.wrong(span, "`now` in a rule is not supported yet"),
                    Place::Plain(what) => self.wrong(span, format!("{what} cannot use `now`")),
                    _ => Type::Time,
                }
            }
            "None" => {
                self.op(Op::Const(Value::none()));
                Type::option(Type::Any)
            }
            "role" => {
                self.op(Op::Role);
                if !self.agent.as_ref().is_some_and(|a| a.has_role) {
                    return self.wrong_hint(
                        span,
                        "This agent has no `role`",
                        "Add a line such as `role \"Be kind and short.\"`",
                    );
                }
                if !matches!(self.place, Place::Case | Place::Work) {
                    return self.wrong(span, "A condition cannot use `role`");
                }
                Type::Text
            }
            _ => {
                self.op(Op::Const(Value::Unit));
                if self.find_data(n).is_some() {
                    return self.wrong_hint(
                        span,
                        format!("`{n}` is data, not a value"),
                        format!(
                            "Read it with `{n}.all`, `{n}.latest`, `{n}.size` or `{n}.any(...)`"
                        ),
                    );
                }
                if self.used.contains(n) {
                    return self.wrong(span, format!("`{n}` cannot be used as a value"));
                }
                self.unknown(span, n, "name")
            }
        }
    }

    fn reads_data(&mut self, span: Span) {
        if let Place::Plain(what) = self.place {
            self.wrong(span, format!("{what} cannot read data yet"));
        }
    }

    fn field(&mut self, of: &Expr, name: &Name) -> Type {
        if let Some(table) = self.as_data(of) {
            self.reads_data(of.span);
            let row = self.row(table);
            let (op, ty) = match name.text.as_str() {
                "all" => (DataOp::All, Type::list(row)),
                "latest" => (DataOp::Latest, Type::option(row)),
                "size" => (DataOp::Size, Type::Int),
                "is_empty" => {
                    self.op(Op::Data {
                        table,
                        op: DataOp::Size,
                    });
                    self.op(Op::Const(Value::Int(0)));
                    self.op(Op::Bin(BinOp::Eq));
                    return Type::Bool;
                }
                other => {
                    self.op(Op::Const(Value::Unit));
                    return self.wrong_hint(
                        name.span,
                        format!("Data has nothing called `{other}`"),
                        "It has add, set, get, all, latest, any, has and size",
                    );
                }
            };
            self.op(Op::Data { table, op });
            return ty;
        }
        if let (ExprKind::Int(n), Some(unit)) = (&of.kind, unit_ms(&name.text)) {
            let ms = n.checked_mul(unit);
            self.op(Op::Const(Value::Duration(ms.unwrap_or(0))));
            if ms.is_none() {
                self.wrong(of.span, "This length of time is too large");
            }
            return Type::Duration;
        }
        let mut t = self.value(of);
        self.op(Op::Field(name.text.clone()));
        // In a rule a missing record is an error, and the gate decides what an error means.
        if let (Type::Option(inner), Place::Rule) = (&t, self.place)
            && matches!(**inner, Type::Record(..))
        {
            t = (**inner).clone();
        }
        let n = name.text.as_str();
        match (&t, n) {
            (Type::Any, _) => return Type::Any,
            (Type::Record(_, fields), _) => {
                if let Some((_, ty)) = fields.iter().find(|(f, _)| f == n) {
                    return ty.clone();
                }
                let names: Vec<&str> = fields.iter().map(|(f, _)| f.as_str()).collect();
                let hint = format!("Its fields are: {}", names.join(", "));
                return self.wrong_hint(
                    name.span,
                    format!("{} has no field `{n}`", capital(&a(&t))),
                    hint,
                );
            }
            (Type::Text, "size") | (Type::List(_), "size") => return Type::Int,
            (Type::Text | Type::List(_), "is_empty") => return Type::Bool,
            (Type::Text, "lower" | "upper" | "trim") => return Type::Text,
            (Type::List(t), "first" | "last") => return Type::Option(t.clone()),
            (Type::Person, "address") => return Type::Text,
            (Type::Int, _) if unit_ms(n).is_some() => return Type::Duration,
            _ => {}
        }
        let d = Diag::new(name.span, format!("{} has no field `{n}`", capital(&a(&t))));
        self.error(match t {
            Type::Option(_) => d.hint("It may be missing. Use `?` or `match` first"),
            Type::Action(_) | Type::Think(_) => {
                d.hint("It may have failed. Use `?` or `match` first")
            }
            _ => d,
        })
    }

    fn row(&self, table: usize) -> Type {
        let d = &self.data[table];
        let name = d.name.rsplit('.').next().unwrap_or(&d.name);
        Type::Record(name.into(), d.fields.clone())
    }

    fn call(&mut self, span: Span, f: &Expr, args: &[Arg]) -> Type {
        if self.as_action(f).is_some() {
            return self.action(f, args, true);
        }
        match &f.kind {
            ExprKind::Field(of, name) => {
                if let Some(table) = self.as_data(of) {
                    return self.data_call(table, of, name, args);
                }
                self.method(of, name, args)
            }
            ExprKind::Name(n) if self.find_var(n).is_none() => match n.as_str() {
                "count" => self.count(f.span, args),
                "report" => {
                    self.changes(span, "report");
                    let args = self.plain(args);
                    if let [e] = args.as_slice() {
                        self.want(e, &Type::Text, "A report");
                    } else {
                        self.wrong(span, "`report` takes one text");
                    }
                    self.op(Op::Report);
                    Type::Unit
                }
                "Context" => {
                    let args = self.plain(args);
                    for e in &args {
                        self.value(e);
                        if matches!(&e.kind, ExprKind::Name(n) if n == "role") {
                            self.op(Op::AsRole);
                        }
                    }
                    self.op(Op::Context(args.len()));
                    if args.is_empty() {
                        self.wrong(span, "A `Context` needs at least one value");
                    }
                    Type::Context
                }
                "Some" => {
                    let args = self.plain(args);
                    let t = match args.as_slice() {
                        [e] => self.value(e),
                        _ => self.wrong(span, "`Some` takes one value"),
                    };
                    self.op(Op::Some);
                    Type::option(t)
                }
                "new_id" | "min" | "max" => {
                    self.op(Op::Const(Value::Unit));
                    self.wrong(f.span, format!("`{n}` is not supported yet"))
                }
                _ => {
                    self.op(Op::Const(Value::Unit));
                    if self.find_data(n).is_some() || self.used.contains(n) {
                        return self.wrong(f.span, format!("`{n}` cannot be called"));
                    }
                    let works = self.agent.iter().flat_map(|a| &a.works);
                    if works.clone().any(|(w, _)| w == n) {
                        return self.wrong_hint(
                            f.span,
                            format!("`{n}` is work, and is not called"),
                            format!("Start it with `do {n}(...)`"),
                        );
                    }
                    self.unknown(f.span, n, "function")
                }
            },
            _ => {
                self.op(Op::Const(Value::Unit));
                self.wrong(f.span, "This cannot be called")
            }
        }
    }

    /// Inputs without names. A named one is an error.
    fn plain<'e>(&mut self, args: &'e [Arg]) -> Vec<&'e Expr> {
        for n in args.iter().filter_map(|a| a.name.as_ref()) {
            self.wrong(
                n.span,
                format!("There is no input called `{}` here", n.text),
            );
        }
        args.iter().map(|a| &a.value).collect()
    }

    fn action(&mut self, f: &Expr, args: &[Arg], read: bool) -> Type {
        let ExprKind::Name(name) = &f.kind else {
            return Type::Any;
        };
        let inputs = action_inputs(name).unwrap_or_default();
        if !self.used.contains(name) {
            self.unknown(f.span, name, "action");
        } else if !self
            .agent
            .as_ref()
            .is_some_and(|a| a.allowed.contains(name))
        {
            self.wrong_hint(
                f.span,
                format!("Nothing allows this agent to `{name}`"),
                format!("Add a rule such as `allow {name}(to, _) if ...` to the agent"),
            );
        }
        if read && self.place == Place::Case && self.lambda == 0 {
            self.wrong_hint(
                f.span,
                format!("A case cannot pause, so it cannot use the result of `{name}`"),
                format!(
                    "Write `{name}(...)` on a line of its own, or use a `work` started with `do`"
                ),
            );
        } else {
            self.changes(f.span, "ask for an action");
        }
        let args = self.plain(args);
        if args.len() != inputs.len() {
            self.input_count(f.span, name, &inputs, args.len());
        }
        for (i, e) in args.iter().enumerate() {
            let (n, ty) = inputs
                .get(i)
                .map_or(("this", Type::Any), |(n, t)| (n, t.clone()));
            self.want(e, &ty, &format!("The input `{n}`"));
        }
        self.op(Op::Act {
            action: name.clone(),
            read,
        });
        if read {
            Type::Action(Box::new(Type::Sent))
        } else {
            Type::Unit
        }
    }

    fn think(&mut self, span: Span, ty: &TypeName, args: &[Arg]) -> Type {
        self.pauses(span, "think");
        if self.agent.as_ref().is_some_and(|a| !a.has_model) {
            self.wrong_hint(
                span,
                "This agent uses no model, so it cannot `think`",
                "Add `uses model Main` after the agent's key",
            );
        }
        if self.type_of(ty) != Type::Text {
            self.wrong_hint(
                ty.name.span,
                "Only `think<Text>` is supported for now",
                "Ask for a text",
            );
        }
        for n in args.iter().filter_map(|a| a.name.as_ref()) {
            let what = match n.text.as_str() {
                "tools" => "Giving tools to the AI is not supported yet".into(),
                "max" => "Spending limits are not supported yet".into(),
                other => format!("`think` has no input called `{other}`"),
            };
            self.wrong(n.span, what);
        }
        match args.iter().filter(|a| a.name.is_none()).collect::<Vec<_>>()[..] {
            [arg] => {
                let t = self.expr(&arg.value);
                if !t.fits(&Type::Context) {
                    self.wrong_hint(
                        arg.value.span,
                        format!("`think` takes a `Context`, not {}", a(&t)),
                        "Write `think<Text>(Context(role, ...))`",
                    );
                }
            }
            _ => {
                self.wrong(span, "`think` takes one `Context`");
            }
        }
        self.op(Op::Think);
        Type::Think(Box::new(Type::Text))
    }

    fn count(&mut self, span: Span, args: &[Arg]) -> Type {
        if let Place::Plain(what) = self.place {
            self.wrong(span, format!("{what} cannot use `count`"));
        }
        let action = match args.first().map(|a| (&a.name, &a.value.kind)) {
            Some((None, ExprKind::Name(n))) => n.clone(),
            _ => {
                return self.wrong_hint(
                    span,
                    "`count` must begin with the name of an action",
                    "Write `count(send, in: 1.hour)`, for example",
                );
            }
        };
        let Some(inputs) = action_inputs(&action).filter(|_| self.used.contains(&action)) else {
            self.op(Op::Const(Value::Int(0)));
            return self.unknown(args[0].value.span, &action, "action");
        };
        let mut names: Vec<String> = Vec::new();
        let mut window = None;
        for arg in &args[1..] {
            let Some(n) = &arg.name else {
                self.wrong_hint(
                    arg.value.span,
                    "This input of `count` needs a name",
                    "Write `to: person`, for example",
                );
                continue;
            };
            if names.contains(&n.text) || (n.text == "in" && window.is_some()) {
                self.wrong(n.span, format!("`{}` is given twice", n.text));
            } else if n.text == "in" {
                window = Some(&arg.value);
            } else if let Some((_, ty)) = inputs.iter().find(|(i, _)| *i == n.text) {
                self.want(&arg.value, ty, &format!("The input `{}`", n.text));
                names.push(n.text.clone());
            } else {
                self.wrong(
                    n.span,
                    format!("`{action}` has no input called `{}`", n.text),
                );
            }
        }
        if let Some(e) = window {
            self.want(e, &Type::Duration, "The time after `in:`");
        }
        self.op(Op::Count {
            action,
            inputs: names,
            window: window.is_some(),
        });
        Type::Int
    }

    fn data_call(&mut self, table: usize, of: &Expr, name: &Name, args: &[Arg]) -> Type {
        let def = self.data[table].clone();
        let row = self.row(table);
        let shown = row.show();
        match name.text.as_str() {
            op @ ("add" | "set") => {
                self.changes(name.span, "change data");
                let me = self
                    .agent
                    .as_ref()
                    .map(|a| a.name.clone())
                    .unwrap_or_default();
                if !self.writers[table].contains(&me) {
                    self.wrong_hint(
                        of.span,
                        format!("`{me}` may not write `{shown}`"),
                        format!("Its writer is {}", self.writers[table].join(", ")),
                    );
                }
                match (op, def.key) {
                    ("add", Some(_)) => {
                        self.wrong_hint(
                            name.span,
                            format!("`{shown}` has a `key`, so it holds one record for each"),
                            "Use `set`, which replaces it",
                        );
                    }
                    ("set", None) => {
                        self.wrong_hint(
                            name.span,
                            format!("`{shown}` has no `key`, so records can only be added"),
                            "Use `add`, or mark a field with `key`",
                        );
                    }
                    _ => {}
                }
                let args = self.plain(args);
                if args.len() != def.fields.len() {
                    let fields: Vec<(&str, Type)> = def
                        .fields
                        .iter()
                        .map(|(n, t)| (n.as_str(), t.clone()))
                        .collect();
                    self.input_count(name.span, &format!("{shown}.{op}"), &fields, args.len());
                }
                for (i, e) in args.iter().enumerate() {
                    let (n, ty) = def
                        .fields
                        .get(i)
                        .map_or(("this", Type::Any), |(n, t)| (n, t.clone()));
                    self.want(e, &ty, &format!("The field `{n}`"));
                }
                self.op(Op::Data {
                    table,
                    op: if op == "add" {
                        DataOp::Add
                    } else {
                        DataOp::Set
                    },
                });
                Type::Unit
            }
            op @ ("has" | "get") => {
                self.reads_data(of.span);
                // `has` on data with a single field needs no key to be clear.
                let field = def
                    .key
                    .or((op == "has" && def.fields.len() == 1).then_some(0));
                let args = self.plain(args);
                let ty = field.map_or(Type::Any, |i| def.fields[i].1.clone());
                if field.is_none() {
                    self.wrong_hint(
                        name.span,
                        format!("`{shown}` has no `key` to look up"),
                        format!("Use `{shown}.any(x => ...)`"),
                    );
                }
                match args.as_slice() {
                    [e] => self.want(e, &ty, "The key"),
                    _ => {
                        self.wrong(name.span, format!("`{op}` takes one value"));
                    }
                }
                self.op(Op::Data {
                    table,
                    op: if op == "has" {
                        DataOp::Has
                    } else {
                        DataOp::Get
                    },
                });
                if op == "has" {
                    Type::Bool
                } else {
                    Type::option(row)
                }
            }
            op @ ("any" | "filter") => {
                self.reads_data(of.span);
                self.op(Op::Data {
                    table,
                    op: DataOp::All,
                });
                self.each(op, name.span, row, args)
            }
            op @ ("all" | "latest" | "size") => {
                self.op(Op::Const(Value::Unit));
                let hint = if op == "all" {
                    format!("Write `{shown}.all.all(x => ...)` to test every record")
                } else {
                    format!("Write `{shown}.{op}`")
                };
                self.wrong_hint(name.span, format!("`{op}` of data takes no inputs"), hint)
            }
            other => {
                self.op(Op::Const(Value::Unit));
                self.wrong_hint(
                    name.span,
                    format!("Data has nothing called `{other}`"),
                    "It has add, set, get, all, latest, any, has and size",
                )
            }
        }
    }

    fn method(&mut self, of: &Expr, name: &Name, args: &[Arg]) -> Type {
        let t = self.value(of);
        let n = name.text.as_str();
        if let (Type::List(item), "any" | "all" | "filter" | "map") = (&t, n) {
            let item = (**item).clone();
            return self.each(n, name.span, item, args);
        }
        let args = self.plain(args);
        let (wanted, gives) = match (&t, n) {
            (Type::Any, _) => {
                for e in &args {
                    if !matches!(e.kind, ExprKind::Lambda(..)) {
                        self.expr(e);
                    }
                }
                return Type::Any;
            }
            (Type::Text, "is" | "has" | "has_word") => (Type::Text, Type::Bool),
            (Type::List(i), "has") => ((**i).clone(), Type::Bool),
            (Type::List(_), "take") => (Type::Int, t.clone()),
            _ => {
                let hint = match t {
                    Type::Text => {
                        "A text has is, has, has_word, size, is_empty, lower, upper and trim"
                    }
                    Type::List(_) => {
                        "A list has size, is_empty, first, last, has, take, any, all, filter and map"
                    }
                    Type::Option(_) => "It may be missing. Use `?` or `match` first",
                    _ => "Check the name",
                };
                return self.wrong_hint(
                    name.span,
                    format!(
                        "{} has nothing called `{n}` that takes inputs",
                        capital(&a(&t))
                    ),
                    hint,
                );
            }
        };
        match args.as_slice() {
            [e] => self.want(e, &wanted, &format!("The input of `{n}`")),
            _ => {
                self.wrong(name.span, format!("`{n}` takes one input"));
            }
        }
        self.op(Op::Method(n.into(), args.len()));
        gives
    }

    /// `any`, `all`, `filter` and `map` over the list on the stack.
    fn each(&mut self, how: &str, span: Span, item: Type, args: &[Arg]) -> Type {
        let [
            Arg {
                name: None,
                value:
                    Expr {
                        kind: ExprKind::Lambda(param, body),
                        ..
                    },
            },
        ] = args
        else {
            return self.wrong_hint(
                span,
                format!("`{how}` needs a test"),
                format!("Write `{how}(x => ...)`"),
            );
        };
        self.scopes.push(Vec::new());
        let slot = self.declare(param, item.clone(), false);
        let how = match how {
            "any" => Each::Any,
            "all" => Each::All,
            "filter" => Each::Filter,
            _ => Each::Map,
        };
        let start = self.op(Op::Each {
            how,
            param: slot,
            end: 0,
        });
        self.lambda += 1;
        let gives = if how == Each::Map {
            self.value(body)
        } else {
            self.want(body, &Type::Bool, "This test");
            Type::Bool
        };
        self.lambda -= 1;
        self.op(Op::EndEach);
        self.patch(start);
        self.scopes.pop();
        match how {
            Each::Any | Each::All => Type::Bool,
            Each::Filter => Type::list(item),
            Each::Map => Type::list(gives),
        }
    }

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr) -> Type {
        use BinOp::*;
        if matches!(op, And | Or) {
            let word = if op == And { "and" } else { "or" };
            self.want(l, &Type::Bool, &format!("Each side of `{word}`"));
            let skip = self.op(Op::JumpKeep {
                when: op == Or,
                to: 0,
            });
            self.want(r, &Type::Bool, &format!("Each side of `{word}`"));
            self.patch(skip);
            return Type::Bool;
        }
        let lt = self.value(l);
        let rt = self.value(r);
        self.op(Op::Bin(op));
        let span = l.span.to(r.span);
        if matches!(op, Eq | Ne) {
            if !lt.fits(&rt) {
                self.wrong(
                    span,
                    format!("{} can never equal {}", capital(&a(&lt)), a(&rt)),
                );
            }
            return Type::Bool;
        }
        if lt == Type::Any || rt == Type::Any {
            return if matches!(op, Lt | Le | Gt | Ge | In) {
                Type::Bool
            } else {
                Type::Any
            };
        }
        use Type as T;
        match (op, &lt, &rt) {
            (Lt | Le | Gt | Ge, T::Int, T::Int)
            | (Lt | Le | Gt | Ge, T::Duration, T::Duration)
            | (Lt | Le | Gt | Ge, T::Time, T::Time) => T::Bool,
            (In, t, T::List(i)) if t.fits(i) => T::Bool,
            (Add | Sub | Mul | Div | Rem, T::Int, T::Int) => T::Int,
            (Add | Sub, T::Duration, T::Duration) => T::Duration,
            (Mul | Div, T::Duration, T::Int) => T::Duration,
            (Add | Sub, T::Time, T::Duration) => T::Time,
            (Sub, T::Time, T::Time) => T::Duration,
            (Add, T::Text, T::Text) => T::Text,
            (Add, T::List(x), T::List(y)) if x.fits(y) => lt.clone().join(rt.clone()),
            _ => {
                let sign = match op {
                    Lt => "<",
                    Le => "<=",
                    Gt => ">",
                    Ge => ">=",
                    In => "in",
                    Add => "+",
                    Sub => "-",
                    Mul => "*",
                    Div => "/",
                    _ => "%",
                };
                self.wrong(
                    span,
                    format!("`{sign}` does not work between {} and {}", a(&lt), a(&rt)),
                )
            }
        }
    }

    // match

    fn match_expr(&mut self, span: Span, subject: &Expr, arms: &[Arm], read: bool) -> Type {
        let ty = self.value(subject);
        let slot = self.slot();
        self.op(Op::Store(slot));
        let mut gives = Type::Never;
        let mut ends = Vec::new();
        let mut covered: Vec<&Pattern> = Vec::new();
        for arm in arms {
            if missing(&ty, &covered).is_none() {
                self.wrong(
                    arm.span,
                    "This line can never match: the ones above cover everything",
                );
                break;
            }
            if arm.guard.is_none() {
                covered.extend(&arm.patterns);
            }
            self.scopes.push(Vec::new());
            let mut found = Vec::new();
            let mut fail = None;
            for (i, p) in arm.patterns.iter().enumerate() {
                if let Some(f) = fail.take() {
                    self.patch(f);
                }
                if arm.patterns.len() > 1 && binds(p) {
                    self.wrong(arm.span, "Patterns joined with `or` cannot name parts");
                }
                let pattern = self.pattern(p, &ty);
                fail = Some(self.op(Op::Match {
                    slot,
                    pattern,
                    fail: 0,
                }));
                if i + 1 < arm.patterns.len() {
                    found.push(self.op(Op::Jump(0)));
                }
            }
            for f in found {
                self.patch(f);
            }
            let guard = arm.guard.as_ref().map(|g| {
                self.condition(Some(g));
                self.op(Op::JumpIfFalse(0))
            });
            let (t, at) = match &arm.body {
                ArmBody::Expr(e) if read => (self.expr(e), e.span),
                ArmBody::Expr(e) => {
                    let left = self.discard(e) == Type::Never;
                    self.op(Op::Const(Value::Unit));
                    (if left { Type::Never } else { Type::Unit }, e.span)
                }
                ArmBody::Block(b) => {
                    if self.lambda > 0 || !matches!(self.place, Place::Case | Place::Work) {
                        self.wrong(arm.span, "A condition cannot hold a block of code");
                    }
                    let left = self.block(b);
                    self.op(Op::Const(Value::Unit));
                    (if left { Type::Never } else { Type::Unit }, arm.span)
                }
            };
            if t.fits(&gives) {
                gives = gives.join(t);
            } else {
                self.wrong(
                    at,
                    format!(
                        "This line gives {}, but the ones above give {}",
                        a(&t),
                        a(&gives)
                    ),
                );
            }
            ends.push(self.op(Op::Jump(0)));
            if let Some(f) = fail {
                self.patch(f);
            }
            if let Some(g) = guard {
                self.patch(g);
            }
            self.scopes.pop();
        }
        if let Some(m) = missing(&ty, &covered) {
            self.wrong_hint(
                Span::new(span.start, subject.span.end),
                format!("This `match` does not say what to do with `{m}`"),
                "Add a line for it, or `_ => ...` for everything else",
            );
        }
        self.op(Op::NoMatch);
        for e in ends {
            self.patch(e);
        }
        gives
    }

    fn pattern(&mut self, p: &Pattern, ty: &Type) -> Pat {
        let fixed = |c: &mut Self, v: Value, t: Type, span: Span| {
            if !t.fits(ty) {
                c.wrong(
                    span,
                    format!("{} can never equal {}", capital(&a(ty)), a(&t)),
                );
            }
            Pat::Equals(v)
        };
        match p {
            Pattern::Any => Pat::Any,
            Pattern::Bind(n) => Pat::Bind(self.declare(n, ty.clone(), false)),
            Pattern::Int(n, s) => fixed(self, Value::Int(*n), Type::Int, *s),
            Pattern::Bool(b, s) => fixed(self, Value::Bool(*b), Type::Bool, *s),
            Pattern::Text(t, s) => fixed(self, Value::Text(t.clone()), Type::Text, *s),
            Pattern::Variant(n, inner) => {
                let known = ty.variants();
                let found = known
                    .iter()
                    .flatten()
                    .find(|(v, _)| *v == n.text)
                    .map(|(_, t)| t.clone());
                let payload = match (found, ty) {
                    (Some(t), _) => t,
                    (None, Type::Any) => Some(Type::Any),
                    (None, _) => {
                        let hint = match &known {
                            Some(vs) => {
                                let vs: Vec<&str> = vs.iter().map(|(v, _)| *v).collect();
                                format!("It can be: {}", vs.join(", "))
                            }
                            None => "Use a name, a fixed value or `_`".into(),
                        };
                        self.wrong_hint(
                            n.span,
                            format!("{} can never be `{}`", capital(&a(ty)), n.text),
                            hint,
                        );
                        Some(Type::Any)
                    }
                };
                let inner = match (inner, payload) {
                    (None, _) => None,
                    (Some(p), Some(t)) => Some(Box::new(self.pattern(p, &t))),
                    (Some(_), None) => {
                        self.wrong(n.span, format!("`{}` holds nothing", n.text));
                        None
                    }
                };
                Pat::Variant(n.text.clone(), inner)
            }
        }
    }
}

/// An example of what the patterns leave out, or `None` if they cover everything.
fn missing(ty: &Type, patterns: &[&Pattern]) -> Option<String> {
    if patterns
        .iter()
        .any(|p| matches!(p, Pattern::Any | Pattern::Bind(_)))
    {
        return None;
    }
    if let Some(variants) = ty.variants() {
        for (name, payload) in variants {
            let mut inner = Vec::new();
            let mut whole = false;
            let mut seen = false;
            for p in patterns {
                if let Pattern::Variant(n, i) = p
                    && n.text == name
                {
                    seen = true;
                    match i {
                        Some(i) => inner.push(&**i),
                        None => whole = true,
                    }
                }
            }
            if !seen {
                return Some(match payload {
                    Some(_) => format!("{name}(...)"),
                    None => name.to_string(),
                });
            }
            if let (false, Some(t)) = (whole, payload)
                && let Some(m) = missing(&t, &inner)
            {
                return Some(format!("{name}({m})"));
            }
        }
        return None;
    }
    if *ty == Type::Bool {
        let has = |b| {
            patterns
                .iter()
                .any(|p| matches!(p, Pattern::Bool(x, _) if *x == b))
        };
        return match (has(true), has(false)) {
            (true, true) => None,
            (true, _) => Some("false".into()),
            _ => Some("true".into()),
        };
    }
    Some("any other value".into())
}

fn binds(p: &Pattern) -> bool {
    match p {
        Pattern::Bind(_) => true,
        Pattern::Variant(_, Some(p)) => binds(p),
        _ => false,
    }
}

fn conjuncts<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) {
    match &e.kind {
        ExprKind::Bin(BinOp::And, a, b) => {
            conjuncts(a, out);
            conjuncts(b, out);
        }
        _ => out.push(e),
    }
}

fn is_name(e: &Expr, name: &str) -> bool {
    matches!(&e.kind, ExprKind::Name(n) if n == name)
}

fn mentions(e: &Expr, name: &str) -> bool {
    match &e.kind {
        ExprKind::Name(n) => n == name,
        ExprKind::Int(_) | ExprKind::Bool(_) => false,
        ExprKind::Text(ps) => ps
            .iter()
            .any(|p| matches!(p, Part::Value(e) if mentions(e, name))),
        ExprKind::List(es) => es.iter().any(|e| mentions(e, name)),
        ExprKind::Record(fs) => fs.iter().any(|(_, e)| mentions(e, name)),
        ExprKind::Field(e, _) | ExprKind::Lambda(_, e) => mentions(e, name),
        ExprKind::Not(e) | ExprKind::Neg(e) | ExprKind::Try(e) => mentions(e, name),
        ExprKind::Bin(_, a, b) => mentions(a, name) || mentions(b, name),
        ExprKind::Call(f, args) => {
            mentions(f, name) || args.iter().any(|a| mentions(&a.value, name))
        }
        // Not worth following: a key found inside these would be an error anyway.
        ExprKind::Think(..) | ExprKind::Match(..) => true,
    }
}

/// The fields that a route compares with a fixed text.
fn fixed_values(r: &ast::Route) -> Vec<(String, String)> {
    let mut parts = Vec::new();
    if let Some(c) = &r.cond {
        conjuncts(c, &mut parts);
    }
    let event = r.pattern.bind.as_ref().map_or("", |n| n.text.as_str());
    let field = |e: &Expr| match &e.kind {
        ExprKind::Field(of, n) if is_name(of, event) => Some(n.text.clone()),
        _ => None,
    };
    let fixed = |e: &Expr| match &e.kind {
        ExprKind::Text(ps) => match ps.as_slice() {
            [Part::Plain(s)] => Some(s.clone()),
            [] => Some(String::new()),
            _ => None,
        },
        _ => None,
    };
    parts
        .iter()
        .filter_map(|e| match &e.kind {
            ExprKind::Bin(BinOp::Eq, a, b) => {
                field(a).zip(fixed(b)).or_else(|| field(b).zip(fixed(a)))
            }
            _ => None,
        })
        .collect()
}

/// One letter added, dropped, changed, or a different case.
fn near(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() < 3 || b.len() < 3 || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[start..], &b[start..]);
    let end = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    a.len() - end <= 1 && b.len() - end <= 1
}

/// A type with its article, for use in a sentence.
fn a(t: &Type) -> String {
    let s = t.show();
    match t {
        Type::Any | Type::Unit | Type::Never => s,
        _ if s.starts_with("the ") => s,
        Type::Id | Type::Int => format!("an {s}"),
        Type::Option(_) => format!("an {s}"),
        _ => format!("a {s}"),
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
