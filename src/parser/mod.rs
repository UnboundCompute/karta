//! Hand written parser.
//!
//! It never skips something it does not understand: every unknown word is an error, so a
//! safety rule can not be read and then quietly ignored. After an error it moves to the next
//! statement or declaration and goes on, so one run shows several errors.

mod agent;
mod case;
mod data;
mod decl;
mod details;
mod expr;
mod flow;
mod lines;
mod matching;
mod outside;
mod stmt;
mod tell;
mod time;
mod tool;
mod types;
mod words;

pub use tool::{CHAT, FILES, MESSAGE, ROLE};
use words::soft;
pub use words::{TOP_WORDS, called, reserved, unit_ms, unsupported};

use std::collections::BTreeSet;

use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{Tok, Token, lex};
use expr::too_deep;

/// Limits how far constructs may nest, counted over the whole tree. The rest of the program
/// walks the tree with plain recursion, so this is what keeps the stack safe.
const MAX_DEPTH: usize = 100 * NEST;
/// What one thing inside another counts.
const NEST: usize = 20;
/// A chain is not nested for a reader, and its links cost less stack. So one more term of a
/// sum, one more `.field` or call, and one more `else if` count less.
const TERM: usize = 1;
const LINK: usize = 4;
const NEXT_IF: usize = 10;
const MAX_ERRORS: usize = 30;

/// Reads one file, which stands in `text` from the place `from` to the end.
pub fn parse(text: &str, from: usize) -> (File, Vec<Diag>) {
    let (tokens, errors) = lex(text, from);
    let mut p = Parser {
        tokens,
        at: 0,
        errors,
        depth: 0,
        discreet: false,
        waits: Vec::new(),
        told: Vec::new(),
        named: BTreeSet::new(),
        text_len: text.len(),
        heads: false,
    };
    let mut file = p.file();
    file.told = p.told;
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
    /// Events that the code of this agent waits for.
    waits: Vec<EventPattern>,
    /// Names of agents, each with an event that some code tells it.
    told: Vec<(String, String)>,
    /// Words of the language that the program uses as names.
    named: BTreeSet<String>,
    text_len: usize,
    /// While reading whom a case is for, which brackets with its details may follow.
    heads: bool,
}

impl Parser {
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

    fn error<T>(&mut self, d: Diag) -> Res<T> {
        self.errors.push(d);
        Err(Failed)
    }

    fn shown(&self) -> String {
        match &self.token().tok {
            Tok::Word(_) | Tok::Int(_) | Tok::Decimal(_) if self.discreet => {
                "something else".into()
            }
            Tok::Word(w) => format!("`{w}`"),
            Tok::Int(n) => format!("`{n}`"),
            Tok::Decimal(n) => format!("`{n}`"),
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
                if soft(&text) || unsupported(&text).is_some() {
                    self.named.insert(text.clone());
                }
                Ok(Name { text, span })
            }
            None => self.unexpected(wanted),
        }
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        self.deeper_by(NEST, f)
    }

    fn deeper_by<T>(&mut self, by: usize, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.depth >= MAX_DEPTH {
            let span = self.span();
            return self.error(too_deep(span));
        }
        self.depth += by;
        let r = f(self);
        self.depth -= by;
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
}
