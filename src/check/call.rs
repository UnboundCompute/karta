//! Calls by name: actions, `think` and `count`.

use super::words::{a, plural};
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
            if n == "text" {
                self.told(e);
            } else {
                self.want(e, &ty, &format!("The input `{n}`"));
            }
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

    /// What a person is told: a text, or records, which are shown as that person may see them.
    fn told(&mut self, e: &Expr) {
        let t = self.value(e);
        if let (ExprKind::Text(_), Some(last)) = (&e.kind, self.code.ops.last_mut())
            && let Op::Join(n) = *last
        {
            *last = Op::Parts(n);
        }
        let of = match &t {
            Type::List(t) => t,
            t => t,
        };
        if !t.fits(&Type::Text) && !matches!(of, Type::Data(_)) {
            let text = format!("The input `text` must be {}, not {}", a(&Type::Text), a(&t));
            self.wrong(e.span, text);
        }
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
