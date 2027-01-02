//! The steps of a piece of code, as far as they can be seen from outside: what it sends, asks,
//! changes and waits for, and on what this depends.

use std::collections::BTreeSet;

use crate::ast::{ArmBody, Block, Expr, ExprKind, Fun, StepDoes, Stmt, StmtKind};
use crate::diag::Span;
use crate::import::{self, Loaded};
use crate::lexer::{Piece, Tok, Token, lex};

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
    /// What does something when it is called: actions, servers, and functions that use them.
    deeds: BTreeSet<String>,
    /// Every wait, with the code it stands in.
    pub timers: Vec<Node>,
    home: String,
}

impl<'a> Flow<'a> {
    pub fn new(loaded: &'a Loaded) -> Flow<'a> {
        let file = &loaded.file;
        let outside = &file.outside;
        let actions = outside.actions.iter().map(|a| &a.name);
        let names = actions.chain(outside.servers.iter().map(|s| &s.name));
        let known = ["send", "say", "ask", "think", "http", "report"];
        let deeds = names.map(|n| n.text.clone());
        let mut flow = Flow {
            loaded,
            deeds: deeds.chain(known.map(String::from)).collect(),
            timers: Vec::new(),
            home: String::new(),
        };
        let agents = file.agents.iter().map(|a| &a.items);
        let items = agents.chain(file.parts.iter().map(|p| &p.items));
        let fns: Vec<&Fun> = file.fns.iter().chain(items.flat_map(|i| &i.fns)).collect();
        // A function may call one that stands further down.
        loop {
            let before = flow.deeds.len();
            for f in &fns {
                if !flow.deeds.contains(&f.name.text)
                    && f.body.stmts.iter().any(|s| flow.does(s.span))
                {
                    flow.deeds.insert(f.name.text.clone());
                }
            }
            if flow.deeds.len() == before {
                break;
            }
        }
        flow
    }

    pub fn reaches(&self, name: &str) -> bool {
        self.deeds.contains(name)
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

    fn whole(&self, span: Span) -> String {
        let text = &self.loaded.source.text[span.start..span.end];
        line(text, &lex(text, 0).0)
    }

    fn does(&self, span: Span) -> bool {
        let text = &self.loaded.source.text[span.start..span.end];
        self.any_deed(&lex(text, 0).0)
    }

    fn any_deed(&self, tokens: &[Token]) -> bool {
        tokens.iter().enumerate().any(|(i, t)| match &t.tok {
            Tok::Word(w) if t.fresh && ["wait", "do", "cancel"].contains(&w.as_str()) => true,
            Tok::Word(w) => {
                let after = tokens.get(i + 1).map(|t| &t.tok);
                let field = i > 0 && tokens[i - 1].tok == Tok::Sym(".");
                let record = ["add", "change", "remove"].contains(&w.as_str());
                match after {
                    Some(Tok::Sym("(")) => self.deeds.contains(w) || (field && record),
                    Some(Tok::Sym("<" | ".")) => !field && self.deeds.contains(w),
                    _ => false,
                }
            }
            Tok::Text(pieces) => pieces.iter().any(|p| match p {
                Piece::Value(tokens) => self.any_deed(tokens),
                Piece::Plain(_) => false,
            }),
            _ => false,
        })
    }

    pub fn block(&mut self, block: &Block) -> Vec<Node> {
        block.stmts.iter().flat_map(|s| self.stmt(s)).collect()
    }

    /// Each kind with a block of its own is a branch. A new kind of statement is shown as it
    /// is written until it gets a line here.
    pub(super) fn stmt(&mut self, s: &Stmt) -> Vec<Node> {
        let head = || self.head(s.span);
        match &s.kind {
            StmtKind::Break | StmtKind::Continue => Vec::new(),
            StmtKind::If { then, other, .. } | StmtKind::IfLet { then, other, .. } => {
                let text = head();
                self.branches(vec![(text, then)], other.as_ref())
            }
            StmtKind::For { body, .. } | StmtKind::While { body, .. } => {
                let text = head();
                self.branches(vec![(text, body)], None)
            }
            StmtKind::Try { body, name, except } => {
                let name = name.as_ref().map_or("", |n| n.text.as_str());
                let except = (format!("except {name}").trim_end().into(), except);
                self.branches(vec![("try".into(), body), except], None)
            }
            StmtKind::Let { value, .. } | StmtKind::Assign { value, .. } => {
                self.value(s.span, value, false)
            }
            StmtKind::Expr(value) => self.value(s.span, value, false),
            StmtKind::Return(Some(value)) => self.value(s.span, value, true),
            StmtKind::Step(step) => {
                let mut nodes = match &step.does {
                    StepDoes::Value(e) => self.value(step.head, e, true),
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

    /// Blocks of which one runs, in their order. Nothing if none of them does anything.
    fn branches(&mut self, parts: Vec<(String, &Block)>, other: Option<&Block>) -> Vec<Node> {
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
        match nodes.iter().all(|n| n.kids.is_empty()) {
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
        let does = self.does(span);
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
    let out = out.join(" ");
    if out.chars().count() <= WIDTH {
        return out;
    }
    let cut: String = out.chars().take(WIDTH - 3).collect();
    cut + "..."
}
