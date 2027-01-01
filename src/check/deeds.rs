//! What an agent can do to the world, and what each of these actions takes and gives.

use super::fns::does;
use super::words::{a, plural};
use super::{Checker, Place, action_inputs};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

/// An action as its caller sees it.
#[derive(Clone)]
pub(super) struct Deed {
    /// With the value for an input that may be left out.
    pub inputs: Vec<(String, Type, Option<Value>)>,
    pub gives: Type,
    pub from: From,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum From {
    /// The `send` of the built-in chat.
    Chat,
    /// An `action` of the program.
    Program,
    /// `run` and `File`.
    Karta,
    /// A `tool` of an agent, which only the AI calls. Rules cover it like an action.
    Tool,
    /// A tool of an MCP server. Only the server knows its inputs, so each has its name.
    Server,
}

impl Deed {
    pub fn wanted(&self) -> Vec<(&str, Type)> {
        let inputs = self.inputs.iter();
        inputs.map(|(n, t, _)| (n.as_str(), t.clone())).collect()
    }
    /// Inputs at the end that may be left out.
    pub fn least(&self) -> usize {
        self.inputs.iter().filter(|(_, _, d)| d.is_none()).count()
    }
}

fn record(name: &str, fields: &[(&str, Type)]) -> Type {
    let fields = fields.iter().map(|(n, t)| (n.to_string(), t.clone()));
    Type::Record(name.into(), fields.collect())
}

impl Checker<'_> {
    pub(super) fn deed(&self, name: &str) -> Option<Deed> {
        if let Some((_, d)) = self.known.deeds.iter().find(|(n, _)| n == name) {
            return Some(d.clone());
        }
        let karta = |inputs: &[(&str, Type, Option<Value>)], gives| {
            let inputs = inputs.iter().cloned();
            Some(Deed {
                inputs: inputs.map(|(n, t, d)| (n.into(), t, d)).collect(),
                gives,
                from: From::Karta,
            })
        };
        let path = ("path", Type::Text, None);
        match name {
            "send" if self.used.contains(name) => Some(Deed {
                inputs: action_inputs(name)?
                    .into_iter()
                    .map(|(n, t)| (n.into(), t, None))
                    .collect(),
                gives: Type::Sent,
                from: From::Chat,
            }),
            "run" => karta(
                &[
                    ("command", Type::Text, None),
                    ("in", Type::Text, Some(Value::text("."))),
                    ("timeout", Type::Duration, Some(Value::Duration(60_000))),
                ],
                record(
                    "Output",
                    &[
                        ("code", Type::Int),
                        ("text", Type::Text),
                        ("error", Type::Text),
                    ],
                ),
            ),
            "File.read" => karta(&[path], Type::Text),
            "File.write" => karta(&[path, ("text", Type::Text, None)], Type::Unit),
            "File.list" => karta(&[path], Type::list(Type::Text)),
            _ => {
                let (server, _) = name.split_once('.')?;
                self.known.servers.iter().find(|s| *s == server)?;
                Some(Deed {
                    inputs: Vec::new(),
                    gives: record("ToolResult", &[("text", Type::Text), ("json", Type::Json)]),
                    from: From::Server,
                })
            }
        }
    }

