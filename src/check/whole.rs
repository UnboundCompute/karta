//! An agent together with the parts it is made of.

use super::Checker;
use crate::ast::{self, *};
use crate::diag::Span;
use crate::program::{self, Code, FIRST_SLOT, HIDDEN, KEY_SLOT, Op};
use crate::value::Type;

/// Items with the name that the agent's key has where they were written.
type Of<'a, T> = Vec<(&'a str, &'a T)>;

/// All items in the order of matching: those of the agent, then those of its parts.
pub(super) struct Whole<'a> {
    pub decl: &'a ast::Agent,
    pub routes: Of<'a, ast::Route>,
    pub roles: Of<'a, Role>,
    pub data: Of<'a, Data>,
    pub rules: Of<'a, ast::Rule>,
    pub cases: Of<'a, ast::Case>,
    pub ons: Of<'a, ast::On>,
    pub works: Of<'a, ast::Work>,
    pub fns: Of<'a, ast::Fun>,
    pub tools: Of<'a, ast::Tool>,
    pub waits: Of<'a, EventPattern>,
    pub every: Of<'a, ast::Timed>,
    pub whenever: Of<'a, ast::Whenever>,
}

impl<'a> Whole<'a> {
    fn add(&mut self, key: &'a str, items: &'a Items) {
        fn all<'a, T>(key: &'a str, from: &'a [T], to: &mut Of<'a, T>) {
            to.extend(from.iter().map(|i| (key, i)));
        }
        all(key, &items.routes, &mut self.routes);
        all(key, &items.roles, &mut self.roles);
        all(key, &items.data, &mut self.data);
        all(key, &items.rules, &mut self.rules);
        all(key, &items.cases, &mut self.cases);
        all(key, &items.ons, &mut self.ons);
        all(key, &items.works, &mut self.works);
        all(key, &items.fns, &mut self.fns);
        all(key, &items.tools, &mut self.tools);
        all(key, &items.waits, &mut self.waits);
        all(key, &items.every, &mut self.every);
        all(key, &items.whenever, &mut self.whenever);
    }

    pub fn patterns(&self) -> impl Iterator<Item = &'a EventPattern> {
        let cases = self.cases.iter().map(|(_, c)| &c.pattern);
        let waits = self.waits.iter().map(|(_, p)| *p);
        cases
            .chain(self.ons.iter().map(|(_, o)| &o.pattern))
            .chain(waits)
    }

    /// Without a `receives` line, an agent for a person gets that person's messages.
    /// `event` is what the program knows as a `Message`.
    pub fn by_default(&self, event: &Type) -> Option<RouteKind> {
        let from = |t: &Type| matches!(t, Type::Record(_, f) if f.iter().any(|(n, t)| n == "from" && *t == Type::Person));
        let own = |r: &ast::Route| r.kind != RouteKind::StartsOn;
        if self.decl.key.1.name.text != "Person"
            || !from(event)
            || self.routes.iter().any(|(_, r)| own(r))
            || !self.patterns().any(|p| p.event.text == "Message")
        {
            return None;
        }
        Some(match self.routes.is_empty() {
            true => RouteKind::StartsAndReceives,
            false => RouteKind::Receives,
        })
    }
}

/// `m.from == key`, as instructions.
pub(super) fn default_route(kind: RouteKind) -> program::Route {
    let from = vec![Op::Part(FIRST_SLOT, "from".into())];
    let mut cond = from.clone();
    cond.extend([Op::Load(KEY_SLOT), Op::Bin(BinOp::Eq)]);
    let code = |ops| Code {
        ops,
        slots: FIRST_SLOT + 1,
        ..Code::default()
    };
    program::Route {
        kind,
        event: "Message".into(),
        key: code(from),
        cond: code(cond),
    }
}

