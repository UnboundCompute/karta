//! Calls by name: actions, `think` and `count`.

use super::deeds::From;
use super::words::{a, plural};
use super::{Checker, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    pub(super) fn input_count(
        &mut self,
        span: Span,
        name: &str,
        wanted: &[(&str, Type)],
        got: usize,
    ) {
        let list: Vec<&str> = wanted.iter().map(|(n, _)| *n).collect();
        self.wrong_hint(
            span,
            format!(
                "`{name}` takes {} but {got} {} given",
                plural(wanted.len(), "input"),
                if got == 1 { "is" } else { "are" }
            ),
            format!("Its inputs are: {}", list.join(", ")),
        );
    }

    pub(super) fn call(&mut self, span: Span, f: &Expr, args: &[Arg]) -> Type {
        if let Some(name) = self.as_action(f) {
            return self.action(&name, f, args, true);
        }
        if let Some(t) = self.reach(span, f, args) {
            return t;
        }
        match &f.kind {
            ExprKind::Field(of, name) => {
                if let Some(table) = self.as_data(of) {
                    return self.data_call(table, of, name, args);
                }
                self.method(of, name, args)
            }
            ExprKind::Name(n) if self.find_var(n).is_none() => match n.as_str() {
                "count" => self.count(f.span, args),
                "report" => {
                    self.changes(span, "report");
                    let args = self.plain(args);
                    if let [e] = args.as_slice() {
                        self.want(e, &Type::Text, "A report");
                    } else {
                        self.wrong(span, "`report` takes one text");
                    }
                    self.op(Op::Report);
                    Type::Unit
                }
                "Context" => {
                    let args = self.plain(args);
                    for e in &args {
                        self.value(e);
                        if matches!(&e.kind, ExprKind::Name(n) if n == "role") {
                            self.op(Op::AsRole);
                        }
                    }
                    self.op(Op::Context(args.len()));
                    if args.is_empty() {
                        self.wrong(span, "A `Context` needs at least one value");
                    }
                    Type::Context
                }
                "Some" => {
                    let args = self.plain(args);
                    let t = match args.as_slice() {
                        [e] => self.value(e),
                        _ => self.wrong(span, "`Some` takes one value"),
                    };
                    self.op(Op::Some);
                    Type::option(t)
                }
                "new_id" | "min" | "max" => {
                    self.op(Op::Const(Value::Unit));
                    self.wrong(f.span, format!("`{n}` is not supported yet"))
                }
                _ => {
                    self.op(Op::Const(Value::Unit));
                    if self.find_data(n).is_some() || self.used.contains(n) {
                        return self.wrong(f.span, format!("`{n}` cannot be called"));
                    }
                    let works = self.agent.iter().flat_map(|a| &a.works);
                    if works.clone().any(|(w, _)| w == n) {
                        return self.wrong_hint(
                            f.span,
                            format!("`{n}` is work, and is not called"),
                            format!("Start it with `do {n}(...)`"),
                        );
                    }
                    self.unknown(f.span, n, "function")
                }
            },
            _ => {
                self.op(Op::Const(Value::Unit));
                self.wrong(f.span, "This cannot be called")
            }
        }
    }

    /// Inputs without names. A named one is an error.
    pub(super) fn plain<'e>(&mut self, args: &'e [Arg]) -> Vec<&'e Expr> {
        for n in args.iter().filter_map(|a| a.name.as_ref()) {
            self.wrong(
                n.span,
                format!("There is no input called `{}` here", n.text),
            );
        }
        args.iter().map(|a| &a.value).collect()
    }

    pub(super) fn think(&mut self, span: Span, ty: &TypeName, args: &[Arg]) -> Type {
        self.pauses(span, "think");
        if self.agent.as_ref().is_some_and(|a| !a.has_model) {
            self.wrong_hint(
                span,
                "This agent uses no model, so it cannot `think`",
                "Add `uses model Main` after the agent's key",
            );
        }
        if self.type_of(ty) != Type::Text {
            self.wrong_hint(
                ty.name.span,
                "Only `think<Text>` is supported for now",
                "Ask for a text",
            );
        }
        for n in args.iter().filter_map(|a| a.name.as_ref()) {
            let what = match n.text.as_str() {
                "tools" => "Giving tools to the AI is not supported yet".into(),
                "max" => "Spending limits are not supported yet".into(),
                other => format!("`think` has no input called `{other}`"),
            };
            self.wrong(n.span, what);
        }
        match args.iter().filter(|a| a.name.is_none()).collect::<Vec<_>>()[..] {
            [arg] => {
                let t = self.expr(&arg.value);
                if !t.fits(&Type::Context) {
                    self.wrong_hint(
                        arg.value.span,
                        format!("`think` takes a `Context`, not {}", a(&t)),
                        "Write `think<Text>(Context(role, ...))`",
                    );
                }
            }
            _ => {
                self.wrong(span, "`think` takes one `Context`");
            }
        }
        self.op(Op::Think);
        Type::Think(Box::new(Type::Text))
    }

    fn count(&mut self, span: Span, args: &[Arg]) -> Type {
        if let Place::Plain(what) = self.place {
            self.wrong(span, format!("{what} cannot use `count`"));
        }
        if self.place == Place::Outside {
            self.wrong(span, "The code of an action cannot use `count`");
        }
        let first = args.first().filter(|a| a.name.is_none()).map(|a| &a.value);
        let action = match first.map(|e| (self.as_action(e), &e.kind)) {
            Some((Some(n), _)) => n,
            Some((None, ExprKind::Name(n))) => n.clone(),
            _ => {
                return self.wrong_hint(
                    span,
                    "`count` must begin with the name of an action",
                    "Write `count(send, in: 1.hour)`, for example",
                );
            }
        };
        let Some(deed) = self.deed(&action) else {
            self.op(Op::Const(Value::Int(0)));
            return self.unknown(args[0].value.span, &action, "action");
        };
        let mut names: Vec<String> = Vec::new();
        let mut window = None;
        for arg in &args[1..] {
            let Some(n) = &arg.name else {
                self.wrong_hint(
                    arg.value.span,
                    "This input of `count` needs a name",
                    "Write `to: person`, for example",
                );
                continue;
            };
            if names.contains(&n.text) || (n.text == "in" && window.is_some()) {
                self.wrong(n.span, format!("`{}` is given twice", n.text));
            } else if n.text == "in" {
                window = Some(&arg.value);
            } else if deed.from == From::Server {
                let t = self.value(&arg.value);
                self.json_able(&t, arg.value.span);
                self.op(Op::Method("as_json".into(), 0));
                names.push(n.text.clone());
            } else if let Some((_, ty, _)) = deed.inputs.iter().find(|(i, _, _)| *i == n.text) {
                self.want(&arg.value, ty, &format!("The input `{}`", n.text));
                names.push(n.text.clone());
            } else {
                self.wrong(
                    n.span,
                    format!("`{action}` has no input called `{}`", n.text),
                );
            }
        }
        if let Some(e) = window {
            self.want(e, &Type::Duration, "The time after `in:`");
        }
        self.op(Op::Count {
            action,
            inputs: names,
            window: window.is_some(),
        });
        Type::Int
    }
}
