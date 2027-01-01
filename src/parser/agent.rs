//! An agent and the items inside it.

use super::words::AGENT_WORDS;
use super::{MAX_ERRORS, Parser, Res};
use crate::ast::*;
use crate::diag::Diag;
use crate::lexer::{Piece, Tok};

impl Parser {
    pub(super) fn agent(&mut self) -> Res<Agent> {
        self.next();
        let name = self.name("the name of the agent")?;
        self.need("(")?;
        let key_name = self.name("the agent's key, such as `person: Person`")?;
        self.need(":")?;
        let key_type = self.type_name()?;
        if self.is(",") {
            let span = self.span();
            return self.error(Diag::new(
                span,
                "An agent with more than one key is not supported yet",
            ));
        }
        self.need(")")?;
        if self.is("->") {
            let span = self.span();
            return self.error(Diag::new(
                span,
                "An agent that gives a result with `->` is not supported yet",
            ));
        }
        let model = if self.eat_word("uses") {
            self.need_word("model")?;
            Some(self.name("the name of a model")?)
        } else {
            None
        };
        self.need("{")?;
        let mut agent = Agent {
            name,
            key: (key_name, key_type),
            model,
            parts: vec![],
            items: Items::default(),
        };
        agent.items = self.items(&mut agent.parts);
        Ok(agent)
    }

    /// What stands between the braces of an agent or a part.
    pub(super) fn items(&mut self, parts: &mut Vec<Name>) -> Items {
        let mut items = Items::default();
        self.waits.clear();
        while !self.is("}") && !self.at_end() && self.errors.len() < MAX_ERRORS {
            let from = self.at;
            if self.item(&mut items, parts).is_err() {
                self.recover(from, Some(AGENT_WORDS));
            }
        }
        // The items are kept even if the brace is missing, so they are still checked.
        let _ = self.need("}");
        items.waits = std::mem::take(&mut self.waits);
        items
    }

    fn item(&mut self, agent: &mut Items, parts: &mut Vec<Name>) -> Res<()> {
        let span = self.span();
        match self.word() {
            Some("starts" | "receives") => {
                let kind = if self.eat_word("receives") {
                    RouteKind::Receives
                } else {
                    self.next();
                    if self.eat_word("and") {
                        self.need_word("receives")?;
                        RouteKind::StartsAndReceives
                    } else {
                        self.need_word("on")?;
                        RouteKind::StartsOn
                    }
                };
                let pattern = self.event_pattern()?;
                let cond = self.condition()?;
                agent.routes.push(Route {
                    kind,
                    pattern,
                    cond,
                    span: span.to(self.last_span()),
                });
            }
            Some("role") => {
                self.next();
                let role = self.role()?;
                agent.roles.push(role);
            }
            Some("data") => {
                let d = self.data()?;
                agent.data.push(d);
            }
            Some("allow" | "forbid") => {
                let r = self.rule()?;
                agent.rules.push(r);
            }
            Some("case") => {
                self.next();
                let pattern = self.event_pattern()?;
                let cond = self.condition()?;
                let span = span.to(self.last_span());
                let body = self.block()?;
                agent.cases.push(Case {
                    pattern,
                    cond,
                    body,
                    span,
                });
            }
            Some("on") => {
                self.next();
                let pattern = self.event_pattern()?;
                let mut cond = self.condition()?;
                let mut name = None;
                let mut policy = Policy::Queue;
                if self.eat_word("as") {
                    let n = self.name("a name for this work")?;
                    let key = if self.eat("(") {
                        let e = self.expr()?;
                        self.need(")")?;
                        Some(e)
                    } else {
                        None
                    };
                    name = Some((n, key));
                    for (word, p) in [
                        ("queue", Policy::Queue),
                        ("merge", Policy::Merge),
                        ("interrupt", Policy::Interrupt),
                    ] {
                        if self.eat_word(word) {
                            policy = p;
                            break;
                        }
                    }
                }
                if cond.is_none() {
                    cond = self.condition()?;
                }
                let span = span.to(self.last_span());
                let (body, cleanup) = self.work_block()?;
                agent.ons.push(On {
                    pattern,
                    cond,
                    name,
                    policy,
                    body,
                    cleanup,
                    span,
                });
            }
            Some("work") => {
                self.next();
                let name = self.name("a name for this work")?;
                let params = self.params()?;
                let (body, cleanup) = self.work_block()?;
                agent.works.push(Work {
                    name,
                    params,
                    body,
                    cleanup,
                });
            }
            Some("fn") => {
                let f = self.fun()?;
                agent.fns.push(f);
            }
            Some("tool") => {
                let tool = self.tool()?;
                agent.tools.push(tool);
            }
            Some("reply") => self.reply(agent)?,
            Some("every") => {
                let e = self.every()?;
                agent.every.push(e);
            }
            Some("whenever") => {
                let w = self.whenever()?;
                agent.whenever.push(w);
            }
            Some("parts") => {
                self.next();
                loop {
                    parts.push(self.name("the name of a part")?);
                    if !self.eat(",") {
                        break;
                    }
                }
            }
            Some("let") => {
                return self.error(Diag::new(
                    span,
                    "A `let` directly inside an agent is not supported yet",
                ));
            }
            _ => {
                return self.unexpected(
                    "`starts`, `receives`, `role`, `data`, `allow`, `forbid`, `case`, `on`, `work`, `every`, `whenever`, `fn`, `tool`, `reply` or `parts`",
                );
            }
        }
        Ok(())
    }

