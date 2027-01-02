//! `wait`: for a time, or for an event.

use super::{NEST, Parser, Res};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{Piece, Tok};
use crate::program::{HIDDEN, When};
use crate::value::Value;
use crate::zone;

impl Parser {
    /// `every 1.hour { }`, `every day at "09:00" { }` or `every monday, friday at "09:00" { }`.
    pub(super) fn every(&mut self) -> Res<Timed> {
        let from = self.span();
        self.next();
        let day = self.word().map(str::to_string);
        let (when, text) = match day {
            None => {
                let span = self.span();
                let ms = self.time()?;
                if ms <= 0 {
                    return self.error(Diag::new(
                        span.to(self.last_span()),
                        "The time after `every` must be more than zero",
                    ));
                }
                (
                    When::Each(ms),
                    format!("every {}", Value::Duration(ms).show()),
                )
            }
            Some(_) => self.at_days()?,
        };
        let span = from.to(self.last_span());
        let (body, cleanup) = self.work_block()?;
        let name = Name { text, span };
        let work = Work {
            name,
            params: Vec::new(),
            body,
            cleanup,
        };
        Ok(Timed { when, work })
    }

    /// `whenever COND { }` or `whenever Order as o if COND { }`.
    pub(super) fn whenever(&mut self) -> Res<Whenever> {
        let from = self.span();
        self.next();
        let record = match &self.ahead(1).tok {
            Tok::Word(w) if w == "as" && self.word().is_some() => {
                let data = self.name("the name of a `data`")?;
                self.next();
                let name = self.name("a name for the record")?;
                if !self.eat_word("if") {
                    return self.unexpected("`if` and a condition on the record");
                }
                Some((data, name))
            }
            _ => None,
        };
        let cond = self.expr()?;
        let span = from.to(self.last_span());
        let (body, cleanup) = self.work_block()?;
        // No name of the program can have a space.
        let text = format!("whenever {}", span.start);
        let type_name = |data: &Name| TypeName {
            name: data.clone(),
            of: Vec::new(),
        };
        let params = record.iter().map(|(d, n)| (n.clone(), type_name(d)));
        let work = Work {
            name: Name { text, span },
            params: params.collect(),
            body,
            cleanup,
        };
        Ok(Whenever { record, cond, work })
    }

    fn at_days(&mut self) -> Res<(When, String)> {
        let mut days = Vec::new();
        let mut text = String::from("every day");
        if !self.eat_word("day") {
            loop {
                let Some(day) = self.word().and_then(zone::day) else {
                    return self.unexpected(
                        "a time such as `1.hour`, `day`, or a day of the week such as `monday`",
                    );
                };
                self.next();
                days.push(day);
                if !self.eat(",") {
                    break;
                }
            }
            days.sort_unstable();
            days.dedup();
            let names = days.iter().map(|d| zone::DAYS[usize::from(*d)]);
            text = format!("every {}", names.collect::<Vec<_>>().join(", "));
        }
        self.need_word("at")?;
        let span = self.span();
        let time = match &self.token().tok {
            Tok::Text(pieces) => match pieces.as_slice() {
                [Piece::Plain(p)] => minute(p).map(|m| (m, p.clone())),
                _ => None,
            },
            _ => None,
        };
        let Some((minute, at)) = time else {
            return self.error(
                Diag::new(span, "This is not a time of day")
                    .hint("Write it with hours and minutes in quotes, such as `at \"09:00\"`"),
            );
        };
        self.next();
        Ok((When::At { days, minute }, format!("{text} at {at}")))
    }

    /// The agent that holds what stands at the top of the file.
    pub(super) fn hidden<'f>(&self, file: &'f mut File, span: Span) -> &'f mut Items {
        let found = file.agents.iter().position(|a| a.name.text == HIDDEN);
        let at = found.unwrap_or_else(|| {
            let name = |text: &str| Name {
                text: text.into(),
                span,
            };
            file.agents.push(Agent {
                name: name(HIDDEN),
                key: (
                    name(""),
                    TypeName {
                        name: name("Text"),
                        of: Vec::new(),
                    },
                ),
                model: None,
                parts: Vec::new(),
                items: Items::default(),
            });
            file.agents.len() - 1
        });
        &mut file.agents[at].items
    }

    /// The code of work, and its `cleanup` if it ends with one.
    pub(super) fn work_block(&mut self) -> Res<(Block, Option<Block>)> {
        let mut body = self.block()?;
        let last = body
            .stmts
            .pop_if(|s| matches!(s.kind, StmtKind::Cleanup(_)));
        let cleanup = last.and_then(|s| match s.kind {
            StmtKind::Cleanup(b) => Some(b),
            _ => None,
        });
        Ok((body, cleanup))
    }

    /// What follows `wait`.
    pub(super) fn wait(&mut self, from: Span) -> Res<(Stmt, usize)> {
        self.next();
        // A function that gives a duration is small, an event is not.
        let event = self
            .word()
            .is_some_and(|w| w.starts_with(char::is_uppercase))
            && self.ahead_is(1, "(");
        let (kind, depth) = if event {
            let pattern = self.event_pattern()?;
            self.waits.push(pattern.clone());
            let cond = self.condition()?;
            let time = match self.eat_word("for") {
                true => Some(self.expr()?),
                false => None,
            };
            let depth = |e: &Option<Expr>| e.as_ref().map_or(0, |e| e.depth);
            let d = depth(&cond).max(depth(&time)) + NEST;
            let wait = WaitEvent {
                pattern,
                cond,
                time,
            };
            (StmtKind::WaitEvent(wait), d)
        } else {
            self.eat_word("for");
            if self.is("}") || self.token().fresh {
                return self.error(
                    Diag::new(from, "`wait` must say for what")
                        .hint("Write a time, such as `wait 2.days`, or an event, such as `wait Message(m) for 2.days`"),
                );
            }
            let time = self.expr()?;
            let d = time.depth;
            (StmtKind::Wait(time), d)
        };
        let span = from.to(self.last_span());
        Ok((Stmt { kind, span }, depth))
    }
}

fn minute(text: &str) -> Option<u16> {
    let (hour, minute) = text.split_once(':')?;
    let number = |t: &str, below: u16| {
        let digits = t.len() == 2 && t.bytes().all(|b| b.is_ascii_digit());
        t.parse::<u16>().ok().filter(|n| digits && *n < below)
    };
    Some(number(hour, 24)? * 60 + number(minute, 60)?)
}
