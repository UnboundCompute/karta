//! Functions: what they take and give, calling them, and what they do where.
//!
//! A function may do all that its caller may. So its body is not limited by itself: it
//! records what it does, and each place that calls it is checked once all are known.

use super::code::Gives;
use super::whole::Whole;
use super::words::{a, plural};
use super::{Checker, Param, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::{self, Op};
use crate::value::{Type, Value};

/// What code does that is not fine everywhere.
pub(super) mod does {
    pub const PAUSE: u8 = 1;
    pub const CHANGE: u8 = 2;
    pub const DATA: u8 = 4;
    pub const NOW: u8 = 8;
    pub const ROLE: u8 = 16;
    pub const THINK: u8 = 32;
    pub const STOP: u8 = 64;
    /// Uses `http` or `secret`, which only an action may.
    pub const REACH: u8 = 128;
}

pub(super) struct FnInfo<'a> {
    /// `total`, `Shop.total` for one of an agent, `Cart.total` for one of a type.
    pub name: String,
    pub params: Vec<Param<'a>>,
    /// Set for a tool, which only the AI calls.
    pub tool: bool,
    pub gives: Type,
    pub does: u8,
    pub calls: Vec<usize>,
    pub code: program::Code,
}

/// A call from code that is not a function itself, or from a function of an agent.
pub(super) struct Called {
    span: Span,
    func: usize,
    place: Place,
    no_model: bool,
    /// The caller is a tool.
    tool: bool,
}

/// A function that waits for its body to be checked.
pub(super) struct Todo<'a> {
    pub func: usize,
    pub decl: &'a Fun,
    /// The name of the agent's key in the part that holds it.
    pub key: &'a str,
}

