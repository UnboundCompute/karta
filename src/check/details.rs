//! What the AI fills in or finds for a case: its details, its tools, and steps that save what
//! was found.

use super::steps::Outer;
use super::{Checker, Param, Place};
use crate::ai::Shape;
use crate::ast::*;
use crate::diag::Span;
use crate::parser::ROLE;
use crate::program::{self, Ask, Detail, FIRST_SLOT, Note, Op, Sight};
use crate::value::{Type, Value};

/// What stands around the words of a step that saves what the AI finds.
const TASK: &str = "Find this out now, for the program that you work for";
const HOW: &str = "Use the tools that you have for it. Your answer goes back to the program, which \
    saves it, and nobody else reads it. So give only what was asked for, without a greeting. Use \
    only facts that you were given or got from a tool, and say so if they do not answer it.";

/// Names that the engine gives to moves of its own.
pub(super) const TAKEN: [&str; 3] = [
    crate::moves::ANSWER,
    crate::moves::OPEN,
    crate::moves::CANCEL,
];

/// A tool of the case that is checked now, or of one around it.
pub(super) struct CaseTool {
    pub name: String,
    pub func: usize,
    line: usize,
}

impl<'a> Checker<'a> {
    /// The details of a case. `known` is what it can use of the cases around it.
    pub(super) fn details(&mut self, c: &Case, known: &[Outer]) -> (Vec<Detail>, Vec<Outer>) {
        self.unique(c.details.iter().map(|d| &d.name));
        let mut all = Vec::new();
        for d in &c.details {
            let (name, span) = (&d.name.text, d.name.span);
            if let Some(o) = known.iter().find(|o| o.name.text == *name) {
                let what = if o.detail { "detail" } else { "step" };
                self.wrong_hint(
                    span,
                    format!("A case around this one already has a {what} `{name}`"),
                    "Its value can be used here as it is. Choose another name for a new one",
                );
            }
            if c.pattern.bind.as_ref().is_some_and(|n| n.text == *name) {
                let text = format!("`{name}` is the message here. Choose another name");
                self.wrong(span, text);
            }
            let ty = self.type_of(&d.ty);
            self.shape(&ty, d.ty.name.span);
            let detail = Detail {
                name: name.clone(),
                ty: ty.clone(),
                what: d.what.clone(),
            };
            let outer = Outer {
                name: d.name.clone(),
                ty,
                up: 0,
                detail: true,
            };
            all.push((detail, outer));
        }
        all.into_iter().unzip()
    }

    /// `unique order, item`
    pub(super) fn unique_details(&mut self, span: Span, names: &[Name]) {
        if self.scopes.len() > 2 {
            self.wrong(
                span,
                "`unique` is for the whole case. Write it at the top of the case",
            );
        }
        self.unique(names.iter());
        let Some(case) = &self.flow.case else {
            self.wrong_hint(
                span,
                "`unique` can only be used in a case with details",
                "For saved records write `unique` in their `data`",
            );
            return;
        };
        let own: Vec<String> = case.details.iter().map(|d| d.name.clone()).collect();
        for n in names.iter().filter(|n| !own.contains(&n.text)) {
            let hint = match own.len() {
                0 => "Write details in brackets after the case, such as `(day: Time)`".into(),
                _ => format!("It has: {}", own.join(", ")),
            };
            let text = format!("This case has no detail called `{}`", n.text);
            self.wrong_hint(n.span, text, hint);
        }
        if let Some(case) = &mut self.flow.case {
            let names = names.iter().map(|n| n.text.clone());
            case.unique.push(names.collect());
        }
    }

    /// A tool that stands somewhere in code. What it does is checked with its case.
    pub(super) fn inner_tool(&mut self, span: Span) {
        if self.flow.case.is_none() || self.scopes.len() > 2 {
            self.wrong_hint(
                span,
                "A tool can only stand in an agent or at the top of a case",
                "Write it there, and name it in `tools [...]` where the AI may use it",
            );
        }
    }

    /// Makes the tools of a case known, before its code names them.
    pub(super) fn add_case_tools(&mut self, c: &'a Case, name: &str) -> Vec<program::Tool> {
        let mut all = Vec::new();
        for s in &c.body.stmts {
            let StmtKind::Tool(t) = &s.kind else { continue };
            let own = &t.fun.name;
            let at = self.line(own.span.start);
            let inner = self.case_tools.iter().find(|o| o.name == own.text);
            let other = inner.map(|o| format!("the one on line {}", o.line));
            let other = other.or_else(|| {
                let found = self.find_tool(&own.text);
                found.map(|_| "one at the top of this agent".into())
            });
            if let Some(other) = other {
                self.wrong_hint(
                    own.span,
                    format!("The tool `{}` has the same name as {other}", own.text),
                    "The AI would see both here and could not tell them apart. Give one another name",
                );
            }
            self.free_move(own);
            let owner = self.home.clone();
            let func = self.add_tool(&owner, "", t).func;
            // No rule and no other case can mean this one.
            self.fns[func].name = format!("{owner}: {name} > tool {}", own.text);
            let params = self.fns[func].params.iter();
            all.push(program::Tool {
                name: own.text.clone(),
                what: t.what.clone(),
                inputs: params.map(|p| (p.name.clone(), p.ty.clone())).collect(),
                func,
                sees: Vec::new(),
            });
            self.case_tools.push(CaseTool {
                name: own.text.clone(),
                func,
                line: at,
            });
        }
        all
    }

