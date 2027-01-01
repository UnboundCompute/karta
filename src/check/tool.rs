//! Tools, `think`, and files for the AI.

use super::words::a;
use super::{Checker, Place, ToolType};
use crate::ai::Shape;
use crate::ast::{self, *};
use crate::diag::Span;
use crate::program::{self, Ask, Op};
use crate::value::{Type, Value};

impl Checker<'_> {
    pub(super) fn tool_types(&mut self, a: &ast::Agent) -> Vec<ToolType> {
        let one = |t: &ast::Tool| {
            let inputs = t.params.iter();
            let inputs = inputs.map(|(n, t)| (n.text.clone(), self.input_type(t)));
            ToolType {
                name: t.name.text.clone(),
                inputs: inputs.collect(),
            }
        };
        a.tools.iter().map(one).collect()
    }

    /// The type of an input that the AI fills in.
    fn input_type(&mut self, t: &TypeName) -> Type {
        let ty = self.type_of(t);
        // JOIN(Data): a record of a table is given by its ID, and Karta looks the row up.
        // `Shape` then needs a form for it: the schema of a text, and a read through the desk.
        if has_record(&ty) {
            return self.wrong_hint(
                t.name.span,
                "A record as the input of a tool is not supported yet",
                "Take one of its fields, and look the record up in the tool",
            );
        }
        self.shape(&ty, t.name.span);
        ty
    }

    /// What the AI must write to give this type.
    fn shape(&mut self, ty: &Type, span: Span) -> Shape {
        match Shape::of(ty) {
            Ok(shape) => shape,
            Err(Type::Any) => Shape::Text,
            Err(part) => {
                let hint =
                    "It can give Text, Int, Bool, Person, and lists, options and records of them";
                self.wrong_hint(span, format!("The AI cannot give {}", a(&part)), hint);
                Shape::Text
            }
        }
    }

    /// The inputs of a tool, for a rule on it.
    pub(super) fn tool_inputs(&self, name: &str) -> Option<Vec<(String, Type)>> {
        let tools = match &self.agent {
            Some(agent) => &agent.tools,
            None => &self.tools,
        };
        let mut found = tools.iter().filter(|t| t.name == name);
        let mut first = found.next()?.inputs.clone();
        // A rule of the whole program covers the tools of this name in every agent. Where
        // they differ, a rule cannot know what it gets.
        for other in found {
            first.truncate(other.inputs.len());
            for (mine, its) in first.iter_mut().zip(&other.inputs) {
                if mine != its {
                    mine.1 = Type::Any;
                }
            }
        }
        Some(first)
    }

    pub(super) fn tool(&mut self, t: &ast::Tool) -> program::Tool {
        self.free_name(&t.name);
        self.unique(t.params.iter().map(|(n, _)| n));
        let known = self.agent.iter().flat_map(|a| &a.tools);
        let inputs = known
            .filter(|k| k.name == t.name.text)
            .map(|k| k.inputs.clone())
            .next()
            .unwrap_or_default();
        self.begin(Place::Work);
        for ((n, _), (_, ty)) in t.params.iter().zip(&inputs) {
            self.declare(n, ty.clone(), false);
        }
        self.gives = t.gives.as_ref().map(|ty| self.type_of(ty));
        let left = self.block(&t.body);
        if let Some(ty) = self.gives.take()
            && !left
        {
            self.wrong_hint(
                t.span,
                format!(
                    "The tool `{}` can end without giving {}",
                    t.name.text,
                    a(&ty)
                ),
                "Every way through it must end in `return` and a value",
            );
        }
        self.op(Op::Const(Value::Unit));
        self.op(Op::Return);
        program::Tool {
            name: t.name.text.clone(),
            what: t.what.clone(),
            inputs,
            code: self.finish(),
        }
    }

    pub(super) fn think(&mut self, span: Span, ty: &TypeName, args: &[Arg]) -> Type {
        self.pauses(span, "think");
        if self.agent.as_ref().is_some_and(|a| !a.has_model) {
            self.wrong_hint(
                span,
                "This agent uses no model, so it cannot `think`",
                "Add `uses model Main` after the agent's key, or a `model` in `config.yaml`",
            );
        }
        let stream = ty.name.text == "Stream";
        let gives = match &ty.of {
            Some(of) if stream => {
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

    fn tool_names(&mut self, list: &Expr) -> Vec<String> {
        let ExprKind::List(items) = &list.kind else {
            let text = "`tools` needs a list of tools, such as `[a, b]`";
            self.wrong(list.span, text);
            return Vec::new();
        };
        let mut names: Vec<String> = Vec::new();
        for item in items {
            let known = self.agent.iter().flat_map(|a| &a.tools);
            match &item.kind {
                ExprKind::Name(n) if names.contains(n) => {
                    self.wrong(item.span, format!("`{n}` is given twice"));
                }
                ExprKind::Name(n) if known.clone().any(|t| t.name == *n) => names.push(n.clone()),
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

    /// `Image(path)` and `File(path)`.
    pub(super) fn file_value(&mut self, span: Span, name: &str, args: &[Arg]) -> Type {
        self.changes(span, "read a file");
        match self.plain(args).as_slice() {
            [path] => self.want(path, &Type::Text, "The path of a file"),
            _ => {
                let hint = format!("Write `{name}(\"photos/chair.png\")`, for example");
                self.wrong_hint(span, format!("`{name}` takes one path"), hint);
            }
        }
        let image = name == "Image";
        self.op(Op::File { image });
        match image {
            true => Type::Image,
            false => Type::File,
        }
    }
}

fn has_record(ty: &Type) -> bool {
    match ty {
        Type::Record(..) => true,
        Type::List(of) | Type::Option(of) => has_record(of),
        _ => false,
    }
}
