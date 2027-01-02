//! Builds one piece of code: its instructions, its places for values and its scopes.

use super::{Checker, Place, Var};
use crate::ast::*;
use crate::program::*;
use crate::value::Type;

/// Where the code that is being built stands.
#[derive(Default)]
pub(super) struct Flow {
    pub loops: Vec<Loop>,
    /// How many `try` are open.
    pub tries: usize,
    pub gives: Gives,
    /// The function whose body this is.
    pub func: Option<usize>,
    /// The case that can have steps, whose body this is.
    pub case: Option<super::steps::Steps>,
    /// Only for the block of an `on`, `every` or `whenever`: whether it is a transaction.
    pub whole: Option<bool>,
    /// The details of the case whose condition this is. They are known only after it.
    pub later: Vec<String>,
}

pub(super) struct Loop {
    /// Where `continue` goes.
    pub top: usize,
    /// The jumps of each `break`, which go to the end.
    pub breaks: Vec<usize>,
    /// How many `try` were open around it.
    pub tries: usize,
}

/// What `return` may give.
#[derive(Default)]
pub(super) enum Gives {
    #[default]
    Nothing,
    This(Type),
    /// This type, or nothing at all.
    Maybe(Type),
    /// All that were given so far, for code that does not say it.
    Found(Type),
}

/// Code that waits while the body of a `parallel for` in it is built.
pub(super) struct Outer {
    pub code: Code,
    pub flow: Flow,
    /// The first scope that belongs to the body.
    pub start: usize,
    /// Where values of the outer code are in the body.
    pub captured: Vec<(usize, usize)>,
}

impl Checker<'_> {
    /// Starts a new piece of code. The agent's key and starting event are always in scope.
    pub(super) fn begin(&mut self, place: Place) {
        self.place = place;
        self.lambda = 0;
        self.flow = Flow::default();
        self.code = Code {
            ops: Vec::new(),
            slots: FIRST_SLOT,
            ..Code::default()
        };
        let mut base = Vec::new();
        if let Some(a) = &self.agent {
            base.push(Var {
                name: a.key.0.clone(),
                slot: KEY_SLOT,
                ty: a.key.1.clone(),
                mutable: false,
                given: false,
            });
            if let Some((n, t)) = &a.start {
                base.push(Var {
                    name: n.text.clone(),
                    slot: START_SLOT,
                    ty: t.clone(),
                    mutable: false,
                    given: false,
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
        let (step, line) = (self.code.ops.len(), self.at_line);
        let lines = &mut self.code.lines;
        // Steps may have been taken back.
        while lines.last().is_some_and(|(first, _)| *first >= step) {
            lines.pop();
        }
        if line > 0 && lines.last().is_none_or(|(_, l)| *l != line) {
            lines.push((step, line));
            if self.code.file.is_empty() {
                self.code.file.clone_from(&self.at_file);
            }
        }
        self.code.ops.push(op);
        step
    }

    /// Steps that are made from now on belong to this place. Gives the one before.
    pub(super) fn go_to(&mut self, at: usize) -> usize {
        let before = std::mem::replace(&mut self.at, at);
        if before != at {
            let file = crate::import::find(self.places, at);
            self.at_line = file.line(at);
            self.at_file = file.shown();
        }
        before
    }

    pub(super) fn here(&self) -> usize {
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
            | Op::TryBegin { to: t, .. }
            | Op::Next { end: t, .. } => *t = to,
            Op::Step(s) => s.to = to,
            other => unreachable!("not a jump: {other:?}"),
        }
    }

    pub(super) fn slot(&mut self) -> usize {
        self.code.slots += 1;
        self.code.slots - 1
    }

    pub(super) fn declare(&mut self, n: &Name, ty: Type, mutable: bool) -> usize {
        self.free_name(n);
        // A rule is about the agent, so its key must stay in reach.
        let key = self.agent.as_ref().is_some_and(|a| a.key.0 == n.text);
        if key && matches!(self.place, Place::Rule | Place::Plain(_)) {
            self.wrong_hint(
                n.span,
                format!("`{}` is the key of this agent", n.text),
                "A rule compares with the key, so choose another name here",
            );
        }
        let (slot, ty) = (self.slot(), self.open(ty));
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(Var {
                name: n.text.clone(),
                slot,
                ty,
                mutable,
                given: false,
            });
        }
        slot
    }

    pub(super) fn declare_this(&mut self, ty: Type) {
        let slot = self.slot();
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(Var {
                name: "this".into(),
                slot,
                ty,
                mutable: false,
                given: false,
            });
        }
    }

    /// Where a name of this code or of the code around it can be read from here. The name that
    /// was given last hides the others.
    pub(super) fn var(&mut self, name: &str) -> Option<(usize, Type)> {
        let (scope, slot, ty, given) =
            self.scopes.iter().enumerate().rev().find_map(|(i, s)| {
                let v = s.iter().rev().find(|v| v.name == name)?;
                Some((i, v.slot, v.ty.clone(), v.given))
            })?;
        let slot = self.captured(self.outer.len(), scope, slot);
        if given {
            self.op(Op::Given(slot, name.into()));
        }
        Some((slot, ty))
    }

    /// A branch has local values of its own, so what it uses from outside is copied in.
    fn captured(&mut self, level: usize, scope: usize, slot: usize) -> usize {
        if slot < FIRST_SLOT || level == 0 || self.outer[level - 1].start <= scope {
            return slot;
        }
        let from = self.captured(level - 1, scope, slot);
        let known = self.outer[level - 1].captured.iter();
        if let Some((_, to)) = known.clone().find(|(f, _)| *f == from) {
            return *to;
        }
        let code = match self.outer.get_mut(level) {
            Some(o) => &mut o.code,
            None => &mut self.code,
        };
        code.slots += 1;
        let to = code.slots - 1;
        self.outer[level - 1].captured.push((from, to));
        to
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
