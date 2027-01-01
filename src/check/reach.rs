//! What only the code of an action and of a webhook can use: `http`, `secret` and events.
//! Also JSON values, which can be used everywhere.

use super::words::{a, capital};
use super::{Checker, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::secret;
use crate::value::{Type, Value};

/// The headers of a request or an answer. Their names are not known beforehand.
pub(super) fn headers() -> Type {
    Type::Record("Headers".into(), Vec::new())
}

fn is_headers(t: &Type) -> bool {
    matches!(t, Type::Record(n, _) if n == "Headers")
}

impl Checker<'_> {
    /// `http.get(...)`, `secret(...)` or `Paid(...)`. `None` if it is none of these.
    pub(super) fn reach(&mut self, span: Span, f: &Expr, args: &[Arg]) -> Option<Type> {
        match &f.kind {
            ExprKind::Field(of, method) => match &of.kind {
                ExprKind::Name(n) if n == "http" && self.find_var(n).is_none() => {
                    Some(self.http(span, method, args))
                }
                _ => None,
            },
            ExprKind::Name(n) if self.find_var(n).is_some() => None,
            ExprKind::Name(n) if n == "secret" => {
                let name = self.secret_name(span, args).unwrap_or_default();
                self.op(Op::Const(Value::Text(name)));
                self.op(Op::Call {
                    what: "secret".into(),
                    names: vec!["name".into()],
                });
                self.only_outside(span, "`secret`");
                Some(Type::Secret)
            }
            ExprKind::Name(n) if self.known.event.as_ref() == Some(n) => {
                Some(self.make_event(n, span, args))
            }
            _ => None,
        }
    }

    fn only_outside(&mut self, span: Span, what: &str) {
        if self.place != Place::Outside {
            self.wrong_hint(
                span,
                format!("{what} can only be used in an `action` or an `event` from a webhook"),
                "Write `action NAME(...) { ... }` outside the agent, and ask for that action here",
            );
        }
    }

    /// The name of a secret is written out, so that karta knows all of them beforehand.
    pub(super) fn secret_name(&mut self, span: Span, args: &[Arg]) -> Option<String> {
        let name = match args {
            [Arg { name: None, value }] => match &value.kind {
                ExprKind::Text(ps) => match ps.as_slice() {
                    [Part::Plain(s)] if secret::is_variable(s) => Some(s.clone()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        match &name {
            Some(n) => {
                self.known.secrets.insert(n.clone());
            }
            // The text itself is not repeated, because it may be a real key.
            None => {
                self.wrong_hint(
                    span,
                    "`secret` takes the name of an environment variable, not a key",
                    "Write `secret(\"PAY_KEY\")`, and put the key in PAY_KEY before starting karta",
                );
            }
        }
        name
    }

    /// A record of names and values, for headers, forms and environments.
    pub(super) fn names_and_values(&mut self, e: &Expr, what: &str) {
        let t = self.value(e);
        if !matches!(t, Type::Record(..) | Type::Json | Type::Any) {
            self.wrong_hint(
                e.span,
                format!("{what} must be names and values, not {}", a(&t)),
                "Write `{ \"Name\": value }`",
            );
        }
        self.json_able(&t, e.span);
    }

    /// Can it be written as JSON?
    pub(super) fn json_able(&mut self, t: &Type, span: Span) {
        fn wrong(t: &Type) -> Option<&Type> {
            match t {
                Type::Action(_) | Type::Think(_) | Type::Context | Type::Unit | Type::Why => {
                    Some(t)
                }
                Type::List(t) | Type::Option(t) => wrong(t),
                Type::Record(_, fields) => fields.iter().find_map(|(_, t)| wrong(t)),
                _ => None,
            }
        }
        if let Some(t) = wrong(t) {
            self.wrong_hint(
                span,
                format!("{} cannot be sent", capital(&a(t))),
                "Use `?` or `match` to get the value first",
            );
        }
    }

    fn http(&mut self, span: Span, method: &Name, args: &[Arg]) -> Type {
        const INPUTS: [&str; 6] = ["url", "json", "form", "headers", "body", "timeout"];
        if !matches!(
            method.text.as_str(),
            "get" | "post" | "put" | "patch" | "delete"
        ) {
            self.wrong_hint(
                method.span,
                format!("`http` has nothing called `{}`", method.text),
                "It has get, post, put, patch and delete",
            );
        }
        self.only_outside(span, "`http`");
        let mut names: Vec<String> = Vec::new();
        for arg in args {
            let n = arg.name.as_ref().map_or("url", |n| n.text.as_str());
            let at = arg.name.as_ref().map_or(arg.value.span, |n| n.span);
            if names.iter().any(|m| m == n) {
                let again = match arg.name {
                    Some(_) => format!("`{n}` is given twice"),
                    None => "Only the address has no name".into(),
                };
                self.wrong_hint(at, again, format!("The inputs are {}", INPUTS.join(", ")));
            }
            let what = format!("The input `{n}`");
            match n {
                "url" | "body" => {
                    let t = self.expr(&arg.value);
                    if !t.fits(&Type::Text) && t != Type::Secret {
                        self.wrong(
                            arg.value.span,
                            format!("{what} must be a text, not {}", a(&t)),
                        );
                    }
                }
                "json" => {
                    let t = self.value(&arg.value);
                    self.json_able(&t, arg.value.span);
                }
                "form" | "headers" => self.names_and_values(&arg.value, &what),
                "timeout" => self.want(&arg.value, &Type::Duration, &what),
                _ => {
                    self.expr(&arg.value);
                    self.wrong_hint(
                        at,
                        format!("`http` has no input called `{n}`"),
                        format!("The inputs are {}", INPUTS.join(", ")),
                    );
                }
            }
            names.push(n.into());
        }
        if !names.iter().any(|n| n == "url") {
            self.wrong(span, "This needs an address");
        }
        if names
            .iter()
            .filter(|n| matches!(n.as_str(), "json" | "form" | "body"))
            .count()
            > 1
        {
            self.wrong(span, "A request has only one of `json`, `form` and `body`");
        }
        self.op(Op::Call {
            what: format!("http.{}", method.text),
            names,
        });
        Type::Action(Box::new(Type::Record(
            "Response".into(),
            vec![
                ("status".into(), Type::Int),
                ("text".into(), Type::Text),
                ("json".into(), Type::Json),
                ("headers".into(), headers()),
            ],
        )))
    }

    /// `Paid(order: ...)`: the event that a webhook gives, with all its fields by name.
    fn make_event(&mut self, event: &str, span: Span, args: &[Arg]) -> Type {
        let ty = self.event_type(event);
        let Type::Record(_, fields) = &ty else {
            return ty;
        };
        for arg in args {
            let at = arg.name.as_ref().map_or(arg.value.span, |n| n.span);
            let known = |n: &Name| fields.iter().any(|(f, _)| *f == n.text);
            if !arg.name.as_ref().is_some_and(known) {
                let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                self.wrong_hint(
                    at,
                    format!("This is no field of `{event}`"),
                    format!("Write each with its name. They are: {}", names.join(", ")),
                );
            }
        }
        for (n, t) in fields {
            let mut given = args
                .iter()
                .filter(|a| a.name.as_ref().is_some_and(|m| m.text == *n));
            match (given.next(), given.next()) {
                (Some(arg), None) if *t == Type::Person => {
                    // A service knows a person by an id.
                    let got = self.expr(&arg.value);
                    if !matches!(got, Type::Id | Type::Text | Type::Person | Type::Any) {
                        let why =
                            format!("The field `{n}` needs the id of a person, not {}", a(&got));
                        self.wrong(arg.value.span, why);
                    }
                    self.op(Op::Call {
                        what: "person".into(),
                        names: vec!["id".into()],
                    });
                }
                (Some(arg), None) => self.want(&arg.value, t, &format!("The field `{n}`")),
                (Some(_), Some(again)) => {
                    self.wrong(again.value.span, format!("The field `{n}` is given twice"));
                }
                (None, _) => {
                    self.wrong(span, format!("The field `{n}` of `{event}` is missing"));
                }
            }
        }
        self.op(Op::Record(fields.iter().map(|(n, _)| n.clone()).collect()));
        ty
    }

    pub(super) fn index(&mut self, of: &Expr, i: &Expr) -> Type {
        let t = self.value(of);
        let it = self.expr(i);
        self.op(Op::Index);
        let text = matches!(it, Type::Text | Type::Id | Type::Any);
        let number = matches!(it, Type::Int | Type::Any);
        match &t {
            Type::Any => Type::Any,
            Type::Json if text || number => Type::Json,
            Type::List(item) if number => (**item).clone(),
            t if is_headers(t) && text => Type::Text,
            Type::Json => self.wrong(
                i.span,
                format!("This must be a name or a number, not {}", a(&it)),
            ),
            Type::List(_) => self.wrong(i.span, format!("This must be a number, not {}", a(&it))),
            Type::Option(_) | Type::Action(_) | Type::Think(_) => self.wrong_hint(
                of.span,
                format!("`[...]` does not work with {}", a(&t)),
                "It may be missing. Use `?` or `match` first",
            ),
            t => self.wrong(of.span, format!("`[...]` does not work with {}", a(t))),
        }
    }

    /// The fields of a JSON value.
    pub(super) fn json_field(&mut self, name: &Name) -> Type {
        match name.text.as_str() {
            "id" => Type::Id,
            "text" => Type::Text,
            "int" | "size" => Type::Int,
            "bool" | "is_null" => Type::Bool,
            "list" => Type::list(Type::Json),
            other => self.wrong_hint(
                name.span,
                format!("A JSON value has no field `{other}`"),
                format!("Look inside with `[\"{other}\"]`. Then take it as .id, .text, .int, .bool or .list"),
            ),
        }
    }
}
