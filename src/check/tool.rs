//! Tools, `think`, and files for the AI.

use super::deeds::{Deed, From};
use super::fns::{FnInfo, Todo, does};
use super::words::a;
use super::{Checker, Param, Place};
use crate::ai::Shape;
use crate::ast::{self, *};
use crate::diag::Span;
use crate::parser::MESSAGE;
use crate::program::{self, Ask, FIRST_SLOT, Op, SERVED};
use crate::value::{Type, Value};

impl<'a> Checker<'a> {
    /// A tool is a function that only the AI calls. Its name holds a space, so no code can.
    pub(super) fn add_tool(&mut self, agent: &str, key: &'a str, t: &'a ast::Tool) -> Todo<'a> {
        let todo = self.add_fn(agent, false, key, &t.fun);
        let params = self.fns[todo.func].params.clone();
        for (p, field) in params.iter().zip(&t.fun.params) {
            self.input_type(&p.ty, field.ty.name.span);
        }
        let f = &mut self.fns[todo.func];
        f.name = tool_name(agent, &t.fun.name.text);
        f.tool = true;
        todo
    }

    pub(super) fn find_tool(&self, name: &str) -> Option<usize> {
        // The code of a function runs for any case, and so for none of them.
        if self.flow.func.is_none()
            && let Some(t) = self.case_tools.iter().rev().find(|t| t.name == name)
        {
            return Some(t.func);
        }
        let full = tool_name(&self.home, name);
        self.fns.iter().position(|f| f.name == full)
    }

    /// The type of an input that the AI fills in.
    fn input_type(&mut self, ty: &Type, span: Span) {
        self.shape(ty, span);
    }

    /// What the AI must write to give this type.
    pub(super) fn shape(&mut self, ty: &Type, span: Span) -> Shape {
        match Shape::of(ty, &self.data) {
            Ok(shape) => shape.with_notes(ty, &self.texts),
            Err(Type::Any) => Shape::Text,
            Err(Type::Own(name)) => {
                let text = format!(
                    "The AI cannot give a `{name}`, because such a value has no fixed depth"
                );
                self.wrong_hint(
                    span,
                    text,
                    "Let it give a list of records that name each other by an id",
                );
                Shape::Text
            }
            Err(part) => {
                let hint = "It can give Text, Int, Decimal, Bool, Time, Person, Id, saved records, and lists, options and types of them";
                self.wrong_hint(span, format!("The AI cannot give {}", a(&part)), hint);
                Shape::Text
            }
        }
    }

    /// The inputs of a tool, for a rule on it.
    pub(super) fn tool_inputs(&self, name: &str) -> Option<Vec<(String, Type)>> {
        let end = tool_name("", name);
        let mut found = self.fns.iter().filter(|f| match self.home.as_str() {
            "" => f.tool && f.name.ends_with(&end),
            home => f.name == tool_name(home, name),
        });
        let inputs = |f: &FnInfo| -> Vec<(String, Type)> {
            let params = f.params.iter();
            params.map(|p| (p.name.clone(), p.ty.clone())).collect()
        };
        let mut first = inputs(found.next()?);
        // A rule of the whole program covers the tools of this name in every agent. Where
        // they differ, a rule cannot know what it gets.
        for other in found {
            first.truncate(other.params.len());
            for (mine, its) in first.iter_mut().zip(&other.params) {
                if mine.0 != its.name || mine.1 != its.ty {
                    mine.1 = Type::Any;
                }
            }
        }
        Some(first)
    }

    /// A tool as an action, for the rules and `count`.
    pub(super) fn tool_deed(&self, name: &str) -> Option<Deed> {
        let inputs = self.tool_inputs(name)?.into_iter();
        Some(Deed {
            inputs: inputs.map(|(n, t)| (n, t, None)).collect(),
            gives: Type::Unit,
            from: From::Tool,
        })
    }

    pub(super) fn tool_def(&mut self, t: &ast::Tool) -> program::Tool {
        let name = &t.fun.name.text;
        program::Tool {
            name: name.clone(),
            what: t.what.clone(),
            inputs: self.tool_inputs(name).unwrap_or_default(),
            func: self.find_tool(name).unwrap_or_default(),
            sees: Vec::new(),
        }
    }

    pub(super) fn think(&mut self, span: Span, ty: &TypeName, args: &[Arg]) -> Type {
        self.pauses(span, "think");
        self.notes(does::THINK);
        if self.agent.as_ref().is_some_and(|a| !a.has_model) {
            self.wrong_hint(
                span,
                "This agent uses no model, so it cannot `think`",
                "Add `uses model Main` after the agent's key, or a `model` in `config.yaml`",
            );
        }
        let stream = ty.name.text == "Stream";
        let gives = match ty.of.as_slice() {
            [of] if stream => {
                let of = self.type_of(of);
                if !of.fits(&Type::Text) {
                    self.wrong(ty.name.span, "Only a text can be shown while it is written");
                }
                Type::Text
            }
            _ => self.type_of(ty),
        };
        let mut ask = Ask {
            answer: self.shape(&gives, ty.name.span),
            tools: Vec::new(),
            turns: false,
            stream,
        };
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
        for arg in args {
            let Some(n) = &arg.name else { continue };
            match n.text.as_str() {
                "tools" if ask.tools.is_empty() => ask.tools = self.tool_names(&arg.value),
                "turns" if !ask.turns => {
                    self.want(&arg.value, &Type::Int, "`turns`");
                    ask.turns = true;
                }
                "tools" | "turns" => {
                    self.wrong(n.span, format!("`{}` is given twice", n.text));
                }
                other => {
                    self.wrong_hint(
                        n.span,
                        format!("`think` has no input called `{other}`"),
                        "Besides the `Context` it takes `tools` and `turns`",
                    );
                }
            }
        }
        // The plain form stays as it was, so a program that only uses that keeps its hash.
        let plain = ask.answer.is_text() && ask.tools.is_empty() && !ask.turns && !stream;
        self.op(match plain {
            true => Op::Think,
            false => Op::Ask(Box::new(ask)),
        });
        match stream {
            true => Type::Stream,
            false => Type::Think(Box::new(gives)),
        }
    }

    pub(super) fn tool_names(&mut self, list: &Expr) -> Vec<String> {
        let ExprKind::List(items) = &list.kind else {
            let text = "`tools` needs a list of tools, such as `[a, b]`";
            self.wrong(list.span, text);
            return Vec::new();
        };
        let mut names: Vec<String> = Vec::new();
        for item in items {
            match &item.kind {
                ExprKind::Name(n) if names.contains(n) => {
                    self.wrong(item.span, format!("`{n}` is given twice"));
                }
                ExprKind::Name(n) if self.find_tool(n).is_some() => names.push(n.clone()),
                ExprKind::Name(n) if self.known.servers.contains(n) => {
                    self.add_served(&mut names, item.span, format!("{n}."));
                }
                ExprKind::Field(of, tool) => match &of.kind {
                    ExprKind::Name(n) if self.known.servers.contains(n) => {
                        self.add_served(&mut names, item.span, format!("{n}.{}", tool.text));
                    }
                    _ => {
                        self.wrong_hint(
                            item.span,
                            "This is not a tool of an MCP server",
                            "Write `mcp Files from ...` first, and then `Files` or `Files.read` here",
                        );
                    }
                },
                ExprKind::Name(n) => {
                    self.wrong_hint(
                        item.span,
                        format!("This agent has no tool called `{n}`"),
                        format!("Write one in the agent: `tool {n}(...) -> Text \"What it does\" {{ ... }}`"),
                    );
                }
                _ => {
                    self.wrong(item.span, "This must be the name of a tool");
                }
            }
        }
        names
    }

    /// Notes `Files.` or `Files.read`, and makes the function that runs such a tool.
    fn add_served(&mut self, names: &mut Vec<String>, span: Span, name: String) {
        let server = name.split_inclusive('.').next().unwrap_or_default();
        if names.iter().any(|n| *n == name || *n == server) {
            let text = format!("`{}` is given already", name.trim_end_matches('.'));
            self.wrong(span, text);
            return;
        }
        names.push(name);
        if self.fns.iter().any(|f| f.name == SERVED) {
            return;
        }
        let param = |name: &str, ty| Param {
            name: name.into(),
            ty,
            default: None,
        };
        let ops = vec![
            Op::Load(FIRST_SLOT),
            Op::Load(FIRST_SLOT + 1),
            Op::Served,
            Op::Try,
            Op::Field("text".into()),
            Op::Return,
        ];
        self.fns.push(FnInfo {
            name: SERVED.into(),
            params: vec![param("tool", Type::Text), param("input", Type::Json)],
            tool: true,
            gives: Type::Text,
            does: does::PAUSE | does::CHANGE,
            calls: Vec::new(),
            code: program::Code {
                ops,
                slots: FIRST_SLOT + 2,
                ..program::Code::default()
            },
        });
    }

    /// `Image(path)` and `File(path)`, or `File(base64: text, name: "a.pdf")`.
    pub(super) fn file_value(&mut self, span: Span, name: &str, args: &[Arg]) -> Type {
        let image = name == "Image";
        let ty = if image { Type::Image } else { Type::File };
        let named = |n: &str| {
            args.iter()
                .find(|a| a.name.as_ref().is_some_and(|m| m.text == n))
        };
        if let Some(data) = named("base64") {
            if self.place != Place::Outside {
                self.changes(span, "make a file");
            }
            let other = args
                .iter()
                .filter_map(|a| a.name.as_ref())
                .any(|n| n.text != "base64" && n.text != "name");
            if args.len() > 1 + usize::from(named("name").is_some()) || other {
                self.wrong(
                    span,
                    format!("With `base64`, `{name}` takes only a `name` more"),
                );
            }
            match named("name") {
                Some(name) => self.want(&name.value, &Type::Text, "The name of a file"),
                None => {
                    self.op(Op::Const(Value::Text(String::new())));
                }
            }
            self.want(&data.value, &Type::Text, "`base64`");
            self.op(Op::Decode { image });
            return ty;
        }
        self.changes(span, "read a file");
        match self.plain(args).as_slice() {
            [path] => {
                if let ExprKind::Text(pieces) = &path.kind
                    && let [Piece::Plain(text)] = pieces.as_slice()
                {
                    self.project.names(text);
                }
                self.want(path, &Type::Text, "The path of a file");
            }
            _ => {
                let hint = format!("Write `{name}(\"photos/chair.png\")`, for example");
                self.wrong_hint(span, format!("`{name}` takes one path"), hint);
            }
        }
        self.op(Op::File { image });
        ty
    }
}

