//! Expressions, with texts and the values inside them.

use super::words::{reserved, soft, unsupported};
use super::{LINK, MAX_DEPTH, NEST, Parser, Res, TERM};
use crate::ast::{self, *};
use crate::diag::{Diag, Span};
use crate::lexer::{Piece, Tok, Token};

impl Parser {
    pub(super) fn make(&mut self, kind: ExprKind, span: Span, inner: usize) -> Res<Expr> {
        self.link(kind, span, inner, NEST)
    }

    /// One more link of a chain, which counts less than nesting.
    fn link(&mut self, kind: ExprKind, span: Span, inner: usize, cost: usize) -> Res<Expr> {
        let depth = inner + cost;
        if depth > MAX_DEPTH {
            return self.error(too_deep(span));
        }
        Ok(Expr { kind, span, depth })
    }

    pub(super) fn expr(&mut self) -> Res<Expr> {
        self.binary(1)
    }

    fn binary(&mut self, min: u8) -> Res<Expr> {
        self.deeper(|p| {
            let mut left = p.unary()?;
            loop {
                let (op, level) = match &p.token().tok {
                    Tok::Word(w) => match w.as_str() {
                        "or" => (BinOp::Or, 1),
                        "and" => (BinOp::And, 2),
                        "in" => (BinOp::In, 4),
                        "is" => {
                            let span = p.span();
                            return p.error(
                                Diag::new(
                                    span,
                                    "`is` tests the answer of a judge, and judges are not supported yet",
                                )
                                .hint("Use `==` to compare, or `text.is(\"...\")` to ignore case"),
                            );
                        }
                        _ => break,
                    },
                    Tok::Sym(s) => match *s {
                        "==" => (BinOp::Eq, 4),
                        "!=" => (BinOp::Ne, 4),
                        "<" => (BinOp::Lt, 4),
                        "<=" => (BinOp::Le, 4),
                        ">" => (BinOp::Gt, 4),
                        ">=" => (BinOp::Ge, 4),
                        "+" => (BinOp::Add, 5),
                        "-" => (BinOp::Sub, 5),
                        "*" => (BinOp::Mul, 6),
                        "/" => (BinOp::Div, 6),
                        "%" => (BinOp::Rem, 6),
                        _ => break,
                    },
                    _ => break,
                };
                if level < min {
                    break;
                }
                p.next();
                let right = p.binary(level + 1)?;
                let span = left.span.to(right.span);
                let inner = left.depth.max(right.depth);
                let chained = level == 4
                    && matches!(&p.token().tok, Tok::Sym("==" | "!=" | "<" | "<=" | ">" | ">="));
                if chained {
                    let span = p.span();
                    return p.error(
                        Diag::new(span, "Comparisons cannot be chained")
                            .hint("Join two comparisons with `and`"),
                    );
                }
                let kind = ExprKind::Bin(op, Box::new(left), Box::new(right));
                left = p.link(kind, span, inner, TERM)?;
            }
            Ok(left)
        })
    }

    fn unary(&mut self) -> Res<Expr> {
        let span = self.span();
        if self.eat_word("not") {
            // `not a == b` means `not (a == b)`.
            let e = self.binary(4)?;
            let (s, d) = (span.to(e.span), e.depth);
            return self.make(ExprKind::Not(Box::new(e)), s, d);
        }
        if self.eat("-") {
            let e = self.deeper(|p| p.unary())?;
            let (s, d) = (span.to(e.span), e.depth);
            return self.make(ExprKind::Neg(Box::new(e)), s, d);
        }
        let mut e = self.primary()?;
        loop {
            // An opening bracket on a new line starts something new.
            let fresh = self.token().fresh;
            if self.eat(".") {
                let n = self.name("the name of a field")?;
                let number = matches!(e.kind, ExprKind::Int(_) | ExprKind::Decimal(_));
                if n.text == "usd" && number {
                    return self.error(Diag::new(n.span, "Money is not supported yet"));
                }
                let (s, d) = (e.span.to(n.span), e.depth);
                e = self.link(ExprKind::Field(Box::new(e), n), s, d, LINK)?;
            } else if self.is("(") && !fresh && !(self.heads && self.at_details()) {
                let args = self.args()?;
                let d = args.iter().map(|a| a.value.depth).max().unwrap_or(0);
                let (s, d) = (e.span.to(self.last_span()), d.max(e.depth));
                e = self.link(ExprKind::Call(Box::new(e), args), s, d, LINK)?;
            } else if self.eat("?") {
                let (s, d) = (e.span.to(self.last_span()), e.depth);
                e = self.link(ExprKind::Try(Box::new(e)), s, d, LINK)?;
            } else if self.is("[") && !fresh {
                self.next();
                let at = self.expr()?;
                self.need("]")?;
                let (s, d) = (e.span.to(self.last_span()), e.depth.max(at.depth));
                e = self.link(ExprKind::Index(Box::new(e), Box::new(at)), s, d, LINK)?;
            } else {
                return Ok(e);
            }
        }
    }

