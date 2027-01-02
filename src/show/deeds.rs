//! Which code does something that others notice, and not only works something out.
//!
//! Both matches name every kind, so that a new one cannot be forgotten here.

use std::collections::BTreeSet;

use crate::ast::{ArmBody, Block, Expr, ExprKind, Piece, Step, Stmt, StmtKind};
use crate::import::Loaded;

const KNOWN: [&str; 6] = ["send", "say", "http", "report", "forget", "run"];

/// The names that do something when they are called: actions, servers, and functions that
/// use them.
pub(super) struct Deeds(BTreeSet<String>);

impl Deeds {
    pub fn new(loaded: &Loaded) -> Deeds {
        let file = &loaded.file;
        let actions = file.outside.actions.iter().map(|a| &a.name);
        let names = actions.chain(file.outside.servers.iter().map(|s| &s.name));
        let names = names.map(|n| n.text.clone());
        let mut all = Deeds(names.chain(KNOWN.map(String::from)).collect());
        let agents = file.agents.iter().map(|a| &a.items);
        let items = agents.chain(file.parts.iter().map(|p| &p.items));
        let fns = file.fns.iter().chain(items.flat_map(|i| &i.fns));
        let mut rest: Vec<_> = fns.collect();
        // A function may call one that stands further down.
        loop {
            let before = rest.len();
            rest.retain(|f| {
                let does = all.in_block(&f.body);
                if does {
                    all.0.insert(f.name.text.clone());
                }
                !does
            });
            if rest.len() == before {
                return all;
            }
        }
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    fn in_block(&self, block: &Block) -> bool {
        block.stmts.iter().any(|s| self.in_stmt(s))
    }

    fn in_stmt(&self, s: &Stmt) -> bool {
        let block = |b: &Block| self.in_block(b);
        match &s.kind {
            StmtKind::Break | StmtKind::Continue | StmtKind::Return(None) => false,
            StmtKind::Let { value, .. } | StmtKind::Expr(value) | StmtKind::Return(Some(value)) => {
                self.has_one(value)
            }
            StmtKind::Assign { path, value, .. } => self.in_assign(path, value),
            StmtKind::If { cond, then, other } => {
                self.has_one(cond) || block(then) || other.as_ref().is_some_and(block)
            }
            StmtKind::IfLet {
                value, then, other, ..
            } => self.has_one(value) || block(then) || other.as_ref().is_some_and(block),
            StmtKind::For { list, body, .. } => self.has_one(list) || block(body),
            StmtKind::While { cond, body } => self.has_one(cond) || block(body),
            StmtKind::Try { body, except, .. } => block(body) || block(except),
            StmtKind::Fail(_)
            | StmtKind::FailAsk(..)
            | StmtKind::Wait(_)
            | StmtKind::WaitEvent(_)
            | StmtKind::Step(_)
            | StmtKind::Unique(_)
            | StmtKind::Tool(_)
            | StmtKind::TransactionOff
            | StmtKind::CancelOff
            | StmtKind::Remember(_)
            | StmtKind::Remind(..)
            | StmtKind::Instruct(_)
            | StmtKind::Inner(_)
            | StmtKind::Tell { .. }
            | StmtKind::Cleanup(_)
            | StmtKind::CancelAll
            | StmtKind::CancelName(_)
            | StmtKind::CancelSelf
            | StmtKind::Handled
            | StmtKind::Do { .. } => true,
        }
    }

    pub fn in_assign(&self, path: &[Step], value: &Expr) -> bool {
        let place = |s: &Step| matches!(s, Step::Index(e) if self.has_one(e));
        self.has_one(value) || path.iter().any(place)
    }

    /// Whether working out this value does something.
    pub fn has_one(&self, e: &Expr) -> bool {
        let has = |e: &Expr| self.has_one(e);
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Decimal(_) | ExprKind::Bool(_) | ExprKind::Name(_) => {
                false
            }
            ExprKind::Ask(..) | ExprKind::Think(..) | ExprKind::AskAgent(..) => true,
            ExprKind::Text(pieces) => pieces
                .iter()
                .any(|p| matches!(p, Piece::Value(e) if self.has_one(e))),
            ExprKind::List(all) => all.iter().any(has),
            ExprKind::Record(all) => all.iter().any(|(_, e)| has(e)),
            ExprKind::Map(all) => all.iter().any(|(k, v)| has(k) || has(v)),
            ExprKind::Index(a, b) | ExprKind::Range(a, b) | ExprKind::Bin(_, a, b) => {
                has(a) || has(b)
            }
            ExprKind::Parallel(_, list, body) => has(list) || self.in_block(body),
            ExprKind::Call(f, args) => {
                self.called(f) || has(f) || args.iter().any(|a| has(&a.value))
            }
            ExprKind::Field(of, _)
            | ExprKind::Lambda(_, of)
            | ExprKind::Not(of)
            | ExprKind::Neg(of)
            | ExprKind::Try(of)
            | ExprKind::AnyOf(of) => has(of),
            ExprKind::Match(of, arms) => {
                has(of)
                    || arms.iter().any(|a| {
                        a.guard.as_ref().is_some_and(has)
                            || match &a.body {
                                ArmBody::Expr(e) => has(e),
                                ArmBody::Block(b) => self.in_choice(b),
                            }
                    })
            }
            ExprKind::If(choice) => self.in_last(choice),
        }
    }

    /// The same for a block that gives a value.
    fn in_choice(&self, block: &Block) -> bool {
        block.stmts.split_last().is_some_and(|(last, before)| {
            before.iter().any(|s| self.in_stmt(s)) || self.in_last(last)
        })
    }

    fn in_last(&self, s: &Stmt) -> bool {
        let other = |b: &Option<Block>| b.as_ref().is_some_and(|b| self.in_choice(b));
        match &s.kind {
            StmtKind::If {
                cond: of,
                then,
                other: last,
            }
            | StmtKind::IfLet {
                value: of,
                then,
                other: last,
                ..
            } => self.has_one(of) || self.in_choice(then) || other(last),
            _ => match s.gives() {
                Some(e) => self.has_one(e),
                None => self.in_stmt(s),
            },
        }
    }

    fn called(&self, f: &Expr) -> bool {
        match &f.kind {
            ExprKind::Name(n) => self.has(n),
            ExprKind::Field(of, name) => {
                let name = name.text.as_str();
                // No value has one of these, only data and its records.
                ["add", "set", "change", "remove"].contains(&name)
                    || self.has(name)
                    || matches!(&of.kind, ExprKind::Name(n) if n == "File" || self.has(n))
            }
            _ => false,
        }
    }
}
