//! Turns source text into tokens. Never fails: problems are collected and lexing goes on.

use rust_decimal::Decimal;

use crate::diag::{Diag, Span, is_bidi};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Word(String),
    Int(i64),
    Decimal(Decimal),
    Text(Vec<Piece>),
    Sym(&'static str),
    End,
}

/// Part of a text: plain characters, or the tokens of a `{value}` inside it.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Plain(String),
    Value(Vec<Token>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    /// True for the first token on its line. Lets a statement end without a semicolon.
    pub fresh: bool,
}

const SYMBOLS: [&str; 31] = [
    "=>", "->", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "..", "|", "(", ")", "{", "}", "[",
    "]", ",", ":", ".", "=", "<", ">", "+", "-", "*", "/", "%", "?", "@",
];

/// Texts inside values inside texts, and so on.
const MAX_TEXT_DEPTH: usize = 8;

/// The byte order mark.
pub const MARK: char = '\u{FEFF}';

/// Reads `text` from the place `from` on. The places of its tokens count from the start.
pub fn lex(text: &str, from: usize) -> (Vec<Token>, Vec<Diag>) {
    // Some editors put a mark at the start of a file. It is no part of the program.
    let mark = from == 0 && text.starts_with(MARK);
    let mut lx = Lexer {
        text,
        at: if mark { MARK.len_utf8() } else { from },
        fresh: true,
        errors: Vec::new(),
    };
    let mut tokens = lx.tokens(0);
    let end = text.len();
    tokens.push(Token {
        tok: Tok::End,
        span: Span::new(end, end),
        fresh: true,
    });
    (tokens, lx.errors)
}

struct Lexer<'a> {
    text: &'a str,
    at: usize,
    fresh: bool,
    errors: Vec<Diag>,
}

impl Lexer<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn take_while(&mut self, f: impl Fn(char) -> bool) -> String {
        let taken: String = self.rest().chars().take_while(|c| f(*c)).collect();
        self.at += taken.len();
        taken
    }

    /// With `depth` 0 this reads the whole file. Deeper, it reads a `{value}` in a text and
    /// stops before its closing brace, or at the end of the line.
    fn tokens(&mut self, depth: usize) -> Vec<Token> {
        let mut out = Vec::new();
        let mut braces = 0usize;
        while let Some(c) = self.peek() {
            let start = self.at;
            if c == '\n' {
                if depth > 0 {
                    break;
                }
                self.fresh = true;
                self.at += 1;
                continue;
            }
            if c == ' ' || c == '\t' || c == '\r' {
                self.at += 1;
                continue;
            }
            if self.rest().starts_with("//") && depth == 0 {
                self.take_while(|c| c != '\n');
                continue;
            }
            if depth > 0 && c == '}' && braces == 0 {
                break;
            }
            let tok = if c.is_ascii_alphabetic() || c == '_' {
                Tok::Word(self.take_while(|c| c.is_ascii_alphanumeric() || c == '_'))
            } else if c.is_ascii_digit() {
                self.number()
            } else if c == '"' {
                self.string(depth)
            } else if let Some(sym) = SYMBOLS.iter().find(|s| self.rest().starts_with(**s)) {
                self.at += sym.len();
                match *sym {
                    "{" => braces += 1,
                    "}" => braces = braces.saturating_sub(1),
                    _ => {}
                }
                Tok::Sym(sym)
            } else {
                self.at += c.len_utf8();
                let shown: String = c.escape_debug().collect();
                let text = if c == '$' {
                    "Money is not supported yet".into()
                } else {
                    format!("The character `{shown}` has no meaning here")
                };
                self.errors.push(Diag::new(Span::new(start, self.at), text));
                continue;
            };
            out.push(Token {
                tok,
                span: Span::new(start, self.at),
                fresh: std::mem::take(&mut self.fresh),
            });
        }
        out
    }

    fn number(&mut self) -> Tok {
        let start = self.at;
        let digits = self.take_while(|c| c.is_ascii_digit() || c == '_');
        let mut rest = self.rest().chars();
        if rest.next() == Some('.') && rest.next().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
            let after = self.take_while(|c| c.is_ascii_digit() || c == '_');
            let written = format!("{digits}.{after}").replace('_', "");
            return match Decimal::from_str_exact(&written) {
                Ok(n) => Tok::Decimal(n),
                Err(_) => {
                    self.errors.push(
                        Diag::new(Span::new(start, self.at), "This number has too many digits")
                            .hint("A `Decimal` holds up to 28 digits"),
                    );
                    Tok::Decimal(Decimal::ZERO)
                }
            };
        }
        match digits.replace('_', "").parse() {
            Ok(n) => Tok::Int(n),
            Err(_) => {
                self.errors.push(Diag::new(
                    Span::new(start, self.at),
                    "This number is too large",
                ));
                Tok::Int(0)
            }
        }
    }

    fn string(&mut self, depth: usize) -> Tok {
        let start = self.at;
        self.at += 1;
        let mut pieces = Vec::new();
        let mut plain = String::new();
        loop {
            let at = self.at;
            let Some(c) = self.peek().filter(|c| *c != '\n') else {
                self.errors.push(
                    Diag::new(
                        Span::new(start, self.at),
                        "This text has no closing quote on its line",
                    )
                    .hint("Close it with \", and write a line break inside a text as \\n"),
                );
                break;
            };
            self.at += c.len_utf8();
            match c {
                '"' => break,
                '\\' => match self.peek() {
                    Some(e @ ('n' | 't' | 'r' | '"' | '\\')) => {
                        self.at += 1;
                        plain.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            other => other,
                        });
                    }
                    _ => self.errors.push(
                        Diag::new(Span::new(at, self.at), "Unknown escape in a text")
                            .hint("The escapes are \\n, \\t, \\r, \\\" and \\\\"),
                    ),
                },
                '{' if self.peek() == Some('{') => {
                    self.at += 1;
                    plain.push('{');
                }
                '{' => {
                    if depth >= MAX_TEXT_DEPTH {
                        self.errors.push(Diag::new(
                            Span::new(at, self.at),
                            "Texts are nested too deeply",
                        ));
                        self.take_while(|c| c != '\n');
                        break;
                    }
                    let tokens = self.tokens(depth + 1);
                    if self.peek() == Some('}') {
                        self.at += 1;
                    } else {
                        self.errors.push(
                            Diag::new(Span::new(at, self.at), "This `{` is never closed")
                                .hint("Write {{ to get a brace in the text"),
                        );
                        break;
                    }
                    if !plain.is_empty() {
                        pieces.push(Piece::Plain(std::mem::take(&mut plain)));
                    }
                    pieces.push(Piece::Value(tokens));
                }
                c if is_bidi(c) || (c.is_control() && c != '\t') => {
                    self.errors.push(
                        Diag::new(
                            Span::new(at, self.at),
                            "This text holds an invisible control character",
                        )
                        .hint("It can make the code read as something else. Remove it"),
                    );
                }
                c => plain.push(c),
            }
        }
        if !plain.is_empty() {
            pieces.push(Piece::Plain(plain));
        }
        Tok::Text(pieces)
    }
}
