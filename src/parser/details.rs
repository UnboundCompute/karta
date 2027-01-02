//! What the AI fills in or finds for a case: its details, its own tools, and steps that save
//! what was found.

use super::expr::too_deep;
use super::{MAX_DEPTH, NEST, Parser, Res};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::Tok;

impl Parser {
    /// Reads a part of the line of a case, where brackets may hold its details.
    pub(super) fn head<T>(&mut self, read: fn(&mut Self) -> Res<T>) -> Res<T> {
        self.heads = true;
        let found = read(self);
        self.heads = false;
        found
    }

    /// Whether the bracket here begins details, as in `for customer (order: Order)`, and not
    /// the inputs of a call, as in `for team(of: 1)`.
    pub(super) fn at_details(&self) -> bool {
        let gap = self.span().start > self.last_span().end;
        let upper = |w: &str| w.starts_with(|c: char| c.is_uppercase());
        let ty = matches!(&self.ahead(3).tok, Tok::Word(w) if upper(w))
            && !self.ahead_is(4, ".")
            && !self.ahead_is(4, "(");
        matches!(self.ahead(1).tok, Tok::Word(_)) && self.ahead_is(2, ":") && (gap || ty)
    }

    /// `(order: Order, reason: Text? "only if they said why")`, or nothing.
    pub(super) fn details(&mut self, how: &CaseKind) -> Res<Vec<Field>> {
        let span = self.span();
        if !self.eat("(") {
            return Ok(Vec::new());
        }
        if !matches!(how, CaseKind::Meaning(_)) {
            return self.error(
                Diag::new(
                    span,
                    "Only a case that the AI finds by its meaning can have details",
                )
                .hint("The AI fills them in. Write `case \"what they want\" (order: Order)`, or read the message in a step"),
            );
        }
        let all = self.fields(")", true)?;
        self.need(")")?;
        if all.is_empty() {
            let text = "These brackets hold no details";
            return self.error(
                Diag::new(span, text).hint("Write one, such as `order: Order`, or leave them out"),
            );
        }
        if let Some(d) = all.iter().find_map(|f| f.default.as_ref()) {
            return self.error(
                Diag::new(d.span, "A detail has no default value")
                    .hint("Write `?` after its type if the case can begin without it"),
            );
        }
        Ok(all)
    }

    /// A tool that stands in a case.
    pub(super) fn inner_tool(&mut self, span: Span) -> Res<(Stmt, usize)> {
        let tool = self.tool()?;
        let d = tool.fun.body.depth + NEST;
        let span = span.to(self.last_span());
        if d > MAX_DEPTH {
            return self.error(too_deep(span));
        }
        let kind = StmtKind::Tool(Box::new(tool));
        Ok((Stmt { kind, span }, d))
    }

    /// What `step NAME = ` is given: a value, or with `tools` what the AI is to find out.
    pub(super) fn found(
        &mut self,
        ty: Option<TypeName>,
        text: Expr,
        depth: &mut usize,
    ) -> Res<StepDoes> {
        let quoted = matches!(text.kind, ExprKind::Text(_));
        if quoted && self.goes_on("tools") {
            let tools = self.expr()?;
            *depth = (*depth).max(tools.depth);
            let task = Instruct {
                text,
                tools: Some(tools),
                until: None,
            };
            return Ok(StepDoes::Find(ty, Box::new(task)));
        }
        match ty {
            None => Ok(StepDoes::Value(text)),
            Some(ty) => self.error(
                Diag::new(
                    ty.name.span,
                    "Only a step in which the AI finds something says its type",
                )
                .hint("Write `step NAME: Type = \"what to find out\" tools [...]`, or leave the type out"),
            ),
        }
    }
}
