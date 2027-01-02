//! What a call of a function brings with it.

use super::fns::{Called, does};
use super::{Checker, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::Op;
use crate::value::Type;

impl Checker<'_> {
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
    pub(super) fn notes(&mut self, what: u16) {
        if let Some(f) = self.flow.func {
            self.fns[f].does |= what;
        }
    }

    /// Draws a number of a range, or one value of a list. What it takes is on the stack.
    pub(super) fn random(&mut self, span: Span, range: bool) {
        self.op(Op::Random { range });
        self.notes(does::RANDOM);
        let place = match self.place {
            Place::Rule => "A rule",
            Place::Plain(what) => what,
            Place::Watch => "The condition of a `whenever`",
            Place::Condition => "A condition",
            _ => return,
        };
        self.wrong_hint(
            span,
            format!("{place} cannot draw a random number, because it may be tested again"),
            "Draw it in an `on` or a `work`",
        );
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
                Place::Outside => (
                    "The code of an action",
                    !(does::REACH | does::NOW | does::RANDOM),
                ),
                Place::Rule => ("A rule", !does::DATA),
                Place::Plain(p) => (p, !0),
                Place::Watch => ("The condition of a `whenever`", !does::DATA),
                Place::Condition => ("A condition", !(does::DATA | does::NOW)),
            };
            let reason = match does & never {
                0 => continue,
                d if d & does::PAUSE != 0 => "can pause",
                d if d & does::CHANGE != 0 => "changes something",
                d if d & does::STOP != 0 => "stops the work it is in",
                d if d & does::DATA != 0 => "reads data",
                d if d & does::NOW != 0 => "uses `now`",
                d if d & does::RANDOM != 0 => "draws a random number",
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
