//! Waiting for an event in the middle of work.

use super::code::{Flow, Outer};
use super::fns::FnInfo;
use super::whole::Whole;
use super::{Checker, Param, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::{self, *};
use crate::value::Type;

impl<'a> Checker<'a> {
    /// The code of each `every` is work of its own, after all work that `do` can start.
    pub(super) fn timed(&mut self, w: &Whole<'a>, def: &mut AgentDef) {
        for (key, e) in &w.every {
            self.key_as(key);
            let mut work = self.work(&e.work, true);
            name(&mut work.name, &def.works);
            def.every.push(Every {
                work: def.works.len(),
                when: e.when.clone(),
            });
            def.works.push(work);
        }
    }

    pub(super) fn wait_event(&mut self, span: Span, w: &WaitEvent) {
        self.pauses(span, "wait");
        let name = &w.pattern.event;
        let ty = match self.event(name) {
            true => self.event_type(&name.text),
            false => Type::Any,
        };
        if let Some(time) = &w.time {
            self.want(time, &Type::Duration, "The time to wait");
        }
        let cond = w.cond.as_ref().map(|c| self.later(span, w, c, &ty));
        self.op(Op::WaitEvent {
            event: name.text.clone(),
            cond,
            timed: w.time.is_some(),
        });
        self.op(Op::Came(name.text.clone()));
        match &w.pattern.bind {
            Some(n) => {
                let slot = self.declare(n, ty, false);
                self.op(Op::Store(slot));
            }
            None => {
                self.op(Op::Pop);
            }
        }
    }

    /// The condition is tested each time that an event comes, with the values that the code
    /// has now. So it is a function of its own, and takes them along.
    fn later(
        &mut self,
        span: Span,
        w: &WaitEvent,
        cond: &Expr,
        ty: &Type,
    ) -> (usize, Vec<(usize, usize)>) {
        let func = self.fns.len();
        self.fns.push(FnInfo {
            tool: false,
            // No name of the program can have a space.
            name: "wait if".into(),
            params: vec![Param {
                name: w.pattern.event.text.clone(),
                ty: ty.clone(),
                default: None,
            }],
            gives: Type::Bool,
            does: 0,
            calls: Vec::new(),
            code: Code::default(),
        });
        let code = Code {
            ops: Vec::new(),
            slots: FIRST_SLOT,
            ..Code::default()
        };
        let flow = Flow {
            func: Some(func),
            ..Flow::default()
        };
        let place = std::mem::replace(&mut self.place, Place::Condition);
        self.outer.push(Outer {
            code: std::mem::replace(&mut self.code, code),
            flow: std::mem::replace(&mut self.flow, flow),
            start: self.scopes.len(),
            captured: Vec::new(),
        });
        self.scopes.push(Vec::new());
        self.bind_event(&w.pattern, ty.clone());
        self.condition(Some(cond));
        self.op(Op::Return);
        self.scopes.pop();
        self.place = place;
        let Some(outer) = self.outer.pop() else {
            return (func, Vec::new());
        };
        self.flow = outer.flow;
        self.fns[func].code = std::mem::replace(&mut self.code, outer.code);
        self.calls_fn(span, func);
        (func, outer.captured)
    }
}

/// What is saved about it goes by its name, so two with the same words need a number.
pub(super) fn name(name: &mut String, others: &[program::Work]) {
    let first = name.clone();
    let mut n = 1;
    while others.iter().any(|w| w.name == *name) {
        n += 1;
        *name = format!("{first} #{n}");
    }
}
