//! What decides if something may happen: `allow`, `forbid` and the conditions of `receives`.

use super::deeds::From;
use super::{Checker, Place};
use crate::ast::*;
use crate::program::*;
use crate::value::{Type, Value};
use crate::{ast, program};

impl Checker<'_> {
    /// One event goes to one agent. Two kinds of agent may only receive the same event when
    /// their conditions compare the same field with different fixed values.
    pub(super) fn overlaps(&mut self, file: &File) {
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

    pub(super) fn route(&mut self, r: &ast::Route) -> program::Route {
        let what = "The condition of `receives`";
        let ty = self.event_type(&r.pattern.event.text);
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
    pub(super) fn condition(&mut self, cond: Option<&Expr>) {
        match cond {
            Some(e) => self.want(e, &Type::Bool, "This condition"),
            None => {
                self.op(Op::Const(Value::Bool(true)));
            }
        }
    }

    pub(super) fn rule(&mut self, r: &ast::Rule) -> program::Rule {
        self.begin(Place::Rule);
        let mut inputs = Vec::new();
        let mut names = Vec::new();
        let action = &r.action.text;
        let params = r.params.as_deref().unwrap_or_default();
        match self.deed(action) {
            None => {
                self.unknown(r.action.span, action, "action");
                for n in params.iter().flatten() {
                    self.declare(n, Type::Any, false);
                }
            }
            // Only the server knows the inputs of its tools, so they are found by name.
            Some(deed) if deed.from == From::Server => {
                for n in params.iter().flatten() {
                    inputs.push(Some(self.declare(n, Type::Json, false)));
                    names.push(n.text.clone());
                }
            }
            Some(deed) => {
                let expected = deed.wanted();
                if r.params.is_some() && !(deed.least()..=expected.len()).contains(&params.len()) {
                    self.input_count(r.action.span, action, &expected, params.len());
                }
                for (i, p) in params.iter().enumerate() {
                    let ty = expected.get(i).map_or(Type::Any, |(_, t)| t.clone());
                    inputs.push(p.as_ref().map(|n| self.declare(n, ty, false)));
                }
            }
        }
        self.condition(r.cond.as_ref());
        let cond = self.finish();
        program::Rule {
            allow: r.allow,
            action: action.clone(),
            inputs,
            names,
            cond,
            text: self.source.text[r.span.start..r.span.end].to_string(),
            line: self.source.line_col(r.span.start).0,
        }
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
        ExprKind::Bin(_, a, b) | ExprKind::Index(a, b) => mentions(a, name) || mentions(b, name),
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
