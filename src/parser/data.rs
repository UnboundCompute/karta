//! Reads `data`: the short form on one line, and the form with a line for each field.

use super::{Parser, Res};
use crate::ast::*;
use crate::diag::Diag;
use crate::lexer::{Piece, Tok};

impl Parser {
    pub(super) fn data(&mut self) -> Res<Data> {
        self.next();
        let mut d = Data {
            name: self.name("a name for the data")?,
            ..Data::default()
        };
        if self.is_word("in") {
            d.outside = Some(self.outside()?);
        }
        if self.eat("{") {
            while !self.is("}") {
                self.data_line(&mut d)?;
                self.eat(",");
            }
            self.need("}")?;
            return Ok(d);
        }
        self.need("(")?;
        d.short = true;
        while !self.is(")") {
            let field = self.field()?;
            d.fields.push(field);
            if !self.eat(",") {
                break;
            }
        }
        self.need(")")?;
        while ["unique", "seen", "writer", "keep"]
            .iter()
            .any(|w| self.is_word(w))
            && !self.ahead_word(1, "history")
        {
            self.data_rule(&mut d)?;
        }
        Ok(d)
    }

    fn ahead_word(&self, n: usize, word: &str) -> bool {
        matches!(&self.ahead(n).tok, Tok::Word(w) if w == word)
    }

    fn data_line(&mut self, d: &mut Data) -> Res<()> {
        // A field may have any name, also `keep`.
        if self.ahead_is(1, ":") {
            let field = self.field()?;
            d.fields.push(field);
            return Ok(());
        }
        if self.eat_word("fn") {
            let f = self.data_fn()?;
            d.fns.push(f);
            return Ok(());
        }
        self.data_rule(d)
    }

    fn data_rule(&mut self, d: &mut Data) -> Res<()> {
        let span = self.span();
        if self.eat_word("unique") {
            let names = self.names("a field")?;
            d.unique.push(names);
        } else if self.eat_word("seen") {
            self.need_word("by")?;
            let items = d.seen.get_or_insert_default();
            loop {
                let name = match self.is_word("if") {
                    true => None,
                    false => Some(self.name("a field, a group, `all` or `if`")?),
                };
                let cond = self.condition()?;
                items.push(SeenItem { name, cond });
                if !self.eat(",") {
                    break;
                }
            }
        } else if self.eat_word("writer") {
            let names = self.names("the agent that may write this data")?;
            d.writers.extend(names);
        } else if self.eat_word("keep") {
            if !self.eat_word("forever") {
                d.keep = Some(self.time()?);
            }
        } else {
            return self.error(
                Diag::new(span, format!("{} does not belong here", self.shown()))
                    .hint("Write a field such as `count: Int`, or `unique`, `seen by`, `writer`, `keep` or `fn`"),
            );
        }
        Ok(())
    }

    fn names(&mut self, what: &str) -> Res<Vec<Name>> {
        let mut names = vec![self.name(what)?];
        while self.eat(",") {
            names.push(self.name(what)?);
        }
        Ok(names)
    }

    fn field(&mut self) -> Res<Field> {
        let name = self.name("the name of a field")?;
        self.need(":")?;
        let private = self.is_word("private") && matches!(self.ahead(1).tok, Tok::Word(_));
        if private {
            self.next();
        }
        let ty = self.type_name()?;
        let key = self.eat_word("key");
        let mut field = Field {
            name,
            ty,
            key,
            private,
            default: None,
            was: None,
        };
        loop {
            if field.was.is_none() && self.is_word("was") && !self.ahead_is(1, ":") {
                self.next();
                field.was = Some(self.name("the name this field had")?);
            } else if field.default.is_none() && self.eat("=") {
                field.default = Some(self.expr()?);
            } else {
                return Ok(field);
            }
        }
    }

    /// `in db("DATABASE_URL", table: "orders")`.
    fn outside(&mut self) -> Res<OutsideDecl> {
        let span = self.span();
        self.next();
        self.need_word("db")?;
        self.need("(")?;
        let address = self.plain_text("the name of the environment variable with the address")?;
        let mut settings = Vec::new();
        while self.eat(",") && !self.is(")") {
            let name = self.name("`table` or `id`")?;
            self.need(":")?;
            let value = self.plain_text("a name in quotes")?;
            settings.push((name, value));
        }
        self.need(")")?;
        Ok(OutsideDecl {
            span: span.to(self.last_span()),
            address,
            settings,
        })
    }

    fn plain_text(&mut self, what: &str) -> Res<String> {
        if let Tok::Text(pieces) = &self.token().tok
            && let [Piece::Plain(text)] = pieces.as_slice()
        {
            let text = text.clone();
            self.next();
            return Ok(text);
        }
        self.unexpected(what)
    }

    /// The part of a function after the word `fn`.
    fn data_fn(&mut self) -> Res<DataFn> {
        let name = self.name("the name of the function")?;
        self.need("(")?;
        let mut params = Vec::new();
        while !self.is(")") {
            let n = self.name("the name of an input")?;
            self.need(":")?;
            let ty = self.type_name()?;
            let default = match self.eat("=") {
                true => Some(self.expr()?),
                false => None,
            };
            params.push((n, ty, default));
            if !self.eat(",") {
                break;
            }
        }
        self.need(")")?;
        let gives = match self.eat("->") {
            true => Some(self.type_name()?),
            false => None,
        };
        let body = self.block()?;
        Ok(DataFn {
            name,
            params,
            gives,
            body,
        })
    }
}
