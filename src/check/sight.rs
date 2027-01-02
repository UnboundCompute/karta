//! What can be told of a step from its code.

use super::Checker;
use crate::ast::StepDecl;
use crate::program::{Op, StepPlan};
use crate::value::Type;

impl Checker<'_> {
    /// The variables from before the step that its code sets. A step that is jumped over must
    /// still set them.
    pub(super) fn set_inside(&self, from: usize, slot: usize) -> Vec<(String, usize, Type)> {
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
    pub(super) fn draw(&mut self, s: &StepDecl, from: usize) {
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
}
