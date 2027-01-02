//! Looks names up, and helps with those that are not there.

use std::collections::BTreeSet;

use super::fns::does;
use super::{Checker, Place, action_inputs, event_fields};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::parser::{CHAT, FILES, ROLE, called, reserved, unsupported};
use crate::program::Op;
use crate::value::{Type, Value};

impl Checker<'_> {
    pub(super) fn unique<'n>(&mut self, names: impl Iterator<Item = &'n Name>) {
        let mut seen = BTreeSet::new();
        for n in names {
            if !seen.insert(&n.text) {
                self.wrong(n.span, format!("`{}` is already defined", n.text));
            }
        }
    }

    pub(super) fn free_name(&mut self, n: &Name) {
        self.no_word(n, reserved(&n.text));
    }

    /// For what the program calls.
    pub(super) fn free_to_call(&mut self, n: &Name) {
        self.no_word(n, called(&n.text));
    }

    fn no_word(&mut self, n: &Name, taken: bool) {
        if taken {
            self.wrong(
                n.span,
                format!(
                    "`{}` is a word of the language and cannot be a name",
                    n.text
                ),
            );
        }
    }

    pub(super) fn event(&mut self, n: &Name) -> bool {
        let ours = self.known.events.iter().any(|(e, _)| *e == n.text);
        if ours || self.used.contains(&n.text) && event_fields(&n.text).is_some() {
            return true;
        }
        self.unknown(n.span, &n.text, "event");
        false
    }

    pub(super) fn unknown(&mut self, span: Span, name: &str, what: &str) -> Type {
        if let Some(message) = unsupported(name) {
            return self.wrong(span, message);
        }
        let d = Diag::new(span, format!("There is no {what} called `{name}` here"));
        let d = if event_fields(name).is_some() || action_inputs(name).is_some() {
            d.hint(format!("`{name}` cannot be used this way"))
        } else if self.is_later(name) {
            d.hint("It is a detail, which is known only once the case has begun. Test it in a step")
        } else if self
            .data
            .iter()
            .any(|d| d.name.ends_with(&format!(".{name}")))
        {
            d.hint(format!(
                "`{name}` belongs to one agent. Move it outside the agent to share it"
            ))
        } else {
            // What a message is often called in an `on`, or a part of it.
            let usual = matches!(name, "m" | "msg" | "mail" | "text" | "from");
            match self.closest(name) {
                _ if usual && self.find_var("message").is_some() => {
                    d.hint("The message is called `message` here")
                }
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
        let more = self.types.keys().chain(self.variants.keys()).cloned();
        let home = format!("{}.", self.home);
        let fns = self.fns.iter().map(|f| {
            let own = f.name.strip_prefix(&home);
            own.unwrap_or(&f.name).to_string()
        });
        vars.chain(data)
            .chain(more)
            .chain(fns)
            .chain(used)
            .filter(|n| near(n, name))
            .min_by_key(|n| n.len().abs_diff(name.len()))
    }

    pub(super) fn find_var(&self, name: &str) -> Option<(usize, Type)> {
        self.scopes
            .iter()
            .flatten()
            .rev()
            .find(|v| v.name == name)
            .map(|v| (v.slot, v.ty.clone()))
    }

    /// `Config.name`, a value of the writer in `config.yaml`.
    pub(super) fn config(&mut self, name: &Name) -> Type {
        if let Some(t) = self.settings.type_of(&name.text) {
            self.op(Op::Config(name.text.clone()));
            return t;
        }
        self.op(Op::Const(Value::Unit));
        let all: Vec<&str> = self.settings.values.keys().map(|k| &**k).collect();
        self.wrong_hint(
            name.span,
            format!("`config.yaml` has no value called `{}`", name.text),
            if all.is_empty() {
                format!("Add it there, below `values:`, as `{}: ...`", name.text)
            } else {
                format!("Below `values:` it has {}", all.join(", "))
            },
        )
    }

    pub(super) fn find_data(&self, name: &str) -> Option<usize> {
        let full = self.full_type(name)?;
        self.data.iter().position(|d| d.name == full)
    }

    pub(super) fn as_data(&self, e: &Expr) -> Option<usize> {
        match &e.kind {
            ExprKind::Name(n) if self.find_var(n).is_none() => self.find_data(n),
            _ => None,
        }
    }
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

impl Checker<'_> {
    pub(super) fn name(&mut self, n: &str, span: Span) -> Type {
        if let Some((slot, ty)) = self.var(n) {
            self.op(Op::Load(slot));
            return ty;
        }
        match n {
            ROLE if self.agent.as_ref().is_none_or(|a| !a.has_role) => {
                self.op(Op::Const(Value::Context(vec![])));
                Type::Context
            }
            ROLE => {
                let role = self.name("role", span);
                self.op(Op::AsRole);
                role
            }
            FILES => self.message_files(),
            CHAT => {
                self.op(Op::Chat);
                Type::Context
            }
            "now" => {
                self.op(Op::Now);
                self.notes(does::NOW);
                match self.place {
                    Place::Rule => self.wrong(span, "`now` in a rule is not supported yet"),
                    Place::Plain(what) => self.wrong(span, format!("{what} cannot use `now`")),
                    Place::Watch => self.wrong_hint(
                        span,
                        "The condition of a `whenever` cannot use `now`, because no change makes time pass",
                        "Use `every`, and test the time in it",
                    ),
                    _ => Type::Time,
                }
            }
            "None" => {
                self.op(Op::Const(Value::none()));
                Type::option(Type::Any)
            }
            "role" => {
                self.op(Op::Role);
                self.notes(does::ROLE);
                if !self.agent.as_ref().is_some_and(|a| a.has_role) {
                    return self.wrong_hint(
                        span,
                        "This agent has no `role`",
                        "Add a line such as `role \"Be kind and short.\"`",
                    );
                }
                if !matches!(self.place, Place::Case | Place::Work | Place::Fn) {
                    return self.wrong(span, "A condition cannot use `role`");
                }
                Type::Text
            }
            _ => {
                if let Some(t) = self.variant(span, None, n, None) {
                    return t;
                }
                if self.settings.groups.contains_key(n) {
                    self.op(Op::Group(n.into()));
                    return Type::list(Type::Person);
                }
                self.op(Op::Const(Value::Unit));
                if self.find_fn(n).is_some() {
                    return self.wrong_hint(
                        span,
                        format!("`{n}` is a function"),
                        format!("Call it: `{n}(...)`"),
                    );
                }
                if self.find_data(n).is_some() {
                    return self.wrong_hint(
                        span,
                        format!("`{n}` is data, not a value"),
                        format!(
                            "Read it with `{n}.all`, `{n}.last`, `{n}.size` or `{n}.where(...)`"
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

    /// A local value, to read a part of it without copying all of it.
    pub(super) fn plain_var(&mut self, e: &Expr) -> Option<(usize, Type)> {
        match &e.kind {
            ExprKind::Name(n) => self.var(n),
            _ => None,
        }
    }
}
