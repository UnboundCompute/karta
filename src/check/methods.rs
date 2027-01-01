//! Methods of plain values, and those of lists that take a small function.

use super::Checker;
use super::words::{a, capital};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::Type;

impl Checker<'_> {
    pub(super) fn method(&mut self, of: &Expr, name: &Name, args: &[Arg]) -> Type {
        let t = self.value(of);
        let n = name.text.as_str();
        if let (Type::List(item), "any" | "all" | "filter" | "map") = (&t, n) {
            let item = (**item).clone();
            return self.each(n, name.span, item, args);
        }
        let args = self.plain(args);
        let (wanted, gives) = match (&t, n) {
            (Type::Any, _) => {
                for e in &args {
                    if !matches!(e.kind, ExprKind::Lambda(..)) {
                        self.expr(e);
                    }
                }
                return Type::Any;
            }
            (Type::Text, "is" | "has" | "has_word") => (Type::Text, Type::Bool),
            (Type::Json, "has") => (Type::Text, Type::Bool),
            (Type::Record(h, _), "has") if h == "Headers" => (Type::Text, Type::Bool),
            (Type::List(i), "has") => ((**i).clone(), Type::Bool),
            (Type::List(_), "take") => (Type::Int, t.clone()),
            _ => {
                let hint = match t {
                    Type::Text => {
                        "A text has is, has, has_word, size, is_empty, lower, upper and trim"
                    }
                    Type::List(_) => {
                        "A list has size, is_empty, first, last, has, take, any, all, filter and map"
                    }
                    Type::Json => {
                        "A JSON value has `has`, and the fields id, text, int, bool, list, size and is_null"
                    }
                    Type::Option(_) => "It may be missing. Use `?` or `match` first",
                    _ => "Check the name",
                };
                return self.wrong_hint(
                    name.span,
                    format!(
                        "{} has nothing called `{n}` that takes inputs",
                        capital(&a(&t))
                    ),
                    hint,
                );
            }
        };
        match args.as_slice() {
            [e] => self.want(e, &wanted, &format!("The input of `{n}`")),
            _ => {
                self.wrong(name.span, format!("`{n}` takes one input"));
            }
        }
        self.op(Op::Method(n.into(), args.len()));
        gives
    }

    /// `any`, `all`, `filter` and `map` over the list on the stack.
    pub(super) fn each(&mut self, how: &str, span: Span, item: Type, args: &[Arg]) -> Type {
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
        self.scopes.push(Vec::new());
        let slot = self.declare(param, item.clone(), false);
        let how = match how {
            "any" => Each::Any,
            "all" => Each::All,
            "filter" => Each::Filter,
            _ => Each::Map,
        };
        let start = self.op(Op::Each {
            how,
            param: slot,
            end: 0,
        });
        self.lambda += 1;
        let gives = if how == Each::Map {
            self.value(body)
        } else {
            self.want(body, &Type::Bool, "This test");
            Type::Bool
        };
        self.lambda -= 1;
        self.op(Op::EndEach);
        self.patch(start);
        self.scopes.pop();
        match how {
            Each::Any | Each::All => Type::Bool,
            Each::Filter => Type::list(item),
            Each::Map => Type::list(gives),
        }
    }
}
