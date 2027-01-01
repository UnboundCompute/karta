//! Looks names up, and helps with those that are not there.

use std::collections::BTreeSet;

use super::{Checker, action_inputs, event_fields};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::parser::{reserved, unsupported};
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

    pub(super) fn event(&mut self, n: &Name) -> bool {
        if self.used.contains(&n.text) && event_fields(&n.text).is_some() {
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
        let private = self.agent.as_ref().map(|a| format!("{}.{name}", a.name));
        self.data
            .iter()
            .position(|d| d.name == name || Some(&d.name) == private.as_ref())
    }

    pub(super) fn as_data(&self, e: &Expr) -> Option<usize> {
        match &e.kind {
            ExprKind::Name(n) if self.find_var(n).is_none() => self.find_data(n),
            _ => None,
        }
    }

    pub(super) fn as_action(&self, f: &Expr) -> Option<&'static str> {
        match &f.kind {
            ExprKind::Name(n) if n == "send" => Some("send"),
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
