//! Calls by name: actions and `count`.

use super::words::plural;
use super::{Checker, Place, action_inputs};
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
        if self.as_action(f).is_some() {
            return self.action(f, args, true);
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
                "Image" | "File" => self.file_value(span, n, args),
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
                    if self
                        .agent
                        .iter()
                        .flat_map(|a| &a.tools)
                        .any(|t| t.name == *n)
                    {
                        // JOIN(Code): once there are functions, a tool can be called as one.
                        return self.wrong_hint(
                            f.span,
                            format!("`{n}` is a tool, and only the AI calls it"),
                            format!("Give it to the AI: `think<Text>(Context(...), tools: [{n}])`"),
                        );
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

    pub(super) fn action(&mut self, f: &Expr, args: &[Arg], read: bool) -> Type {
        let ExprKind::Name(name) = &f.kind else {
            return Type::Any;
        };
        let inputs = action_inputs(name).unwrap_or_default();
        if !self.used.contains(name) {
            self.unknown(f.span, name, "action");
        } else if !self
            .agent
            .as_ref()
            .is_some_and(|a| a.allowed.contains(name))
        {
            self.wrong_hint(
                f.span,
                format!("Nothing allows this agent to `{name}`"),
                format!("Add a rule such as `allow {name}(to, _) if ...` to the agent"),
            );
        }
        if read && self.place == Place::Case && self.lambda == 0 {
            self.wrong_hint(
                f.span,
                format!("A case cannot pause, so it cannot use the result of `{name}`"),
                format!(
                    "Write `{name}(...)` on a line of its own, or use a `work` started with `do`"
                ),
            );
        } else {
            self.changes(f.span, "ask for an action");
        }
        let args = self.plain(args);
        if args.len() != inputs.len() {
            self.input_count(f.span, name, &inputs, args.len());
        }
        for (i, e) in args.iter().enumerate() {
            let (n, ty) = inputs
                .get(i)
                .map_or(("this", Type::Any), |(n, t)| (n, t.clone()));
            if let ("text", ExprKind::Think(of, args)) = (n, &e.kind)
                && of.name.text == "Stream"
            {
                self.think(e.span, of, args);
                continue;
            }
            self.want(e, &ty, &format!("The input `{n}`"));
        }
        self.op(Op::Act {
            action: name.clone(),
            read,
        });
        if read {
            Type::Action(Box::new(Type::Sent))
        } else {
            Type::Unit
        }
    }

    fn count(&mut self, span: Span, args: &[Arg]) -> Type {
        if let Place::Plain(what) = self.place {
            self.wrong(span, format!("{what} cannot use `count`"));
        }
        let action = match args.first().map(|a| (&a.name, &a.value.kind)) {
            Some((None, ExprKind::Name(n))) => n.clone(),
            _ => {
                return self.wrong_hint(
                    span,
                    "`count` must begin with the name of an action",
                    "Write `count(send, in: 1.hour)`, for example",
                );
            }
        };
        let Some(inputs) = action_inputs(&action).filter(|_| self.used.contains(&action)) else {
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
            } else if let Some((_, ty)) = inputs.iter().find(|(i, _)| *i == n.text) {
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
