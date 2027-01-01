//! Reads `action`, `event ... from webhook` and `mcp`.

use super::{Parser, Res};
use crate::ast::*;
use crate::diag::Diag;
use crate::lexer::{Piece, Tok};

impl Parser {
    /// `(name: Type, ...)`.
    fn typed_names(&mut self, wanted: &str) -> Res<Vec<(Name, TypeName)>> {
        self.need("(")?;
        let mut out = Vec::new();
        while !self.is(")") {
            let n = self.name(wanted)?;
            self.need(":")?;
            out.push((n, self.type_name()?));
            if !self.eat(",") {
                break;
            }
        }
        self.need(")")?;
        Ok(out)
    }

    /// A text with nothing filled in.
    pub(super) fn plain_text(&mut self, wanted: &str) -> Res<String> {
        let text = match &self.token().tok {
            Tok::Text(pieces) => match pieces.as_slice() {
                [] => String::new(),
                [Piece::Plain(t)] => t.clone(),
                _ => {
                    let span = self.span();
                    return self.error(Diag::new(
                        span,
                        "This text must be written out in full, without `{...}`",
                    ));
                }
            },
            _ => return self.unexpected(wanted),
        };
        self.next();
        Ok(text)
    }

    pub(super) fn action_decl(&mut self) -> Res<ActionDecl> {
        let span = self.span();
        self.next();
        let name = self.name("the name of the action")?;
        let inputs = self.typed_names("the name of an input")?;
        let gives = if self.eat("->") {
            Some(self.type_name()?)
        } else {
            None
        };
        let mut within = None;
        let mut retry = RetryDecl::Never;
        while !self.is("{") {
            let at = self.span();
            let twice = match self.word() {
                Some("within") => {
                    self.next();
                    within.replace(self.time()?).is_some()
                }
                Some(w @ ("repeatable" | "keyed" | "check")) => {
                    let new = match w {
                        "repeatable" => RetryDecl::Repeatable,
                        "keyed" => RetryDecl::Keyed,
                        _ => RetryDecl::Check(Block::default(), at),
                    };
                    self.next();
                    let new = match new {
                        RetryDecl::Check(_, at) => RetryDecl::Check(self.block()?, at),
                        other => other,
                    };
                    !matches!(std::mem::replace(&mut retry, new), RetryDecl::Never)
                }
                _ => {
                    return self.unexpected("`within`, `repeatable`, `keyed`, `check` or `{`");
                }
            };
            if twice {
                return self.error(Diag::new(at, "This is said twice").hint(
                    "An action has one `within`, and one of `repeatable`, `keyed` and `check`",
                ));
            }
        }
        let span = span.to(self.last_span());
        let code = self.block()?;
        let undo = if self.eat_word("undo") {
            Some(self.block()?)
        } else {
            None
        };
        Ok(ActionDecl {
            name,
            inputs,
            gives,
            within,
            retry,
            code,
            undo,
            span,
        })
    }

    pub(super) fn event_decl(&mut self, out: &mut Outside) -> Res<()> {
        let span = self.span();
        self.next();
        let name = self.name("the name of the event")?;
        let fields = self.typed_names("the name of a field")?;
        if !self.eat_word("from") {
            out.told.push(ToldDecl { name, fields });
            return Ok(());
        }
        self.need_word("webhook")?;
        let at = self.span();
        let path = (self.plain_text("a path, such as `\"/paid\"`")?, at);
        let signed = if self.eat_word("signed") {
            Some(self.signed()?)
        } else {
            None
        };
        let span = span.to(self.last_span());
        out.hooks.push(HookDecl {
            name,
            fields,
            path,
            signed,
            code: self.block()?,
            span,
        });
        Ok(())
    }

    /// `hmac("Header", secret("KEY"), ...)`, after `signed`.
    fn signed(&mut self) -> Res<SignedDecl> {
        let span = self.span();
        self.need_word("hmac")?;
        self.need("(")?;
        let header = self.plain_text("the name of the header that holds the signature")?;
        self.need(",")?;
        let key = self.expr()?;
        let (mut form, mut over, mut time, mut within) = (None, None, None, None);
        while self.eat(",") && !self.is(")") {
            let name = self.name("`form`, `over`, `time` or `within`")?;
            self.need(":")?;
            let twice = match name.text.as_str() {
                "form" => form.replace(self.expr()?).is_some(),
                "over" => over.replace(self.expr()?).is_some(),
                "time" => {
                    let header = self.plain_text("the name of the header that holds the time")?;
                    time.replace(header).is_some()
                }
                "within" => within.replace(self.time()?).is_some(),
                _ => {
                    return self.error(
                        Diag::new(
                            name.span,
                            format!("`hmac` has no input called `{}`", name.text),
                        )
                        .hint("It has `form`, `over`, `time` and `within`"),
                    );
                }
            };
            if twice {
                let why = format!("`{}` is given twice", name.text);
                return self.error(Diag::new(name.span, why));
            }
        }
        self.need(")")?;
        Ok(SignedDecl {
            header,
            key,
            form,
            over,
            time,
            within,
            span: span.to(self.last_span()),
        })
    }

    pub(super) fn server_decl(&mut self) -> Res<ServerDecl> {
        let span = self.span();
        self.next();
        let name = self.name("a name for the server")?;
        self.need("=")?;
        self.need_word("mcp")?;
        let args = self.args()?;
        Ok(ServerDecl {
            name,
            args,
            span: span.to(self.last_span()),
        })
    }
}