    pub(super) fn args(&mut self) -> Res<Vec<Arg>> {
        self.need("(")?;
        let mut args = Vec::new();
        while !self.is(")") {
            let name = if matches!(self.token().tok, Tok::Word(_)) && self.ahead_is(1, ":") {
                let n = self.name("a name")?;
                self.next();
                Some(n)
            } else {
                None
            };
            let value = if matches!(self.token().tok, Tok::Word(_)) && self.ahead_is(1, "=>") {
                let n = self.name("a name")?;
                self.next();
                let body = self.expr()?;
                let (s, d) = (n.span.to(body.span), body.depth);
                self.make(ExprKind::Lambda(n, Box::new(body)), s, d)?
            } else {
                self.expr()?
            };
            args.push(Arg { name, value });
            if !self.eat(",") {
                break;
            }
        }
        self.need(")")?;
        Ok(args)
    }

    fn primary(&mut self) -> Res<Expr> {
        let span = self.span();
        if let Some(found) = self.asks(span) {
            return found;
        }
        match self.token().tok.clone() {
            Tok::Int(n) => {
                self.next();
                self.make(ExprKind::Int(n), span, 0)
            }
            Tok::Decimal(n) => {
                self.next();
                self.make(ExprKind::Decimal(n), span, 0)
            }
            Tok::Text(pieces) => {
                self.next();
                let (parts, depth) = self.text_parts(pieces, span)?;
                self.make(ExprKind::Text(parts), span, depth)
            }
            Tok::Sym("(") => {
                self.next();
                let mut e = self.expr()?;
                if self.is(",") {
                    let span = self.span();
                    return self.error(
                        Diag::new(span, "Pairs in brackets are not supported yet")
                            .hint("Use a record, such as `{ ok: true, log: text }`"),
                    );
                }
                self.need(")")?;
                e.span = span.to(self.last_span());
                Ok(e)
            }
            Tok::Sym("[") => {
                self.next();
                let mut items = Vec::new();
                while !self.is("]") {
                    items.push(self.expr()?);
                    if !self.eat(",") {
                        break;
                    }
                }
                self.need("]")?;
                let d = items.iter().map(|e| e.depth).max().unwrap_or(0);
                self.make(ExprKind::List(items), span.to(self.last_span()), d)
            }
            // `{ name: 1 }` is a record, `{ "a": 1 }` and `{}` are maps.
            Tok::Sym("{") if !matches!(self.ahead(1).tok, Tok::Word(_)) => self.map(),
            Tok::Sym("{") => {
                self.next();
                let mut fields = Vec::new();
                while !self.is("}") {
                    let n = self.name("the name of a field")?;
                    self.need(":")?;
                    fields.push((n, self.expr()?));
                    if !self.eat(",") {
                        break;
                    }
                }
                self.need("}")?;
                let d = fields.iter().map(|(_, e)| e.depth).max().unwrap_or(0);
                self.make(ExprKind::Record(fields), span.to(self.last_span()), d)
            }
            Tok::Word(w) => match w.as_str() {
                "true" | "false" => {
                    self.next();
                    self.make(ExprKind::Bool(w == "true"), span, 0)
                }
                "think" => {
                    self.next();
                    if !self.is("<") {
                        let span = self.span();
                        return self.error(
                            Diag::new(span, "`think` must say what type of answer it wants")
                                .hint("Write `think<Text>(...)`"),
                        );
                    }
                    self.next();
                    let ty = self.type_name()?;
                    self.need(">")?;
                    let args = self.args()?;
                    let d = args.iter().map(|a| a.value.depth).max().unwrap_or(0);
                    self.make(ExprKind::Think(ty, args), span.to(self.last_span()), d)
                }
                "match" => self.match_expr(),
                "ask" if self.asks_agent() => self.ask_agent(),
                "parallel" => self.parallel(),
                "wait" => self.error(Diag::new(span, "`wait` gives no value").hint(
                    "Write it on a line of its own. After `wait Message(m)`, `m` is the message",
                )),
                "file" if self.ahead_is(1, "(") => self.error(Diag::new(
                    span,
                    "Prompt files are only supported in `role file(...)` for now",
                )),
                "if" => {
                    let (stmt, d) = self.stmt()?;
                    let span = stmt.span;
                    self.make(ExprKind::If(Box::new(stmt)), span, d)
                }
                w if reserved(w) && !matches!(w, "Context" | "Some" | "None") => {
                    self.unexpected("a value")
                }
                w if self.begins(w) => self.unexpected("a value"),
                _ => {
                    self.next();
                    self.make(ExprKind::Name(w), span, 0)
                }
            },
            _ => self.unexpected("a value"),
        }
    }

