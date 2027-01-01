//! One agent: its role, cases, handlers and work.

use super::{AgentInfo, Checker, Place, event_type};
use crate::ast::*;
use crate::program::*;
use crate::value::{Type, Value};
use crate::{ast, program, prompt};

impl Checker<'_> {
    pub(super) fn agent(&mut self, a: &ast::Agent) -> AgentDef {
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
        let tools = self.tool_types(a);
        self.unique(
            a.works
                .iter()
                .map(|w| &w.name)
                .chain(a.tools.iter().map(|t| &t.name)),
        );
        self.agent = Some(AgentInfo {
            name: a.name.text.clone(),
            key: (a.key.0.text.clone(), key_type.clone()),
            start,
            has_model: a.model.is_some() || self.settings.of(&a.name.text).model.is_some(),
            has_role: !a.roles.is_empty(),
            allowed: a
                .rules
                .iter()
                .filter(|r| r.allow)
                .map(|r| r.action.text.clone())
                .collect(),
            works,
            work_names,
            tools,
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
        let tools = a.tools.iter().map(|t| self.tool(t)).collect();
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
            tools,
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
}
