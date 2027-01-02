//! Functions, types, parts and imports.

use super::{Parser, Res};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{Piece, Tok};

impl Parser {
    pub(super) fn import(&mut self) -> Res<(String, Span)> {
        self.next();
        let span = self.span();
        let path = match &self.token().tok {
            Tok::Text(pieces) => match pieces.as_slice() {
                [Piece::Plain(p)] => p.clone(),
                _ => {
                    return self.error(Diag::new(span, "The path of an import must be fixed text"));
                }
            },
            _ => return self.unexpected("the path of a file, such as `\"people.kr\"`"),
        };
        self.next();
        Ok((path, span))
    }

    pub(super) fn fun(&mut self) -> Res<Fun> {
        self.next();
        let name = self.name("a name for the function")?;
        self.need("(")?;
        let params = self.fields(")", false)?;
        self.need(")")?;
        let gives = if self.eat("->") {
            Some(self.type_name()?)
        } else {
            None
        };
        let body = self.block()?;
        Ok(Fun {
            name,
            params,
            gives,
            body,
        })
    }

    /// `a: Int, b: Text = "x"`, up to `end`. A new line can stand for the comma. With `texts`,
    /// each can end with a text for the AI that fills it in.
    pub(super) fn fields(&mut self, end: &str, texts: bool) -> Res<Vec<Field>> {
        let mut fields = Vec::new();
        while !self.is(end) && (!self.is_word("fn") || self.ahead_is(1, ":")) {
            let name = self.name("a name")?;
            if !self.is(":") {
                return self.error(
                    Diag::new(name.span, format!("`{}` has no type", name.text))
                        .hint(format!("Write `{}: Text`, for example", name.text)),
                );
            }
            self.next();
            let ty = self.type_name()?;
            let default = match self.eat("=") {
                true => Some(self.expr()?),
                false => None,
            };
            let what = match self.token().tok {
                Tok::Text(_) if texts => Some(self.fixed("What a field means")?.0),
                _ => None,
            };
            fields.push(Field {
                name,
                ty,
                default,
                what,
            });
            if !self.eat(",") && !self.token().fresh {
                break;
            }
        }
        Ok(fields)
    }

    pub(super) fn type_decl(&mut self) -> Res<TypeDecl> {
        self.next();
        let name = self.name("a name for the type")?;
        if self.eat("=") {
            self.eat("|");
            let mut all = Vec::new();
            loop {
                let variant = self.name("the name of a variant")?;
                let mut fields = Vec::new();
                if self.is("(") && !self.token().fresh {
                    self.next();
                    fields = self.fields(")", true)?;
                    self.need(")")?;
                }
                all.push((variant, fields));
                if !self.eat("|") {
                    break;
                }
            }
            return Ok(TypeDecl {
                name,
                kind: TypeKind::Variants(all),
            });
        }
        self.need("{")?;
        let fields = self.fields("}", true)?;
        let mut fns = Vec::new();
        while self.is_word("fn") {
            fns.push(self.fun()?);
        }
        self.need("}")?;
        Ok(TypeDecl {
            name,
            kind: TypeKind::Record(fields, fns),
        })
    }

    pub(super) fn part(&mut self) -> Res<Part> {
        self.next();
        let name = self.name("a name for the part")?;
        let mut key = None;
        if self.eat("(") && !self.eat(")") {
            let n = self.name("the key of the agent, such as `person: Person`")?;
            self.need(":")?;
            key = Some((n, self.type_name()?));
            self.need(")")?;
        }
        self.need("{")?;
        let mut parts = Vec::new();
        let items = self.items(&mut parts);
        if let Some(inner) = parts.first() {
            return self.error(
                Diag::new(inner.span, "A part cannot be made of other parts")
                    .hint("Name all parts in the `parts` line of the agent"),
            );
        }
        Ok(Part { name, key, items })
    }
}
