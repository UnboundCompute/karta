//! Expressions. Each leaves exactly one value on the stack.

use super::words::{a, capital};
use super::{Checker, Place};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::parser::unit_ms;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    pub(super) fn want(&mut self, e: &Expr, ty: &Type, what: &str) {
        let t = self.expr(e);
        if !t.fits(ty) {
            self.wrong(e.span, format!("{what} must be {}, not {}", a(ty), a(&t)));
        }
    }

    /// An expression that must give something.
    pub(super) fn value(&mut self, e: &Expr) -> Type {
        match self.expr(e) {
            Type::Unit => self.wrong(e.span, "This gives no value"),
            t => t,
        }
    }

    pub(super) fn showable(&mut self, t: &Type, span: Span) {
        if matches!(
            t,
            Type::Unit | Type::Context | Type::Think(_) | Type::Action(_)
        ) {
            self.wrong_hint(
                span,
                format!("{} cannot be put in a text", capital(&a(t))),
                "Use `?` or `match` to get the value first",
            );
        }
    }

    pub(super) fn pauses(&mut self, span: Span, what: &str) {
        if self.lambda > 0 {
            self.wrong(span, format!("`{what}` cannot be used inside `=>`"));
            return;
        }
        match self.place {
            Place::Work => {}
            Place::Case => {
                self.wrong_hint(
                    span,
                    format!("A case cannot pause, so `{what}` cannot be used in it"),
                    "Put it in a `work`, and start that with `do`",
                );
            }
            Place::Outside => {
                self.wrong(span, format!("The code of an action cannot use `{what}`"));
            }
            _ => {
                self.wrong(span, format!("A condition cannot use `{what}`"));
            }
        }
    }

    pub(super) fn changes(&mut self, span: Span, what: &str) {
        if self.place == Place::Outside {
            self.wrong(span, format!("The code of an action cannot {what}"));
        } else if self.lambda > 0 || !matches!(self.place, Place::Case | Place::Work) {
            self.wrong(span, format!("A condition cannot {what}"));
        }
    }

    pub(super) fn expr(&mut self, e: &Expr) -> Type {
        let t = self.expr_inner(e);
        self.sized(t, e.span)
    }

    fn expr_inner(&mut self, e: &Expr) -> Type {
        match &e.kind {
            ExprKind::Int(n) => {
                self.op(Op::Const(Value::Int(*n)));
                Type::Int
            }
            ExprKind::Bool(b) => {
                self.op(Op::Const(Value::Bool(*b)));
                Type::Bool
            }
            ExprKind::Text(parts) => {
                if let [Part::Plain(s)] = parts.as_slice() {
                    self.op(Op::Const(Value::Text(s.clone())));
                    return Type::Text;
                }
                let mut secret = false;
                for p in parts {
                    match p {
                        Part::Plain(s) => {
                            self.op(Op::Const(Value::Text(s.clone())));
                        }
                        Part::Value(v) => {
                            let t = self.expr(v);
                            secret |= t == Type::Secret;
                            self.showable(&t, v.span);
                        }
                    }
                }
                self.op(Op::Join(parts.len()));
                // A text with a secret in it is a secret too.
                if secret { Type::Secret } else { Type::Text }
            }
            ExprKind::Name(n) => self.name(n, e.span),
            ExprKind::List(items) => {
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
            ExprKind::Record(fields) => {
                self.unique(fields.iter().map(|(n, _)| n));
                let types = fields
                    .iter()
                    .map(|(n, e)| (n.text.clone(), self.value(e)))
                    .collect();
                self.op(Op::Record(
                    fields.iter().map(|(n, _)| n.text.clone()).collect(),
                ));
                Type::Record(String::new(), types)
            }
            ExprKind::Field(of, name) => self.field(of, name),
            ExprKind::Index(of, i) => self.index(of, i),
            ExprKind::Call(f, args) => self.call(e.span, f, args),
            ExprKind::Lambda(..) => {
                self.op(Op::Const(Value::Unit));
                self.wrong(
                    e.span,
                    "`=>` can only be used in `any`, `all`, `filter` or `map`",
                )
            }
            ExprKind::Bin(op, l, r) => self.binary(*op, l, r),
            ExprKind::Not(x) => {
                self.want(x, &Type::Bool, "What `not` is applied to");
                self.op(Op::Not);
                Type::Bool
            }
            ExprKind::Neg(x) => {
                let t = self.expr(x);
                self.op(Op::Neg);
                if !matches!(t, Type::Int | Type::Duration | Type::Any) {
                    return self.wrong(x.span, format!("`-` cannot be applied to {}", a(&t)));
                }
                t
            }
            ExprKind::Try(x) => {
                let t = self.expr(x);
                self.op(Op::Try);
                match t {
                    Type::Option(t) | Type::Action(t) | Type::Think(t) => *t,
                    Type::Any => Type::Any,
                    other => self.wrong(
                        x.span,
                        format!(
                            "`?` needs something that can go wrong, and this is {}",
                            a(&other)
                        ),
                    ),
                }
            }
            ExprKind::Think(ty, args) => self.think(e.span, ty, args),
            ExprKind::Match(subject, arms) => self.match_expr(e.span, subject, arms, true),
        }
    }

    fn name(&mut self, n: &str, span: Span) -> Type {
        if let Some((slot, ty)) = self.find_var(n) {
            self.op(Op::Load(slot));
            return ty;
        }
        match n {
            "now" => {
                self.op(Op::Now);
                match self.place {
                    Place::Rule => self.wrong(span, "`now` in a rule is not supported yet"),
                    Place::Plain(what) => self.wrong(span, format!("{what} cannot use `now`")),
                    _ => Type::Time,
                }
            }
            "None" => {
                self.op(Op::Const(Value::none()));
                Type::option(Type::Any)
            }
            "role" => {
                self.op(Op::Role);
                if !self.agent.as_ref().is_some_and(|a| a.has_role) {
                    return self.wrong_hint(
                        span,
                        "This agent has no `role`",
                        "Add a line such as `role \"Be kind and short.\"`",
                    );
                }
                if !matches!(self.place, Place::Case | Place::Work) {
                    return self.wrong(span, "A condition cannot use `role`");
                }
                Type::Text
            }
            _ => {
                self.op(Op::Const(Value::Unit));
                if self.find_data(n).is_some() {
                    return self.wrong_hint(
                        span,
                        format!("`{n}` is data, not a value"),
                        format!(
                            "Read it with `{n}.all`, `{n}.latest`, `{n}.size` or `{n}.any(...)`"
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

    fn field(&mut self, of: &Expr, name: &Name) -> Type {
        if let Some(table) = self.as_data(of) {
            self.reads_data(of.span);
            let row = self.row(table);
            let (op, ty) = match name.text.as_str() {
                "all" => (DataOp::All, Type::list(row)),
                "latest" => (DataOp::Latest, Type::option(row)),
                "size" => (DataOp::Size, Type::Int),
                "is_empty" => {
                    self.op(Op::Data {
                        table,
                        op: DataOp::Size,
                    });
                    self.op(Op::Const(Value::Int(0)));
                    self.op(Op::Bin(BinOp::Eq));
                    return Type::Bool;
                }
                other => {
                    self.op(Op::Const(Value::Unit));
                    return self.wrong_hint(
                        name.span,
                        format!("Data has nothing called `{other}`"),
                        "It has add, set, get, all, latest, any, has and size",
                    );
                }
            };
            self.op(Op::Data { table, op });
            return ty;
        }
        if let (ExprKind::Int(n), Some(unit)) = (&of.kind, unit_ms(&name.text)) {
            let ms = n.checked_mul(unit);
            self.op(Op::Const(Value::Duration(ms.unwrap_or(0))));
            if ms.is_none() {
                self.wrong(of.span, "This length of time is too large");
            }
            return Type::Duration;
        }
        let mut t = self.value(of);
        self.op(Op::Field(name.text.clone()));
        // In a rule a missing record is an error, and the gate decides what an error means.
        if let (Type::Option(inner), Place::Rule) = (&t, self.place)
            && matches!(**inner, Type::Record(..))
        {
            t = (**inner).clone();
        }
        let n = name.text.as_str();
        match (&t, n) {
            (Type::Any, _) => return Type::Any,
            (Type::Json, _) => return self.json_field(name),
            (Type::Record(_, fields), _) => {
                if let Some((_, ty)) = fields.iter().find(|(f, _)| f == n) {
                    return ty.clone();
                }
                let names: Vec<&str> = fields.iter().map(|(f, _)| f.as_str()).collect();
                let hint = format!("Its fields are: {}", names.join(", "));
                return self.wrong_hint(
                    name.span,
                    format!("{} has no field `{n}`", capital(&a(&t))),
                    hint,
                );
            }
            (Type::Text, "size") | (Type::List(_), "size") => return Type::Int,
            (Type::Text | Type::List(_), "is_empty") => return Type::Bool,
            (Type::Text, "lower" | "upper" | "trim") => return Type::Text,
            (Type::List(t), "first" | "last") => return Type::Option(t.clone()),
            (Type::Person, "address") => return Type::Text,
            (Type::Person, "id") => return Type::Id,
            (Type::Int, _) if unit_ms(n).is_some() => return Type::Duration,
            _ => {}
        }
        let d = Diag::new(name.span, format!("{} has no field `{n}`", capital(&a(&t))));
        self.error(match t {
            Type::Option(_) => d.hint("It may be missing. Use `?` or `match` first"),
            Type::Action(_) | Type::Think(_) => {
                d.hint("It may have failed. Use `?` or `match` first")
            }
            _ => d,
        })
    }

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr) -> Type {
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
        let span = l.span.to(r.span);
        if matches!(op, Eq | Ne) {
            if !lt.fits(&rt) {
                let why = format!("{} can never equal {}", capital(&a(&lt)), a(&rt));
                match (&lt, &rt) {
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
        if lt == Type::Any || rt == Type::Any {
            return if matches!(op, Lt | Le | Gt | Ge | In) {
                Type::Bool
            } else {
                Type::Any
            };
        }
        use Type as T;
        match (op, &lt, &rt) {
            (Lt | Le | Gt | Ge, T::Int, T::Int)
            | (Lt | Le | Gt | Ge, T::Duration, T::Duration)
            | (Lt | Le | Gt | Ge, T::Time, T::Time) => T::Bool,
            (In, t, T::List(i)) if t.fits(i) => T::Bool,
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
                    format!("`{sign}` does not work between {} and {}", a(&lt), a(&rt)),
                )
            }
        }
    }
}
