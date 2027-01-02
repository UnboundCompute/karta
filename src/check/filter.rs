//! Turns simple conditions into a filter that the database can run.
//!
//! Only conditions whose every part means exactly the same in the database are taken. All
//! others run in the engine, one record at a time.

use super::Checker;
use crate::ast::*;
use crate::parser::unit_ms;
use crate::program::*;
use crate::value::Type;

struct Simple<'c, 'e> {
    check: &'c Checker<'c>,
    def: &'c DataDef,
    param: &'e str,
    /// With the type of the field that each is compared with.
    args: Vec<(&'e Expr, Type)>,
}

impl Checker<'_> {
    /// `where` and `any` on data.
    pub(super) fn find(&mut self, table: usize, name: &Name, args: &[Arg]) -> Type {
        let any = name.text == "any";
        let pick = if any { Pick::Any } else { Pick::List };
        let row = self.row(table);
        // Checks the condition as usual, whatever runs it in the end.
        let start = self.op(Op::Rows {
            table,
            op: RowOp::Find {
                filter: None,
                args: 0,
                pick: Pick::List,
            },
        });
        let errors = self.errors.len();
        let gives = self.each(&name.text, name.span, row, args);
        if self.errors.len() > errors {
            return gives;
        }
        let Some((filter, values)) = self.simple_filter(table, args) else {
            return gives;
        };
        self.code.ops.truncate(start);
        for (e, ty) in &values {
            let t = self.value(e);
            self.widen(t, ty);
        }
        self.op(Op::Rows {
            table,
            op: RowOp::Find {
                filter: Some(filter),
                args: values.len(),
                pick,
            },
        });
        gives
    }

    fn simple_filter<'e>(
        &self,
        table: usize,
        args: &'e [Arg],
    ) -> Option<(Filter, Vec<(&'e Expr, Type)>)> {
        let ExprKind::Lambda(param, body) = &args.first()?.value.kind else {
            return None;
        };
        let mut s = Simple {
            check: self,
            def: &self.data[table],
            param: &param.text,
            args: Vec::new(),
        };
        let filter = s.filter(body)?;
        Some((filter, s.args))
    }
}

impl<'e> Simple<'_, 'e> {
    fn filter(&mut self, e: &'e Expr) -> Option<Filter> {
        Some(match &e.kind {
            ExprKind::Not(x) => Filter::Not(Box::new(self.filter(x)?)),
            ExprKind::Field(..) => {
                let (name, ty) = self.column(e)?;
                if ty != Type::Bool {
                    return None;
                }
                Filter::Is(name)
            }
            ExprKind::Bin(op @ (BinOp::And | BinOp::Or), l, r) => {
                let (l, r) = (Box::new(self.filter(l)?), Box::new(self.filter(r)?));
                match op {
                    BinOp::And => Filter::And(l, r),
                    _ => Filter::Or(l, r),
                }
            }
            ExprKind::Bin(op, l, r) => {
                let (op, name, ty, other) = match (self.column(l), self.column(r)) {
                    (Some((name, ty)), _) => (*op, name, ty, &**r),
                    (None, Some((name, ty))) => (turned(*op)?, name, ty, &**l),
                    _ => return None,
                };
                let fits = match op {
                    BinOp::Eq | BinOp::Ne => is_plain(&ty),
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        matches!(ty, Type::Int | Type::Decimal | Type::Duration | Type::Time)
                    }
                    _ => false,
                };
                if !fits {
                    return None;
                }
                let with = match self.column(other) {
                    // A whole number and a Decimal are not kept in the same way.
                    Some((_, t)) if (t == Type::Decimal) != (ty == Type::Decimal) => return None,
                    None if ty == Type::Int && self.is_decimal(other) => return None,
                    Some((name, _)) => With::Field(name),
                    None if self.is_free(other) => {
                        self.args.push((other, ty));
                        With::Arg(self.args.len() - 1)
                    }
                    None => return None,
                };
                Filter::Compare(op, name, with)
            }
            _ => return None,
        })
    }

    /// A field of the record that is tested.
    fn column(&self, e: &Expr) -> Option<(String, Type)> {
        let ExprKind::Field(of, name) = &e.kind else {
            return None;
        };
        if !matches!(&of.kind, ExprKind::Name(n) if n == self.param) {
            return None;
        }
        let ty = match self.def.field(&name.text) {
            Some(i) => self.def.fields[i].1.clone(),
            None => self.def.always(&name.text)?,
        };
        Some((name.text.clone(), ty))
    }

    fn is_decimal(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Decimal(_) => true,
            ExprKind::Name(n) => self
                .check
                .find_var(n)
                .is_some_and(|(_, t)| t == Type::Decimal),
            ExprKind::Field(of, name) => match &of.kind {
                ExprKind::Name(n) => match self.check.find_var(n) {
                    Some((_, Type::Record(_, all))) => all
                        .iter()
                        .any(|(f, t)| *f == name.text && *t == Type::Decimal),
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        }
    }

    /// A value that is the same for every record and that cannot fail to be worked out. One
    /// that can fail must not do so when there is no record to test.
    fn is_free(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Decimal(_) | ExprKind::Bool(_) => true,
            ExprKind::Text(parts) => parts.iter().all(|p| matches!(p, Piece::Plain(_))),
            ExprKind::Name(n) if n == "None" || n == "now" => true,
            ExprKind::Name(n) => self.check.find_var(n).is_some_and(|(_, t)| is_plain(&t)),
            ExprKind::Field(of, name) => match &of.kind {
                ExprKind::Int(_) => unit_ms(&name.text).is_some(),
                ExprKind::Name(n) => match self.check.find_var(n) {
                    Some((_, Type::Record(_, fields))) => {
                        fields.iter().any(|(f, t)| *f == name.text && is_plain(t))
                    }
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        }
    }
}

/// One value in one column, which the database compares as the engine does.
fn is_plain(ty: &Type) -> bool {
    match ty {
        Type::Option(t) => !matches!(**t, Type::Option(_)) && is_plain(t),
        Type::Text | Type::Int | Type::Decimal | Type::Bool => true,
        Type::Duration | Type::Time | Type::Person | Type::Id | Type::Data(_) => true,
        _ => false,
    }
}

/// The same comparison with its sides changed.
fn turned(op: BinOp) -> Option<BinOp> {
    Some(match op {
        BinOp::Eq => BinOp::Eq,
        BinOp::Ne => BinOp::Ne,
        BinOp::Lt => BinOp::Gt,
        BinOp::Le => BinOp::Ge,
        BinOp::Gt => BinOp::Lt,
        BinOp::Ge => BinOp::Le,
        _ => return None,
    })
}
