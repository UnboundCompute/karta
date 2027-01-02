//! `if` as a value, and blocks that give what stands on their last line.

use super::words::a;
use super::{Checker, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    /// `if a { 1 } else { 2 }` where a value is wanted.
    pub(super) fn if_value(&mut self, s: &Stmt, want: &Type) -> Type {
        let (then, other) = match &s.kind {
            StmtKind::If { then, other, .. } | StmtKind::IfLet { then, other, .. } => (then, other),
            _ => unreachable!("the parser only puts an `if` here"),
        };
        for b in [Some(then), other.as_ref()].into_iter().flatten() {
            if !one_value(b) {
                self.can_hold_code(s.span);
            }
        }
        self.scopes.push(Vec::new());
        let skip = match &s.kind {
            StmtKind::IfLet { pattern, value, .. } => self.if_pattern(pattern, value),
            StmtKind::If { cond, .. } => {
                self.condition(Some(cond));
                self.op(Op::JumpIfFalse(0))
            }
            _ => return Type::Any,
        };
        let first = self.block_value(then, want);
        self.scopes.pop();
        let end = self.op(Op::Jump(0));
        self.patch(skip);
        let mut whole = first == Type::Int;
        let gives = match other {
            Some(b) => {
                let t = self.block_value(b, want);
                whole |= t == Type::Int;
                self.joined(first, t, value_span(b).unwrap_or(s.span))
            }
            None => {
                self.op(Op::Const(Value::Unit));
                self.wrong_hint(
                    Span::new(s.span.start, s.span.start + 2),
                    "This `if` gives no value when its condition does not hold",
                    "Add `else { ... }` with the value for that",
                )
            }
        };
        self.patch(end);
        self.one_number(whole, &gives);
        gives
    }

    /// After ways of which some gave a whole number: it is a Decimal too if the others gave one.
    pub(super) fn one_number(&mut self, whole: bool, gives: &Type) {
        if whole {
            self.widen(Type::Int, gives);
        }
    }

    /// Leaves the value of the last line on the stack, or an empty one if it gives none.
    pub(super) fn block_value(&mut self, b: &Block, want: &Type) -> Type {
        let Some((last, before)) = b.stmts.split_last() else {
            self.op(Op::Const(Value::Unit));
            return Type::Unit;
        };
        self.scopes.push(Vec::new());
        let left = self.stmts(before);
        let t = if left {
            self.wrong(last.span, "This line can never run")
        } else {
            self.last_value(last, want)
        };
        self.scopes.pop();
        t
    }

    fn last_value(&mut self, s: &Stmt, want: &Type) -> Type {
        if let Some(e) = value_of(s) {
            return self.expr_as(e, want);
        }
        if let StmtKind::If { other: Some(_), .. } | StmtKind::IfLet { other: Some(_), .. } =
            &s.kind
        {
            return self.if_value(s, want);
        }
        let left = self.stmts(std::slice::from_ref(s));
        self.op(Op::Const(Value::Unit));
        if left { Type::Never } else { Type::Unit }
    }

    /// The type of two ways that end in the same place.
    pub(super) fn joined(&mut self, gives: Type, t: Type, at: Span) -> Type {
        if t.fits(&gives) {
            return gives.join(t);
        }
        if let (Type::Int, Type::Decimal) | (Type::Decimal, Type::Int) = (&t, &gives) {
            return Type::Decimal;
        }
        self.wrong(
            at,
            format!(
                "This line gives {}, but the ones above give {}",
                a(&t),
                a(&gives)
            ),
        );
        gives
    }

    /// Code that does more than give a value has no place in a condition.
    pub(super) fn can_hold_code(&mut self, span: Span) {
        if self.lambda > 0
            || !matches!(
                self.place,
                Place::Case | Place::Work | Place::Fn | Place::Outside
            )
        {
            self.wrong(span, "A condition cannot hold a block of code");
        }
    }
}

/// The value that a last line stands for. A text alone is one here, not a task for the AI.
fn value_of(s: &Stmt) -> Option<&Expr> {
    match &s.kind {
        StmtKind::Expr(e) => Some(e),
        StmtKind::Instruct(i) if i.tools.is_none() && i.until.is_none() => Some(&i.text),
        _ => None,
    }
}

fn value_span(b: &Block) -> Option<Span> {
    b.stmts.last().map(|s| s.span)
}

/// If the block does nothing else than give a value.
fn one_value(b: &Block) -> bool {
    let [s] = b.stmts.as_slice() else {
        return false;
    };
    match &s.kind {
        StmtKind::If { then, other, .. } | StmtKind::IfLet { then, other, .. } => {
            one_value(then) && other.as_ref().is_some_and(one_value)
        }
        _ => value_of(s).is_some(),
    }
}
