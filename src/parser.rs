//! Hand written parser.
//!
//! It never skips something it does not understand: every unknown word is an error, so a
//! safety rule can not be read and then quietly ignored. After an error it moves to the next
//! statement or declaration and goes on, so one run shows several errors.

use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{Piece, Tok, Token, lex};

/// Limits how far constructs may nest, counted over the whole tree.
const MAX_DEPTH: usize = 100;
const MAX_ERRORS: usize = 30;

/// Parts of the language that this version does not run. Naming one is always an error.
const UNSUPPORTED: &[(&str, &str)] = &[
    ("judge", "Judges, AI questions used in a case, are"),
    ("goal", "Goals are"),
    ("budget", "Budgets are"),
    ("whenever", "`whenever` rules are"),
    ("every", "`every` rules are"),
    ("part", "Parts are"),
    ("parts", "Parts are"),
    ("import", "Importing other modules is"),
    ("adapter", "Adapters written in Karta are"),
    ("event", "Declaring your own events is"),
    ("action", "Declaring your own actions is"),
    ("type", "Declaring your own types is"),
    ("fn", "Functions are"),
    ("trusted", "Trust labels are"),
    ("deadline", "Deadlines are"),
    ("box", "Boxes are"),
    ("parallel", "`parallel` is"),
    ("compute", "`compute` is"),
    ("decide", "`decide` is"),
    ("while", "`while` is"),
    ("break", "`break` is"),
    ("continue", "`continue` is"),
    ("cleanup", "`cleanup` is"),
    ("release", "Releasing labels with `release` is"),
    ("endorse", "Raising trust with `endorse` is"),
    ("start", "Starting other agents is"),
    ("tell", "Sending events to other agents is"),
    ("end", "Ending an agent with `end` is"),
    ("fail", "Ending an agent with `fail` is"),
    ("close", "Closing goals is"),
    ("later", "`later` is"),
    ("needs", "Approvals are"),
    ("from", "Trust labels, such as `from untrusted`, are"),
    ("as", "`as service` is"),
    ("touch", "Rules on what an action touches are"),
    ("export", "`export` is"),
    ("suppress", "`suppress` is"),
    ("asker", "Rules about who asked, with `asker`, are"),
    ("forget", "`forget` is"),
    ("stream", "Streams are"),
];

pub fn unsupported(word: &str) -> Option<String> {
    UNSUPPORTED
        .iter()
        .find(|(w, _)| *w == word)
        .map(|(_, what)| format!("{what} not supported yet"))
}

/// Words that begin a declaration or a statement, so nothing may be named after them.
pub fn reserved(word: &str) -> bool {
    const WORDS: &[&str] = &[
        "use", "keep", "model", "agent", "data", "allow", "forbid", "case", "on", "work", "do",
        "let", "var", "if", "else", "match", "for", "return", "wait", "cancel", "handled",
        "report", "think", "role", "starts", "receives", "count", "now", "file", "true", "false",
        "and", "or", "not", "in", "is", "Context", "Some", "None", "all",
    ];
    WORDS.contains(&word)
        || UNSUPPORTED
            .iter()
            .any(|(w, _)| *w == word && word != "from")
}

pub const TOP_WORDS: &[&str] = &[
    "use", "keep", "model", "agent", "data", "forbid", "allow", "event", "action", "judge", "goal",
    "part", "import", "adapter", "type", "fn", "whenever", "every", "budget", "trusted",
];
const AGENT_WORDS: &[&str] = &[
    "starts", "receives", "role", "data", "allow", "forbid", "case", "on", "work", "judge", "goal",
    "budget", "whenever", "every", "parts", "deadline", "end", "fn", "let", "trusted",
];

pub fn parse(text: &str) -> (File, Vec<Diag>) {
    let (tokens, errors) = lex(text);
    let mut p = Parser {
        tokens,
        at: 0,
        errors,
        depth: 0,
        discreet: false,
        text_len: text.len(),
    };
    let file = p.file();
    let mut errors = p.errors;
    errors.sort_by_key(|e| e.span.start);
    errors.dedup_by_key(|e| e.span.start);
    errors.truncate(MAX_ERRORS);
    (file, errors)
}

