//! Expressions. Each leaves exactly one value on the stack.

use super::fns::does;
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
        if (&t, ty) == (&Type::Int, &Type::Decimal) {
            self.op(Op::Method("to_decimal".into(), 0));
        } else if !t.fits(ty) {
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
        self.notes(does::PAUSE);
        match self.place {
            Place::Work | Place::Fn => {}
            Place::Case => {
                self.wrong_hint(
                    span,
                    format!("A case cannot pause, so `{what}` cannot be used in it"),
                    "Put it in a `work`, and start that with `do`",
                );
            }
            _ => {
                self.wrong(span, format!("A condition cannot use `{what}`"));
            }
        }
    }

    pub(super) fn changes(&mut self, span: Span, what: &str) {
        self.notes(does::CHANGE);
        if !matches!(self.place, Place::Case | Place::Work | Place::Fn) {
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
            ExprKind::Decimal(n) => {
                self.op(Op::Const(Value::Decimal(*n)));
                Type::Decimal
            }
            ExprKind::Map(pairs) => self.map(pairs),
            ExprKind::Index(of, at) => {
                let (t, op) = match self.plain_var(of) {
                    Some((slot, t)) => (t, Op::Item(slot)),
                    None => (self.value(of), Op::Index),
                };
                let (_, item) = self.index(&t, at);
                self.op(op);
                item
            }
            ExprKind::Range(..) => {
                self.op(Op::Const(Value::Unit));
                self.wrong(e.span, "`..` can only be used in `for x in a..b`")
            }
            ExprKind::Parallel(name, list, body) => self.parallel(e.span, name, list, body),
            ExprKind::Bool(b) => {
                self.op(Op::Const(Value::Bool(*b)));
                Type::Bool
            }
            ExprKind::Text(parts) => {
                if let [Piece::Plain(s)] = parts.as_slice() {
                    self.op(Op::Const(Value::Text(s.clone())));
                    return Type::Text;
                }
                for p in parts {
                    match p {
                        Piece::Plain(s) => {
                            self.op(Op::Const(Value::Text(s.clone())));
                        }
                        Piece::Value(v) => {
                            let t = self.expr(v);
                            self.showable(&t, v.span);
                        }
                    }
                }
                self.op(Op::Join(parts.len()));
                Type::Text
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
            ExprKind::Call(f, args) => self.call(e.span, f, args),
            ExprKind::Lambda(..) => {
                self.op(Op::Const(Value::Unit));
                self.wrong(
                    e.span,
                    "`=>` can only be used in `any`, `all`, `filter`, `map`, `find`, `sort` or `sum`",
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
                if !matches!(t, Type::Int | Type::Decimal | Type::Duration | Type::Any) {
                    return self.wrong(x.span, format!("`-` cannot be applied to {}", a(&t)));
                }
                t
            }
            ExprKind::Try(x) => {
                let t = self.expr(x);
                // What fails in a function fails here too, so there is nothing to add.
                if self.calls_own(x)
                    && !matches!(t, Type::Option(_) | Type::Action(_) | Type::Think(_))
                {
                    return t;
                }
                self.op(Op::Try);
                match t {
                    Type::Option(t) | Type::Action(t) | Type::Think(t) => *t,
                    Type::Any => Type::Any,
                    Type::Union(_, all) if done(&all).is_some() => done(&all).unwrap_or(Type::Any),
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
        if let Some((slot, ty)) = self.var(n) {
            self.op(Op::Load(slot));
            return ty;
        }
        match n {
            "now" => {
                self.op(Op::Now);
                self.notes(does::NOW);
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

    /// A local value, to read a part of it without copying all of it.
    fn plain_var(&mut self, e: &Expr) -> Option<(usize, Type)> {
        match &e.kind {
            ExprKind::Name(n) => self.var(n),
            _ => None,
        }
    }

    pub(super) fn field(&mut self, of: &Expr, name: &Name) -> Type {
        if let Some(t) = self.named_type(of) {
            let t = self.variant(name.span, Some(t), &name.text, None);
            return t.unwrap_or(Type::Any);
        }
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
        let mut t = match self.plain_var(of) {
            Some((slot, t)) => {
                self.op(Op::Part(slot, name.text.clone()));
                t
            }
            None => {
                let t = self.value(of);
                self.op(Op::Field(name.text.clone()));
                t
            }
        };
        // In a rule a missing record is an error, and the gate decides what an error means.
        if let (Type::Option(inner), Place::Rule) = (&t, self.place)
            && matches!(**inner, Type::Record(..))
        {
            t = (**inner).clone();
        }
        let n = name.text.as_str();
        match (&t, n) {
            (Type::Any, _) => return Type::Any,
            (Type::Record(_, fields), _) => {
                if let Some((_, ty)) = fields.iter().find(|(f, _)| f == n) {
                    return ty.clone();
                }
                let names: Vec<&str> = fields.iter().map(|(f, _)| f.as_str()).collect();
                let hint = match self.find_method(&t, n) {
                    Some(_) => format!("It is a function: write `{n}()`"),
                    None => format!("Its fields are: {}", names.join(", ")),
                };
                return self.wrong_hint(
                    name.span,
                    format!("{} has no field `{n}`", capital(&a(&t))),
                    hint,
                );
            }
            (Type::Person, "address") => return Type::Text,
            (Type::Int, _) if unit_ms(n).is_some() => return Type::Duration,
            _ => {}
        }
        if let Some(t) = super::methods::part(&t, n) {
            return t;
        }
        let d = Diag::new(name.span, format!("{} has no field `{n}`", capital(&a(&t))));
        self.error(match t {
            Type::Option(_) => d.hint("It may be missing. Use `?`, `.or(...)` or `match` first"),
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
        self.combine(op, &lt, &rt, l.span.to(r.span))
    }

    /// The type that an operator gives.
    pub(super) fn combine(&mut self, op: BinOp, lt: &Type, rt: &Type, span: Span) -> Type {
        use BinOp::*;
        let numbers =
            (lt, rt) == (&Type::Int, &Type::Decimal) || (rt, lt) == (&Type::Int, &Type::Decimal);
        if matches!(op, Eq | Ne) {
            if !numbers && !lt.fits(rt) {
                self.wrong(
                    span,
                    format!("{} can never equal {}", capital(&a(lt)), a(rt)),
                );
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

/// What a result holds when it went well.
fn done(all: &[(String, Option<Type>)]) -> Option<Type> {
    let fails = all.iter().any(|(n, _)| n == "Failed");
    let good = all.iter().find(|(n, _)| n == "Done")?;
    good.1.clone().filter(|_| fails)
}
