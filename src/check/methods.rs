//! What plain values can do: `text.split(",")`, `list.sort()`, `map.keys` and so on.

use super::Checker;
use super::words::{a, capital};
use crate::ast::*;
use crate::program::*;
use crate::value::{Type, Value};

/// What a value has that takes no input. It can be written with `()` or without.
pub(super) fn part(of: &Type, name: &str) -> Option<Type> {
    use Type as T;
    Some(match (of, name) {
        (T::Text | T::List(_) | T::Map(..), "size") => T::Int,
        (T::Text | T::List(_) | T::Map(..), "is_empty") => T::Bool,
        (T::Text, "lower" | "upper" | "trim") => T::Text,
        (T::Text, "lines" | "words") => T::list(T::Text),
        (T::Text, "to_int") => T::option(T::Int),
        (T::Text, "to_decimal") => T::option(T::Decimal),
        (T::List(t), "first" | "last" | "min" | "max" | "random") => T::Option(t.clone()),
        (T::List(_), "sort" | "reverse" | "unique") => of.clone(),
        (T::List(t), "sum") => match **t {
            T::Any => T::Int,
            ref t => t.clone(),
        },
        (T::Map(k, _), "keys") => T::List(k.clone()),
        (T::Map(_, v), "values") => T::List(v.clone()),
        (T::Option(_), "is_some" | "is_none") => T::Bool,
        (T::Int | T::Decimal, "abs") => of.clone(),
        (T::Int, "to_decimal") => T::Decimal,
        (T::Decimal, "round" | "floor" | "ceil") => T::Int,
        (T::Text, "to_time") => T::option(T::Time),
        (T::Time, "year" | "month" | "day" | "hour" | "minute" | "second") => T::Int,
        (T::Time, "weekday") => T::Text,
        _ => return None,
    })
}

/// `list.random` is remembered, so it is an instruction of its own.
pub(super) fn draws(of: &Type, name: &str) -> bool {
    name == "random" && matches!(of, Type::List(_))
}

/// The inputs of everything else, and what it gives.
fn with_inputs(of: &Type, name: &str) -> Option<(Vec<Type>, Type)> {
    use Type as T;
    Some(match (of, name) {
        (T::Text, "is" | "has" | "has_word" | "contains" | "starts_with" | "ends_with") => {
            (vec![T::Text], T::Bool)
        }
        (T::Text, "split") => (vec![T::Text], T::list(T::Text)),
        (T::Text, "replace") => (vec![T::Text, T::Text], T::Text),
        (T::Text, "find") => (vec![T::Text], T::option(T::Int)),
        (T::Text, "slice") => (vec![T::Int, T::Int], T::Text),
        (T::Text, "repeat") => (vec![T::Int], T::Text),
        (T::List(t), "has" | "contains") => (vec![(**t).clone()], T::Bool),
        (T::List(t), "index_of") => (vec![(**t).clone()], T::option(T::Int)),
        (T::List(_), "take" | "skip") => (vec![T::Int], of.clone()),
        (T::List(_), "slice") => (vec![T::Int, T::Int], of.clone()),
        (T::List(_), "join") => (vec![T::Text], T::Text),
        (T::Map(k, _), "has" | "contains") => (vec![(**k).clone()], T::Bool),
        (T::Map(k, v), "get") => (vec![(**k).clone()], T::Option(v.clone())),
        (T::Map(k, _), "without") => (vec![(**k).clone()], of.clone()),
        (T::Json, "has") => (vec![T::Text], T::Bool),
        (T::Record(h, _), "has") if h == "Headers" => (vec![T::Text], T::Bool),
        (T::Option(t), "or") => (vec![(**t).clone()], (**t).clone()),
        (T::Decimal, "round") => (vec![T::Int], T::Decimal),
        (T::Time, "format") => (vec![T::Text], T::Text),
        (T::Text, "to_time") => (vec![T::Text], T::option(T::Time)),
        _ => return None,
    })
}

