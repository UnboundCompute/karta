//! `match`: its patterns, and if they cover every value.

use super::Checker;
use super::words::{a, capital, plural};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    /// `want` is what the lines should give, or `None` if nothing looks at it.
    pub(super) fn match_expr(
        &mut self,
        span: Span,
        subject: &Expr,
        arms: &[Arm],
        want: Option<&Type>,
    ) -> Type {
        let ty = self.value(subject);
        let slot = self.slot();
        self.op(Op::Store(slot));
        let mut gives = Type::Never;
        let mut whole = false;
        let mut ends = Vec::new();
        let mut covered: Vec<&Pattern> = Vec::new();
        for arm in arms {
            if self.missing(&ty, &covered).is_none() {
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
            let (t, at) = match (&arm.body, want) {
                (ArmBody::Expr(e), Some(want)) => (self.expr_as(e, want), e.span),
                (ArmBody::Expr(e), None) => {
                    let left = self.discard(e) == Type::Never;
                    self.op(Op::Const(Value::Unit));
                    (if left { Type::Never } else { Type::Unit }, e.span)
                }
                (ArmBody::Block(b), _) => {
                    self.can_hold_code(arm.span);
                    let t = match want {
                        Some(want) => self.block_value(b, want),
                        None => {
                            let left = self.block(b);
                            self.op(Op::Const(Value::Unit));
                            if left { Type::Never } else { Type::Unit }
                        }
                    };
                    (t, arm.span)
                }
            };
            whole |= t == Type::Int;
            gives = self.joined(gives, t, at);
            ends.push(self.op(Op::Jump(0)));
            if let Some(f) = fail {
                self.patch(f);
            }
            if let Some(g) = guard {
                self.patch(g);
            }
            self.scopes.pop();
        }
        if let Some(m) = self.missing(&ty, &covered) {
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
        self.one_number(whole, &gives);
        gives
    }

    pub(super) fn pattern(&mut self, p: &Pattern, ty: &Type) -> Pat {
        let mut names = Vec::new();
        names_in(p, &mut names);
        self.unique(names.into_iter());
        self.shape_of(p, ty)
    }

    fn shape_of(&mut self, p: &Pattern, ty: &Type) -> Pat {
        let ty = &self.open(ty.clone());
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
                                let vs: Vec<&str> = vs.iter().map(|(v, _)| v.as_str()).collect();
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
                let inner = match (inner.as_slice(), payload) {
                    ([], _) => None,
                    ([p], Some(t)) => Some(Box::new(self.shape_of(p, &t))),
                    (ps, Some(Type::Record(_, fields))) if fields.len() == ps.len() => {
                        let parts = ps.iter().zip(&fields);
                        let parts = parts.map(|(p, (_, t))| self.shape_of(p, t)).collect();
                        Some(Box::new(Pat::Parts(parts)))
                    }
                    (_, Some(t)) => {
                        let holds = match &t {
                            Type::Record(_, fields) => plural(fields.len(), "value"),
                            _ => "one value".into(),
                        };
                        self.wrong(n.span, format!("`{}` holds {holds}", n.text));
                        None
                    }
                    (_, None) => {
                        self.wrong(n.span, format!("`{}` holds nothing", n.text));
                        None
                    }
                };
                Pat::Variant(n.text.clone(), inner)
            }
        }
    }
}

impl Checker<'_> {
    /// An example of what the patterns leave out, or `None` if they cover everything.
    fn missing(&mut self, ty: &Type, patterns: &[&Pattern]) -> Option<String> {
        let ty = &self.open(ty.clone());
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
                        match i.as_slice() {
                            [] => whole = true,
                            [p] => inner.push(p),
                            ps => {
                                let any =
                                    |p: &Pattern| matches!(p, Pattern::Any | Pattern::Bind(_));
                                whole |= ps.iter().all(any);
                            }
                        }
                    }
                }
                if !seen {
                    return Some(match payload {
                        Some(_) => format!("{name}(...)"),
                        None => name,
                    });
                }
                if let (false, Some(t)) = (whole, payload)
                    && let Some(m) = self.missing(&t, &inner)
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
}

fn binds(p: &Pattern) -> bool {
    match p {
        Pattern::Bind(_) => true,
        Pattern::Variant(_, ps) => ps.iter().any(binds),
        _ => false,
    }
}

/// The names that a pattern gives.
fn names_in<'p>(p: &'p Pattern, out: &mut Vec<&'p Name>) {
    match p {
        Pattern::Bind(n) => out.push(n),
        Pattern::Variant(_, inner) => inner.iter().for_each(|p| names_in(p, out)),
        _ => {}
    }
}
