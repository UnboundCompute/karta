//! Declarations at the top of a file, and those that can also stand in an agent.

use super::words::{AGENT_WORDS, TOP_WORDS, unit_ms, unsupported};
use super::{MAX_ERRORS, Parser, Res};
use crate::ast::*;
use crate::diag::Diag;
use crate::lexer::{Piece, Tok};

impl Parser {
    pub(super) fn file(&mut self) -> File {
        let mut file = File::default();
        while !self.at_end() && self.errors.len() < MAX_ERRORS {
            let from = self.at;
            if self.top(&mut file).is_err() {
                self.recover(from, Some(TOP_WORDS));
                // A stray closing brace at the top level closes nothing.
                while self.is("}") {
                    self.next();
                }
            }
        }
        file
    }

    fn top(&mut self, file: &mut File) -> Res<()> {
        let span = self.span();
        match self.word() {
            Some("use") => {
                self.next();
                let module = self.name("the name of a module")?;
                self.need("{")?;
                let mut names = Vec::new();
                while !self.is("}") {
                    names.push(self.name("a name to use")?);
                    if !self.eat(",") {
                        break;
                    }
                }
                self.need("}")?;
                file.uses.push((module, names));
            }
            Some("keep") => {
                self.next();
                self.need_word("history")?;
                if !self.eat_word("forever") {
                    self.time()?;
                }
                file.history.push(span.to(self.last_span()));
            }
            Some("model") => {
                self.discreet = true;
                let model = self.model();
                self.discreet = false;
                file.lost_model |= model.is_err();
                file.models.push(model?);
            }
            Some("agent") => {
                let agent = self.agent()?;
                file.agents.push(agent);
            }
            Some("data") => {
                let d = self.data()?;
                file.data.push(d);
            }
            Some("action") => {
                let a = self.action_decl()?;
                file.outside.actions.push(a);
            }
            Some("event") => {
                let h = self.hook_decl()?;
                file.outside.hooks.push(h);
            }
            Some("mcp") => {
                let s = self.server_decl()?;
                file.outside.servers.push(s);
            }
            Some("forbid") => {
                let r = self.rule()?;
                file.forbids.push(r);
            }
            Some("import") => file.imports.push(self.import()?),
            Some("type") => {
                let t = self.type_decl()?;
                file.types.push(t);
            }
            Some("fn") => {
                let f = self.fun()?;
                file.fns.push(f);
            }
            Some("part") => {
                let p = self.part()?;
                file.parts.push(p);
            }
            Some("allow") => {
                return self.error(
                    Diag::new(span, "`allow` can only be written inside an agent")
                        .hint("Move it into the agent that needs it"),
                );
            }
            _ => {
                return self.unexpected(
                    "`import`, `use`, `keep history`, `model`, `data`, `type`, `fn`, `action`, `event`, `mcp`, `forbid`, `part` or `agent`",
                );
            }
        }
        Ok(())
    }

    fn model(&mut self) -> Res<ModelDecl> {
        self.next();
        let name = self.name("the name of the model")?;
        self.need("=")?;
        let provider = self.name("`claude`, `openai` or `openai_compatible`")?;
        self.need("(")?;
        let mut settings = Vec::new();
        while !self.is(")") {
            let name = if self.ahead_is(1, ":") {
                let name = self.name("the name of a setting")?;
                self.next();
                Some(name)
            } else {
                None
            };
            let span = self.span();
            let value = match &self.token().tok {
                Tok::Text(pieces) => {
                    let value = match pieces.as_slice() {
                        [] => Literal::Text(String::new()),
                        [Piece::Plain(text)] => Literal::Text(text.clone()),
                        _ => Literal::Mixed,
                    };
                    self.next();
                    value
                }
                Tok::Int(_) if self.ahead_is(1, ".") => Literal::Time(self.time()?),
                Tok::Int(n) => {
                    let n = *n;
                    self.next();
                    Literal::Number(n)
                }
                _ => {
                    return self.error(
                        Diag::new(span, "A model's settings must be written out in full").hint(
                            "Write a text in quotes, a whole number, or a time such as `2.minutes`",
                        ),
                    );
                }
            };
            settings.push(Setting {
                name,
                value,
                span: span.to(self.last_span()),
            });
            if !self.eat(",") {
                break;
            }
        }
        self.need(")")?;
        Ok(ModelDecl {
            name,
            provider,
            settings,
        })
    }

