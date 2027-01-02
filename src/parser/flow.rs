//! Statements that steer: `while`, `if let`, `try`, `fail`, and assignments.

use super::expr::too_deep;
use super::{MAX_DEPTH, NEST, NEXT_IF, Parser, Res};
use crate::ast::*;
use crate::diag::{Diag, Span};

type Found = Res<(Stmt, usize)>;

impl Parser {
    fn stmt_of(&mut self, kind: StmtKind, from: Span, depth: usize) -> Found {
        let span = from.to(self.last_span());
        if depth > MAX_DEPTH {
            return self.error(too_deep(span));
        }
        Ok((Stmt { kind, span }, depth))
    }

    pub(super) fn flow(&mut self, word: &str, span: Span) -> Found {
        self.next();
        match word {
            "while" => {
                let cond = self.expr()?;
                let body = self.block()?;
                let d = cond.depth.max(body.depth) + NEST;
                self.stmt_of(StmtKind::While { cond, body }, span, d)
            }
            "break" => self.stmt_of(StmtKind::Break, span, 0),
            "continue" => self.stmt_of(StmtKind::Continue, span, 0),
            "fail" => {
                if self.is("}") || self.token().fresh {
                    return self.error(
                        Diag::new(span, "`fail` must say why")
                            .hint("Write a text after it, such as `fail \"The cart is empty\"`"),
                    );
                }
                let why = self.expr()?;
                if self.is_word("ask") && !self.token().fresh {
                    self.next();
                    let who = self.expr()?;
                    let d = why.depth.max(who.depth);
                    return self.stmt_of(StmtKind::FailAsk(why, who), span, d);
                }
                let d = why.depth;
                self.stmt_of(StmtKind::Fail(why), span, d)
            }
            _ => {
                let body = self.block()?;
                if !self.eat_word("except") {
                    let span = self.span();
                    return self
                        .error(Diag::new(span, "A `try` needs an `except` after it").hint(
                            "Write `try { ... } except e { ... }`. `e.why` says what failed",
                        ));
                }
                let name = match self.is("{") {
                    true => None,
                    false => Some(self.name("a name for the failure")?).filter(|n| n.text != "_"),
                };
                let except = self.block()?;
                let d = body.depth.max(except.depth) + NEST;
                self.stmt_of(StmtKind::Try { body, name, except }, span, d)
            }
        }
    }

    /// What follows `if`, from `let` on.
    pub(super) fn if_let(&mut self, span: Span) -> Found {
        self.next();
        let pattern = self.pattern()?;
        self.need("=")?;
        let value = self.expr()?;
        let then = self.block()?;
        let other = self.other()?;
        let d = value.depth.max(then.depth);
        let d = d.max(other.as_ref().map_or(0, |b| b.depth)) + NEST;
        let kind = StmtKind::IfLet {
            pattern,
            value,
            then,
            other,
        };
        self.stmt_of(kind, span, d)
    }

    pub(super) fn other(&mut self) -> Res<Option<Block>> {
        if !self.eat_word("else") {
            return Ok(None);
        }
        if !self.is_word("if") {
            return self.block().map(Some);
        }
        let (inner, d) = self.deeper_by(NEXT_IF, |p| p.stmt())?;
        // The `if` around it adds `NEST` again, so each further `else if` costs `NEXT_IF`.
        Ok(Some(Block {
            stmts: vec![inner],
            depth: d + NEXT_IF - NEST,
        }))
    }

    /// Takes the `=` or `+=` of an assignment, if there is one.
    pub(super) fn assigns(&mut self) -> Option<Option<BinOp>> {
        const ALL: [(&str, Option<BinOp>); 5] = [
            ("=", None),
            ("+=", Some(BinOp::Add)),
            ("-=", Some(BinOp::Sub)),
            ("*=", Some(BinOp::Mul)),
            ("/=", Some(BinOp::Div)),
        ];
        let found = ALL.iter().find(|(s, _)| self.is(s))?;
        self.next();
        Some(found.1)
    }

    pub(super) fn assign(&mut self, target: Expr, op: Option<BinOp>, span: Span) -> Found {
        let value = self.expr()?;
        let d = value.depth.max(target.depth);
        let mut path = Vec::new();
        let mut at = target;
        let name = loop {
            match at.kind {
                ExprKind::Name(text) => {
                    break Name {
                        text,
                        span: at.span,
                    };
                }
                ExprKind::Field(of, name) => {
                    path.push(Step::Field(name));
                    at = *of;
                }
                ExprKind::Index(of, index) => {
                    path.push(Step::Index(*index));
                    at = *of;
                }
                _ => {
                    return self.error(
                        Diag::new(at.span, "Nothing can be assigned to this")
                            .hint("Assign to a `var`, a field of it, or an item in it"),
                    );
                }
            }
        };
        path.reverse();
        let kind = StmtKind::Assign {
            name,
            path,
            op,
            value,
        };
        self.stmt_of(kind, span, d)
    }
}
