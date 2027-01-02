//! `tool` and `reply`.

use super::{NEST, Parser, Res};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{Piece, Tok};

/// Names with a space cannot clash with a name in the code.
pub const MESSAGE: &str = "this message";
/// The files of the message.
pub const FILES: &str = "these files";
pub const CHAT: &str = "this chat";
/// The role, or nothing if the agent has none. Another part may hold it, so the parser
/// cannot know.
pub const ROLE: &str = "this role";

impl Parser {
    /// `tool NAME(inputs) -> T "What it does." { ... }`
    pub(super) fn tool(&mut self) -> Res<Tool> {
        self.next();
        let name = self.name("a name for this tool")?;
        let params = self.params()?.into_iter().map(|(name, ty)| Field {
            name,
            ty,
            default: None,
            what: None,
        });
        let params = params.collect();
        let gives = match self.eat("->") {
            true => Some(self.type_name()?),
            false => None,
        };
        let at = self.span();
        let what = match &self.token().tok {
            Tok::Text(pieces) => match pieces.as_slice() {
                [Piece::Plain(what)] if !what.trim().is_empty() => what.clone(),
                _ => {
                    return self.error(
                        Diag::new(at, "What a tool does must be a fixed text")
                            .hint("The AI reads it to decide when to use the tool"),
                    );
                }
            },
            _ => {
                let text = format!("The tool `{}` does not say what it does", name.text);
                return self.error(Diag::new(at, text).hint(
                    "The AI reads that to decide when to use it. Write a text before the `{`",
                ));
            }
        };
        self.next();
        let body = self.block()?;
        let fun = Fun {
            name,
            params,
            gives,
            body,
        };
        Ok(Tool { fun, what })
    }

    /// `reply`, or `reply tools [a, b]`. It is a handler for every message that no other one
    /// takes, so it becomes the last `on` of the agent.
    pub(super) fn reply(&mut self, agent: &mut Items) -> Res<()> {
        let span = self.span();
        if agent.reply.is_some() {
            return self.error(Diag::new(span, "This agent already has a `reply`"));
        }
        self.next();
        let mut args = Vec::new();
        if self.eat_word("tools") {
            let name = Name {
                text: "tools".into(),
                span: self.last_span(),
            };
            let value = self.expr()?;
            args.push(Arg {
                name: Some(name),
                value,
            });
        }
        let span = span.to(self.last_span());
        agent.reply = Some(answer(span, args));
        Ok(())
    }
}

fn expr(kind: ExprKind, span: Span) -> Expr {
    Expr {
        kind,
        span,
        depth: 4 * NEST,
    }
}

fn name(text: &str, span: Span) -> Expr {
    expr(ExprKind::Name(text.into()), span)
}

fn plain(value: Expr) -> Arg {
    Arg { name: None, value }
}

/// `on Message(m) { transaction off  send(m.from, think<Stream<Text>>(Context(ROLE, CHAT, m.text), ...)) }`
fn answer(span: Span, tools: Vec<Arg>) -> On {
    let word = |text: &str| Name {
        text: text.into(),
        span,
    };
    let field = |f: &str| {
        let of = Box::new(name(MESSAGE, span));
        plain(expr(ExprKind::Field(of, word(f)), span))
    };
    let call = |f: &str, args| expr(ExprKind::Call(Box::new(name(f, span)), args), span);
    let ty = |text: &str, of| TypeName {
        name: word(text),
        of,
    };
    let parts = [ROLE, CHAT].map(|n| plain(name(n, span)));
    let context = call(
        "Context",
        parts
            .into_iter()
            .chain([field("text"), plain(name(FILES, span))])
            .collect(),
    );
    let args = std::iter::once(plain(context)).chain(tools).collect();
    let stream = ty("Stream", vec![ty("Text", vec![])]);
    let think = expr(ExprKind::Think(stream, args), span);
    let send = call("send", vec![field("from"), plain(think)]);
    On {
        pattern: EventPattern {
            event: word("Message"),
            bind: Some(word(MESSAGE)),
        },
        cond: None,
        name: None,
        policy: Policy::Queue,
        cleanup: None,
        body: Block {
            // Each tool is a transaction of its own, so what one has done stays.
            stmts: vec![
                Stmt {
                    kind: StmtKind::TransactionOff,
                    span,
                },
                Stmt {
                    kind: StmtKind::Expr(send),
                    span,
                },
            ],
            depth: 5 * NEST,
        },
        span,
    }
}