impl Checker<'_> {
    pub(super) fn method(&mut self, of: &Expr, name: &Name, args: &[Arg]) -> Type {
        let t = self.value(of);
        let n = name.text.as_str();
        if let Some(func) = self.find_method(&t, n) {
            let params = self.fns[func].params.clone();
            self.fill(name.span, n, &params[1..], args);
            return self.call_fn(name.span, func);
        }
        if let Type::List(item) = &t {
            let item = (**item).clone();
            let small = matches!(
                args,
                [Arg {
                    value: Expr {
                        kind: ExprKind::Lambda(..),
                        ..
                    },
                    ..
                }]
            );
            if matches!(n, "any" | "all" | "filter" | "where" | "map" | "find") || small {
                return self.each(n, name.span, item, args);
            }
        }
        if let Type::Data(data) = &t {
            return self.record_call(data, of, name, args);
        }
        let args = self.plain(args);
        if let (Type::Person, "id_in", [service]) = (&t, n, args.as_slice()) {
            self.want(service, &Type::Text, "The name of the service");
            self.op(Op::Service { back: true });
            return Type::Id;
        }
        if t == Type::Any {
            for e in &args {
                if !matches!(e.kind, ExprKind::Lambda(..)) {
                    self.expr(e);
                }
            }
            self.op(Op::Method(n.into(), args.len()));
            return Type::Any;
        }
        if args.is_empty()
            && let Some(gives) = part(&t, n)
        {
            return self.simple(name, &t, gives);
        }
        let Some((wanted, gives)) = with_inputs(&t, n) else {
            return self.no_method(name, &t);
        };
        if args.len() == wanted.len() {
            for (e, ty) in args.iter().zip(&wanted) {
                self.want(e, ty, &format!("The input of `{n}`"));
            }
        } else {
            let many = match wanted.len() {
                1 => "one input".to_string(),
                n => format!("{n} inputs"),
            };
            self.wrong(name.span, format!("`{n}` takes {many}"));
        }
        self.time_form(n, &args);
        self.op(Op::Method(n.into(), args.len()));
        gives
    }

    /// One that takes no input, for the value on the stack.
    fn simple(&mut self, name: &Name, of: &Type, gives: Type) -> Type {
        let n = name.text.as_str();
        if let (Type::List(t), "sort" | "min" | "max" | "sum") = (of, n) {
            self.can_order(name, t, n == "sum");
        }
        if n == "sum" {
            self.sum(&gives);
        } else if draws(of, n) {
            self.random(name.span, false);
        } else {
            self.op(Op::Method(n.into(), 0));
        }
        gives
    }

    /// An empty list has a sum too, and its kind must be right.
    fn sum(&mut self, ty: &Type) {
        self.op(Op::Const(match ty {
            Type::Decimal => Value::Decimal(0.into()),
            Type::Duration => Value::Duration(0),
            _ => Value::Int(0),
        }));
        self.op(Op::Method("sum".into(), 1));
    }

    fn can_order(&mut self, name: &Name, t: &Type, sum: bool) {
        let fine = match t {
            Type::Any | Type::Int | Type::Decimal | Type::Duration => true,
            Type::Text | Type::Time | Type::Bool | Type::Person | Type::Id => !sum,
            // One that is missing comes first.
            Type::Option(t) if !sum => return self.can_order(name, t, false),
            _ => false,
        };
        if !fine {
            let n = &name.text;
            self.wrong_hint(
                name.span,
                format!("`{n}` does not work on a list of {}", t.show()),
                format!("Say by what: `{n}(x => x.size)`, for example"),
            );
        }
    }

    fn no_method(&mut self, name: &Name, t: &Type) -> Type {
        let n = &name.text;
        let hint = match t {
            Type::Text => {
                "A text has is, has, has_word, contains, starts_with, ends_with, split, replace, find, slice, repeat, size, is_empty, lower, upper, trim, lines, words, to_int, to_decimal and to_time"
            }
            Type::Time => {
                "A time has year, month, day, hour, minute, second and weekday, and `format(\"%d.%m.%Y %H:%M\")`"
            }
            Type::List(_) => {
                "A list has size, is_empty, first, last, has, index_of, take, skip, slice, sort, reverse, unique, sum, min, max, random, join, any, all, where, map and find. Add to it with `list += [x]`"
            }
            Type::Map(..) => {
                "A map has size, is_empty, keys, values, has, get and without. Set a value with `map[key] = value`"
            }
            Type::Json => {
                "A JSON value has `has`, and the fields id, text, int, bool, list, size and is_null"
            }
            Type::Option(_) => "It may be missing. Use `?`, `.or(...)` or `match` first",
            _ => "Check the name",
        };
        self.wrong_hint(
            name.span,
            format!(
                "{} has nothing called `{n}` that takes inputs",
                capital(&a(t))
            ),
            hint,
        )
    }

    /// `{ "a": 1 }`.
    pub(super) fn map(&mut self, pairs: &[(Expr, Expr)]) -> Type {
        let (mut key, mut value) = (Type::Any, Type::Any);
        for (k, v) in pairs {
            for (e, ty) in [(k, &mut key), (v, &mut value)] {
                let t = self.value(e);
                if t.fits(ty) {
                    *ty = std::mem::replace(ty, Type::Any).join(t);
                } else {
                    let message = format!("This map holds {} here, not {}", a(ty), a(&t));
                    self.wrong(e.span, message);
                }
            }
        }
        self.op(Op::Map(pairs.len()));
        Type::map(key, value)
    }

    /// One that takes a small function, over the list on the stack. It is an ordinary loop,
    /// so a function that is called in it may pause.
    pub(super) fn each(
        &mut self,
        how: &str,
        span: crate::diag::Span,
        item: Type,
        args: &[Arg],
    ) -> Type {
        let [
            Arg {
                name: None,
                value:
                    Expr {
                        kind: ExprKind::Lambda(param, body),
                        ..
                    },
            },
        ] = args
        else {
            return self.wrong_hint(
                span,
                format!("`{how}` needs a test"),
                format!("Write `{how}(x => ...)`"),
            );
        };
        let test = match how {
            "any" | "all" | "filter" | "where" | "find" => true,
            "map" | "sort" | "sum" | "min" | "max" => false,
            _ => return self.wrong(span, format!("`{how}` does not take a `=>`")),
        };
        let (list, index, out) = (self.slot(), self.slot(), self.slot());
        self.op(Op::Store(list));
        for (slot, v) in [(index, Value::Int(0)), (out, Value::List(Vec::new()))] {
            self.op(Op::Const(v));
            self.op(Op::Store(slot));
        }
        self.scopes.push(Vec::new());
        let slot = self.declare(param, item.clone(), false);
        let top = self.op(Op::Next {
            list,
            index,
            item: slot,
            end: 0,
        });
        self.lambda += 1;
        let quiet = how != "map" && matches!(item, Type::Data(_));
        if quiet {
            self.op(Op::Quiet(true));
        }
        let gives = if test {
            self.want(body, &Type::Bool, "This test");
            Type::Bool
        } else {
            self.value(body)
        };
        if quiet {
            self.op(Op::Quiet(false));
        }
        self.lambda -= 1;
        self.scopes.pop();
        if test {
            return self.found(how, item, slot, top, out);
        }
        self.op(Op::Append(out));
        self.op(Op::Jump(top));
        self.patch(top);
        if how == "map" {
            self.op(Op::Take(out));
            return Type::list(gives);
        }
        let name = Name {
            text: how.into(),
            span,
        };
        if how == "sum" {
            self.op(Op::Take(out));
            self.can_order(&name, &gives, true);
            self.sum(&gives);
            return gives;
        }
        self.can_order(&name, &gives, false);
        self.op(Op::Take(list));
        self.op(Op::Take(out));
        self.op(Op::SortBy);
        match how {
            "sort" => Type::list(item),
            _ => {
                let end = if how == "min" { "first" } else { "last" };
                self.op(Op::Field(end.into()));
                Type::option(item)
            }
        }
    }

    /// The rest of a loop whose test is on the stack.
    fn found(&mut self, how: &str, item: Type, slot: usize, top: usize, out: usize) -> Type {
        if how == "all" {
            let fail = self.op(Op::JumpIfFalse(0));
            self.op(Op::Jump(top));
            self.patch(fail);
        } else {
            self.op(Op::JumpIfFalse(top));
        }
        let (yes, no, ty) = match how {
            "filter" | "where" => {
                self.op(Op::Load(slot));
                self.op(Op::Append(out));
                self.op(Op::Jump(top));
                self.patch(top);
                self.op(Op::Take(out));
                return Type::list(item);
            }
            "find" => {
                self.op(Op::Load(slot));
                (Op::Some, Value::none(), Type::option(item))
            }
            how => {
                let any = how == "any";
                (Op::Const(Value::Bool(any)), Value::Bool(!any), Type::Bool)
            }
        };
        self.op(yes);
        let done = self.op(Op::Jump(0));
        self.patch(top);
        self.op(Op::Const(no));
        self.patch(done);
        ty
    }
}
