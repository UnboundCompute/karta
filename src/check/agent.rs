//! One agent: its role, cases, handlers and work.

use super::fns::Todo;
use super::whole::{self, Whole};
use super::{AgentInfo, Checker, Place};
use crate::ast::*;
use crate::parser::MESSAGE;
use crate::program::*;
use crate::value::{Type, Value};
use crate::{ast, program, prompt};

impl<'a> Checker<'a> {
    pub(super) fn agent(&mut self, w: &Whole<'a>, todo: &[Todo<'a>]) -> AgentDef {
        let a = w.decl;
        self.home.clone_from(&a.name.text);
        let key_type = self.type_of(&a.key.1);
        if !matches!(key_type, Type::Person | Type::Id | Type::Text | Type::Any) {
            self.wrong(
                a.key.1.name.span,
                "The key of an agent must be a Person, an Id or a Text",
            );
        }
        self.free_name(&a.key.0);
        let handler_names = w.ons.iter().filter_map(|(_, o)| o.name.as_ref());
        let handler_names = handler_names.map(|n| &n.0);
        for n in handler_names.clone() {
            self.free_to_call(n);
        }
        let callable = w.works.iter().map(|(_, w)| &w.name);
        let callable = callable.chain(w.fns.iter().map(|(_, f)| &f.name));
        self.unique(callable.chain(w.tools.iter().map(|(_, t)| &t.fun.name)));
        let mut works = Vec::new();
        for (_, w) in &w.works {
            self.free_to_call(&w.name);
            self.unique(w.params.iter().map(|(n, _)| n));
            let types = w.params.iter().map(|(_, t)| self.type_of(t)).collect();
            works.push((w.name.text.clone(), types));
        }
        let work_names = handler_names
            .chain(w.works.iter().map(|(_, w)| &w.name))
            .map(|n| n.text.clone())
            .collect();
        if let [_, (_, again), ..] = w.roles.as_slice() {
            let span = match again {
                Role::Text(e) => e.span,
                Role::File { path_span, .. } => *path_span,
            };
            self.wrong(span, "This agent already has a `role`");
        }
        self.agent = Some(AgentInfo {
            name: a.name.text.clone(),
            key: (a.key.0.text.clone(), key_type.clone()),
            start: self.start(w),
            has_model: a.model.is_some() || self.settings.of(&a.name.text).model.is_some(),
            has_role: !w.roles.is_empty(),
            works,
            work_names,
        });
        self.agent_events(w);
        for t in todo {
            self.compile_fn(t);
        }
        let mut routes: Vec<program::Route> = Vec::new();
        for (key, r) in &w.routes {
            self.key_as(key);
            routes.push(self.route(r));
        }
        routes.extend(
            w.by_default(&self.event_type("Message"))
                .map(whole::default_route),
        );
        let role = w.roles.first().map(|(key, r)| {
            self.key_as(key);
            self.role(r)
        });
        let mut def = AgentDef {
            name: a.name.text.clone(),
            key: (a.key.0.text.clone(), key_type),
            model: a.model.as_ref().map(|m| m.text.clone()),
            routes,
            role,
            rules: Vec::new(),
            cases: Vec::new(),
            ons: Vec::new(),
            works: Vec::new(),
            tools: w.tools.iter().map(|(_, t)| self.tool_def(t)).collect(),
            every: Vec::new(),
            whenever: Vec::new(),
        };
        for (key, r) in &w.rules {
            self.key_as(key);
            def.rules.push(self.rule(r));
        }
        for (key, c) in &w.cases {
            self.key_as(key);
            match c.how {
                ast::CaseKind::Event => def.cases.push(self.case(c)),
                _ => self.long_case(c, &mut def.cases),
            }
        }
        for (i, (key, o)) in w.ons.iter().enumerate() {
            self.key_as(key);
            def.ons.push(self.on(i, o));
        }
        self.free_reply(w.tools.iter().map(|(_, t)| &t.fun.name), &def.ons);
        for (key, w) in &w.works {
            self.key_as(key);
            def.works.push(self.work(w, false));
        }
        self.timed(w, &mut def);
        self.whenever(w, &mut def);
        self.agent = None;
        self.home.clear();
        def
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
                let pieces = self
                    .project
                    .read(&self.path(path_span.start, path))
                    .and_then(|f| prompt::split(&f.text));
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

    fn case(&mut self, c: &ast::Case) -> program::Case {
        self.begin(Place::Case);
        self.bind_event(&c.pattern, self.event_type(&c.pattern.event.text));
        self.condition(c.cond.as_ref());
        let skip = self.op(Op::JumpIfFalse(0));
        self.op(Op::Handled);
        self.block(&c.body);
        self.patch(skip);
        self.op(Op::Return);
        program::Case {
            event: c.pattern.event.text.clone(),
            code: self.finish(),
            text: self.source.text[c.span.start..c.span.end].to_string(),
            line: self.line(c.span.start),
            plan: None,
        }
    }

    fn on(&mut self, index: usize, o: &ast::On) -> program::On {
        let event = self.event_type(&o.pattern.event.text);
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
        self.bind_event(&o.pattern, given.clone());
        self.flow.whole = Some(true);
        self.block(&o.body);
        let whole = self.flow.whole == Some(true);
        self.op(Op::Return);
        let code = self.finish();
        let cleanup = o.cleanup.as_ref().map(|c| {
            self.begin(Place::Work);
            self.bind_event(&o.pattern, given);
            self.block(c);
            self.op(Op::Return);
            self.finish()
        });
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
            code,
            cleanup,
            whole,
            // No name in the code can have a space.
            reply: o.pattern.bind.as_ref().is_some_and(|n| n.text == MESSAGE),
        }
    }

    /// `timed`: an `every` or a `whenever`.
    pub(super) fn work(&mut self, w: &ast::Work, timed: bool) -> program::Work {
        let types: Vec<Type> = self
            .agent
            .iter()
            .flat_map(|a| &a.works)
            .find(|(n, _)| *n == w.name.text)
            .map(|(_, t)| t.clone())
            .unwrap_or_default();
        let types = types.into_iter().chain(std::iter::repeat(Type::Any));
        let params: Vec<(&Name, Type)> = w.params.iter().map(|(n, _)| n).zip(types).collect();
        let mut code = |body: &Block, whole: Option<bool>| {
            self.begin(Place::Work);
            self.flow.whole = whole;
            for (n, ty) in &params {
                self.declare(n, ty.clone(), false);
            }
            self.block(body);
            self.op(Op::Return);
            let whole = self.flow.whole == Some(true);
            (self.finish(), whole)
        };
        let cleanup = w.cleanup.as_ref().map(|c| code(c, None).0);
        let (code, whole) = code(&w.body, timed.then_some(true));
        program::Work {
            name: w.name.text.clone(),
            code,
            cleanup,
            whole,
            params: (params.iter().map(|(n, t)| (n.text.clone(), t.clone()))).collect(),
        }
    }
}