impl<'a> Checker<'a> {
    pub(super) fn whole(&mut self, file: &'a File, a: &'a ast::Agent) -> Whole<'a> {
        let mut w = Whole {
            decl: a,
            routes: Vec::new(),
            roles: Vec::new(),
            data: Vec::new(),
            rules: Vec::new(),
            cases: Vec::new(),
            ons: Vec::new(),
            works: Vec::new(),
            fns: Vec::new(),
            tools: Vec::new(),
            waits: Vec::new(),
            every: Vec::new(),
            whenever: Vec::new(),
        };
        let mut reply = Vec::new();
        reply.extend(a.items.reply.as_ref().map(|r| (a.key.0.text.as_str(), r)));
        w.add(&a.key.0.text, &a.items);
        self.unique(a.parts.iter());
        for name in &a.parts {
            let Some(p) = file.parts.iter().find(|p| p.name.text == name.text) else {
                let all = file.parts.iter().map(|p| format!("`{}`", p.name.text));
                let all: Vec<String> = all.collect();
                let hint = match all.len() {
                    0 => format!(
                        "Write one: `part {}({}: {}) {{ ... }}`",
                        name.text, a.key.0.text, a.key.1.name.text
                    ),
                    _ => format!("The program has {}", all.join(", ")),
                };
                let message = format!("There is no part called `{}`", name.text);
                self.wrong_hint(name.span, message, hint);
                continue;
            };
            let key = p.key.as_ref();
            if let Some((_, t)) = key
                && t.name.text != a.key.1.name.text
            {
                self.wrong(
                    name.span,
                    format!(
                        "The key of `{}` is a {}, and the key of `{}` is a {}",
                        name.text, t.name.text, a.name.text, a.key.1.name.text
                    ),
                );
            }
            let key = key.map_or("", |(n, _)| n.text.as_str());
            w.add(key, &p.items);
            reply.extend(p.items.reply.as_ref().map(|r| (key, r)));
        }
        if let [_, (_, again), ..] = reply.as_slice() {
            self.wrong(again.span, "This agent already has a `reply`");
        }
        // Only the AI calls a tool, so an agent without one has no use for it.
        if a.model.is_some() || self.settings.of(&a.name.text).model.is_some() {
            w.tools.extend(file.tools.iter().map(|t| ("", t)));
        }
        // It is for the messages that no other handler takes.
        w.ons.extend(reply);
        w
    }

    /// The name of the agent's key in the code that comes next.
    pub(super) fn key_as(&mut self, name: &str) {
        if let Some(a) = &mut self.agent {
            a.key.0 = name.into();
        }
    }

    pub(super) fn agent_events(&mut self, w: &Whole) {
        for (_, r) in &w.routes {
            let e = &r.pattern.event;
            if self.event(e) && !w.patterns().any(|p| p.event.text == e.text) {
                self.wrong_hint(
                    e.span,
                    format!("Nothing in `{}` handles `{}`", w.decl.name.text, e.text),
                    format!("Add a `case {0}(...)` or an `on {0}(...)`", e.text),
                );
            }
        }
        let event = self.event_type("Message");
        let message = w.by_default(&event).is_some();
        for p in w.patterns() {
            let e = &p.event;
            let taken = |(_, r): &(_, &ast::Route)| r.pattern.event.text == e.text;
            if !self.event(e)
                || w.routes.iter().any(taken)
                || (message && e.text == "Message")
                || self.is_told(&w.decl.name.text, &e.text)
            {
                continue;
            }
            if w.decl.name.text == HIDDEN {
                self.wrong_hint(
                    e.span,
                    "No event comes to what stands at the top of a program",
                    "Move this into the agent that receives the event",
                );
            } else {
                self.wrong_hint(
                    e.span,
                    format!("`{}` does not receive `{}`", w.decl.name.text, e.text),
                    format!("Add a line `receives {}(...) if ...`", e.text),
                );
            }
        }
    }

    /// The event that started the agent is known for its whole life only if there is one way
    /// to start, and that way is not repeated.
    pub(super) fn start(&self, w: &Whole) -> Option<(Name, Type)> {
        let mut starts = w.routes.iter().map(|(_, r)| r);
        let mut starts = starts.by_ref().filter(|r| r.kind != RouteKind::Receives);
        match (starts.next(), starts.next()) {
            (Some(r), None) if r.kind == RouteKind::StartsOn => {
                let name = r.pattern.bind.clone()?;
                Some((name, self.event_type(&r.pattern.event.text)))
            }
            _ => None,
        }
    }

    /// Checks that no two agents could receive the same event, as one event goes to one.
    pub(super) fn overlaps(&mut self, agents: &[Whole]) {
        let event = self.event_type("Message");
        let all: Vec<Vec<(&str, Option<&ast::Route>, Span)>> = agents
            .iter()
            .map(|w| {
                let own = w.routes.iter();
                let own = own.map(|(_, r)| (r.pattern.event.text.as_str(), Some(*r), r.span));
                let more = w
                    .by_default(&event)
                    .map(|_| ("Message", None, w.decl.name.span));
                own.chain(more).collect()
            })
            .collect();
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate().skip(i + 1) {
                for (ra, rb) in a.iter().flat_map(|x| b.iter().map(move |y| (x, y))) {
                    if ra.0 != rb.0 || super::rules::differ(ra.1, rb.1) {
                        continue;
                    }
                    let (a, b) = (&agents[i].decl.name.text, &agents[j].decl.name.text);
                    self.wrong_hint(
                        rb.2,
                        format!("`{a}` and `{b}` could both receive the same `{}`", ra.0),
                        "Compare the same field with a different fixed text in the `receives` line of each. Sending one event to several agents is not supported yet",
                    );
                }
            }
        }
    }
}
