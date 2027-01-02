//! Changing a variable or something inside it.

use super::Checker;
use super::reach::is_headers;
use super::words::{a, capital};
use crate::ast::*;
use crate::program::*;
use crate::value::Type;

impl Checker<'_> {
    /// `name = value`, `cart.items[0].count += 1` and so on.
    pub(super) fn assign(&mut self, name: &Name, path: &[Step], op: Option<BinOp>, value: &Expr) {
        let found = self.scopes.iter().enumerate().rev().find_map(|(i, s)| {
            let v = s.iter().rev().find(|v| v.name == name.text)?;
            Some((i, v.slot, v.ty.clone(), v.mutable))
        });
        let Some((scope, slot, whole, mutable)) = found else {
            self.expr(value);
            self.unknown(name.span, &name.text, "name");
            return;
        };
        if !mutable {
            let hint = match name.text.as_str() {
                "this" => "Copy it first: `var copy = this`, then change and return the copy",
                _ => "Define it with `var` instead of `let`",
            };
            self.wrong_hint(name.span, format!("`{}` cannot change", name.text), hint);
        } else if self.outer.last().is_some_and(|o| scope < o.start) {
            self.wrong_hint(
                name.span,
                format!(
                    "`{}` belongs to the code around this `parallel for`",
                    name.text
                ),
                "Give the value with `return`, and use the list of results",
            );
        }
        let mut old = whole;
        let mut steps = Vec::new();
        let mut keys = Vec::new();
        for s in path {
            old = match s {
                Step::Field(n) => {
                    steps.push(Some(n.text.clone()));
                    keys.push(Type::Any);
                    self.part_type(&old, n)
                }
                Step::Index(e) => {
                    if old == Type::Text {
                        self.wrong(e.span, "A letter of a text cannot be set");
                    }
                    steps.push(None);
                    let (key, item) = self.index(&old, e);
                    keys.push(key);
                    item
                }
            };
        }
        let new = match op {
            None => {
                if old == Type::Decimal {
                    self.want(value, &old, "This value");
                    Type::Decimal
                } else {
                    self.value(value)
                }
            }
            Some(op) => {
                let t = self.value(value);
                self.combine(op, &old, &t, name.span.to(value.span))
            }
        };
        if !new.fits(&old) {
            self.wrong(
                value.span,
                format!("`{}` holds {}, not {}", name.text, a(&old), a(&new)),
            );
        } else if let Some(v) = self
            .scopes
            .iter_mut()
            .flatten()
            .rev()
            .find(|v| v.name == name.text)
        {
            refine(&mut v.ty, &steps, &keys, new);
        }
        self.op(match (steps.is_empty(), op) {
            (true, None) => Op::Store(slot),
            _ => Op::Put {
                slot,
                path: steps,
                op,
            },
        });
    }

    fn part_type(&mut self, of: &Type, n: &Name) -> Type {
        match of {
            Type::Any => Type::Any,
            Type::Record(_, fields) => match fields.iter().find(|(f, _)| *f == n.text) {
                Some((_, t)) => t.clone(),
                None => {
                    let message = format!("{} has no field `{}`", capital(&a(of)), n.text);
                    self.wrong(n.span, message)
                }
            },
            _ => self.wrong(n.span, format!("A field of {} cannot be set", a(of))),
        }
    }

    /// The type of the place inside `[ ]`, whose value it leaves, and of what is there.
    pub(super) fn index(&mut self, of: &Type, at: &Expr) -> (Type, Type) {
        let (key, item) = match of {
            Type::Any => (Type::Any, Type::Any),
            Type::List(t) => (Type::Int, (**t).clone()),
            Type::Map(k, v) => ((**k).clone(), (**v).clone()),
            Type::Text => (Type::Int, Type::Text),
            Type::Json => return self.json_index(at),
            t if is_headers(t) => (Type::Text, Type::Text),
            Type::Option(_) | Type::Action(_) | Type::Think(_) => {
                self.expr(at);
                let any = self.wrong_hint(
                    at.span,
                    format!("`[ ]` does not work on {}", a(of)),
                    "It may be missing. Use `?` or `match` first",
                );
                return (any, Type::Any);
            }
            _ => {
                self.expr(at);
                let message = format!("`[ ]` does not work on {}", a(of));
                let any = self.wrong(at.span, message);
                return (any, Type::Any);
            }
        };
        let t = self.value(at);
        if !t.fits(&key) {
            let message = format!("The place in {} is {}, not {}", a(of), a(&key), a(&t));
            self.wrong(at.span, message);
        }
        (if key == Type::Any { t } else { key }, item)
    }

    /// A JSON value is a list or an object, which only its service knows.
    fn json_index(&mut self, at: &Expr) -> (Type, Type) {
        let t = self.value(at);
        if !matches!(t, Type::Text | Type::Id | Type::Int | Type::Any) {
            let message = format!("This must be a name or a number, not {}", a(&t));
            self.wrong(at.span, message);
        }
        (t, Type::Json)
    }
}

/// A list or map that began empty learns what it holds from what is put in.
fn refine(ty: &mut Type, steps: &[Option<String>], keys: &[Type], new: Type) {
    let Some((step, rest)) = steps.split_first() else {
        *ty = std::mem::replace(ty, Type::Any).join(new);
        return;
    };
    match (ty, step) {
        (Type::List(t), None) => refine(t, rest, &keys[1..], new),
        (Type::Map(k, v), None) => {
            **k = std::mem::replace(&mut **k, Type::Any).join(keys[0].clone());
            refine(v, rest, &keys[1..], new);
        }
        (Type::Record(_, fields), Some(n)) => {
            if let Some((_, t)) = fields.iter_mut().find(|(f, _)| f == n) {
                refine(t, rest, &keys[1..], new);
            }
        }
        _ => {}
    }
}