    /// If this word is no name of the program, and begins something that gives no value.
    fn begins(&self, word: &str) -> bool {
        let next = self.ahead(1);
        let more = match next.tok {
            Tok::Word(_) | Tok::Int(_) | Tok::Decimal(_) | Tok::Text(_) => true,
            _ => self.ahead_is(1, "{"),
        };
        let known = soft(word) || unsupported(word).is_some();
        known && more && !next.fresh && !self.named.contains(word)
    }

    fn map(&mut self) -> Res<Expr> {
        let span = self.need("{")?;
        let mut items = Vec::new();
        while !self.is("}") {
            let key = self.expr()?;
            self.need(":")?;
            items.push((key, self.expr()?));
            if !self.eat(",") {
                break;
            }
        }
        self.need("}")?;
        let d = items.iter().map(|(k, v)| k.depth.max(v.depth)).max();
        let span = span.to(self.last_span());
        self.make(ExprKind::Map(items), span, d.unwrap_or(0))
    }

    /// `parallel for x in list { ... }`: a list with the result of each branch.
    fn parallel(&mut self) -> Res<Expr> {
        let span = self.span();
        self.next();
        self.need_word("for")?;
        let name = self.name("a name for each item")?;
        self.need_word("in")?;
        let list = self.expr()?;
        let body = self.block()?;
        let d = list.depth.max(body.depth);
        let span = span.to(self.last_span());
        self.make(ExprKind::Parallel(name, Box::new(list), body), span, d)
    }

    fn text_parts(&mut self, pieces: Vec<Piece>, whole: Span) -> Res<(Vec<ast::Piece>, usize)> {
        let mut parts = Vec::new();
        let mut depth = 0;
        for piece in pieces {
            match piece {
                Piece::Plain(s) => parts.push(ast::Piece::Plain(s)),
                Piece::Value(mut tokens) => {
                    let end = tokens
                        .last()
                        .map_or(whole.end.min(self.text_len), |t| t.span.end);
                    if tokens.is_empty() {
                        return self.error(
                            Diag::new(whole, "This text has an empty `{}`")
                                .hint("Write {{ to get a brace in the text"),
                        );
                    }
                    tokens.push(Token {
                        tok: Tok::End,
                        span: Span::new(end, end),
                        fresh: true,
                    });
                    // The value is read in place, then the outer tokens are put back.
                    let outer = std::mem::replace(&mut self.tokens, tokens);
                    let at = std::mem::replace(&mut self.at, 0);
                    let mut value = self.expr();
                    if value.is_ok() && !self.at_end() {
                        value = self.unexpected("`}`");
                    }
                    self.tokens = outer;
                    self.at = at;
                    let value = value?;
                    depth = depth.max(value.depth);
                    parts.push(ast::Piece::Value(value));
                }
            }
        }
        Ok((parts, depth))
    }
}

pub(super) fn too_deep(span: Span) -> Diag {
    Diag::new(span, "This code is nested too deeply").hint("Split it with `let`")
}
