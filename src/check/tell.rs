//! Agents that start, tell and ask each other.

use super::whole::Whole;
use super::{Checker, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

/// What others need to know of an agent.
pub(super) struct Peer {
    name: String,
    key: Type,
    /// It says with which event it begins, so nothing else can start it.
    starts_on: Option<String>,
    handles: Vec<String>,
    told: Vec<String>,
}

pub(super) fn peers(file: &File, agents: &[Whole]) -> Vec<Peer> {
    let peer = |w: &Whole| {
        let name = &w.decl.name.text;
        let on = |(_, r): &&(&str, &crate::ast::Route)| r.kind == RouteKind::StartsOn;
        let told = file.told.iter().filter(|(to, _)| to == name);
        Peer {
            name: name.clone(),
            // A key of another type is an error of its own.
            key: match w.decl.key.1.name.text.as_str() {
                "Person" => Type::Person,
                "Id" => Type::Id,
                "Text" => Type::Text,
                _ => Type::Any,
            },
            starts_on: w
                .routes
                .iter()
                .find(on)
                .map(|(_, r)| r.pattern.event.text.clone()),
            handles: w.patterns().map(|p| p.event.text.clone()).collect(),
            told: told.map(|(_, event)| event.clone()).collect(),
        }
    };
    let named = agents.iter().filter(|w| w.decl.name.text != HIDDEN);
    named.map(peer).collect()
}

impl Checker<'_> {
    /// An event that others tell an agent needs no `receives`.
    pub(super) fn is_told(&self, agent: &str, event: &str) -> bool {
        let told = |p: &Peer| p.name == agent && p.told.iter().any(|e| e == event);
        self.peers.iter().any(told)
    }

    /// The key of the agent that is meant, as a value on the stack.
    fn whom(&mut self, agent: &Name, key: &Expr) -> Option<usize> {
        let found = self.peers.iter().position(|p| p.name == agent.text);
        let Some(at) = found else {
            self.value(key);
            let names: Vec<String> = self.peers.iter().map(|p| format!("`{}`", p.name)).collect();
            self.wrong_hint(
                agent.span,
                format!("There is no agent called `{}`", agent.text),
                match names.is_empty() {
                    true => "The program has no agent".into(),
                    false => format!("The program has {}", names.join(", ")),
                },
            );
            return None;
        };
        let ty = self.peers[at].key.clone();
        self.want(key, &ty, &format!("The key of `{}`", agent.text));
        Some(at)
    }

    pub(super) fn tell(
        &mut self,
        span: Span,
        agent: &Name,
        key: &Expr,
        event: Option<&(Name, Vec<Arg>)>,
    ) {
        let what = match event {
            Some(_) => "tell an agent something",
            None => "start an agent",
        };
        self.changes(span, what);
        let at = self.whom(agent, key);
        let Some((event, args)) = event else {
            if let Some(on) = at.and_then(|at| self.peers[at].starts_on.clone()) {
                self.wrong_hint(
                    agent.span,
                    format!("`{}` starts on `{on}`, so it needs one", agent.text),
                    format!("Write `tell {}(...), {on}(...)`", agent.text),
                );
            }
            self.op(Op::Tell {
                agent: agent.text.clone(),
                event: None,
            });
            return;
        };
        if !self.event(event) {
            for a in args {
                self.value(&a.value);
            }
            return;
        }
        if let Some(at) = at {
            self.handled_by(at, event.span, &event.text);
        }
        self.event_value(event, args);
        self.op(Op::Tell {
            agent: agent.text.clone(),
            event: Some(event.text.clone()),
        });
    }

    fn handled_by(&mut self, at: usize, span: Span, event: &str) {
        let peer = &self.peers[at];
        if peer.handles.iter().any(|e| e == event) {
            return;
        }
        let message = format!("Nothing in `{}` handles `{event}`", peer.name);
        let hint = format!("Add an `on {event}(...)` to `{}`", peer.name);
        self.wrong_hint(span, message, hint);
    }

    /// The fields of an event, in the order in which they were written.
    fn event_value(&mut self, event: &Name, args: &[Arg]) {
        let Type::Record(_, mut fields) = self.event_type(&event.text) else {
            return;
        };
        // Karta gives every message an id, and takes its picture from its files.
        let chat =
            event.text == "Message" && !self.known.events.iter().any(|(n, _)| n == "Message");
        fields.retain(|(n, _)| !(chat && n == "image"));
        let mut names: Vec<String> = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let found = match &arg.name {
                Some(n) => fields.iter().find(|(f, _)| *f == n.text),
                None if names.len() == i => fields.get(i),
                None => None,
            };
            let Some((field, ty)) = found else {
                self.value(&arg.value);
                let span = arg.name.as_ref().map_or(arg.value.span, |n| n.span);
                let all: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                let message = match &arg.name {
                    Some(n) => format!("`{}` has no field `{}`", event.text, n.text),
                    None => "This value has no field to go to".into(),
                };
                self.wrong_hint(span, message, format!("Its fields are: {}", all.join(", ")));
                continue;
            };
            if names.contains(field) {
                self.wrong(arg.value.span, format!("`{field}` is given twice"));
            }
            self.want(&arg.value, ty, &format!("The field `{field}`"));
            names.push(field.clone());
        }
        let own = |n: &str| event.text == "Message" && n == "id" || chat && n == "files";
        let missing: Vec<String> = fields
            .iter()
            .filter(|(n, t)| !names.contains(n) && !matches!(t, Type::Option(_)) && !own(n))
            .map(|(n, _)| format!("`{n}`"))
            .collect();
        if !missing.is_empty() && names.len() == args.len() {
            let message = format!("`{}` needs {}", event.text, missing.join(" and "));
            self.wrong(event.span, message);
        }
        for (n, _) in fields.iter().filter(|(_, t)| matches!(t, Type::Option(_))) {
            if !names.contains(n) {
                self.op(Op::Const(Value::none()));
                names.push(n.clone());
            }
        }
        self.op(Op::Record(names));
    }

    /// Gives how the question ended, as a branch of a `parallel for` does.
    pub(super) fn ask_agent(&mut self, span: Span, agent: &Name, key: &Expr, text: &Expr) -> Type {
        self.pauses(span, "ask");
        if self.place == Place::Work || self.place == Place::Fn {
            self.notes(super::fns::does::CHANGE);
        }
        if let Some(at) = self.whom(agent, key) {
            self.handled_by(at, agent.span, "Message");
        }
        self.want(text, &Type::Text, "The question");
        self.op(Op::AskAgent(agent.text.clone()));
        let all = vec![
            ("Done".into(), Some(Type::Text)),
            ("Failed".into(), Some(Type::Text)),
        ];
        Type::Union("Result".into(), all)
    }
}
