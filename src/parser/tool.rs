//! `tool` and `reply`.

use super::{Parser, Res};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{Piece, Tok};

/// Names with a space cannot clash with a name in the code.
const MESSAGE: &str = "this message";
pub const CHAT: &str = "this chat";

impl Parser {
    /// `tool NAME(inputs) -> T "What it does." { ... }`
    pub(super) fn tool(&mut self) -> Res<Tool> {
        let span = self.span();
        self.next();
        let name = self.name("a name for this tool")?;
        let params = self.params()?;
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
        let span = span.to(self.last_span());
        let body = self.block()?;
        Ok(Tool {
            name,
            params,
            gives,
            what,
            body,
            span,
        })
    }

    /// `reply`, or `reply tools [a, b]`. It is a handler for every message that no other one
    /// takes, so it becomes the last `on` of the agent: see `finish_reply`.
    pub(super) fn reply(&mut self, agent: &mut Agent) -> Res<()> {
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
        agent.reply = Some(span);
        agent.ons.push(answer(span, args));
        Ok(())
    }

    /// Puts the `on` of `reply` last, and gives it the role if there is one.
    pub(super) fn finish_reply(&mut self, agent: &mut Agent) {
        let Some(span) = agent.reply else {
            return;
        };
        let Some(at) = agent.ons.iter().position(|o| o.span == span) else {
            return;
        };
        let mut on = agent.ons.remove(at);
        if !agent.roles.is_empty()
            && let [
                Stmt {
                    kind: StmtKind::Expr(send),
                    ..
                },
            ] = on.body.stmts.as_mut_slice()
            && let ExprKind::Call(_, inputs) = &mut send.kind
            && let Some(ExprKind::Think(_, args)) = inputs.get_mut(1).map(|a| &mut a.value.kind)
            && let Some(ExprKind::Call(_, parts)) = args.get_mut(0).map(|a| &mut a.value.kind)
        {
            parts.insert(0, plain(name("role", span)));
        }
        agent.ons.push(on);
    }
}

fn expr(kind: ExprKind, span: Span) -> Expr {
    Expr {
        kind,
        span,
        depth: 4,
    }
}

fn name(text: &str, span: Span) -> Expr {
    expr(ExprKind::Name(text.into()), span)
}

fn plain(value: Expr) -> Arg {
    Arg { name: None, value }
}

/// `on Message(m) { send(m.from, think<Stream<Text>>(Context(CHAT, m.text), ...)) }`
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
    let context = call("Context", vec![plain(name(CHAT, span)), field("text")]);
    let args = std::iter::once(plain(context)).chain(tools).collect();
    let stream = ty("Stream", Some(Box::new(ty("Text", None))));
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
        body: Block {
            stmts: vec![Stmt {
                kind: StmtKind::Expr(send),
                span,
            }],
            depth: 5,
        },
        span,
    }
}
