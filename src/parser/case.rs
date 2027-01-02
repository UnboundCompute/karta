//! Cases, their steps, and what asks a person.

use super::expr::too_deep;
use super::words::reserved;
use super::{MAX_DEPTH, NEST, Parser, Res};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{Piece, Tok};

impl Parser {
    /// What follows `case`.
    pub(super) fn case(&mut self, span: Span) -> Res<Case> {
        let how = self.case_kind()?;
        let pattern = match how {
            CaseKind::Event => self.event_pattern()?,
            // The message has this name in every case that is about messages.
            _ => EventPattern {
                event: Name {
                    text: "Message".into(),
                    span,
                },
                bind: Some(Name {
                    text: "message".into(),
                    span,
                }),
            },
        };
        let who = match how {
            CaseKind::Event => None,
            _ if self.eat_word("for") => Some(self.head(Self::expr)?),
            _ => None,
        };
        let details = match how {
            CaseKind::Event => Vec::new(),
            _ => self.details(&how)?,
        };
        let cond = match how {
            CaseKind::Event => self.condition()?,
            _ => self.head(Self::condition)?,
        };
        if cond.is_some() && self.is("(") && self.at_details() {
            let at = self.span();
            return self.error(
                Diag::new(at, "The details of a case stand before its `if`")
                    .hint("Write `case \"...\" for WHO (day: Time) if COND { ... }`"),
            );
        }
        let span = span.to(self.last_span());
        // A case about events is over at once, and has nothing to clean up.
        let (body, cleanup) = match how {
            CaseKind::Event => (self.block()?, None),
            _ => self.work_block()?,
        };
        Ok(Case {
            how,
            pattern,
            who,
            details,
            cond,
            body,
            cleanup,
            whole: span.to(self.last_span()),
            span,
        })
    }

    fn case_kind(&mut self) -> Res<CaseKind> {
        if matches!(self.token().tok, Tok::Text(_)) {
            let (text, _) = self.fixed("What a case is about")?;
            return Ok(CaseKind::Meaning(text));
        }
        if self.is_word("exact") && matches!(self.ahead(1).tok, Tok::Text(_)) {
            self.next();
            let mut words = vec![self.fixed("What a message must say")?];
            while self.eat(",") {
                words.push(self.fixed("What a message must say")?);
            }
            return Ok(CaseKind::Exact(words));
        }
        Ok(match self.is_word("if") || self.is_word("for") {
            true => CaseKind::If,
            false => CaseKind::Event,
        })
    }

    /// A text without values in it.
    pub(super) fn fixed(&mut self, what: &str) -> Res<(String, Span)> {
        let span = self.span();
        let text = match &self.token().tok {
            Tok::Text(pieces) => match pieces.as_slice() {
                [Piece::Plain(p)] if !p.trim().is_empty() => Some(p.clone()),
                _ => None,
            },
            _ => None,
        };
        let Some(text) = text else {
            return self.error(
                Diag::new(span, format!("{what} must be a fixed text"))
                    .hint("Write it in quotes, without values in `{}`"),
            );
        };
        self.next();
        Ok((text, span))
    }

    /// `step NAME ...` and `transaction off`. `None` if this line is something else, since
    /// these words can also be names.
    pub(super) fn case_stmt(&mut self, word: &str, span: Span) -> Option<Res<(Stmt, usize)>> {
        if let Some(found) = self.flow_stmt(word, span) {
            return Some(found);
        }
        let (next, fresh) = match &self.ahead(1).tok {
            Tok::Word(w) => (w.clone(), self.ahead(1).fresh),
            _ => return None,
        };
        match word {
            _ if fresh => None,
            "step" if !reserved(&next) => {
                self.next();
                Some(self.step(span))
            }
            "step"
                if self.ahead_is(2, "=")
                    || self.ahead_is(2, "{")
                    || matches!(&self.ahead(2).tok, Tok::Word(w) if w == "if") =>
            {
                self.next();
                let at = self.span();
                Some(
                    self.error(
                        Diag::new(at, format!("A step cannot be called `{next}`"))
                            .hint("This is a word of the language. Take another name"),
                    ),
                )
            }
            "unique" => {
                self.next();
                Some(self.names("a detail").map(|names| {
                    let span = span.to(self.last_span());
                    let kind = StmtKind::Unique(names);
                    (Stmt { kind, span }, 0)
                }))
            }
            "tool" if self.ahead_is(2, "(") => Some(self.inner_tool(span)),
            "transaction" if next == "off" => {
                self.next();
                self.next();
                let span = span.to(self.last_span());
                let kind = StmtKind::TransactionOff;
                Some(Ok((Stmt { kind, span }, 0)))
            }
            "cancel" if next == "off" => {
                self.next();
                self.next();
                let span = span.to(self.last_span());
                let kind = StmtKind::CancelOff;
                Some(Ok((Stmt { kind, span }, 0)))
            }
            _ => None,
        }
    }

    fn step(&mut self, span: Span) -> Res<(Stmt, usize)> {
        let name = self.name("a name for the step")?;
        let mut step = StepDecl {
            name,
            cond: None,
            does: StepDoes::Block(Block::default()),
            other: None,
            except: None,
            head: span,
        };
        let mut d;
        let ty = match self.eat(":") {
            true => Some(self.type_name()?),
            false => None,
        };
        if ty.is_some() || self.is("=") {
            self.need("=")?;
            let value = self.expr()?;
            d = value.depth;
            step.does = self.found(ty, value, &mut d)?;
            step.head = span.to(self.last_span());
        } else {
            step.cond = self.condition()?;
            step.head = span.to(self.last_span());
            let body = self.block()?;
            d = step.cond.as_ref().map_or(0, |c| c.depth).max(body.depth);
            step.does = StepDoes::Block(body);
            step.other = self.other()?;
            d = d.max(step.other.as_ref().map_or(0, |b| b.depth));
        }
        if self.eat_word("except") {
            let name = match self.is("{") {
                true => None,
                false => Some(self.name("a name for the failure")?).filter(|n| n.text != "_"),
            };
            let block = self.block()?;
            d = d.max(block.depth);
            step.except = Some((name, block));
        }
        let span = span.to(self.last_span());
        if d + NEST > MAX_DEPTH {
            return self.error(too_deep(span));
        }
        let kind = StmtKind::Step(Box::new(step));
        Ok((Stmt { kind, span }, d + NEST))
    }

    /// `ask<T>(...)` and `any of GROUP`. `None` if the word is a name here.
    pub(super) fn asks(&mut self, span: Span) -> Option<Res<Expr>> {
        match self.word()? {
            "ask" if self.ahead_is(1, "<") => {
                let upper = |w: &str| w.starts_with(|c: char| c.is_uppercase());
                if !matches!(&self.ahead(2).tok, Tok::Word(w) if upper(w)) {
                    return None;
                }
                self.next();
                self.next();
                Some(self.ask(span))
            }
            "any" if matches!(&self.ahead(1).tok, Tok::Word(w) if w == "of") => {
                self.next();
                self.next();
                Some(self.expr().and_then(|of| {
                    let d = of.depth;
                    let span = span.to(self.last_span());
                    self.make(ExprKind::AnyOf(Box::new(of)), span, d)
                }))
            }
            _ => None,
        }
    }

    fn ask(&mut self, span: Span) -> Res<Expr> {
        let ty = self.type_name()?;
        self.need(">")?;
        let args = self.args()?;
        let d = args.iter().map(|a| a.value.depth).max().unwrap_or(0);
        self.make(ExprKind::Ask(ty, args), span.to(self.last_span()), d)
    }
}