    /// The name of the action that a call is about, known or not.
    pub(super) fn as_action(&self, f: &Expr) -> Option<String> {
        match &f.kind {
            ExprKind::Name(n) if self.find_var(n).is_none() => {
                (n == "send" || self.deed(n).is_some()).then(|| n.clone())
            }
            ExprKind::Field(of, tool) => match &of.kind {
                ExprKind::Name(n)
                    if self.find_var(n).is_none()
                        && (n == "File" || self.known.servers.contains(n)) =>
                {
                    Some(format!("{n}.{}", tool.text))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// With `read`, the result of the action is used.
    pub(super) fn action(&mut self, name: &str, f: &Expr, args: &[Arg], read: bool) -> Type {
        let Some(deed) = self.deed(name) else {
            self.op(Op::Const(Value::Unit));
            for a in args {
                self.expr(&a.value);
            }
            if name.starts_with("File.") {
                return self.wrong_hint(
                    f.span,
                    format!("There is no `{name}`"),
                    "`File` has read, write and list",
                );
            }
            return self.unknown(f.span, name, "action");
        };
        if self.place == Place::Outside {
            return self.direct(name, &deed, f, args);
        }
        if read {
            self.notes(does::PAUSE);
        }
        if read && self.place == Place::Case {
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
        let names = self.inputs(name, &deed, f.span, args);
        self.op(Op::Act {
            action: name.into(),
            read,
            inputs: (deed.from != From::Chat).then_some(names),
        });
        if read {
            Type::Action(Box::new(deed.gives))
        } else {
            Type::Unit
        }
    }

    /// Inside the code of an action, `run` and the others work at once. The rules have
    /// looked at the action that this code belongs to.
    fn direct(&mut self, name: &str, deed: &Deed, f: &Expr, args: &[Arg]) -> Type {
        let names = self.inputs(name, deed, f.span, args);
        if matches!(deed.from, From::Chat | From::Program) {
            self.op(Op::List(names.len()));
            return self.wrong_hint(
                f.span,
                "An action cannot ask for another action",
                "Call the service here, or ask for both actions in a `work`",
            );
        }
        self.op(Op::Reach {
            what: name.into(),
            names,
        });
        Type::Action(Box::new(deed.gives.clone()))
    }

    /// Puts the inputs on the stack in their fixed order, and gives their names.
    fn inputs(&mut self, name: &str, deed: &Deed, span: Span, args: &[Arg]) -> Vec<String> {
        if deed.from == From::Server {
            return self.server_inputs(name, args);
        }
        let mut found: Vec<Option<&Expr>> = vec![None; deed.inputs.len()];
        let mut place = 0;
        for arg in args {
            let at = match &arg.name {
                None => {
                    place += 1;
                    place - 1
                }
                Some(n) => match deed.inputs.iter().position(|(i, _, _)| *i == n.text) {
                    Some(at) => at,
                    None => {
                        self.wrong(
                            n.span,
                            format!("There is no input called `{}` here", n.text),
                        );
                        continue;
                    }
                },
            };
            match found.get_mut(at) {
                Some(Some(_)) => {
                    let n = &deed.inputs[at].0;
                    self.wrong(arg.value.span, format!("The input `{n}` is given twice"));
                }
                Some(free) => *free = Some(&arg.value),
                None => {}
            }
        }
        let missing = found
            .iter()
            .zip(&deed.inputs)
            .any(|(e, i)| e.is_none() && i.2.is_none());
        if missing || place > deed.inputs.len() {
            if deed.least() == deed.inputs.len() {
                self.input_count(span, name, &deed.wanted(), args.len());
            } else {
                let least = plural(deed.least(), "input");
                self.wrong(
                    span,
                    format!(
                        "`{name}` takes at least {least}, and at most {}",
                        deed.inputs.len()
                    ),
                );
            }
        }
        for (e, (n, ty, default)) in found.iter().zip(&deed.inputs) {
            match e {
                // The receiver sees the text while it is written.
                Some(Expr {
                    kind: ExprKind::Think(of, args),
                    span,
                    ..
                }) if deed.from == From::Chat && of.name.text == "Stream" => {
                    self.think(*span, of, args);
                }
                Some(e) if deed.from == From::Chat && *ty == Type::Text => self.told(e),
                Some(e) => self.want(e, ty, &format!("The input `{n}`")),
                None => {
                    self.op(Op::Const(default.clone().unwrap_or_default()));
                }
            }
        }
        deed.inputs.iter().map(|(n, _, _)| n.clone()).collect()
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

    fn server_inputs(&mut self, name: &str, args: &[Arg]) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for arg in args {
            let Some(n) = &arg.name else {
                self.wrong_hint(
                    arg.value.span,
                    "Each input of a tool needs its name",
                    format!("Write `{name}(path: \"...\")`, for example"),
                );
                continue;
            };
            if names.contains(&n.text) {
                self.wrong(n.span, format!("The input `{}` is given twice", n.text));
            }
            let t = self.value(&arg.value);
            self.json_able(&t, arg.value.span);
            if t != Type::Json {
                self.op(Op::Method("as_json".into(), 0));
            }
            names.push(n.text.clone());
        }
        names
    }
}
