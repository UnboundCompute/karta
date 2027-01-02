//! Lines of a case that are about the whole case, or that tell the AI what to do.

use super::expr::too_deep;
use super::{MAX_DEPTH, NEST, Parser, Res};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::Tok;

impl Parser {
    /// `remember TIME`, `remind TIME, TIME "text"` and a case inside a case. `None` if this
    /// line is something else, since these words can also be names.
    pub(super) fn flow_stmt(&mut self, word: &str, span: Span) -> Option<Res<(Stmt, usize)>> {
        let next = self.ahead(1);
        let value = !next.fresh && matches!(next.tok, Tok::Word(_) | Tok::Int(_) | Tok::Decimal(_));
        let case = !next.fresh && matches!(next.tok, Tok::Word(_) | Tok::Text(_));
        match word {
            "remember" if value => {
                self.next();
                Some(self.expr().map(|e| {
                    let (d, span) = (e.depth, span.to(self.last_span()));
                    let kind = StmtKind::Remember(e);
                    (Stmt { kind, span }, d)
                }))
            }
            "remind" if value => {
                self.next();
                Some(self.remind(span))
            }
            "case" if case => {
                self.next();
                Some(self.inner(span))
            }
            _ => None,
        }
    }

    fn remind(&mut self, span: Span) -> Res<(Stmt, usize)> {
        let mut times = vec![self.expr()?];
        while self.eat(",") {
            times.push(self.expr()?);
        }
        let text = match &self.token().tok {
            Tok::Text(_) if !self.token().fresh => Some(self.expr()?),
            _ => None,
        };
        let all = times.iter().chain(&text);
        let d = all.map(|e| e.depth).max().unwrap_or(0);
        let span = span.to(self.last_span());
        let kind = StmtKind::Remind(times, text);
        Ok((Stmt { kind, span }, d))
    }

    fn inner(&mut self, span: Span) -> Res<(Stmt, usize)> {
        let case = self.case(span)?;
        if matches!(case.how, CaseKind::Event) {
            return self.error(
                Diag::new(case.span, "A case inside a case is about a message")
                    .hint("Write `case \"what they want\" { ... }`, `case exact \"...\"` or `case if ...`"),
            );
        }
        let d = case.body.depth + NEST;
        let span = span.to(self.last_span());
        if d > MAX_DEPTH {
            return self.error(too_deep(span));
        }
        let kind = StmtKind::Inner(Box::new(case));
        Ok((Stmt { kind, span }, d))
    }

    /// A line that is only a text, and what may follow it.
    pub(super) fn instruct(&mut self, text: Expr, span: Span) -> Res<(Stmt, usize)> {
        let mut all = Instruct {
            text,
            tools: None,
            until: None,
        };
        if self.goes_on("tools") {
            all.tools = Some(self.expr()?);
        }
        if self.goes_on("until") {
            all.until = Some(self.expr()?);
        }
        let parts = [Some(&all.text), all.tools.as_ref(), all.until.as_ref()];
        let d = parts.into_iter().flatten().map(|e| e.depth).max();
        let span = span.to(self.last_span());
        let kind = StmtKind::Instruct(Box::new(all));
        Ok((Stmt { kind, span }, d.unwrap_or(0) + 1))
    }

    /// Takes the word, if it is not a name that the next line begins with.
    pub(super) fn goes_on(&mut self, word: &str) -> bool {
        let name = ["=", ".", "("].iter().any(|s| self.ahead_is(1, s));
        !(self.token().fresh && name) && self.eat_word(word)
    }
}
