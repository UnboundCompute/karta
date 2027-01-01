//! Turns YAML into a tree that knows where each part stands.

use saphyr_parser::{Event, Parser, ScalarStyle};

use crate::diag::{Diag, Span};

/// Keeps a file of brackets from filling the stack.
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug)]
pub(super) struct Node {
    pub(super) kind: Kind,
    pub(super) span: Span,
}

#[derive(Clone, Debug)]
pub(super) enum Kind {
    /// Nothing was written after the colon.
    Nothing,
    /// A text, and whether it stood there without quotes.
    Scalar(String, bool),
    List(Vec<Node>),
    Map(Vec<(Name, Node)>),
}

#[derive(Clone, Debug)]
pub(super) struct Name {
    pub(super) text: String,
    pub(super) span: Span,
}

struct Reader<'a> {
    parser: Parser<'a, saphyr_parser::StrInput<'a>>,
    /// Where each character starts: the parser counts characters, and errors need bytes.
    starts: Vec<usize>,
    text: &'a str,
}

type Res<T> = Result<T, Diag>;

/// An empty file gives `Nothing`.
pub(super) fn tree(text: &str) -> Res<Node> {
    let mut starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    starts.push(text.len());
    let mut reader = Reader {
        parser: Parser::new_from_str(text),
        starts,
        text,
    };
    let mut root = None;
    loop {
        let (event, span) = reader.next()?;
        match event {
            Event::StreamEnd => break,
            Event::StreamStart | Event::DocumentStart(_) | Event::DocumentEnd | Event::Nothing => {}
            other if root.is_none() => root = Some(reader.node(other, span, 0)?),
            _ => {
                return Err(Diag::new(span, "This file holds more than one document")
                    .hint("Keep everything in one, without a line of `---` between"));
            }
        }
    }
    Ok(root.unwrap_or(Node {
        kind: Kind::Nothing,
        span: Span::default(),
    }))
}

impl<'a> Reader<'a> {
    fn at(&self, index: usize) -> usize {
        let last = self.text.len();
        self.starts.get(index).copied().unwrap_or(last)
    }

    fn next(&mut self) -> Res<(Event<'a>, Span)> {
        match self.parser.next_event() {
            None => Ok((Event::StreamEnd, Span::default())),
            Some(Ok((event, span))) => {
                let (start, end) = (self.at(span.start.index()), self.at(span.end.index()));
                // A block may end on the next line, which is not what the mark should show.
                let shown = self.text[start..end.max(start)].trim_end();
                Ok((event, Span::new(start, start + shown.len())))
            }
            Some(Err(e)) => {
                let at = self.at(e.marker().index());
                Err(Diag::new(
                    Span::new(at, at),
                    format!("This is not correct YAML: {}", e.info()),
                )
                .hint("Write `name: value`, and put what belongs to a name below it, two spaces further in"))
            }
        }
    }

    fn node(&mut self, event: Event<'a>, span: Span, depth: usize) -> Res<Node> {
        if depth > MAX_DEPTH {
            return Err(Diag::new(span, "This has too many levels"));
        }
        let plain = |anchor: usize, tagged: bool| {
            if anchor == 0 && !tagged {
                return Ok(());
            }
            Err(
                Diag::new(span, "`&`, `*` and `!` names of YAML are not used here")
                    .hint("Write the value itself, or put it in quotes"),
            )
        };
        let kind = match event {
            Event::Scalar(text, style, anchor, tag) => {
                plain(anchor, tag.is_some())?;
                let bare = style == ScalarStyle::Plain;
                if bare && matches!(&*text, "" | "~" | "null") {
                    Kind::Nothing
                } else {
                    Kind::Scalar(text.into_owned(), bare)
                }
            }
            Event::SequenceStart(anchor, tag) => {
                plain(anchor, tag.is_some())?;
                let mut items = Vec::new();
                loop {
                    match self.next()? {
                        (Event::SequenceEnd, _) => break,
                        (event, span) => items.push(self.node(event, span, depth + 1)?),
                    }
                }
                Kind::List(items)
            }
            Event::MappingStart(anchor, tag) => {
                plain(anchor, tag.is_some())?;
                Kind::Map(self.map(depth)?)
            }
            _ => {
                return Err(
                    Diag::new(span, "`&`, `*` and `!` names of YAML are not used here")
                        .hint("Write the value itself, or put it in quotes"),
                );
            }
        };
        Ok(Node { kind, span })
    }

    fn map(&mut self, depth: usize) -> Res<Vec<(Name, Node)>> {
        let mut out: Vec<(Name, Node)> = Vec::new();
        loop {
            let (event, span) = self.next()?;
            let name = match event {
                Event::MappingEnd => return Ok(out),
                Event::Scalar(text, _, 0, None) => Name {
                    text: text.into_owned(),
                    span,
                },
                _ => return Err(Diag::new(span, "This must be a plain name")),
            };
            if out.iter().any(|(n, _)| n.text == name.text) {
                return Err(
                    Diag::new(name.span, "This name is written twice").hint("Keep one of the two")
                );
            }
            let (event, span) = self.next()?;
            let mut value = self.node(event, span, depth + 1)?;
            if matches!(value.kind, Kind::Nothing) {
                value.span = name.span;
            }
            out.push((name, value));
        }
    }
}
