//! The steps of a piece of code, as far as they can be seen from outside: what it sends, asks,
//! changes and waits for, and on what this depends.

use super::deeds::Deeds;
use crate::ast::{ArmBody, Block, Expr, ExprKind, StepDoes, Stmt, StmtKind};
use crate::diag::Span;
use crate::import::{self, Loaded};
use crate::lexer::{Tok, Token, lex};

/// Longer lines are cut.
const WIDTH: usize = 100;

/// A line, and what hangs below it.
pub struct Node {
    pub(super) text: String,
    kids: Vec<Node>,
}

impl Node {
    pub fn new(text: impl Into<String>, kids: Vec<Node>) -> Node {
        let text = text.into();
        Node { text, kids }
    }

    fn only_leaves(&self) -> bool {
        match self.kids.is_empty() {
            true => ["break", "continue"].contains(&self.text.as_str()),
            false => self.kids.iter().all(Node::only_leaves),
        }
    }

    pub fn leaf(text: impl Into<String>) -> Node {
        Node::new(text, Vec::new())
    }
}

pub fn write(out: &mut String, nodes: &[Node], before: &str) {
    for (i, n) in nodes.iter().enumerate() {
        let (turn, below) = match i + 1 == nodes.len() {
            true => ("└─ ", "   "),
            false => ("├─ ", "│  "),
        };
        *out += &format!("{before}{turn}{}\n", n.text);
        write(out, &n.kids, &format!("{before}{below}"));
    }
}

pub struct Flow<'a> {
    loaded: &'a Loaded,
    deeds: Deeds,
    /// Every wait, with the code it stands in.
    pub timers: Vec<Node>,
    home: String,
}

