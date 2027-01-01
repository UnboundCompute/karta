//! Questions to a person: `ask<T>(PERSON, "...")`.

use super::Checker;
use crate::ast::*;
use crate::diag::Span;
use crate::value::Type;

impl Checker<'_> {
    pub(super) fn ask(&mut self, span: Span, _ty: &TypeName, _args: &[Arg]) -> Type {
        self.wrong(span, "`ask<T>` is not supported yet")
    }

    pub(super) fn any_of(&mut self, span: Span) -> Type {
        self.wrong(
            span,
            "`any of` can only be used for the person of an `ask<T>`",
        )
    }
}