impl<'a> Checker<'a> {
    /// Makes a function known. `owner` is its agent, or the full name of its type.
    pub(super) fn add_fn(&mut self, owner: &str, this: bool, key: &'a str, f: &'a Fun) -> Todo<'a> {
        self.free_name(&f.name);
        self.unique(f.params.iter().map(|p| &p.name));
        let mut params = Vec::new();
        if this {
            params.push(Param {
                name: "this".into(),
                ty: self.user_type(owner, f.name.span),
                default: None,
            });
        }
        params.extend(self.params(&f.params));
        let gives = f.gives.as_ref().map_or(Type::Unit, |t| self.type_of(t));
        let name = match owner {
            "" => f.name.text.clone(),
            _ => format!("{owner}.{}", f.name.text),
        };
        self.fns.push(FnInfo {
            name,
            params,
            tool: false,
            gives,
            does: 0,
            calls: Vec::new(),
            code: program::Code::default(),
        });
        Todo {
            func: self.fns.len() - 1,
            decl: f,
            key,
        }
    }

    /// Makes all functions known before any body, so that they may call each other. Gives those
    /// that belong to no agent, and those of each agent.
    pub(super) fn signatures(
        &mut self,
        file: &'a File,
        agents: &[Whole<'a>],
    ) -> (Vec<Todo<'a>>, Vec<Vec<Todo<'a>>>) {
        let mut shared = Vec::new();
        for f in &file.fns {
            shared.push(self.add_fn("", false, "", f));
        }
        for t in &file.types {
            if let TypeKind::Record(fields, fns) = &t.kind {
                let fields = fields.iter().map(|f| &f.name);
                self.unique(fields.chain(fns.iter().map(|f| &f.name)));
                for f in fns {
                    shared.push(self.add_fn(&t.name.text, true, "", f));
                }
            }
        }
        for d in &file.data {
            shared.extend(self.data_fns(d.name.text.clone(), "", d));
        }
        let mut own = Vec::new();
        for w in agents {
            let agent = w.decl.name.text.as_str();
            self.home = agent.into();
            let mut of = Vec::new();
            for (key, f) in &w.fns {
                of.push(self.add_fn(agent, false, key, f));
            }
            for (key, d) in &w.data {
                of.extend(self.data_fns(format!("{agent}.{}", d.name.text), key, d));
            }
            for (key, t) in &w.tools {
                of.push(self.add_tool(agent, key, t));
            }
            own.push(of);
        }
        self.home.clear();
        (shared, own)
    }

    fn data_fns(&mut self, full: String, key: &'a str, d: &'a Data) -> Vec<Todo<'a>> {
        let fields = d.fields.iter().map(|f| &f.name);
        self.unique(fields.chain(d.fns.iter().map(|f| &f.name)));
        for f in &d.fns {
            if ["change", "remove", "changes"].contains(&f.name.text.as_str()) {
                let text = format!("Every record has `{}` already", f.name.text);
                self.wrong_hint(f.name.span, text, "Choose another name for the function");
            }
        }
        let fns = d.fns.iter();
        fns.map(|f| self.add_fn(&full, true, key, f)).collect()
    }

    pub(super) fn find_fn(&self, name: &str) -> Option<usize> {
        let own = format!("{}.{name}", self.home);
        let find = |n: &str| self.fns.iter().position(|f| f.name == n);
        find(&own)
            .filter(|_| !self.home.is_empty())
            .or_else(|| find(name))
    }

    /// The function `name` of a record type.
    pub(super) fn find_method(&self, ty: &Type, name: &str) -> Option<usize> {
        let full = match ty {
            Type::Record(of, _) | Type::Union(of, _) => self.full_type(of)?,
            Type::Data(full) => full.clone(),
            _ => return None,
        };
        let full = format!("{full}.{name}");
        self.fns.iter().position(|f| f.name == full)
    }

    pub(super) fn compile_fn(&mut self, t: &Todo<'a>) {
        let params = self.fns[t.func].params.clone();
        let gives = self.fns[t.func].gives.clone();
        self.key_as(t.key);
        self.defaults(&params);
        self.begin(Place::Fn);
        self.flow.func = Some(t.func);
        self.flow.gives = Gives::This(gives.clone());
        let names = t.decl.params.iter().map(|p| &p.name);
        let skip = params.len() - t.decl.params.len();
        if skip == 1 {
            self.declare_this(params[0].ty.clone());
        }
        for (n, p) in names.zip(&params[skip..]) {
            self.declare(n, p.ty.clone(), false);
        }
        let left = self.block(&t.decl.body);
        if !left {
            if !gives.fits(&Type::Unit) {
                self.wrong_hint(
                    t.decl.name.span,
                    format!(
                        "`{}` can end without giving {}",
                        t.decl.name.text,
                        a(&gives)
                    ),
                    "End every way through it with `return` and a value, or with `fail`",
                );
            }
            self.op(Op::Const(Value::Unit));
            self.op(Op::Return);
        }
        let code = self.finish();
        self.fns[t.func].code = code;
    }

    /// Values used when an input is left out. They see no names of the caller or the callee.
    pub(super) fn defaults(&mut self, params: &[Param<'a>]) {
        for p in params {
            if let Some(e) = p.default {
                self.begin(Place::Plain("A default value"));
                self.scopes.clear();
                self.want(e, &p.ty, &format!("The value of `{}`", p.name));
                self.finish();
            }
        }
    }

    /// Puts the inputs on the stack, in the order of `params`.
    pub(super) fn fill(&mut self, span: Span, what: &str, params: &[Param<'a>], args: &[Arg]) {
        let plain = args.iter().take_while(|a| a.name.is_none()).count();
        let list: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        let hint = match list.len() {
            0 => "It takes none".to_string(),
            _ => format!("Its inputs are: {}", list.join(", ")),
        };
        if plain > params.len() {
            let got = args.len();
            let verb = if got == 1 { "is" } else { "are" };
            self.wrong_hint(
                span,
                format!(
                    "`{what}` takes {} but {got} {verb} given",
                    plural(params.len(), "input")
                ),
                hint.clone(),
            );
        }
        for (i, arg) in args.iter().enumerate().skip(plain) {
            let Some(n) = &arg.name else {
                self.wrong(arg.value.span, "Inputs without a name must come first");
                continue;
            };
            if !list.contains(&n.text.as_str()) {
                let message = format!("`{what}` has no input called `{}`", n.text);
                self.wrong_hint(n.span, message, hint.clone());
            } else if list.iter().take(plain).any(|l| *l == n.text)
                || args[..i]
                    .iter()
                    .filter_map(|a| a.name.as_ref())
                    .any(|m| m.text == n.text)
            {
                self.wrong(n.span, format!("`{}` is given twice", n.text));
            }
        }
        for (i, p) in params.iter().enumerate() {
            let given = args[..plain].get(i).or_else(|| {
                let mut named = args.iter();
                named.find(|a| a.name.as_ref().is_some_and(|n| n.text == p.name))
            });
            if let Some(arg) = given {
                self.want(&arg.value, &p.ty, &format!("The input `{}`", p.name));
            } else if let Some(e) = p.default {
                let hidden = std::mem::take(&mut self.scopes);
                self.want(e, &p.ty, &format!("The value of `{}`", p.name));
                self.scopes = hidden;
            } else {
                self.op(Op::Const(Value::Unit));
                if plain <= params.len() {
                    let message = format!("The input `{}` of `{what}` is missing", p.name);
                    self.wrong_hint(span, message, hint.clone());
                }
            }
        }
    }

    /// Calls a function whose inputs are on the stack.
    pub(super) fn call_fn(&mut self, span: Span, func: usize) -> Type {
        self.op(Op::Call {
            func,
            inputs: self.fns[func].params.len(),
        });
        self.calls_fn(span, func);
        self.fns[func].gives.clone()
    }

    pub(super) fn calls_fn(&mut self, span: Span, func: usize) {
        if let Some(f) = self.flow.func {
            self.fns[f].calls.push(func);
        }
        self.calls.push(Called {
            span,
            func,
            place: self.place,
            no_model: self.agent.as_ref().is_some_and(|a| !a.has_model),
            tool: self.in_tool(),
        });
    }

    /// Whether this is the body of a tool.
    pub(super) fn in_tool(&self) -> bool {
        self.flow.func.is_some_and(|f| self.fns[f].tool)
    }

    /// Whether `e` is a call of a function, which was just built.
    pub(super) fn calls_own(&self, e: &Expr) -> bool {
        let span = match &e.kind {
            ExprKind::Call(f, _) => match &f.kind {
                ExprKind::Field(_, name) => name.span,
                _ => f.span,
            },
            _ => return false,
        };
        self.calls.last().is_some_and(|c| c.span == span)
    }

    /// Notes what the function that is being checked does.
    pub(super) fn notes(&mut self, what: u8) {
        if let Some(f) = self.flow.func {
            self.fns[f].does |= what;
        }
    }

    /// Passes what functions do on to those that call them, and checks the places that call.
    pub(super) fn check_calls(&mut self) {
        loop {
            let mut changed = false;
            for f in 0..self.fns.len() {
                let all = self.fns[f].calls.iter();
                let all = all.fold(self.fns[f].does, |d, c| d | self.fns[*c].does);
                changed |= all != self.fns[f].does;
                self.fns[f].does = all;
            }
            if !changed {
                break;
            }
        }
        for c in std::mem::take(&mut self.calls) {
            let (what, does) = (&self.fns[c.func].name, self.fns[c.func].does);
            let what = what.rsplit('.').next().unwrap_or(what).to_string();
            if c.no_model && does & does::THINK != 0 {
                self.wrong_hint(
                    c.span,
                    format!("This agent uses no model, and `{what}` asks the AI"),
                    "Add `uses model Main` after the agent's key",
                );
            }
            let (place, never) = match c.place {
                Place::Fn if c.tool => ("A tool", does::REACH),
                Place::Fn => continue,
                Place::Work => ("A work", does::REACH),
                Place::Case => ("A case", does::PAUSE | does::STOP | does::REACH),
                Place::Outside => ("The code of an action", !(does::REACH | does::NOW)),
                Place::Rule => ("A rule", !does::DATA),
                Place::Plain(p) => (p, !0),
                Place::Condition => ("A condition", !(does::DATA | does::NOW)),
            };
            let reason = match does & never {
                0 => continue,
                d if d & does::PAUSE != 0 => "can pause",
                d if d & does::CHANGE != 0 => "changes something",
                d if d & does::STOP != 0 => "stops the work it is in",
                d if d & does::DATA != 0 => "reads data",
                d if d & does::NOW != 0 => "uses `now`",
                d if d & does::ROLE != 0 => "uses `role`",
                _ => "reaches a service",
            };
            let hint = match c.place {
                Place::Outside => "Give the action what it needs as an input",
                _ if does & never == does::REACH => {
                    "Call it in the code of an `action`, and ask for that action here"
                }
                _ => "Call it in an `on` or a `work`",
            };
            self.wrong_hint(
                c.span,
                format!("{place} cannot call `{what}`, because it {reason}"),
                hint,
            );
        }
    }
}
