//! Times made from their parts, and the form in which one is written.

use super::Checker;
use crate::ast::*;
use crate::clock::form_error;
use crate::diag::Span;
use crate::program::Op;
use crate::value::Type;

impl Checker<'_> {
    /// `Time(2026, 1, 31, 9, 30)`, by the clock of the settings.
    pub(super) fn make_time(&mut self, span: Span, args: &[Arg]) -> Type {
        let args = self.plain(args);
        for e in &args {
            self.want(e, &Type::Int, "A part of a time");
        }
        if !(3..=6).contains(&args.len()) {
            self.wrong_hint(
                span,
                "A `Time` is made of a year, a month and a day, and then hour, minute and second if you want",
                "Write `Time(2026, 1, 31, 9, 30)`, for example. From a text it is `text.to_time`",
            );
        }
        self.op(Op::List(args.len()));
        self.op(Op::Method("to_time".into(), 0));
        Type::Time
    }

    /// Finds a mistake in the form before the program runs, if the form is written out.
    pub(super) fn time_form(&mut self, method: &str, args: &[&Expr]) {
        if !matches!(method, "format" | "to_time") {
            return;
        }
        let Some((e, ExprKind::Text(parts))) = args.first().map(|e| (e, &e.kind)) else {
            return;
        };
        let plain = parts.iter().map(|p| match p {
            Piece::Plain(s) => Some(s.as_str()),
            _ => None,
        });
        if let Some(why) = plain
            .collect::<Option<String>>()
            .and_then(|s| form_error(&s))
        {
            self.wrong_hint(
                e.span,
                why,
                "%Y is the year, %m the month, %d the day, %H the hour, %M the minute, %A the day of the week and %B the name of the month",
            );
        }
    }
}
