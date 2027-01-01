//! `wait`: for a time, or for an event.

use super::{Parser, Res};
use crate::ast::*;
use crate::diag::{Diag, Span};

impl Parser {
    /// The code of work, and its `cleanup` if it ends with one.
    pub(super) fn work_block(&mut self) -> Res<(Block, Option<Block>)> {
        let mut body = self.block()?;
        let last = body.stmts.pop_if(|s| matches!(s.kind, StmtKind::Cleanup(_)));
        let cleanup = last.and_then(|s| match s.kind {
            StmtKind::Cleanup(b) => Some(b),
            _ => None,
        });
        Ok((body, cleanup))
    }

    /// What follows `wait`.
    pub(super) fn wait(&mut self, from: Span) -> Res<(Stmt, usize)> {
        self.next();
        // A function that gives a duration is small, an event is not.
        let event = self
            .word()
            .is_some_and(|w| w.starts_with(char::is_uppercase))
            && self.ahead_is(1, "(");
        let (kind, depth) = if event {
            let pattern = self.event_pattern()?;
            self.waits.push(pattern.clone());
            let cond = self.condition()?;
            let time = match self.eat_word("for") {
                true => Some(self.expr()?),
                false => None,
            };
            let depth = |e: &Option<Expr>| e.as_ref().map_or(0, |e| e.depth);
            let d = depth(&cond).max(depth(&time)) + 1;
            let wait = WaitEvent {
                pattern,
                cond,
                time,
            };
            (StmtKind::WaitEvent(wait), d)
        } else {
            self.eat_word("for");
            if self.is("}") || self.token().fresh {
                return self.error(
                    Diag::new(from, "`wait` must say for what")
                        .hint("Write a time, such as `wait 2.days`, or an event, such as `wait Message(m) for 2.days`"),
                );
            }
            let time = self.expr()?;
            let d = time.depth;
            (StmtKind::Wait(time), d)
        };
        let span = from.to(self.last_span());
        Ok((Stmt { kind, span }, depth))
    }
}