fn tool_name(agent: &str, name: &str) -> String {
    format!("{agent}.tool {name}")
}

/// Files that a `Context` takes one by one: a list, or one that may be missing, or both.
pub(super) fn is_files(t: &Type) -> bool {
    match t {
        Type::List(t) | Type::Option(t) => is_file(t) || is_files(t),
        _ => false,
    }
}

fn is_file(t: &Type) -> bool {
    matches!(t, Type::File | Type::Image)
}

impl Checker<'_> {
    /// For `reply`: every file of the message it answers. A program's own `Message` may have
    /// them in any field, or none.
    pub(super) fn message_files(&mut self) -> Type {
        let (slot, fields) = match self.var(MESSAGE) {
            Some((slot, Type::Record(_, fields))) => (slot, fields),
            _ => (0, Vec::new()),
        };
        let all = fields.iter().filter(|(_, t)| is_file(t) || is_files(t));
        let mut names: Vec<&String> = all.map(|(n, _)| n).collect();
        // The picture of a message is one of its files.
        if names.iter().any(|n| *n == "files") {
            names.retain(|n| *n != "image");
        }
        for name in &names {
            self.op(Op::Load(slot));
            self.op(Op::Field((*name).clone()));
            self.op(Op::Files);
        }
        self.op(Op::Context(names.len()));
        Type::Context
    }
}