impl<'a> Flow<'a> {
    pub fn new(loaded: &'a Loaded) -> Flow<'a> {
        Flow {
            loaded,
            deeds: Deeds::new(loaded),
            timers: Vec::new(),
            home: String::new(),
        }
    }

    pub fn reaches(&self, name: &str) -> bool {
        self.deeds.has(name)
    }

    /// Where something stands, as it is put behind its line.
    pub fn place(&self, at: usize) -> String {
        let found = import::find(&self.loaded.places, at);
        match found.name() {
            Some(file) => format!("  [{file}:{}]", found.line(at)),
            None => format!("  [{}]", found.line(at)),
        }
    }

    /// A piece of code with a name of its own.
    pub fn home(&mut self, text: String, at: usize, body: &Block) -> Node {
        self.home.clone_from(&text);
        let kids = self.block(body);
        Node::new(text + &self.place(at), kids)
    }

    /// The same for code that can end with a `cleanup`.
    pub fn work(&mut self, text: String, at: usize, body: &Block, cleanup: Option<&Block>) -> Node {
        let mut node = self.home(text, at, body);
        if let Some(block) = cleanup {
            node.kids.push(Node::new("cleanup", self.block(block)));
        }
        node
    }

    /// The text up to the block that follows, on one line and without comments.
    pub fn head(&self, span: Span) -> String {
        let text = &self.loaded.source.text[span.start..span.end];
        let tokens = lex(text, 0).0;
        let mut open = 0;
        let end = tokens.iter().position(|t| {
            match t.tok {
                Tok::Sym("(" | "[") => open += 1,
                Tok::Sym(")" | "]") => open -= 1,
                Tok::Sym("{") => return open == 0,
                _ => {}
            }
            false
        });
        line(text, &tokens[..end.unwrap_or(tokens.len())])
    }

    /// The same, however long it is.
    pub fn in_full(&self, span: Span) -> String {
        let text = &self.loaded.source.text[span.start..span.end];
        words(text, &lex(text, 0).0)
    }

    /// A path written at this place, as seen from the folder of the program.
    pub fn path(&self, at: usize, path: &str) -> String {
        import::find(&self.loaded.places, at).path(path)
    }

    fn whole(&self, span: Span) -> String {
        let text = &self.loaded.source.text[span.start..span.end];
        line(text, &lex(text, 0).0)
    }

    pub fn block(&mut self, block: &Block) -> Vec<Node> {
        block.stmts.iter().flat_map(|s| self.stmt(s)).collect()
    }

    /// Each kind with a block of its own is a branch. A new kind of statement is shown as it
    /// is written until it gets a line here.
    pub(super) fn stmt(&mut self, s: &Stmt) -> Vec<Node> {
        let head = || self.head(s.span);
        match &s.kind {
            StmtKind::If {
                cond: of,
                then,
                other,
            }
            | StmtKind::IfLet {
                value: of,
                then,
                other,
                ..
            } => {
                let text = head();
                let does = self.deeds.has_one(of);
                self.branches(does, vec![(text, then)], other.as_ref())
            }
            StmtKind::For { list: of, body, .. } | StmtKind::While { cond: of, body } => {
                let text = head();
                let does = self.deeds.has_one(of);
                let mut nodes = self.branches(does, vec![(text, body)], None);
                // Leaving a loop that does nothing else is nothing either.
                if !does && nodes.iter().all(Node::only_leaves) {
                    nodes.clear();
                }
                nodes
            }
            StmtKind::Try { body, name, except } => {
                let name = name.as_ref().map_or("", |n| n.text.as_str());
                let except = (format!("except {name}").trim_end().into(), except);
                self.branches(false, vec![("try".into(), body), except], None)
            }
            StmtKind::Let { value, .. } | StmtKind::Expr(value) => self.value(s.span, value, false),
            StmtKind::Assign { path, value, .. } => {
                let does = self.deeds.in_assign(path, value);
                self.value(s.span, value, does)
            }
            StmtKind::Return(Some(value)) => self.value(s.span, value, true),
            StmtKind::Step(step) => {
                let mut nodes = match &step.does {
                    StepDoes::Value(e) => self.value(step.head, e, true),
                    StepDoes::Find(..) => vec![Node::leaf(self.whole(step.head))],
                    StepDoes::Block(b) => vec![Node::new(self.whole(step.head), self.block(b))],
                };
                if let Some(b) = &step.other {
                    nodes.push(Node::new("else", self.block(b)));
                }
                if let Some((name, b)) = &step.except {
                    let name = name.as_ref().map_or("", |n| n.text.as_str());
                    nodes.push(Node::new(
                        format!("except {name}").trim_end(),
                        self.block(b),
                    ));
                }
                nodes
            }
            StmtKind::Tool(t) => self.functions("tool", std::iter::once(&t.fun)),
            StmtKind::Inner(case) => {
                let text = self.head(case.span) + &self.place(case.span.start);
                let mut node = Node::new(text, self.block(&case.body));
                if let Some(b) = &case.cleanup {
                    node.kids.push(Node::new("cleanup", self.block(b)));
                }
                vec![node]
            }
            StmtKind::Remember(_)
            | StmtKind::Remind(..)
            | StmtKind::Wait(_)
            | StmtKind::WaitEvent(_) => {
                let text = self.whole(s.span);
                let place = self.place(s.span.start);
                let timer = format!("{text}, in {}{place}", self.home);
                self.timers.push(Node::leaf(timer));
                vec![Node::leaf(text)]
            }
            _ => vec![Node::leaf(self.whole(s.span))],
        }
    }

    /// Blocks of which one runs, in their order. Nothing if none of them does anything, and
    /// what decides between them does nothing either.
    fn branches(
        &mut self,
        does: bool,
        parts: Vec<(String, &Block)>,
        other: Option<&Block>,
    ) -> Vec<Node> {
        let mut nodes = Vec::new();
        for (text, block) in parts {
            nodes.push(Node::new(text, self.block(block)));
        }
        match other.map(|b| (b, b.stmts.as_slice())) {
            // `else if` goes on at the same height.
            Some((_, [one]))
                if matches!(one.kind, StmtKind::If { .. } | StmtKind::IfLet { .. }) =>
            {
                let mut more = self.stmt(one);
                if let Some(first) = more.first_mut() {
                    first.text.insert_str(0, "else ");
                }
                nodes.extend(more);
            }
            Some((block, _)) => nodes.push(Node::new("else", self.block(block))),
            None => {}
        }
        match !does && nodes.iter().all(|n| n.kids.is_empty()) {
            true => Vec::new(),
            false => nodes,
        }
    }

    /// The line that stands at `span` and works out a value.
    pub(super) fn value(&mut self, span: Span, value: &Expr, always: bool) -> Vec<Node> {
        let mut inner = value;
        while let ExprKind::Try(of) = &inner.kind {
            inner = of;
        }
        let does = self.deeds.has_one(value);
        let kids = match &inner.kind {
            _ if !does && !always => return Vec::new(),
            ExprKind::Match(_, arms) => {
                let mut kids = Vec::new();
                for arm in arms {
                    let body = match &arm.body {
                        ArmBody::Block(block) => self.block(block),
                        ArmBody::Expr(e) => self.value(e.span, e, true),
                    };
                    kids.push(Node::new(self.pattern(arm.span), body));
                }
                kids
            }
            ExprKind::Parallel(_, _, body) => self.block(body),
            ExprKind::If(choice) => {
                let before = self.whole(Span::new(span.start, inner.span.start));
                let kids = self.chosen(choice);
                return match before.is_empty() {
                    true => kids,
                    false => vec![Node::new(before, kids)],
                };
            }
            _ => return vec![Node::leaf(self.whole(span))],
        };
        vec![Node::new(self.head(span), kids)]
    }

    /// An arm of a `match` up to its `=>`.
    fn pattern(&self, span: Span) -> String {
        let text = &self.loaded.source.text[span.start..span.end];
        let tokens = lex(text, 0).0;
        let end = tokens.iter().position(|t| t.tok == Tok::Sym("=>"));
        line(text, &tokens[..end.unwrap_or(tokens.len())])
    }
}

/// The tokens as they are written, with one space where there was any room.
fn line(text: &str, tokens: &[Token]) -> String {
    let out = words(text, tokens);
    if out.chars().count() <= WIDTH {
        return out;
    }
    let cut: String = out.chars().take(WIDTH - 3).collect();
    cut + "..."
}

fn words(text: &str, tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut end = None;
    for t in tokens.iter().filter(|t| t.tok != Tok::End) {
        if end.is_some_and(|e| e < t.span.start) {
            out.push(' ');
        }
        out += &text[t.span.start..t.span.end];
        end = Some(t.span.end);
    }
    let out: Vec<&str> = out.split_whitespace().collect();
    out.join(" ")
}
