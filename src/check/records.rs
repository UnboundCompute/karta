//! Reading and writing saved records.

use super::Checker;
use super::words::{a, capital};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

const OFFERS: &str = "It has add, get, where, all, first, last, size, is_empty, any, map and sort";

impl Checker<'_> {
    fn rows(&mut self, table: usize, op: RowOp) {
        self.op(Op::Rows { table, op });
    }

    fn every(&mut self, table: usize, pick: Pick) {
        let op = RowOp::Find {
            filter: None,
            args: 0,
            pick,
        };
        self.rows(table, op);
    }

    fn may_write(&mut self, table: usize, span: Span) {
        let Some(me) = self.agent.as_ref().map(|a| a.name.clone()) else {
            return;
        };
        let writers = &self.writers[table];
        if !writers.is_empty() && !writers.contains(&me) {
            let hint = format!("Its writer is {}", writers.join(", "));
            let text = format!("`{me}` may not write `{}`", self.data[table].short());
            self.wrong_hint(span, text, hint);
        }
    }

    /// `Order.all` and the like.
    pub(super) fn data_field(&mut self, table: usize, of: &Expr, name: &Name) -> Type {
        self.reads_data(of.span);
        let row = self.row(table);
        let (pick, ty) = match name.text.as_str() {
            "all" => (Pick::List, Type::list(row)),
            "first" => (Pick::First, Type::option(row)),
            "last" | "latest" => (Pick::Last, Type::option(row)),
            "size" => (Pick::Size, Type::Int),
            "is_empty" => {
                self.every(table, Pick::Any);
                self.op(Op::Not);
                return Type::Bool;
            }
            other => {
                self.op(Op::Const(Value::Unit));
                let text = format!("Data has nothing called `{other}`");
                return self.wrong_hint(name.span, text, OFFERS);
            }
        };
        self.every(table, pick);
        ty
    }

    /// `Order.add(...)` and the like.
    pub(super) fn data_call(&mut self, table: usize, of: &Expr, name: &Name, args: &[Arg]) -> Type {
        let row = self.row(table);
        let shown = row.show();
        let key = self.data[table].key;
        match name.text.as_str() {
            op @ ("add" | "set") => {
                self.changes(name.span, "change data");
                self.may_write(table, of.span);
                match (op, key) {
                    ("add", Some(_)) => {
                        self.wrong_hint(
                            name.span,
                            format!("`{shown}` has a `key`, so it holds one record for each"),
                            "Use `set`, which replaces it",
                        );
                    }
                    ("set", None) => {
                        self.wrong_hint(
                            name.span,
                            format!("`{shown}` has no `key`, so `set` cannot find the record"),
                            "Use `add` for a new record, or `change` on a record",
                        );
                    }
                    _ => {}
                }
                self.new_record(table, name, args);
                self.rows(table, if op == "add" { RowOp::Add } else { RowOp::Set });
                row
            }
            op @ ("has" | "get") => self.look_up(table, of, name, op == "has", args),
            "any" | "where" | "filter" => {
                self.reads_data(of.span);
                self.find(table, name, args)
            }
            op @ ("map" | "sort") => {
                self.reads_data(of.span);
                self.every(table, Pick::List);
                self.each(op, name.span, row, args)
            }
            op @ ("all" | "first" | "last" | "latest" | "size" | "is_empty") => {
                self.op(Op::Const(Value::Unit));
                let hint = if op == "all" {
                    format!("Write `{shown}.all.all(x => ...)` to test every record")
                } else {
                    format!("Write `{shown}.{op}`")
                };
                self.wrong_hint(name.span, format!("`{op}` of data takes no inputs"), hint)
            }
            other => {
                self.op(Op::Const(Value::Unit));
                let text = format!("Data has nothing called `{other}`");
                self.wrong_hint(name.span, text, OFFERS)
            }
        }
    }

    fn look_up(&mut self, table: usize, of: &Expr, name: &Name, has: bool, args: &[Arg]) -> Type {
        self.reads_data(of.span);
        let def = self.data[table].clone();
        // `has` on data with a single field needs no key to be clear.
        let field = def.key.or((has && def.fields.len() == 1).then_some(0));
        let args = self.plain(args);
        let (ty, what) = match field {
            Some(i) => (def.fields[i].1.clone(), "The key"),
            None if has => {
                let shown = def.short();
                let hint = format!("Use `{shown}.any(x => ...)`");
                self.wrong_hint(
                    name.span,
                    format!("`{shown}` has no `key` to look up"),
                    hint,
                );
                (Type::Any, "The key")
            }
            None => (def.always("id").unwrap_or(Type::Int), "The id"),
        };
        match args.as_slice() {
            [e] if field.is_none() => {
                // An id from another service is an `Id`, whatever it looks like.
                let t = self.expr_as(e, &ty);
                if !t.fits(&ty) && t != Type::Id {
                    self.wrong(e.span, format!("{what} must be {}, not {}", a(&ty), a(&t)));
                }
            }
            [e] => self.want(e, &ty, what),
            _ => {
                self.wrong(name.span, format!("`{}` takes one value", name.text));
            }
        }
        match field {
            Some(_) => {
                let op = if has { DataOp::Has } else { DataOp::Get };
                self.op(Op::Data { table, op });
            }
            None => self.rows(table, RowOp::ById),
        }
        if has {
            Type::Bool
        } else {
            Type::option(self.row(table))
        }
    }

    /// The fields of a new record, by place first and then by name.
    fn new_record(&mut self, table: usize, name: &Name, args: &[Arg]) {
        let def = self.data[table].clone();
        let mut names: Vec<String> = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let place = match &arg.name {
                Some(n) => match def.field(&n.text) {
                    Some(at) => Some(at),
                    None => {
                        self.unknown_field(&def, n);
                        None
                    }
                },
                None if names.len() == i && i < def.fields.len() => Some(i),
                None => {
                    self.wrong(arg.value.span, "This value has no field to go to");
                    None
                }
            };
            let Some(at) = place else {
                self.value(&arg.value);
                continue;
            };
            let (field, ty) = def.fields[at].clone();
            if names.contains(&field) {
                self.wrong(arg.value.span, format!("`{field}` is given twice"));
            }
            self.field_value(&arg.value, &ty, &format!("The field `{field}`"));
            names.push(field);
        }
        let missing: Vec<String> = (0..def.fields.len())
            .filter(|i| def.default(*i).is_none() && !matches!(def.fields[*i].1, Type::Option(_)))
            .map(|i| def.fields[i].0.clone())
            .filter(|n| !names.contains(n))
            .map(|n| format!("`{n}`"))
            .collect();
        if !missing.is_empty() && names.len() == args.len() {
            let all: Vec<&str> = def.fields.iter().map(|(n, _)| n.as_str()).collect();
            self.wrong_hint(
                name.span,
                format!("The new `{}` needs {}", def.short(), missing.join(" and ")),
                format!("Its fields are: {}", all.join(", ")),
            );
        }
        self.op(Op::Record(names));
    }

    fn unknown_field(&mut self, def: &DataDef, n: &Name) -> Type {
        let all: Vec<&str> = def.fields.iter().map(|(n, _)| n.as_str()).collect();
        let hint = match is_always(&n.text) {
            true => format!("Karta itself keeps `{}`", n.text),
            false => format!("Its fields are: {}", all.join(", ")),
        };
        let text = format!("`{}` has no field `{}` to fill", def.short(), n.text);
        self.wrong_hint(n.span, text, hint)
    }

    fn by_name(&self, data: &str) -> Option<usize> {
        self.data.iter().position(|d| d.name == data)
    }

    /// `order.change(...)` and the like, with the record on the stack.
    pub(super) fn record_call(&mut self, data: &str, of: &Expr, name: &Name, args: &[Arg]) -> Type {
        let Some(table) = self.by_name(data) else {
            return Type::Any;
        };
        let def = self.data[table].clone();
        match name.text.as_str() {
            "change" => {
                self.changes(name.span, "change data");
                self.may_write(table, of.span);
                let mut names: Vec<String> = Vec::new();
                for arg in args {
                    let Some(n) = &arg.name else {
                        self.wrong_hint(
                            arg.value.span,
                            "`change` needs the name of each field",
                            format!("Write `change({}: ...)`, for example", def.fields[0].0),
                        );
                        continue;
                    };
                    let Some(at) = def.field(&n.text) else {
                        self.unknown_field(&def, n);
                        continue;
                    };
                    if names.contains(&n.text) {
                        self.wrong(n.span, format!("`{}` is given twice", n.text));
                    }
                    let what = format!("The field `{}`", n.text);
                    self.field_value(&arg.value, &def.fields[at].1, &what);
                    names.push(n.text.clone());
                }
                if args.is_empty() {
                    self.wrong(name.span, "`change` needs at least one field");
                }
                self.op(Op::Record(names));
                self.op(Op::Change);
                Type::Data(data.into())
            }
            "remove" => {
                self.changes(name.span, "change data");
                self.may_write(table, of.span);
                self.no_inputs(name, args);
                self.op(Op::Remove);
                Type::Unit
            }
            "changes" => {
                self.reads_data(of.span);
                self.no_inputs(name, args);
                self.op(Op::Changes);
                Type::list(change_type(&def))
            }
            other => {
                let text = format!(
                    "{} has nothing called `{other}` that takes inputs",
                    capital(&a(&Type::Data(data.into())))
                );
                let start = format!("{data}.");
                let own = self.fns.iter().filter_map(|f| f.name.strip_prefix(&start));
                let all: Vec<&str> = ["change", "remove", "changes"]
                    .into_iter()
                    .chain(own)
                    .collect();
                let hint = format!("A record of this kind has {}", all.join(", "));
                self.wrong_hint(name.span, text, hint)
            }
        }
    }

    fn no_inputs(&mut self, name: &Name, args: &[Arg]) {
        if !args.is_empty() {
            self.wrong(name.span, format!("`{}` takes no inputs", name.text));
        }
    }

    /// The type of a field of a record.
    pub(super) fn record_field(&mut self, data: &str, name: &Name) -> Type {
        let Some(table) = self.by_name(data) else {
            return Type::Any;
        };
        let def = &self.data[table];
        if let Some(i) = def.field(&name.text) {
            return def.fields[i].1.clone();
        }
        if let Some(ty) = def.always(&name.text) {
            return ty;
        }
        let mut names: Vec<&str> = def.fields.iter().map(|(n, _)| n.as_str()).collect();
        names.extend(ALWAYS.iter().filter(|a| def.always(a).is_some()));
        let hint = match ["change", "remove", "changes"].contains(&name.text.as_str()) {
            true => format!("Write `{}(...)`", name.text),
            false => format!("Its fields are: {}", names.join(", ")),
        };
        let text = format!(
            "{} has no field `{}`",
            capital(&a(&Type::Data(data.into()))),
            name.text
        );
        self.wrong_hint(name.span, text, hint)
    }
}

/// What `changes()` tells about each change.
fn change_type(def: &DataDef) -> Type {
    let row = Type::option(Type::Record(def.short().into(), def.fields.clone()));
    let fields = vec![
        ("who".into(), Type::Text),
        ("person".into(), Type::option(Type::Person)),
        ("when".into(), Type::Time),
        ("old".into(), row.clone()),
        ("new".into(), row),
    ];
    Type::Record("Change".into(), fields)
}