    /// The inputs of work or of a tool, with their types.
    pub(super) fn params(&mut self) -> Res<Vec<(Name, TypeName)>> {
        self.need("(")?;
        let mut params = Vec::new();
        while !self.is(")") {
            let n = self.name("the name of an input")?;
            if !self.is(":") {
                let span = n.span;
                return self.error(
                    Diag::new(span, format!("The input `{}` has no type", n.text))
                        .hint(format!("Write `{}: Text`, for example", n.text)),
                );
            }
            self.next();
            params.push((n, self.type_name()?));
            if !self.eat(",") {
                break;
            }
        }
        self.need(")")?;
        Ok(params)
    }

    pub(super) fn event_pattern(&mut self) -> Res<EventPattern> {
        let event = self.name("an event, such as `Message(m)`")?;
        self.need("(")?;
        let n = self.name("a name for the event, or `_`")?;
        self.need(")")?;
        Ok(EventPattern {
            event,
            bind: (n.text != "_").then_some(n),
        })
    }

    pub(super) fn condition(&mut self) -> Res<Option<Expr>> {
        if self.eat_word("if") {
            Ok(Some(self.expr()?))
        } else {
            Ok(None)
        }
    }

    fn role(&mut self) -> Res<Role> {
        if !(self.is_word("file") && self.ahead_is(1, "(")) {
            return Ok(Role::Text(self.expr()?));
        }
        self.next();
        self.next();
        let path_span = self.span();
        let path = match self.token().tok.clone() {
            Tok::Text(pieces) => match pieces.as_slice() {
                [Piece::Plain(p)] => p.clone(),
                [] => String::new(),
                _ => {
                    return self.error(
                        Diag::new(path_span, "The path of a role file must be fixed text")
                            .hint("The file is read when the program is built"),
                    );
                }
            },
            _ => return self.unexpected("the path of a file, as a text"),
        };
        self.next();
        let mut values = Vec::new();
        while self.eat(",") {
            if self.is(")") {
                break;
            }
            let n = self.name("a name to fill in, such as `person: person`")?;
            self.need(":")?;
            values.push((n, self.expr()?));
        }
        self.need(")")?;
        Ok(Role::File {
            path,
            path_span,
            values,
        })
    }
}
