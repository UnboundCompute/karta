//! Cases that can wait, and their steps.

use super::{Checker, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::{self, Code, Detail, Op, Plan, StepOp, StepPlan, Takes};
use crate::value::{Type, Value};

/// The steps of a case, while its body is checked.
#[derive(Default)]
pub(super) struct Steps {
    pub(super) plan: Vec<StepPlan>,
    /// Inside the code of a step.
    inside: bool,
    transaction: bool,
    no_cancel: bool,
    /// The values of its steps, with where each is written.
    pub(super) values: Vec<Outer>,
    /// What it stands in.
    pub(super) within: Option<String>,
    pub(super) details: Vec<Detail>,
    pub(super) unique: Vec<Vec<String>>,
}

/// The value of a step or a detail, as a case further in can use it.
#[derive(Clone)]
pub(super) struct Outer {
    pub name: Name,
    pub ty: Type,
    /// How many cases further out it belongs.
    pub up: usize,
    pub detail: bool,
}

impl<'a> Checker<'a> {
    /// A case and the cases in it, each of which is a flow of its own.
    pub(super) fn long_case(&mut self, c: &'a Case, all: &mut Vec<program::Case>) {
        self.case_in(c, all, None);
    }

    pub(super) fn case_in(
        &mut self,
        c: &'a Case,
        all: &mut Vec<program::Case>,
        outer: Option<(&str, &[Outer])>,
    ) {
        let (when, name) = self.when(c, all, outer.map(|o| o.0));
        let mut plans = all.iter().filter_map(|o| Some((o.plan.as_ref()?, o.line)));
        if let Some((_, line)) = plans.find(|(p, _)| p.name == name) {
            self.wrong_hint(
                c.span,
                format!("This case is the same as the one on line {line}"),
                "What is saved of a case is found by these words, so no two cases can share them",
            );
        }
        let message = self.event_type("Message");
        let known = outer.map_or(&[][..], |o| o.1);
        let (details, mut own) = self.details(c, known);
        let mut needs = Vec::new();
        let cond = (c.cond.is_some() || c.who.is_some()).then(|| -> Code {
            self.begin(Place::Condition);
            self.bind_event(&c.pattern, message.clone());
            let slots = self.outer_values(known);
            self.flow.later = c.details.iter().map(|d| d.name.text.clone()).collect();
            self.holds_for(c);
            self.used(&slots, &mut needs);
            self.finish()
        });
        let tools_before = self.case_tools.len();
        let mut tools = self.add_case_tools(c, &name);
        self.begin(Place::Work);
        let has = |what: fn(&StmtKind) -> bool| c.body.stmts.iter().any(|s| what(&s.kind));
        let inner = has(|s| matches!(s, StmtKind::Inner(_)));
        let steps = has(|s| matches!(s, StmtKind::Step(_)));
        let setting = |s: &Stmt| {
            use StmtKind as K;
            matches!(
                s.kind,
                K::Inner(_)
                    | K::Remember(_)
                    | K::Remind(..)
                    | K::TransactionOff
                    | K::CancelOff
                    | K::Unique(_)
                    | K::Tool(_)
            )
        };
        self.flow.case = Some(Steps {
            transaction: !has(|s| matches!(s, StmtKind::TransactionOff)),
            no_cancel: has(|s| matches!(s, StmtKind::CancelOff)),
            within: outer.map(|o| o.0.to_string()),
            details,
            ..Steps::default()
        });
        self.bind_event(&c.pattern, message.clone());
        let slots = self.outer_values(known);
        self.outer_values(&own);
        self.block(&c.body);
        if inner && !steps {
            self.wait_for_inner(&name);
        }
        self.op(Op::Return);
        self.used(&slots, &mut needs);
        let steps = self.flow.case.take().unwrap_or_default();
        let code = self.finish();
        let cleanup = c.cleanup.as_ref().map(|body| {
            self.begin(Place::Work);
            self.bind_event(&c.pattern, message);
            self.outer_details(known);
            self.outer_values(&own);
            self.block(body);
            self.op(Op::Return);
            self.finish()
        });
        let mut sees = own.clone();
        sees.extend(steps.values.iter().cloned());
        sees.extend(known.iter().cloned());
        self.case_tools(c, &mut tools, &sees);
        all.push(program::Case {
            event: "Message".into(),
            code,
            text: self.source.text[c.span.start..c.span.end].to_string(),
            line: self.line(c.span.start),
            plan: Some(Plan {
                name: name.clone(),
                text: self.in_words(c.whole),
                when,
                cond,
                cleanup,
                transaction: steps.transaction,
                no_cancel: steps.no_cancel,
                steps: steps.plan,
                within: steps.within,
                needs,
                only_cases: inner && c.body.stmts.iter().all(setting),
                details: steps.details,
                unique: steps.unique,
                tools,
            }),
        });
        // The value of the last step is there only when the case ends.
        let last = c.body.stmts.iter().rev().find(|s| !setting(s));
        let last = last.and_then(|s| match &s.kind {
            StmtKind::Step(s) => Some(s.name.text.as_str()),
            _ => None,
        });
        own.extend(steps.values);
        own.extend(known.iter().filter(|o| o.detail).cloned());
        self.within(c, all, &name, &own, last);
        self.case_tools.truncate(tools_before);
    }

    /// How the case matches, and the name of its flows.
    fn when(&mut self, c: &Case, all: &[program::Case], outer: Option<&str>) -> (Takes, String) {
        let (when, mut name) = match &c.how {
            CaseKind::Meaning(text) => {
                self.needs_model(c.span, "sort messages by what they mean");
                (Takes::Meaning(text.clone()), text.clone())
            }
            CaseKind::Exact(words) => {
                let words: Vec<String> = words.iter().map(|(w, _)| w.trim().to_string()).collect();
                let name = format!("exact \"{}\"", words.join("\", \""));
                (Takes::Exact(words), name)
            }
            _ => (Takes::If, String::new()),
        };
        if let Some(outer) = outer {
            name = format!("{outer} > {name}");
        }
        // The plain words are the name as long as they are enough, so that other people or
        // another condition do not make another case of it.
        let same = |o: &program::Case| o.plan.as_ref().is_some_and(|p| p.name == name);
        if when == Takes::If || all.iter().any(same) {
            if let Some(who) = &c.who {
                name.push_str(&format!(" for {}", self.as_written(who.span)));
            }
            if let Some(cond) = &c.cond {
                name.push_str(&format!(" if {}", self.as_written(cond.span)));
            }
        }
        if when == Takes::If {
            name = name.trim().replace("  ", " ");
        }
        (when, name)
    }

    /// The text of the program, where only what means something counts.
    fn in_words(&self, span: Span) -> String {
        let text = &self.source.text[span.start..span.end];
        let (tokens, _) = crate::lexer::lex(text, 0);
        let words = tokens.iter().map(|t| &text[t.span.start..t.span.end]);
        words.collect::<Vec<_>>().join(" ").trim_end().to_string()
    }

    /// The text of the program, in one line.
    pub(super) fn as_written(&self, span: Span) -> String {
        let text = &self.source.text[span.start..span.end];
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    pub(super) fn transaction_off(&mut self, span: Span) {
        if self.flow.case.is_none() && self.flow.whole.is_none() {
            self.wrong_hint(
                span,
                "`transaction off` can only be used in a case, an `on`, a `whenever` or an `every`",
                "It stands at the top of the block",
            );
        } else if self.scopes.len() > 2 {
            self.wrong(
                span,
                "`transaction off` is for the whole block. Write it at its top",
            );
        } else if let Some(whole) = &mut self.flow.whole {
            *whole = false;
        }
    }

    pub(super) fn cancel_off(&mut self, span: Span) {
        if self.flow.case.is_none() {
            self.wrong_hint(
                span,
                "`cancel off` can only be used in a case",
                "It stands at the top of the case, and then its person cannot cancel it by a message",
            );
        } else if self.scopes.len() > 2 {
            self.wrong(
                span,
                "`cancel off` is for the whole case. Write it at its top",
            );
        }
    }

    pub(super) fn step(&mut self, s: &StepDecl) {
        if !self.may_step(s) {
            return;
        }
        let from = self.here();
        let slot = self.slot();
        let begin = self.op(Op::Step(Box::new(StepOp {
            name: s.name.text.clone(),
            ty: Type::Unit,
            slot,
            sets: Vec::new(),
            to: 0,
        })));
        self.inside(true);
        // Without an `except`, a failure goes to the `else`.
        let catches = s.except.is_some() || s.other.is_some();
        let inner = self.code.slots;
        let catch = catches.then(|| self.op(Op::TryBegin { to: 0, inner }));
        self.flow.tries += usize::from(catches);
        let skip = s.cond.as_ref().map(|c| {
            self.condition(Some(c));
            self.op(Op::JumpIfFalse(0))
        });
        let ty = match &s.does {
            StepDoes::Value(e) => self.value(e),
            StepDoes::Find(ty, task) => self.find_out(s.head, ty.as_ref(), task),
            StepDoes::Block(b) => {
                self.block(b);
                self.op(Op::Const(Value::Unit));
                Type::Unit
            }
        };
        self.flow.tries -= usize::from(catches);
        let mut ends = vec![self.leave(catches)];
        let mut other = None;
        if let Some(skip) = skip {
            self.patch(skip);
            if catches {
                self.op(Op::TryEnd);
            }
            other = Some(self.here());
            if let Some(b) = &s.other {
                self.block(b);
            }
            self.op(Op::Const(Value::Unit));
            ends.push(self.op(Op::Jump(0)));
        }
        if let Some(catch) = catch {
            self.patch(catch);
            match &s.except {
                Some((name, b)) => self.excepted(name.as_ref(), b, &ty, s),
                None => {
                    self.op(Op::Pop);
                    // The `else` without an `if` is only for a failure.
                    match other {
                        Some(to) => {
                            self.op(Op::Jump(to));
                        }
                        None => {
                            if let Some(b) = &s.other {
                                self.block(b);
                            }
                            self.op(Op::Const(Value::Unit));
                        }
                    }
                }
            }
        }
        for end in ends {
            self.patch(end);
        }
        self.inside(false);
        let last = self.flow.case.as_ref().is_some_and(|c| !c.transaction);
        let outer = self.set_inside(from, slot);
        let sets = outer.iter().map(|(n, s, _)| (n.clone(), *s)).collect();
        self.op(Op::StepEnd { slot, last, sets });
        self.patch(begin);
        if let Op::Step(op) = &mut self.code.ops[begin] {
            op.ty = ty.clone();
            op.sets = outer;
        }
        self.draw(s, from);
        if !matches!(s.does, StepDoes::Block(_)) {
            if let Some(c) = &mut self.flow.case {
                c.values.push(Outer {
                    name: s.name.clone(),
                    ty: ty.clone(),
                    up: 0,
                    detail: false,
                });
            }
            let n = self.declare(&s.name, ty, false);
            self.op(Op::Load(slot));
            self.op(Op::Store(n));
        }
    }

    /// The `except` of a step that gives a value must leave, or there would be no value.
    fn excepted(&mut self, name: Option<&Name>, b: &Block, ty: &Type, s: &StepDecl) {
        self.scopes.push(Vec::new());
        match name {
            Some(n) => {
                let why = Type::Record("Failure".into(), vec![("why".into(), Type::Text)]);
                let slot = self.declare(n, why, false);
                self.op(Op::Store(slot));
            }
            None => {
                self.op(Op::Pop);
            }
        }
        let left = self.block(b);
        self.scopes.pop();
        self.op(Op::Const(Value::Unit));
        if !left && *ty != Type::Unit {
            self.wrong_hint(
                s.name.span,
                format!("`{}` has no value after its `except`", s.name.text),
                "End the `except` with `return`, `fail` or `continue`",
            );
        }
    }

    fn leave(&mut self, tried: bool) -> usize {
        if tried {
            self.op(Op::TryEnd);
        }
        self.op(Op::Jump(0))
    }

    fn inside(&mut self, now: bool) {
        if let Some(c) = &mut self.flow.case {
            c.inside = now;
        }
    }

    fn may_step(&mut self, s: &StepDecl) -> bool {
        let Some(case) = &self.flow.case else {
            self.wrong_hint(
                s.head,
                "A `step` can only be used in a case",
                "Write it in a `case exact ...`, `case if ...` or `case \"...\"`",
            );
            return false;
        };
        if case.inside {
            self.wrong(s.head, "A step cannot stand inside another step");
            return false;
        }
        if case.plan.iter().any(|p| p.name == s.name.text) {
            self.wrong_hint(
                s.name.span,
                format!("This case already has a step `{}`", s.name.text),
                "What a step gave is saved under its name, so each needs its own",
            );
            return false;
        }
        if case.details.iter().any(|d| d.name == s.name.text) {
            self.wrong_hint(
                s.name.span,
                format!("This case already has a detail `{}`", s.name.text),
                "Choose another name for the step",
            );
            return false;
        }
        if !self.flow.loops.is_empty() {
            self.wrong_hint(
                s.head,
                "A step cannot stand in a loop",
                "Its value is saved once under its name. Put the loop inside the step",
            );
            return false;
        }
        true
    }

    pub(super) fn fail_ask(&mut self, span: Span, why: &Expr, who: &Expr) {
        if self.flow.case.is_none() {
            self.wrong_hint(
                span,
                "`fail ... ask ...` can only be used in a case",
                "Write `fail \"why\"` here",
            );
        }
        let t = self.value(why);
        self.showable(&t, why.span);
        self.want(who, &Type::Person, "What stands after `ask`");
        self.op(Op::FailAsk);
    }
}
