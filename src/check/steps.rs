//! Cases that can wait, and their steps.

use super::{Checker, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::{self, Code, Op, Plan, StepOp, StepPlan, When};
use crate::value::{Type, Value};

/// The steps of a case, while its body is checked.
#[derive(Default)]
pub(super) struct Steps {
    plan: Vec<StepPlan>,
    /// Inside the code of a step.
    inside: bool,
    transaction: bool,
    /// The values of its steps, with where each is written.
    pub(super) values: Vec<Outer>,
    /// What it stands in.
    pub(super) within: Option<String>,
}

/// The value of a step, as a case further in can use it.
#[derive(Clone)]
pub(super) struct Outer {
    pub name: Name,
    pub ty: Type,
}

impl Checker<'_> {
    /// A case and the cases in it, each of which is a flow of its own.
    pub(super) fn long_case(&mut self, c: &Case, all: &mut Vec<program::Case>) {
        self.case_in(c, all, None);
    }

    pub(super) fn case_in(
        &mut self,
        c: &Case,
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
        let mut needs = Vec::new();
        let cond = (c.cond.is_some() || c.who.is_some()).then(|| -> Code {
            self.begin(Place::Condition);
            self.bind_event(&c.pattern, message.clone());
            let slots = self.outer_values(known);
            self.holds_for(c);
            self.used(&slots, &mut needs);
            self.finish()
        });
        self.begin(Place::Work);
        let has = |what: fn(&StmtKind) -> bool| c.body.stmts.iter().any(|s| what(&s.kind));
        let inner = has(|s| matches!(s, StmtKind::Inner(_)));
        let steps = has(|s| matches!(s, StmtKind::Step(_)));
        let setting = |s: &Stmt| {
            use StmtKind as K;
            matches!(
                s.kind,
                K::Inner(_) | K::Remember(_) | K::Remind(..) | K::TransactionOff
            )
        };
        self.flow.case = Some(Steps {
            transaction: !has(|s| matches!(s, StmtKind::TransactionOff)),
            within: outer.map(|o| o.0.to_string()),
            ..Steps::default()
        });
        self.bind_event(&c.pattern, message);
        let slots = self.outer_values(known);
        self.block(&c.body);
        if inner && !steps {
            self.wait_for_inner(&name);
        }
        self.op(Op::Return);
        self.used(&slots, &mut needs);
        let steps = self.flow.case.take().unwrap_or_default();
        all.push(program::Case {
            event: "Message".into(),
            code: self.finish(),
            text: self.source.text[c.span.start..c.span.end].to_string(),
            line: self.line(c.span.start),
            plan: Some(Plan {
                name: name.clone(),
                when,
                cond,
                transaction: steps.transaction,
                steps: steps.plan,
                within: steps.within,
                needs,
                only_cases: inner && c.body.stmts.iter().all(setting),
            }),
        });
        self.within(c, all, &name, &steps.values);
    }

    /// How the case matches, and the name of its flows.
    fn when(&mut self, c: &Case, all: &[program::Case], outer: Option<&str>) -> (When, String) {
        let (when, mut name) = match &c.how {
            CaseKind::Meaning(text) => {
                self.needs_model(c.span, "sort messages by what they mean");
                (When::Meaning(text.clone()), text.clone())
            }
            CaseKind::Exact(words) => {
                let words: Vec<String> = words.iter().map(|(w, _)| w.trim().to_string()).collect();
                let name = format!("exact \"{}\"", words.join("\", \""));
                (When::Exact(words), name)
            }
            _ => (When::If, String::new()),
        };
        if let Some(outer) = outer {
            name = format!("{outer} > {name}");
        }
        // The plain words are the name as long as they are enough, so that other people or
        // another condition do not make another case of it.
        let same = |o: &program::Case| o.plan.as_ref().is_some_and(|p| p.name == name);
        if when == When::If || all.iter().any(same) {
            if let Some(who) = &c.who {
                name.push_str(&format!(" for {}", self.as_written(who.span)));
            }
            if let Some(cond) = &c.cond {
                name.push_str(&format!(" if {}", self.as_written(cond.span)));
            }
        }
        if when == When::If {
            name = name.trim().replace("  ", " ");
        }
        (when, name)
    }

    /// The text of the program, in one line.
    pub(super) fn as_written(&self, span: Span) -> String {
        let text = &self.source.text[span.start..span.end];
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    pub(super) fn transaction_off(&mut self, span: Span) {
        if self.flow.case.is_none() {
            self.wrong_hint(
                span,
                "`transaction off` can only be used in a case",
                "It stands at the top of a `case exact ...`, `case if ...` or `case \"...\"`",
            );
        } else if self.scopes.len() > 2 {
            self.wrong(
                span,
                "`transaction off` is for the whole case. Write it at its top",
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
        if let StepDoes::Value(_) = s.does {
            if let Some(c) = &mut self.flow.case {
                c.values.push(Outer {
                    name: s.name.clone(),
                    ty: ty.clone(),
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

    /// The variables from before the step that its code sets. A step that is jumped over must
    /// still set them.
    fn set_inside(&self, from: usize, slot: usize) -> Vec<(String, usize, Type)> {
        let ops = &self.code.ops[from..];
        let sets = |slot: usize| {
            ops.iter().any(|op| match op {
                Op::Store(s) | Op::Append(s) | Op::Put { slot: s, .. } => *s == slot,
                _ => false,
            })
        };
        let all = self.scopes.iter().flatten();
        all.filter(|v| v.slot < slot && v.mutable && sets(v.slot))
            .map(|v| (v.name.clone(), v.slot, v.ty.clone()))
            .collect()
    }

    /// Keeps what can be shown of the step.
    fn draw(&mut self, s: &StepDecl, from: usize) {
        let mut asks = Vec::new();
        let mut acts = Vec::new();
        for op in &self.code.ops[from..] {
            match op {
                Op::Act { action, .. } if !acts.contains(action) => acts.push(action.clone()),
                Op::AskPerson(a) if !asks.contains(&a.whom) => asks.push(a.whom.clone()),
                _ => {}
            }
        }
        let plan = StepPlan {
            name: s.name.text.clone(),
            text: self.as_written(s.head),
            when: s.cond.as_ref().map(|c| self.as_written(c.span)),
            other: s.other.is_some(),
            except: s.except.is_some(),
            asks,
            acts,
        };
        if let Some(case) = &mut self.flow.case {
            case.plan.push(plan);
        }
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
