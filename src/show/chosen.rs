//! An `if` that gives a value, drawn as its branches.

use super::flow::{Flow, Node};
use crate::ast::{Block, Stmt, StmtKind};

impl Flow<'_> {
    pub(super) fn chosen(&mut self, s: &Stmt) -> Vec<Node> {
        let (StmtKind::If { then, other, .. } | StmtKind::IfLet { then, other, .. }) = &s.kind
        else {
            return self.stmt(s);
        };
        let mut nodes = vec![Node::new(self.head(s.span), self.given(then))];
        match other.as_ref().map(|b| (b, b.stmts.as_slice())) {
            // `else if` goes on at the same height.
            Some((_, [one]))
                if matches!(one.kind, StmtKind::If { .. } | StmtKind::IfLet { .. }) =>
            {
                let mut more = self.chosen(one);
                if let Some(first) = more.first_mut() {
                    first.text.insert_str(0, "else ");
                }
                nodes.extend(more);
            }
            Some((block, _)) => nodes.push(Node::new("else", self.given(block))),
            None => {}
        }
        nodes
    }

    /// A value that stands alone is shown, as in an arm of a `match`.
    fn given(&mut self, block: &Block) -> Vec<Node> {
        match block.stmts.as_slice() {
            [one] => match &one.kind {
                StmtKind::Expr(e) => self.value(one.span, e, true),
                _ => self.stmt(one),
            },
            _ => self.block(block),
        }
    }
}
