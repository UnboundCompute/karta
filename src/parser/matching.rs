//! `match` and its patterns.

use super::{NEST, Parser, Res};
use crate::ast::*;
use crate::diag::Diag;
use crate::lexer::{Piece, Tok};

impl Parser {
    pub(super) fn match_expr(&mut self) -> Res<Expr> {
        let span = self.span();
        self.next();
        let subject = self.expr()?;
        self.need("{")?;
        let mut depth = subject.depth;
        let mut arms = Vec::new();
        while !self.is("}") && !self.at_end() {
            let start = self.span();
            let mut patterns = vec![self.pattern()?];
            while self.eat_word("or") {
                patterns.push(self.pattern()?);
            }
            let guard = self.condition()?;
            let span = start.to(self.last_span());
            self.need("=>")?;
            let body = if self.is("{") {
                ArmBody::Block(self.block()?)
            } else if self.leaves() {
                let (stmt, depth) = self.stmt()?;
                ArmBody::Block(Block {
                    stmts: vec![stmt],
                    depth: depth + NEST,
                })
            } else {
                let e = self.expr()?;
                if self.is_word("later") && !self.token().fresh {
                    return self.unexpected("the end of this line");
                }
                ArmBody::Expr(e)
            };
            depth = depth
                .max(match &body {
                    ArmBody::Block(b) => b.depth,
                    ArmBody::Expr(e) => e.depth,
                })
                .max(guard.as_ref().map_or(0, |g| g.depth));
            arms.push(Arm {
                patterns,
                guard,
                body,
                span,
            });
            self.eat(",");
        }
        self.need("}")?;
        self.make(
            ExprKind::Match(Box::new(subject), arms),
            span.to(self.last_span()),
            depth,
        )
    }

    /// If what comes next goes somewhere else, and so gives no value.
    fn leaves(&self) -> bool {
        matches!(
            self.word(),
            Some("return" | "fail" | "break" | "continue" | "handled")
        )
    }

    pub(super) fn pattern(&mut self) -> Res<Pattern> {
        self.deeper(|p| {
            let span = p.span();
            match p.token().tok.clone() {
                Tok::Int(n) => {
                    p.next();
                    Ok(Pattern::Int(n, span))
                }
                Tok::Text(pieces) => {
                    let text = match pieces.as_slice() {
                        [] => String::new(),
                        [Piece::Plain(s)] => s.clone(),
                        _ => {
                            return p.error(
                                Diag::new(span, "A pattern can only hold fixed text")
                                    .hint("Bind a name and compare it after `if`"),
                            );
                        }
                    };
                    p.next();
                    Ok(Pattern::Text(text, span))
                }
                Tok::Word(w) if w == "_" => {
                    p.next();
                    Ok(Pattern::Any)
                }
                Tok::Word(w) if w == "true" || w == "false" => {
                    p.next();
                    Ok(Pattern::Bool(w == "true", span))
                }
                Tok::Word(w) => {
                    p.next();
                    let name = Name { text: w, span };
                    if !name.text.starts_with(|c: char| c.is_ascii_uppercase()) {
                        return Ok(Pattern::Bind(name));
                    }
                    let mut inner = Vec::new();
                    if p.eat("(") {
                        inner.push(p.pattern()?);
                        while p.eat(",") && !p.is(")") {
                            inner.push(p.pattern()?);
                        }
                        p.need(")")?;
                    }
                    Ok(Pattern::Variant(name, inner))
                }
                _ => p.unexpected("a pattern, such as `Done(r)` or `_`"),
            }
        })
    }
}
