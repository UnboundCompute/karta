//! Compile errors: where, what, and how to fix it.

use crate::lexer::MARK;
use crate::secret;
use std::fmt::Write;
use std::sync::Arc;

/// A byte range in the source text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
    pub fn to(self, other: Span) -> Span {
        Span::new(self.start.min(other.start), self.end.max(other.end))
    }
}

#[derive(Clone, Debug)]
pub struct Diag {
    pub span: Span,
    pub message: String,
    pub hint: Option<String>,
    /// The file it is in, if that is an imported one.
    pub source: Option<Arc<Source>>,
}

impl Diag {
    pub fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
            hint: None,
            source: None,
        }
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// A source file and its name, used to print errors.
#[derive(Clone, Debug)]
pub struct Source {
    pub name: String,
    pub text: String,
}

/// Lines longer than this are cut around the error when printed.
const MAX_SHOWN: usize = 160;

impl Source {
    /// Line and column, both from 1. Columns count characters, not bytes.
    pub fn line_col(&self, at: usize) -> (usize, usize) {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        let before = &self.text[..at];
        let line = before.matches('\n').count() + 1;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let before = before[start..].trim_start_matches(MARK);
        (line, before.chars().count() + 1)
    }

    /// `source` is the text with everything hidden that may be a key.
    fn render(&self, source: &str, d: &Diag) -> String {
        let (line, col) = self.line_col(d.span.start);
        let text = source.split('\n').nth(line - 1).unwrap_or("");
        let text = text.strip_suffix('\r').unwrap_or(text);
        let text = text.trim_start_matches(MARK);
        let (end_line, end_col) = self.line_col(d.span.end);
        let line_len = text.chars().count();
        let width = if end_line == line {
            end_col.saturating_sub(col)
        } else {
            (line_len + 1).saturating_sub(col)
        }
        .max(1);
        let skip = if col > MAX_SHOWN { col - 40 } else { 0 };
        let shown: String = text
            .chars()
            .skip(skip)
            .take(MAX_SHOWN)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let width = width.min(MAX_SHOWN.saturating_sub(col - 1 - skip).max(1));
        let num = line.to_string();
        let pad = " ".repeat(num.len());
        let mut out = String::new();
        let _ = writeln!(out, "error: {}", clean(&secret::hide_keys(&d.message)));
        let _ = writeln!(out, "{pad}--> {}:{line}:{col}", clean(&self.name));
        let _ = writeln!(out, "{pad} |");
        let _ = writeln!(out, "{num} | {shown}");
        let _ = writeln!(
            out,
            "{pad} | {}{}",
            " ".repeat(col - 1 - skip),
            "^".repeat(width)
        );
        if let Some(h) = &d.hint {
            let _ = writeln!(out, "{pad} = hint: {}", clean(&secret::hide_keys(h)));
        }
        out
    }

    /// Shows each error and its line, without anything that may be a key.
    pub fn render_all(&self, diags: &[Diag]) -> String {
        let source = secret::hide_in_source(&self.text);
        let shown: Vec<String> = diags
            .iter()
            .map(|d| match &d.source {
                Some(s) => s.render(&secret::hide_in_source(&s.text), d),
                None => self.render(&source, d),
            })
            .collect();
        shown.join("\n")
    }
}

/// Replaces characters that could drive a terminal. Newlines and tabs stay, because they are
/// ordinary text. Direction overrides go too: they can make text read as something else.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            c if c.is_control() || is_bidi(c) => '\u{FFFD}',
            c => c,
        })
        .collect()
}

pub fn is_bidi(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}
