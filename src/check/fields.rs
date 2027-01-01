//! The fields of a `data`, and what its other lines say about them.

use super::{Checker, Place, Var};
use crate::ast;
use crate::ast::*;
use crate::parser::unit_ms;
use crate::program::*;
use crate::records::cells::{inner, is_decimal, is_single};
use crate::records::names;
use crate::value::{Type, Value};

impl Checker<'_> {
    pub(super) fn field_names(&mut self, table: usize, d: &ast::Data) {
        for (i, f) in d.fields.iter().enumerate() {
            let name = &f.name;
            let same = |o: &&DataField| names::same(&o.name.text, &name.text);
            if let Some(other) = d.fields[..i].iter().find(same)
                && other.name.text != name.text
            {
                let text = format!(
                    "`{}` and `{}` would be the same column, because a database does not tell capitals apart",
                    other.name.text, name.text
                );
                self.wrong(name.span, text);
            }
            let mine = d.outside.is_none();
            if mine && is_always(&name.text) && !d.short {
                self.wrong_hint(
                    name.span,
                    format!("Every record has `{}` already", name.text),
                    "Karta fills it in. Remove this line, or choose another name",
                );
            } else if mine && name.text.eq_ignore_ascii_case("karta_agent") {
                self.wrong(name.span, "Karta needs the name `karta_agent` for itself");
            }
            if let Some(was) = &f.was
                && (d.fields.iter().any(|o| o.name.text == was.text) || !mine)
            {
                let text = match mine {
                    true => format!("`{}` is still a field of this data", was.text),
                    false => "`was` does not work with a table that Karta did not make".into(),
                };
                self.wrong(was.span, text);
            }
        }
        let columns: Vec<String> = (0..d.fields.len())
            .map(|i| self.data[table].column(i))
            .collect();
        self.data[table].more.fields = Vec::new();
        for (i, c) in columns.iter().enumerate() {
            let is_twice = d.fields[..i]
                .iter()
                .any(|f| f.name.text == d.fields[i].name.text);
            if columns[..i].iter().any(|o| names::same(o, c)) && d.short && !is_twice {
                let span = d.fields[i].name.span;
                self.wrong(span, format!("The name of the column `{c}` is taken"));
            }
        }
    }

    pub(super) fn field_rules(&mut self, table: usize, d: &ast::Data) {
        for (i, f) in d.fields.iter().enumerate() {
            let ty = self.data[table].fields[i].1.clone();
            let default = f.default.as_ref().and_then(|e| self.preset(e, &ty));
            if d.outside.is_some() && !is_single(inner(&ty).0) && !is_decimal(&ty) {
                self.wrong_hint(
                    f.ty.name.span,
                    format!("A table that Karta did not make cannot hold {}", ty.show()),
                    "Use a Text, Int, Decimal, Bool, Time, Duration, Id, Person or a record, and `?` if it may be empty",
                );
            }
            self.data[table].more.fields.push(FieldMore {
                default,
                was: f.was.as_ref().map(|n| n.text.clone()),
                hidden: f.private,
            });
        }
        let place = |n: &Name| d.fields.iter().position(|f| f.name.text == n.text);
        for names in &d.unique {
            self.unique(names.iter());
            let mut fields = Vec::new();
            for n in names {
                match place(n) {
                    Some(i) => fields.push(i),
                    None => {
                        self.no_field(table, n);
                    }
                }
            }
            self.data[table].more.unique.push(fields);
        }
        self.data[table].more.keep = d.keep;
        let Some(items) = &d.seen else { return };
        let seen = items.iter().filter_map(|i| self.seen(table, i)).collect();
        self.data[table].more.seen = Some(seen);
    }

    pub(super) fn no_field(&mut self, table: usize, n: &Name) -> Type {
        let names: Vec<&str> = self.data[table]
            .fields
            .iter()
            .map(|(f, _)| f.as_str())
            .collect();
        let hint = format!("Its fields are: {}", names.join(", "));
        self.wrong_hint(n.span, format!("There is no field `{}`", n.text), hint)
    }

    fn seen(&mut self, table: usize, item: &SeenItem) -> Option<Seen> {
        let who = match &item.name {
            None => SeenBy::All,
            Some(n) if n.text == "all" => SeenBy::All,
            Some(n) => match self.data[table].field(&n.text) {
                Some(i) if is_people(&self.data[table].fields[i].1) => SeenBy::Field(i),
                Some(_) => {
                    self.wrong_hint(
                        n.span,
                        format!("The field `{}` holds no person", n.text),
                        "Name a field with a Person or a list of them, a group, `all`, or write `if` and a condition",
                    );
                    return None;
                }
                None if self.settings.groups.contains_key(&n.text) => SeenBy::Group(n.text.clone()),
                None => {
                    self.wrong_hint(
                        n.span,
                        format!("`{}` is no field and no group", n.text),
                        "Name a field with a Person, `all`, or a group that stands under `groups` in config.yaml",
                    );
                    return None;
                }
            },
        };
        let cond = item.cond.as_ref().map(|e| {
            self.begin(Place::Condition);
            for (name, ty) in self.data[table].fields.clone() {
                let slot = self.slot();
                self.scopes[0].push(Var {
                    name,
                    slot,
                    ty,
                    mutable: false,
                });
            }
            self.want(e, &Type::Bool, "A condition");
            self.finish()
        });
        Some(Seen { who, cond })
    }

    /// A value that is known without running anything.
    fn preset(&mut self, e: &Expr, ty: &Type) -> Option<Preset> {
        self.begin(Place::Condition);
        let before = self.errors.len();
        self.field_value(e, ty, "The default");
        self.finish();
        if self.errors.len() > before {
            return None;
        }
        if matches!(&e.kind, ExprKind::Name(n) if n == "now") {
            return Some(Preset::Now);
        }
        let Some(v) = constant(e) else {
            self.wrong_hint(
                e.span,
                "A default must be a plain value",
                "Write a text, a number, true, false, None, a length of time, a list of those, or `now`",
            );
            return None;
        };
        let open = matches!(ty, Type::Option(_)) && !matches!(&v, Value::Variant(..));
        Some(Preset::Value(if open { Value::some(v) } else { v }))
    }
}

pub(super) fn can_hide(ty: &Type) -> bool {
    match ty {
        Type::Option(t) => can_hide(t),
        Type::Text | Type::Person | Type::Id | Type::Int => true,
        _ => false,
    }
}

fn is_people(ty: &Type) -> bool {
    match ty {
        Type::Person | Type::Any => true,
        Type::Option(t) | Type::List(t) => is_people(t),
        _ => false,
    }
}

fn constant(e: &Expr) -> Option<Value> {
    Some(match &e.kind {
        ExprKind::Int(n) => Value::Int(*n),
        ExprKind::Bool(b) => Value::Bool(*b),
        ExprKind::Text(parts) => match parts.as_slice() {
            [] => Value::text(""),
            [Piece::Plain(s)] => Value::text(s.clone()),
            _ => return None,
        },
        ExprKind::Name(n) if n == "None" => Value::none(),
        ExprKind::List(items) => {
            Value::List(items.iter().map(constant).collect::<Option<Vec<_>>>()?)
        }
        ExprKind::Neg(x) => match constant(x)? {
            Value::Int(n) => Value::Int(n.checked_neg()?),
            Value::Duration(n) => Value::Duration(n.checked_neg()?),
            _ => return None,
        },
        ExprKind::Field(of, unit) => match constant(of)? {
            Value::Int(n) => Value::Duration(n.checked_mul(unit_ms(&unit.text)?)?),
            _ => return None,
        },
        _ => return None,
    })
}
