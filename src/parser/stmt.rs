//! Blocks and statements.

use super::expr::too_deep;
use super::words::reserved;
use super::{Failed, MAX_DEPTH, MAX_ERRORS, Parser, Res};
use crate::ast::*;
use crate::diag::Diag;

impl Parser {
    pub(super) fn block(&mut self) -> Res<Block> {
        self.need("{")?;
        self.deeper(|p| {
            let mut block = Block::default();
            while !p.is("}") && !p.at_end() && p.errors.len() < MAX_ERRORS {
                let from = p.at;
                match p.stmt() {
                    Ok((stmt, depth)) => {
                        block.depth = block.depth.max(depth + 1);
                        if block.depth > MAX_DEPTH {
                            return p.error(too_deep(stmt.span));
                        }
                        block.stmts.push(stmt);
                    }
                    Err(Failed) => p.recover(from, None),
                }
            }
            p.need("}")?;
            Ok(block)
        })
    }

    /// Gives the statement and its depth.
    pub(super) fn stmt(&mut self) -> Res<(Stmt, usize)> {
        let span = self.span();
        let done = |p: &Self, kind, depth| {
            Ok((
                Stmt {
                    kind,
                    span: span.to(p.last_span()),
                },
                depth,
            ))
        };
        let Some(word) = self.word().map(str::to_string) else {
            let e = self.expr()?;
            if matches!(e.kind, ExprKind::Text(_)) {
                return self.instruct(e, span);
            }
            let d = e.depth;
            return done(self, StmtKind::Expr(e), d);
        };
        if let Some(found) = self.case_stmt(&word, span) {
            return found;
        }
        match word.as_str() {
            "let" | "var" => {
                self.next();
                let name = self.name("a name")?;
                let ty = match self.eat(":") {
                    true => Some(self.type_name()?),
                    false => None,
                };
                self.need("=")?;
                let value = self.expr()?;
                let d = value.depth;
                let mutable = word == "var";
                done(
                    self,
                    StmtKind::Let {
                        name,
                        ty,
                        mutable,
                        value,
                    },
                    d,
                )
            }
            "if" => {
                self.next();
                if self.is_word("let") {
                    return self.if_let(span);
                }
                let cond = self.expr()?;
                let then = self.block()?;
                let other = self.other()?;
                let d = cond
                    .depth
                    .max(then.depth)
                    .max(other.as_ref().map_or(0, |b| b.depth))
                    + 1;
                if d > MAX_DEPTH {
                    return self.error(too_deep(span));
                }
                done(self, StmtKind::If { cond, then, other }, d)
            }
            "for" => {
                self.next();
                let name = self.name("a name for each item")?;
                self.need_word("in")?;
                let list = self.expr()?;
                let list = if self.eat("..") {
                    let end = self.expr()?;
                    let (s, d) = (list.span.to(end.span), list.depth.max(end.depth));
                    self.make(ExprKind::Range(Box::new(list), Box::new(end)), s, d)?
                } else {
                    list
                };
                let body = self.block()?;
                let d = list.depth.max(body.depth) + 1;
                done(self, StmtKind::For { name, list, body }, d)
            }
            "return" => {
                self.next();
                let value = if self.is("}") || self.token().fresh {
                    None
                } else {
                    Some(self.expr()?)
                };
                let d = value.as_ref().map_or(0, |v| v.depth);
                done(self, StmtKind::Return(value), d)
            }
            "while" | "break" | "continue" | "fail" | "try" => self.flow(&word, span),
            "wait" => {
                self.next();
                if !self.is_word("for") {
                    let span = self.span();
                    return self.error(
                        Diag::new(
                            span,
                            "Waiting for an event or a result is not supported yet",
                        )
                        .hint("Only a plain pause works, such as `wait for 3.seconds`"),
                    );
                }
                self.next();
                let e = self.expr()?;
                if matches!(&e.kind, ExprKind::Call(..)) {
                    return self.error(
                        Diag::new(
                            e.span,
                            "Waiting for an event or a result is not supported yet",
                        )
                        .hint("Only a plain pause works, such as `wait for 3.seconds`"),
                    );
                }
                let d = e.depth;
                done(self, StmtKind::Wait(e), d)
            }
            "cancel" => {
                self.next();
                if self.eat_word("all") {
                    return done(self, StmtKind::CancelAll, 0);
                }
                let named = !self.token().fresh && self.word().is_some_and(|w| !reserved(w));
                if named {
                    let n = self.name("a name")?;
                    if self.is("(") && !self.token().fresh {
                        let span = self.span();
                        return self.error(
                            Diag::new(span, "Cancelling work by its key is not supported yet")
                                .hint("`cancel NAME` stops the work of every key of that name"),
                        );
                    }
                    return done(self, StmtKind::CancelName(n), 0);
                }
                done(self, StmtKind::CancelSelf, 0)
            }
            "handled" => {
                self.next();
                done(self, StmtKind::Handled, 0)
            }
            "do" => {
                self.next();
                let name = self.name("the name of some work")?;
                self.need("(")?;
                let mut args = Vec::new();
                while !self.is(")") {
                    args.push(self.expr()?);
                    if !self.eat(",") {
                        break;
                    }
                }
                self.need(")")?;
                let d = args.iter().map(|a| a.depth).max().unwrap_or(0) + 1;
                done(self, StmtKind::Do { name, args }, d)
            }
            _ => {
                let e = self.expr()?;
                if self.is_word("later") {
                    return self.unexpected("the end of this line");
                }
                if let Some(op) = self.assigns() {
                    return self.assign(e, op, span);
                }
                let d = e.depth;
                done(self, StmtKind::Expr(e), d)
            }
        }
    }
}
