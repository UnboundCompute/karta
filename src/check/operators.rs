//! `+`, `==`, `and` and the others.

use super::Checker;
use super::words::{a, capital};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::Type;

impl Checker<'_> {
    pub(super) fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr) -> Type {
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
        self.combine(op, &lt, &rt, l.span.to(r.span))
    }

    /// The type that an operator gives.
    pub(super) fn combine(&mut self, op: BinOp, lt: &Type, rt: &Type, span: Span) -> Type {
        use BinOp::*;
        let numbers =
            (lt, rt) == (&Type::Int, &Type::Decimal) || (rt, lt) == (&Type::Int, &Type::Decimal);
        if matches!(op, Eq | Ne) {
            if !numbers && !lt.fits(rt) {
                let why = format!("{} can never equal {}", capital(&a(lt)), a(rt));
                match (lt, rt) {
                    (Type::Json, _) | (_, Type::Json) => self.wrong_hint(
                        span,
                        why,
                        "Take what you expect from it first, with .text, .id, .int or .bool",
                    ),
                    _ => self.wrong(span, why),
                };
            }
            return Type::Bool;
        }
        if *lt == Type::Any || *rt == Type::Any {
            return if matches!(op, Lt | Le | Gt | Ge | In) {
                Type::Bool
            } else {
                Type::Any
            };
        }
        use Type as T;
        match (op, lt, rt) {
            (Lt | Le | Gt | Ge, T::Int, T::Int)
            | (Lt | Le | Gt | Ge, T::Duration, T::Duration)
            | (Lt | Le | Gt | Ge, T::Time, T::Time) => T::Bool,
            (In, t, T::List(i) | T::Map(i, _)) if t.fits(i) => T::Bool,
            (In, T::Text, T::Text) => T::Bool,
            (Lt | Le | Gt | Ge, T::Text, T::Text) => T::Bool,
            (Lt | Le | Gt | Ge, T::Decimal, T::Decimal) => T::Bool,
            (Lt | Le | Gt | Ge, ..) if numbers => T::Bool,
            (Add | Sub | Mul | Div | Rem, T::Decimal, T::Decimal) => T::Decimal,
            (Add | Sub | Mul | Div | Rem, ..) if numbers => T::Decimal,
            (Add | Sub | Mul | Div | Rem, T::Int, T::Int) => T::Int,
            (Add | Sub, T::Duration, T::Duration) => T::Duration,
            (Mul | Div, T::Duration, T::Int) => T::Duration,
            (Add | Sub, T::Time, T::Duration) => T::Time,
            (Sub, T::Time, T::Time) => T::Duration,
            (Add, T::Text, T::Text) => T::Text,
            (Add, T::Secret | T::Text, T::Secret | T::Text) => T::Secret,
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
                    format!("`{sign}` does not work between {} and {}", a(lt), a(rt)),
                )
            }
        }
    }
}
