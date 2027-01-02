//! What one agent says to another: `start`, `tell` and `ask`.

use super::*;

/// `NAME(key)`.
struct Whom {
    name: Name,
    key: Expr,
}

impl Parser {
    fn whom(&mut self) -> Res<Whom> {
        let name = self.name("the name of an agent")?;
        self.need("(")?;
        let key = self.expr()?;
        self.need(")")?;
        Ok(Whom { name, key })
    }

    /// `start Agent(key)` or `tell Agent(key), Event(...)`.
    pub(super) fn tell(&mut self, from: Span, event: bool) -> Res<(Stmt, usize)> {
        self.next();
        let to = self.whom()?;
        let mut d = to.key.depth;
        let event = match event {
            false => None,
            true => {
                self.need(",")?;
                let name = self.name("the name of an event")?;
                let args = self.args()?;
                d = d.max(args.iter().map(|a| a.value.depth).max().unwrap_or(0));
                self.told.push((to.name.text.clone(), name.text.clone()));
                Some((name, args))
            }
        };
        let span = from.to(self.last_span());
        if d + NEST > MAX_DEPTH {
            return self.error(too_deep(span));
        }
        let kind = StmtKind::Tell {
            agent: to.name,
            key: to.key,
            event,
        };
        Ok((Stmt { kind, span }, d + NEST))
    }

    /// `ask` and a name, which is how a question to an agent begins.
    pub(super) fn asks_agent(&self) -> bool {
        let named = matches!(&self.ahead(1).tok, Tok::Word(w) if !reserved(w));
        self.is_word("ask") && named && !self.ahead(1).fresh && self.ahead_is(2, "(")
    }

    /// `ask Agent(key), "..."`.
    pub(super) fn ask_agent(&mut self) -> Res<Expr> {
        let from = self.span();
        self.next();
        let to = self.whom()?;
        self.need(",")?;
        let text = self.deeper(|p| p.expr())?;
        self.told.push((to.name.text.clone(), "Message".into()));
        // The last `?` is meant for the answer, also behind a name. `(f()?)` is another one.
        let last = &self.tokens[self.at.saturating_sub(1)].tok;
        let (text, tried) = match text.kind {
            ExprKind::Try(inner) if matches!(last, Tok::Sym("?")) => (*inner, true),
            _ => (text, false),
        };
        let d = to.key.depth.max(text.depth);
        let span = from.to(self.last_span());
        let (key, text) = (Box::new(to.key), Box::new(text));
        let ask = self.make(ExprKind::AskAgent(to.name, key, text), span, d)?;
        if !tried {
            return Ok(ask);
        }
        let d = ask.depth;
        self.make(ExprKind::Try(Box::new(ask)), span, d)
    }
}
