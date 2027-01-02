//! Parts of a JSON value where a `T?` is wanted. What the service has left out is `None` there,
//! while in any other place it is a failure.

use super::Checker;
use crate::ast::*;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    /// `body["note"].text` and `body["note"]`, for a place that wants `ty`. Gives `None` if this
    /// is something else, and has done nothing then.
    pub(super) fn maybe(&mut self, e: &Expr, ty: &Type) -> Option<Type> {
        let Type::Option(of) = ty else {
            return None;
        };
        let (path, name) = match &e.kind {
            ExprKind::Field(from, name) => (&**from, Some(name)),
            _ => (e, None),
        };
        if !matches!(path.kind, ExprKind::Index(..)) {
            return None;
        }
        let t = self.json_path(path);
        if t != Type::Json {
            let t = match name {
                Some(name) => self.part_of(t, name),
                None => t,
            };
            return Some(self.widen(t, of));
        }
        let t = name.map_or(Type::Json, |n| self.json_field(n));
        self.op(Op::Maybe(name.map(|n| n.text.clone())));
        Some(Type::option(t))
    }

    fn json_path(&mut self, e: &Expr) -> Type {
        let ExprKind::Index(of, at) = &e.kind else {
            return self.value(e);
        };
        let (t, op) = match self.plain_var(of) {
            Some((slot, t)) if t != Type::Json => (t, Op::Item(slot)),
            _ => match self.json_path(of) {
                Type::Json => (Type::Json, Op::Find),
                t => (t, Op::Index),
            },
        };
        let (_, item) = self.index(&t, at);
        self.op(op);
        item
    }

    /// The value of an optional field that `change` makes from the one that is given. `change`
    /// gets the type of what is on the stack.
    pub(super) fn change_some(&mut self, e: &Expr, change: impl FnOnce(&mut Self, Type)) {
        let t = match self.expr_as(e, &Type::option(Type::Any)) {
            Type::Option(t) => t,
            t => {
                change(self, t);
                self.op(Op::Some);
                return;
            }
        };
        let (whole, inner) = (self.slot(), self.slot());
        self.op(Op::Store(whole));
        let none = self.op(Op::Match {
            slot: whole,
            pattern: Pat::Variant("Some".into(), Some(Box::new(Pat::Bind(inner)))),
            fail: 0,
        });
        self.op(Op::Load(inner));
        change(self, *t);
        self.op(Op::Some);
        let end = self.op(Op::Jump(0));
        self.patch(none);
        self.op(Op::Const(Value::none()));
        self.patch(end);
    }
}
