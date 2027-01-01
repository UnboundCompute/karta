//! Builds one piece of code: its instructions, its places for values and its scopes.

use super::{Checker, Place, Var};
use crate::ast::*;
use crate::program::*;
use crate::value::Type;

impl Checker<'_> {
    /// Starts a new piece of code. The agent's key and starting event are always in scope.
    pub(super) fn begin(&mut self, place: Place) {
        self.place = place;
        self.lambda = 0;
        self.code = Code {
            ops: Vec::new(),
            slots: FIRST_SLOT,
        };
        let mut base = Vec::new();
        if let Some(a) = &self.agent {
            base.push(Var {
                name: a.key.0.clone(),
                slot: KEY_SLOT,
                ty: a.key.1.clone(),
                mutable: false,
            });
            if let Some((n, t)) = &a.start {
                base.push(Var {
                    name: n.text.clone(),
                    slot: START_SLOT,
                    ty: t.clone(),
                    mutable: false,
                });
            }
        }
        self.scopes = vec![base];
    }

    pub(super) fn finish(&mut self) -> Code {
        self.scopes.clear();
        std::mem::take(&mut self.code)
    }

    pub(super) fn op(&mut self, op: Op) -> usize {
        self.code.ops.push(op);
        self.code.ops.len() - 1
    }

    fn here(&self) -> usize {
        self.code.ops.len()
    }

    pub(super) fn patch(&mut self, at: usize) {
        let to = self.here();
        match &mut self.code.ops[at] {
            Op::Jump(t)
            | Op::JumpIfFalse(t)
            | Op::JumpKeep { to: t, .. }
            | Op::Each { end: t, .. }
            | Op::Match { fail: t, .. }
            | Op::Next { end: t, .. } => *t = to,
            other => unreachable!("not a jump: {other:?}"),
        }
    }

    pub(super) fn slot(&mut self) -> usize {
        self.code.slots += 1;
        self.code.slots - 1
    }

    pub(super) fn declare(&mut self, n: &Name, ty: Type, mutable: bool) -> usize {
        self.free_name(n);
        let taken = self.scopes.iter().flatten().any(|v| v.name == n.text)
            || self.used.contains(&n.text)
            || self.find_data(&n.text).is_some();
        if taken {
            self.wrong_hint(
                n.span,
                format!("`{}` is already defined", n.text),
                "Two things with one name are easy to mix up. Choose another name",
            );
        }
        let slot = self.slot();
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(Var {
                name: n.text.clone(),
                slot,
                ty,
                mutable,
            });
        }
        slot
    }

    /// The event is always the first value after the fixed ones, named or not.
    pub(super) fn bind_event(&mut self, p: &EventPattern, ty: Type) {
        match &p.bind {
            Some(n) => {
                self.declare(n, ty, false);
            }
            None => {
                self.slot();
            }
        }
    }
}