    /// Compiles them. Each sees all details, and the values of the steps written above it.
    pub(super) fn case_tools(&mut self, c: &'a Case, all: &mut [program::Tool], known: &[Outer]) {
        let decls = c.body.stmts.iter().filter_map(|s| match &s.kind {
            StmtKind::Tool(t) => Some((t, s.span.start)),
            _ => None,
        });
        for (tool, (t, at)) in all.iter_mut().zip(decls) {
            let inputs = &t.fun.params;
            let sees = known.iter().filter(|o| {
                let above = o.detail || o.up > 0 || o.name.span.start < at;
                above && !inputs.iter().any(|p| p.name.text == o.name.text)
            });
            let sees: Vec<Outer> = sees.cloned().collect();
            let hidden = sees.iter().map(|o| Param {
                name: o.name.text.clone(),
                ty: o.ty.clone(),
                default: None,
            });
            self.fns[tool.func].params.extend(hidden);
            let used = self.compile_with(tool.func, &t.fun, &sees);
            tool.sees = sees
                .iter()
                .map(|o| Sight {
                    name: o.name.text.clone(),
                    ty: o.ty.clone(),
                    up: o.up,
                    step: !o.detail,
                    used: used.contains(&o.name.text),
                })
                .collect();
        }
    }

    /// The engine has moves of its own, which a tool must not look like.
    pub(super) fn free_move(&mut self, n: &Name) {
        if TAKEN.contains(&n.text.as_str()) {
            self.wrong_hint(
                n.span,
                format!("The AI already has a move called `{}`", n.text),
                "Karta gives it one to answer a question and one to open a case. Choose another name",
            );
        }
    }

    /// The same for what `reply` gives to the AI.
    pub(super) fn free_reply<'n>(
        &mut self,
        tools: impl Iterator<Item = &'n Name>,
        ons: &[program::On],
    ) {
        let reply = ons.iter().filter(|on| on.reply);
        let asks = reply.flat_map(|on| &on.code.ops).filter_map(|op| match op {
            Op::Ask(ask) => Some(&ask.tools),
            _ => None,
        });
        let named: Vec<&String> = asks.flatten().collect();
        for n in tools.filter(|n| named.contains(&&n.text)) {
            self.free_move(n);
        }
    }

    /// The same for the tools named in `tools [...]` at a place where the AI has such moves.
    pub(super) fn free_moves(&mut self, tools: &Expr) {
        let ExprKind::List(items) = &tools.kind else {
            return;
        };
        for item in items {
            if let ExprKind::Name(text) = &item.kind {
                self.free_move(&Name {
                    text: text.clone(),
                    span: item.span,
                });
            }
        }
    }

    /// `step cause = "find out what went wrong" tools [photo_check]`. Gives the type of it.
    pub(super) fn find_out(&mut self, span: Span, ty: Option<&TypeName>, i: &Instruct) -> Type {
        self.pauses(span, "an instruction");
        self.notes(super::fns::does::THINK);
        self.needs_model(span, "find something out");
        let gives = ty.map_or(Type::Text, |ty| self.type_of(ty));
        let answer = match ty {
            Some(ty) => self.shape(&gives, ty.name.span),
            None => Shape::Text,
        };
        self.name(ROLE, span);
        self.op(Op::ChatNow);
        self.op(Op::Const(Value::text("The message that this is about")));
        self.op(Op::Load(FIRST_SLOT));
        self.op(Op::Field("text".into()));
        self.op(Op::Context(2));
        self.op(Op::Const(Value::text(TASK)));
        self.value(&i.text);
        self.op(Op::Const(Value::text(HOW)));
        self.op(Op::Context(6));
        let mut tools = Vec::new();
        if let Some(list) = &i.tools {
            tools = self.tool_names(list);
            self.free_moves(list);
        }
        self.op(Op::Ask(Box::new(Ask {
            answer,
            tools,
            turns: false,
            stream: false,
        })));
        self.op(Op::Try);
        gives
    }

    /// Collects the texts on the fields of all types.
    pub(super) fn field_texts(&mut self, types: &[TypeDecl]) {
        let mut add = |of: String, fields: &[Field]| {
            for f in fields {
                if let Some(text) = &f.what {
                    self.texts.push(Note {
                        of: of.clone(),
                        field: f.name.text.clone(),
                        text: text.clone(),
                    });
                }
            }
        };
        for t in types {
            let name = &t.name.text;
            match &t.kind {
                TypeKind::Record(fields, _) => add(name.clone(), fields),
                TypeKind::Variants(all) => {
                    for (choice, fields) in all {
                        add(format!("{name}.{}", choice.text), fields);
                    }
                }
            }
        }
    }

    /// Helps with a name that is known only once the case has begun.
    pub(super) fn is_later(&self, name: &str) -> bool {
        self.place == Place::Condition && self.flow.later.iter().any(|n| n == name)
    }
}