/// The error itself is already in the parser's list.
struct Failed;
type Res<T> = Result<T, Failed>;

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    errors: Vec<Diag>,
    depth: usize,
    /// While reading a model. Somebody may have pasted a key there, so errors do not repeat
    /// what they found.
    discreet: bool,
    text_len: usize,
}

impl Parser {
    // Reading tokens

    fn token(&self) -> &Token {
        &self.tokens[self.at.min(self.tokens.len() - 1)]
    }
    fn ahead(&self, n: usize) -> &Token {
        &self.tokens[(self.at + n).min(self.tokens.len() - 1)]
    }
    fn span(&self) -> Span {
        self.token().span
    }
    fn last_span(&self) -> Span {
        self.tokens[self.at.saturating_sub(1).min(self.tokens.len() - 1)].span
    }
    fn next(&mut self) {
        if self.at < self.tokens.len() - 1 {
            self.at += 1;
        }
    }
    fn at_end(&self) -> bool {
        self.token().tok == Tok::End
    }
    fn is(&self, sym: &str) -> bool {
        matches!(&self.token().tok, Tok::Sym(s) if *s == sym)
    }
    fn ahead_is(&self, n: usize, sym: &str) -> bool {
        matches!(&self.ahead(n).tok, Tok::Sym(s) if *s == sym)
    }
    fn word(&self) -> Option<&str> {
        match &self.token().tok {
            Tok::Word(w) => Some(w),
            _ => None,
        }
    }
    fn is_word(&self, word: &str) -> bool {
        self.word() == Some(word)
    }
    fn eat(&mut self, sym: &str) -> bool {
        let yes = self.is(sym);
        if yes {
            self.next();
        }
        yes
    }
    fn eat_word(&mut self, word: &str) -> bool {
        let yes = self.is_word(word);
        if yes {
            self.next();
        }
        yes
    }

    // Errors

    fn error<T>(&mut self, d: Diag) -> Res<T> {
        self.errors.push(d);
        Err(Failed)
    }

    fn shown(&self) -> String {
        match &self.token().tok {
            Tok::Word(_) | Tok::Int(_) if self.discreet => "something else".into(),
            Tok::Word(w) => format!("`{w}`"),
            Tok::Int(n) => format!("`{n}`"),
            Tok::Text(_) => "a text".into(),
            Tok::Sym(s) => format!("`{s}`"),
            Tok::End => "the end of the file".into(),
        }
    }

    /// The one place that reports a token that does not fit. If it is part of the language
    /// but not of this version, the message says that instead.
    fn unexpected<T>(&mut self, wanted: &str) -> Res<T> {
        let span = self.span();
        if let Some(message) = self.word().and_then(unsupported) {
            return self.error(Diag::new(span, message));
        }
        if self.is("@") {
            return self.error(Diag::new(
                span,
                "Marks such as `@readers` and `@trusted` are not supported yet",
            ));
        }
        let found = self.shown();
        self.error(Diag::new(span, format!("Expected {wanted}, found {found}")))
    }