    /// A fixed length of time in milliseconds, such as `30.days`.
    pub(super) fn time(&mut self) -> Res<i64> {
        let span = self.span();
        let Tok::Int(n) = self.token().tok else {
            return self.unexpected("a length of time, such as `30.days`");
        };
        self.next();
        self.need(".")?;
        let unit = self.name("a unit of time, such as `days`")?;
        let full = span.to(unit.span);
        match unit_ms(&unit.text).map(|u| n.checked_mul(u)) {
            None if self.discreet => self.error(
                Diag::new(unit.span, "This is not a unit of time")
                    .hint("Use seconds, minutes or hours"),
            ),
            None => self.error(
                Diag::new(unit.span, format!("`{}` is not a unit of time", unit.text))
                    .hint("Use seconds, minutes, hours, days or years"),
            ),
            Some(None) => self.error(Diag::new(full, "This length of time is too large")),
            Some(Some(ms)) => Ok(ms),
        }
    }

    pub(super) fn type_name(&mut self) -> Res<TypeName> {
        self.deeper(|p| {
            let name = p.name("a type, such as `Text`")?;
            let mut of = Vec::new();
            if p.eat("<") {
                of.push(p.type_name()?);
                while p.eat(",") {
                    of.push(p.type_name()?);
                }
                p.need(">")?;
            }
            let mut ty = TypeName { name, of };
            // `Text?` is a short form of `Option<Text>`.
            while p.is("?") {
                let name = Name {
                    text: "Option".into(),
                    span: ty.name.span.to(p.span()),
                };
                p.next();
                ty = TypeName { name, of: vec![ty] };
            }
            Ok(ty)
        })
    }

    pub(super) fn data(&mut self) -> Res<Data> {
        self.next();
        let name = self.name("a name for the data")?;
        self.need("(")?;
        let mut fields = Vec::new();
        while !self.is(")") {
            let n = self.name("the name of a field")?;
            self.need(":")?;
            let t = self.type_name()?;
            let key = self.eat_word("key");
            fields.push((n, t, key));
            if !self.eat(",") {
                break;
            }
        }
        self.need(")")?;
        let mut writers = Vec::new();
        if self.eat_word("writer") {
            loop {
                writers.push(self.name("the agent that may write this data")?);
                if !self.eat(",") {
                    break;
                }
            }
        }
        let mut has_keep = false;
        if self.eat_word("keep") {
            has_keep = true;
            if !self.eat_word("forever") {
                self.time()?;
            }
        }
        let mut fns = Vec::new();
        if self.eat("{") {
            while self.is_word("fn") {
                fns.push(self.fun()?);
            }
            self.need("}")?;
        }
        Ok(Data {
            name,
            fields,
            writers,
            has_keep,
            fns,
        })
    }

    pub(super) fn rule(&mut self) -> Res<Rule> {
        let span = self.span();
        let allow = self.is_word("allow");
        self.next();
        let mut action = match self.word().and_then(unsupported) {
            Some(_) => return self.unexpected("an action"),
            None => self.name("the name of an action")?,
        };
        // `File.write`, or a tool of an MCP server.
        if self.eat(".") {
            let tool = self.name("the name of an action")?;
            action.text = format!("{}.{}", action.text, tool.text);
            action.span = action.span.to(tool.span);
        }
        let mut params = None;
        if self.eat("(") {
            let mut list = Vec::new();
            while !self.is(")") {
                if !matches!(self.token().tok, Tok::Word(_)) {
                    let span = self.span();
                    return self.error(
                        Diag::new(span, "A rule takes a name or `_` for each input")
                            .hint("Name the input and test it after `if`"),
                    );
                }
                let n = self.name("a name for an input, or `_`")?;
                list.push((n.text != "_").then_some(n));
                if !self.is(",") && !self.is(")") {
                    if self.word().and_then(unsupported).is_some() {
                        return self.unexpected("`,` or `)`");
                    }
                    let span = self.span();
                    return self.error(
                        Diag::new(span, "A rule takes a name or `_` for each input")
                            .hint("Name the input and test it after `if`"),
                    );
                }
                if !self.eat(",") {
                    break;
                }
            }
            self.need(")")?;
            params = Some(list);
        }
        let cond = self.condition()?;
        if self.is(",") {
            let span = self.span();
            return self.error(
                Diag::new(span, "A list of actions in one rule is not supported yet")
                    .hint("Write one line for each action"),
            );
        }
        // Whatever follows a rule could be a part of it that makes it stricter.
        let fits = self.at_end()
            || self.is("}")
            || self
                .word()
                .is_some_and(|w| AGENT_WORDS.contains(&w) || TOP_WORDS.contains(&w));
        if !fits {
            return self.unexpected("the end of this rule");
        }
        Ok(Rule {
            allow,
            action,
            params,
            cond,
            span: span.to(self.last_span()),
        })
    }
}
