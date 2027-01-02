//! Values where the type that is wanted is known: a whole number where a Decimal is wanted
//! becomes one, also inside a list.

use super::Checker;
use super::words::a;
use crate::ast::*;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    /// Like `expr`, for a place that wants `ty`. Gives the type that is there in the end, which
    /// the caller still compares with what it wants.
    pub(super) fn expr_as(&mut self, e: &Expr, ty: &Type) -> Type {
        if let Some(t) = self.maybe(e, ty) {
            return t;
        }
        match (&e.kind, ty) {
            (ExprKind::List(items), Type::List(of)) if has_decimal(of) => self.list_of(items, of),
            (ExprKind::If(s), _) => self.if_value(s, ty),
            (ExprKind::Match(subject, arms), _) => self.match_expr(e.span, subject, arms, Some(ty)),
            _ => {
                let t = self.expr(e);
                self.widen(t, ty)
            }
        }
    }

    /// Changes the value on top of the stack, if it is a whole number and `ty` is a Decimal.
    pub(super) fn widen(&mut self, t: Type, ty: &Type) -> Type {
        if (&t, ty) != (&Type::Int, &Type::Decimal) {
            return t;
        }
        self.op(Op::Method("to_decimal".into(), 0));
        Type::Decimal
    }

    fn list_of(&mut self, items: &[Expr], of: &Type) -> Type {
        for i in items {
            let t = self.expr_as(i, of);
            if !t.fits(of) {
                self.wrong(i.span, format!("This list holds {}, not {}", a(of), a(&t)));
            }
        }
        self.op(Op::List(items.len()));
        Type::list(of.clone())
    }

    /// A list for which no type is given. One number with a point makes all of them Decimals.
    pub(super) fn list(&mut self, items: &[Expr]) -> Type {
        if items.iter().any(|i| matches!(i.kind, ExprKind::Decimal(_))) {
            return self.list_of(items, &Type::Decimal);
        }
        let mut ty = Type::Any;
        for i in items {
            let t = self.value(i);
            if t.fits(&ty) {
                ty = ty.join(t);
            } else {
                self.wrong(i.span, format!("This list holds {}, not {}", a(&ty), a(&t)));
            }
        }
        self.op(Op::List(items.len()));
        Type::list(ty)
    }
}

fn has_decimal(ty: &Type) -> bool {
    match ty {
        Type::Decimal => true,
        Type::List(t) => has_decimal(t),
        _ => false,
    }
}

/// What code gives that only puts plain values together.
pub(super) fn plain_value(code: &Code) -> Option<Value> {
    let mut stack: Vec<Value> = Vec::new();
    for op in &code.ops {
        let v = match op {
            Op::Const(v) => v.clone(),
            Op::Some => Value::some(stack.pop()?),
            Op::Neg => match stack.pop()? {
                Value::Int(n) => Value::Int(n.checked_neg()?),
                Value::Duration(n) => Value::Duration(n.checked_neg()?),
                Value::Decimal(n) => Value::Decimal(-n),
                _ => return None,
            },
            Op::Method(name, 0) if name == "to_decimal" => match stack.pop()? {
                Value::Int(n) => Value::Decimal(n.into()),
                _ => return None,
            },
            Op::List(n) => {
                let at = stack.len().checked_sub(*n)?;
                Value::List(stack.split_off(at))
            }
            Op::Record(names) => {
                let at = stack.len().checked_sub(names.len())?;
                Value::Record(names.iter().cloned().zip(stack.split_off(at)).collect())
            }
            Op::Variant(name) => Value::variant(name, Some(stack.pop()?)),
            _ => return None,
        };
        stack.push(v);
    }
    let v = stack.pop()?;
    stack.is_empty().then_some(v)
}