    fn need(&mut self, sym: &str) -> Res<Span> {
        let span = self.span();
        if self.eat(sym) {
            Ok(span)
        } else {
            self.unexpected(&format!("`{sym}`"))
        }
    }
    fn need_word(&mut self, word: &str) -> Res<()> {
        if self.eat_word(word) {
            Ok(())
        } else {
            self.unexpected(&format!("`{word}`"))
        }
    }
    fn name(&mut self, wanted: &str) -> Res<Name> {
        let span = self.span();
        match self.word() {
            Some(w) => {
                let text = w.to_string();
                self.next();
                Ok(Name { text, span })
            }
            None => self.unexpected(wanted),
        }
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.depth >= MAX_DEPTH {
            let span = self.span();
            return self.error(too_deep(span));
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    /// Moves to the next token that starts a line at this nesting level, or to the brace that
    /// closes it. With `words`, the line must begin with one of them.
    fn recover(&mut self, from: usize, words: Option<&[&str]>) {
        if self.at == from && !self.is("}") {
            self.next();
        }
        // Tokens between `from` and here may have opened braces that are still open.
        let mut level = 0i64;
        for t in &self.tokens[from..self.at] {
            match t.tok {
                Tok::Sym("{") => level += 1,
                Tok::Sym("}") => level -= 1,
                _ => {}
            }
        }
        level = level.max(0);
        while !self.at_end() {
            let t = self.token();
            match &t.tok {
                Tok::Sym("{") => level += 1,
                Tok::Sym("}") => {
                    if level == 0 {
                        return;
                    }
                    level -= 1;
                }
                Tok::Word(w) if level == 0 && t.fresh => {
                    if words.is_none_or(|ws| ws.contains(&w.as_str())) {
                        return;
                    }
                }
                _ => {}
            }
            self.next();
        }
    }

    // Declarations

    fn file(&mut self) -> File {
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
                self.time()?;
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
            Some("forbid") => {
                let r = self.rule()?;
                file.forbids.push(r);
            }
            Some("allow") => {
                return self.error(
                    Diag::new(span, "`allow` can only be written inside an agent")
                        .hint("Move it into the agent that needs it"),
                );
            }
            _ => {
                return self
                    .unexpected("`use`, `keep history`, `model`, `data`, `forbid` or `agent`");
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
    fn time(&mut self) -> Res<i64> {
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

    fn type_name(&mut self) -> Res<TypeName> {
        self.deeper(|p| {
            let name = p.name("a type, such as `Text`")?;
            let of = if p.eat("<") {
                let inner = p.type_name()?;
                p.need(">")?;
                Some(Box::new(inner))
            } else {
                None
            };
            Ok(TypeName { name, of })
        })
    }

    fn agent(&mut self) -> Res<Agent> {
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
            routes: vec![],
            roles: vec![],
            data: vec![],
            rules: vec![],
            cases: vec![],
            ons: vec![],
            works: vec![],
        };
        while !self.is("}") && !self.at_end() && self.errors.len() < MAX_ERRORS {
            let from = self.at;
            if self.agent_item(&mut agent).is_err() {
                self.recover(from, Some(AGENT_WORDS));
            }
        }
        // The agent is kept even if the brace is missing, so its contents are still checked.
        let _ = self.need("}");
        Ok(agent)
    }

    fn agent_item(&mut self, agent: &mut Agent) -> Res<()> {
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
                let body = self.block()?;
                agent.ons.push(On {
                    pattern,
                    cond,
                    name,
                    policy,
                    body,
                    span,
                });
            }
            Some("work") => {
                self.next();
                let name = self.name("a name for this work")?;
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
                let body = self.block()?;
                agent.works.push(Work { name, params, body });
            }
            Some("let") => {
                return self.error(Diag::new(
                    span,
                    "A `let` directly inside an agent is not supported yet",
                ));
            }
            _ => {
                return self.unexpected(
                    "`starts`, `receives`, `role`, `data`, `allow`, `forbid`, `case`, `on` or `work`",
                );
            }
        }
        Ok(())
    }

    fn event_pattern(&mut self) -> Res<EventPattern> {
        let event = self.name("an event, such as `Message(m)`")?;
        self.need("(")?;
        let n = self.name("a name for the event, or `_`")?;
        self.need(")")?;
        Ok(EventPattern {
            event,
            bind: (n.text != "_").then_some(n),
        })
    }

    fn condition(&mut self) -> Res<Option<Expr>> {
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

    fn data(&mut self) -> Res<Data> {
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
        Ok(Data {
            name,
            fields,
            writers,
            has_keep,
        })
    }

    fn rule(&mut self) -> Res<Rule> {
        let span = self.span();
        let allow = self.is_word("allow");
        self.next();
        let action = match self.word().and_then(unsupported) {
            Some(_) => return self.unexpected("an action"),
            None => self.name("the name of an action")?,
        };
        if self.is(".") {
            let span = self.span();
            return self.error(Diag::new(
                span,
                "Rules for the actions of a box are not supported yet",
            ));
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

    // Statements

    fn block(&mut self) -> Res<Block> {
        self.need("{")?;
        self.deeper(|p| {
            let mut block = Block::default();
            while !p.is("}") && !p.at_end() && p.errors.len() < MAX_ERRORS {
                let from = p.at;
                match p.stmt() {
                    Ok((stmt, depth)) => {
                        block.depth = block.depth.max(depth + 1);
                        if block.depth > MAX_DEPTH {
                            return p.error(too_deep(stmt.span));
                        }
                        block.stmts.push(stmt);
                    }
                    Err(Failed) => p.recover(from, None),
                }
            }
            p.need("}")?;
            Ok(block)
        })
    }

    /// Gives the statement and its depth.
    fn stmt(&mut self) -> Res<(Stmt, usize)> {
        let span = self.span();
        let done = |p: &Self, kind, depth| {
            Ok((
                Stmt {
                    kind,
                    span: span.to(p.last_span()),
                },
                depth,
            ))
        };
        let Some(word) = self.word().map(str::to_string) else {
            let e = self.expr()?;
            let d = e.depth;
            return done(self, StmtKind::Expr(e), d);
        };
        match word.as_str() {
            "let" | "var" => {
                self.next();
                let name = self.name("a name")?;
                self.need("=")?;
                let value = self.expr()?;
                let d = value.depth;
                let mutable = word == "var";
                done(
                    self,
                    StmtKind::Let {
                        name,
                        mutable,
                        value,
                    },
                    d,
                )
            }
            "if" => {
                self.next();
                if self.is_word("let") {
                    let span = self.span();
                    return self.error(
                        Diag::new(span, "`if let` is not supported yet").hint("Use `match`"),
                    );
                }
                let cond = self.expr()?;
                let then = self.block()?;
                let mut other = None;
                if self.eat_word("else") {
                    other = Some(if self.is_word("if") {
                        let (inner, d) = self.deeper(|p| p.stmt())?;
                        Block {
                            stmts: vec![inner],
                            depth: d + 1,
                        }
                    } else {
                        self.block()?
                    });
                }
                let d = cond
                    .depth
                    .max(then.depth)
                    .max(other.as_ref().map_or(0, |b| b.depth))
                    + 1;
                if d > MAX_DEPTH {
                    return self.error(too_deep(span));
                }
                done(self, StmtKind::If { cond, then, other }, d)
            }
            "for" => {
                self.next();
                let name = self.name("a name for each item")?;
                self.need_word("in")?;
                let list = self.expr()?;
                if self.is("..") {
                    let span = self.span();
                    return self.error(
                        Diag::new(span, "Ranges are not supported yet")
                            .hint("Loop over a list, such as `[1, 2, 3]`"),
                    );
                }
                let body = self.block()?;
                let d = list.depth.max(body.depth) + 1;
                done(self, StmtKind::For { name, list, body }, d)
            }
            "return" => {
                self.next();
                if !self.is("}") && !self.token().fresh {
                    let span = self.span();
                    return self.error(Diag::new(
                        span,
                        "`return` here takes no value and must end its line",
                    ));
                }
                done(self, StmtKind::Return, 0)
            }
            "wait" => {
                self.next();
                if !self.is_word("for") {
                    let span = self.span();
                    return self.error(
                        Diag::new(
                            span,
                            "Waiting for an event or a result is not supported yet",
                        )
                        .hint("Only a plain pause works, such as `wait for 3.seconds`"),
                    );
                }
                self.next();
                let e = self.expr()?;
                if matches!(&e.kind, ExprKind::Call(..)) {
                    return self.error(
                        Diag::new(
                            e.span,
                            "Waiting for an event or a result is not supported yet",
                        )
                        .hint("Only a plain pause works, such as `wait for 3.seconds`"),
                    );
                }
                let d = e.depth;
                done(self, StmtKind::Wait(e), d)
            }
            "cancel" => {
                self.next();
                if self.eat_word("all") {
                    return done(self, StmtKind::CancelAll, 0);
                }
                let named = !self.token().fresh && self.word().is_some_and(|w| !reserved(w));
                if named {
                    let n = self.name("a name")?;
                    if self.is("(") && !self.token().fresh {
                        let span = self.span();
                        return self.error(
                            Diag::new(span, "Cancelling work by its key is not supported yet")
                                .hint("`cancel NAME` stops the work of every key of that name"),
                        );
                    }
                    return done(self, StmtKind::CancelName(n), 0);
                }
                done(self, StmtKind::CancelSelf, 0)
            }
            "handled" => {
                self.next();
                done(self, StmtKind::Handled, 0)
            }
            "do" => {
                self.next();
                let name = self.name("the name of some work")?;
                self.need("(")?;
                let mut args = Vec::new();
                while !self.is(")") {
                    args.push(self.expr()?);
                    if !self.eat(",") {
                        break;
                    }
                }
                self.need(")")?;
                let d = args.iter().map(|a| a.depth).max().unwrap_or(0) + 1;
                done(self, StmtKind::Do { name, args }, d)
            }
            _ => {
                if self.ahead_is(1, "=") {
                    let name = self.name("a name")?;
                    self.next();
                    let value = self.expr()?;
                    let d = value.depth;
                    return done(self, StmtKind::Assign { name, value }, d);
                }
                let e = self.expr()?;
                if self.is_word("later") {
                    return self.unexpected("the end of this line");
                }
                let d = e.depth;
                done(self, StmtKind::Expr(e), d)
            }
        }
    }

    // Expressions

    fn make(&mut self, kind: ExprKind, span: Span, inner: usize) -> Res<Expr> {
        let depth = inner + 1;
        if depth > MAX_DEPTH {
            return self.error(too_deep(span));
        }
        Ok(Expr { kind, span, depth })
    }

    fn expr(&mut self) -> Res<Expr> {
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
                left = p.make(
                    ExprKind::Bin(op, Box::new(left), Box::new(right)),
                    span,
                    inner,
                )?;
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
                if n.text == "usd" {
                    return self.error(Diag::new(n.span, "Money is not supported yet"));
                }
                let (s, d) = (e.span.to(n.span), e.depth);
                e = self.make(ExprKind::Field(Box::new(e), n), s, d)?;
            } else if self.is("(") && !fresh {
                let args = self.args()?;
                let d = args.iter().map(|a| a.value.depth).max().unwrap_or(0);
                let (s, d) = (e.span.to(self.last_span()), d.max(e.depth));
                e = self.make(ExprKind::Call(Box::new(e), args), s, d)?;
            } else if self.eat("?") {
                let (s, d) = (e.span.to(self.last_span()), e.depth);
                e = self.make(ExprKind::Try(Box::new(e)), s, d)?;
            } else if self.is("[") && !fresh {
                let span = self.span();
                return self.error(
                    Diag::new(span, "Picking an item by its place is not supported yet")
                        .hint("Use `for`, `first`, `last` or `take`"),
                );
            } else {
                return Ok(e);
            }
        }
    }

    fn args(&mut self) -> Res<Vec<Arg>> {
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
        match self.token().tok.clone() {
            Tok::Int(n) => {
                self.next();
                self.make(ExprKind::Int(n), span, 0)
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
                "wait" => self.error(Diag::new(
                    span,
                    "Waiting for an event or a result is not supported yet",
                )),
                "file" if self.ahead_is(1, "(") => self.error(Diag::new(
                    span,
                    "Prompt files are only supported in `role file(...)` for now",
                )),
                "if" => self.error(
                    Diag::new(span, "`if` cannot be used as a value")
                        .hint("Use `match`, or a `var`"),
                ),
                w if unsupported(w).is_some() && w != "from" => self.unexpected("a value"),
                w if reserved(w)
                    && !matches!(
                        w,
                        "role" | "now" | "count" | "report" | "Context" | "Some" | "None"
                    ) =>
                {
                    self.unexpected("a value")
                }
                _ => {
                    self.next();
                    self.make(ExprKind::Name(w), span, 0)
                }
            },
            _ => self.unexpected("a value"),
        }
    }

    fn text_parts(&mut self, pieces: Vec<Piece>, whole: Span) -> Res<(Vec<Part>, usize)> {
        let mut parts = Vec::new();
        let mut depth = 0;
        for piece in pieces {
            match piece {
                Piece::Plain(s) => parts.push(Part::Plain(s)),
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
                    parts.push(Part::Value(value));
                }
            }
        }
        Ok((parts, depth))
    }

    fn match_expr(&mut self) -> Res<Expr> {
        let span = self.span();
        self.next();
        let subject = self.expr()?;
        self.need("{")?;
        let mut depth = subject.depth;
        let mut arms = Vec::new();
        while !self.is("}") && !self.at_end() {
            let start = self.span();
            let mut patterns = vec![self.pattern()?];
            while self.eat_word("or") {
                patterns.push(self.pattern()?);
            }
            let guard = self.condition()?;
            let span = start.to(self.last_span());
            self.need("=>")?;
            let body = if self.is("{") {
                ArmBody::Block(self.block()?)
            } else {
                let e = self.expr()?;
                if self.is_word("later") {
                    return self.unexpected("the end of this line");
                }
                ArmBody::Expr(e)
            };
            depth = depth
                .max(match &body {
                    ArmBody::Block(b) => b.depth,
                    ArmBody::Expr(e) => e.depth,
                })
                .max(guard.as_ref().map_or(0, |g| g.depth));
            arms.push(Arm {
                patterns,
                guard,
                body,
                span,
            });
            self.eat(",");
        }
        self.need("}")?;
        self.make(
            ExprKind::Match(Box::new(subject), arms),
            span.to(self.last_span()),
            depth,
        )
    }

    fn pattern(&mut self) -> Res<Pattern> {
        self.deeper(|p| {
            let span = p.span();
            match p.token().tok.clone() {
                Tok::Int(n) => {
                    p.next();
                    Ok(Pattern::Int(n, span))
                }
                Tok::Text(pieces) => {
                    let text = match pieces.as_slice() {
                        [] => String::new(),
                        [Piece::Plain(s)] => s.clone(),
                        _ => {
                            return p.error(
                                Diag::new(span, "A pattern can only hold fixed text")
                                    .hint("Bind a name and compare it after `if`"),
                            );
                        }
                    };
                    p.next();
                    Ok(Pattern::Text(text, span))
                }
                Tok::Word(w) if w == "_" => {
                    p.next();
                    Ok(Pattern::Any)
                }
                Tok::Word(w) if w == "true" || w == "false" => {
                    p.next();
                    Ok(Pattern::Bool(w == "true", span))
                }
                Tok::Word(w) => {
                    p.next();
                    let name = Name { text: w, span };
                    if !name.text.starts_with(|c: char| c.is_ascii_uppercase()) {
                        return Ok(Pattern::Bind(name));
                    }
                    let mut inner = None;
                    if p.eat("(") {
                        inner = Some(Box::new(p.pattern()?));
                        p.need(")")?;
                    }
                    Ok(Pattern::Variant(name, inner))
                }
                _ => p.unexpected("a pattern, such as `Done(r)` or `_`"),
            }
        })
    }
}

fn too_deep(span: Span) -> Diag {
    Diag::new(span, "This code is nested too deeply").hint("Split it with `let`")
}

/// Milliseconds in one of a unit of time.
pub fn unit_ms(unit: &str) -> Option<i64> {
    Some(match unit {
        "millisecond" | "milliseconds" => 1,
        "second" | "seconds" => 1000,
        "minute" | "minutes" => 60_000,
        "hour" | "hours" => 3_600_000,
        "day" | "days" => 86_400_000,
        "year" | "years" => 365 * 86_400_000,
        _ => return None,
    })
}
