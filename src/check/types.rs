//! Types of the program: records, those that are one of several things, and rows of data.

use super::words::capital;
use super::{Checker, Param};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

pub(super) struct UserType<'a> {
    pub decl: Decl<'a>,
    ty: Option<Type>,
    /// It is being worked out. Meeting it again means that it holds itself.
    busy: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Decl<'a> {
    Type(&'a TypeDecl),
    Data(&'a Data),
}

impl<'a> Checker<'a> {
    pub(super) fn add_type(&mut self, name: String, decl: Decl<'a>) {
        if let Decl::Type(t) = decl
            && let TypeKind::Variants(all) = &t.kind
        {
            self.unique(all.iter().map(|(n, _)| n));
            for (n, _) in all {
                self.free_name(n);
                if matches!(n.text.as_str(), "Some" | "None" | "Context") {
                    self.wrong(n.span, format!("`{}` already has a meaning", n.text));
                }
                let owners = self.variants.entry(n.text.clone()).or_default();
                owners.push(name.clone());
            }
        }
        self.types.entry(name).or_insert(UserType {
            decl,
            ty: None,
            busy: false,
        });
    }

    /// The full name of a type, which for data inside an agent begins with the agent.
    pub(super) fn full_type(&self, name: &str) -> Option<String> {
        let private = format!("{}.{name}", self.home);
        [private, name.to_string()]
            .into_iter()
            .find(|n| self.types.contains_key(n))
    }

    /// A type of the program by its full name.
    pub(super) fn user_type(&mut self, name: &str, span: Span) -> Type {
        let Some(t) = self.types.get_mut(name) else {
            return Type::Any;
        };
        if let Some(ty) = &t.ty {
            return ty.clone();
        }
        if t.busy {
            return self.wrong_hint(
                span,
                format!("`{name}` holds itself, and such a type is not supported"),
                "Give each thing an id, and hold the id",
            );
        }
        t.busy = true;
        let decl = t.decl;
        let short = name.rsplit('.').next().unwrap_or(name).to_string();
        let ty = match decl {
            Decl::Data(d) => Type::Record(
                short,
                d.fields
                    .iter()
                    .map(|(n, t, _)| (n.text.clone(), self.type_of(t)))
                    .collect(),
            ),
            Decl::Type(t) => match &t.kind {
                TypeKind::Record(fields, _) => Type::Record(short, self.fields(fields)),
                TypeKind::Variants(all) => {
                    let all = all.iter().map(|(n, fields)| {
                        let mut of = self.fields(fields);
                        let held = match of.len() {
                            0 => None,
                            1 => of.pop().map(|(_, t)| t),
                            _ => Some(Type::Record(String::new(), of)),
                        };
                        (n.text.clone(), held)
                    });
                    Type::Union(short, all.collect())
                }
            },
        };
        let ty = self.sized(ty, span);
        if let Some(t) = self.types.get_mut(name) {
            t.busy = false;
            t.ty = Some(ty.clone());
        }
        ty
    }

    fn fields(&mut self, fields: &[Field]) -> Vec<(String, Type)> {
        fields
            .iter()
            .map(|f| (f.name.text.clone(), self.type_of(&f.ty)))
            .collect()
    }

    pub(super) fn params(&mut self, fields: &'a [Field]) -> Vec<Param<'a>> {
        fields
            .iter()
            .map(|f| Param {
                name: f.name.text.clone(),
                ty: self.type_of(&f.ty),
                default: f.default.as_ref(),
            })
            .collect()
    }

    /// Finds mistakes in types that nothing uses.
    pub(super) fn check_types(&mut self) {
        let names: Vec<String> = self.types.keys().cloned().collect();
        for name in names {
            let Decl::Type(t) = self.types[&name].decl else {
                continue;
            };
            self.user_type(&name, t.name.span);
            let all: Vec<&'a [Field]> = match &t.kind {
                TypeKind::Record(fields, _) => vec![fields],
                TypeKind::Variants(all) => all.iter().map(|(_, f)| f.as_slice()).collect(),
            };
            for fields in all {
                self.unique(fields.iter().map(|f| &f.name));
                for f in fields {
                    self.free_name(&f.name);
                }
                let params = self.params(fields);
                self.defaults(&params);
            }
        }
    }

    /// `Cart(items: [...])`, if `name` is a record type.
    pub(super) fn make(&mut self, span: Span, name: &str, args: &[Arg]) -> Option<Type> {
        let full = self.full_type(name)?;
        let fields = match self.types[&full].decl {
            Decl::Type(t) => match &t.kind {
                TypeKind::Record(fields, _) => fields,
                TypeKind::Variants(all) => {
                    let all: Vec<&str> = all.iter().map(|(n, _)| n.text.as_str()).collect();
                    self.op(Op::Const(Value::Unit));
                    return Some(self.wrong_hint(
                        span,
                        format!("`{name}` is one of several things, so say which"),
                        format!("It can be: {}", all.join(", ")),
                    ));
                }
            },
            Decl::Data(_) => return None,
        };
        let params = self.params(fields);
        self.fill(span, name, &params, args);
        self.op(Op::Record(params.iter().map(|p| p.name.clone()).collect()));
        Some(self.user_type(&full, span))
    }

    /// The type that `of` names in `Size.Large`, when it is one with variants.
    pub(super) fn named_type(&self, of: &Expr) -> Option<String> {
        let ExprKind::Name(n) = &of.kind else {
            return None;
        };
        if self.find_var(n).is_some() {
            return None;
        }
        let full = self.full_type(n)?;
        match self.types[&full].decl {
            Decl::Type(t) if matches!(t.kind, TypeKind::Variants(_)) => Some(full),
            _ => None,
        }
    }

    /// `Small`, `Large(extra: 3)`, or the same with the type in front.
    pub(super) fn variant(
        &mut self,
        span: Span,
        of: Option<String>,
        name: &str,
        args: Option<&[Arg]>,
    ) -> Option<Type> {
        let full = match of {
            Some(t) => t,
            None => match self.variants.get(name)?.as_slice() {
                [one] => one.clone(),
                [first, ..] => {
                    let hint = format!("Write `{first}.{name}`, for example");
                    self.op(Op::Const(Value::Unit));
                    let message = format!("More than one type has `{name}`");
                    return Some(self.wrong_hint(span, message, hint));
                }
                [] => return None,
            },
        };
        let ty = self.user_type(&full, span);
        let Decl::Type(TypeDecl {
            kind: TypeKind::Variants(all),
            ..
        }) = self.types[&full].decl
        else {
            return None;
        };
        let Some((_, fields)) = all.iter().find(|(n, _)| n.text == name) else {
            let all: Vec<&str> = all.iter().map(|(n, _)| n.text.as_str()).collect();
            let hint = format!("It can be: {}", all.join(", "));
            self.op(Op::Const(Value::Unit));
            let message = format!("{} can never be `{name}`", capital(&full));
            return Some(self.wrong_hint(span, message, hint));
        };
        let params = self.params(fields);
        if params.is_empty() {
            self.op(Op::Const(Value::variant(name, None)));
            if args.is_some() {
                let message = format!("`{name}` holds nothing");
                self.wrong_hint(span, message, format!("Write `{name}` alone"));
            }
            return Some(ty);
        }
        self.fill(span, name, &params, args.unwrap_or(&[]));
        if params.len() > 1 {
            self.op(Op::Record(params.iter().map(|p| p.name.clone()).collect()));
        }
        self.op(Op::Variant(name.into()));
        Some(ty)
    }
}
