//! Calls by name: actions and `count`.

use super::deeds::From;
use super::fns::does;
use super::tool::is_files;
use super::words::plural;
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
                if let Some(t) = self.named_type(of) {
                    let t = self.variant(name.span, Some(t), &name.text, Some(args));
                    return t.unwrap_or(Type::Any);
                }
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
                "forget" => {
                    self.changes(span, "forget a person");
                    let args = self.plain(args);
                    if let [e] = args.as_slice() {
                        self.want(e, &Type::Person, "The input of `forget`");
                    } else {
                        self.wrong(span, "`forget` takes one Person");
                    }
                    self.op(Op::Forget);
                    Type::Unit
                }
                "Context" => {
                    let args = self.plain(args);
                    for e in &args {
                        let t = self.value(e);
                        if is_files(&t) {
                            self.op(Op::Files);
                        }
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
                "Time" => self.make_time(span, args),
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
                "min" | "max" if args.len() > 1 && self.find_fn(n).is_none() => {
                    let args = self.plain(args);
                    let mut ty = Type::Any;
                    for e in &args {
                        let t = self.value(e);
                        self.combine(BinOp::Lt, &t, &ty, e.span);
                        ty = match t {
                            Type::Decimal => t,
                            t => ty.join(t),
                        };
                    }
                    self.op(Op::List(args.len()));
                    self.op(Op::Method(n.clone(), 0));
                    self.op(Op::Try);
                    ty
                }
                "min" | "max" if self.find_fn(n).is_none() => {
                    self.op(Op::Const(Value::Unit));
                    self.wrong_hint(
                        f.span,
                        format!("`{n}` needs at least two values"),
                        format!("The {n} of a list is `list.{n}`"),
                    )
                }
                "random" if self.find_fn(n).is_none() => {
                    let args = self.plain(args);
                    if let [from, to] = args.as_slice() {
                        self.want(from, &Type::Int, "The smallest number");
                        self.want(to, &Type::Int, "The largest number");
                    } else {
                        self.wrong_hint(
                            f.span,
                            "`random` takes two whole numbers, and gives one from the first to the second",
                            "Write `random(1, 6)`, for example. One of a list is `list.random`",
                        );
                    }
                    self.random(f.span, true);
                    Type::Int
                }
                "new_id" => {
                    self.op(Op::Const(Value::Unit));
                    self.wrong(f.span, format!("`{n}` is not supported yet"))
                }
                _ => {
                    if let Some(func) = self.find_fn(n) {
                        let params = self.fns[func].params.clone();
                        self.fill(f.span, n, &params, args);
                        return self.call_fn(f.span, func);
                    }
                    if n == "say" {
                        return self.say(span, args, true);
                    }
                    if let Some(t) = self.make(f.span, n, args) {
                        return t;
                    }
                    if let Some(t) = self.variant(f.span, None, n, Some(args)) {
                        return t;
                    }
                    self.op(Op::Const(Value::Unit));
                    if self.find_data(n).is_some() || self.used.contains(n) {
                        return self.wrong(f.span, format!("`{n}` cannot be called"));
                    }
                    if self.find_tool(n).is_some() {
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
            ExprKind::Name(n) => {
                self.op(Op::Const(Value::Unit));
                self.wrong_hint(
                    f.span,
                    format!("`{n}` is a value here, and cannot be called"),
                    "To call a function of this name, give the value another name",
                )
            }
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

    fn count(&mut self, span: Span, args: &[Arg]) -> Type {
        self.notes(does::DATA);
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
        let Some(deed) = self.deed(&action).or_else(|| self.tool_deed(&action)) else {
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
