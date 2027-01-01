//! Saved data: its declaration, and reading and writing it.

use super::fns::does;
use super::{Checker, Place};
use crate::ast;
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    pub(super) fn type_of(&mut self, t: &TypeName) -> Type {
        let simple = match t.name.text.as_str() {
            "List" | "Option" => {
                let [of] = t.of.as_slice() else {
                    return self.wrong_hint(
                        t.name.span,
                        format!("`{}` must say of what", t.name.text),
                        format!("Write `{}<Text>`, for example", t.name.text),
                    );
                };
                let inner = self.type_of(of);
                let ty = if t.name.text == "List" {
                    Type::list(inner)
                } else {
                    Type::option(inner)
                };
                return self.sized(ty, t.name.span);
            }
            "Map" => {
                let [key, value] = t.of.as_slice() else {
                    return self.wrong_hint(
                        t.name.span,
                        "`Map` must say what its keys and its values are",
                        "Write `Map<Text, Int>`, for example",
                    );
                };
                let ty = Type::map(self.type_of(key), self.type_of(value));
                return self.sized(ty, t.name.span);
            }
            "Text" => Type::Text,
            "Decimal" => Type::Decimal,
            "Int" => Type::Int,
            "Bool" => Type::Bool,
            "Duration" => Type::Duration,
            "Time" => Type::Time,
            "Person" => Type::Person,
            "Id" => Type::Id,
            "Json" => Type::Json,
            "Money" => return self.wrong(t.name.span, "Money is not supported yet"),
            "Image" => Type::Image,
            "File" => Type::File,
            "Stream" => {
                return self.wrong_hint(
                    t.name.span,
                    "`Stream` can only be used in `think`",
                    "Write `send(person, think<Stream<Text>>(...))`",
                );
            }
            other => {
                if let Some(full) = self.full_type(other) {
                    if !t.of.is_empty() {
                        self.wrong(t.name.span, format!("`{other}` takes no `<...>`"));
                    }
                    return self.user_type(&full, t.name.span);
                }
                return self.wrong_hint(
                    t.name.span,
                    format!("There is no type `{other}`"),
                    "The types are Text, Int, Decimal, Bool, Duration, Time, Person, Id, Json, Image, File, List, Map, Option and your own with `type`",
                );
            }
        };
        if !t.of.is_empty() {
            return self.wrong(t.name.span, format!("`{}` takes no `<...>`", t.name.text));
        }
        simple
    }

    pub(super) fn sized(&mut self, ty: Type, span: Span) -> Type {
        let (depth, parts) = ty.size();
        if depth > 12 || parts > 500 {
            return self.wrong(span, "This value has too many levels or parts");
        }
        ty
    }

    pub(super) fn data_def(&mut self, d: &ast::Data, agent: Option<&str>, agents: &[&str]) {
        let mut fields = Vec::new();
        let mut key = None;
        self.unique(d.fields.iter().map(|(n, _, _)| n));
        for (i, (n, t, is_key)) in d.fields.iter().enumerate() {
            fields.push((n.text.clone(), self.type_of(t)));
            if *is_key && key.replace(i).is_some() {
                self.wrong(n.span, "Data with more than one `key` is not supported yet");
            }
        }
        if fields.is_empty() {
            self.wrong(d.name.span, "Data needs at least one field");
        }
        for w in &d.writers {
            if !agents.contains(&w.text.as_str()) {
                self.wrong(w.span, format!("There is no agent `{}`", w.text));
            } else if agent.is_some_and(|a| a != w.text) {
                self.wrong_hint(
                    w.span,
                    "Data inside an agent can only be written by that agent",
                    "Move the data outside the agent to share it",
                );
            }
        }
        self.unique(d.writers.iter());
        self.data.push(DataDef {
            name: agent.map_or(d.name.text.clone(), |a| format!("{a}.{}", d.name.text)),
            fields,
            key,
            private: agent.is_some(),
        });
        self.writers
            .push(d.writers.iter().map(|w| w.text.clone()).collect());
    }

    pub(super) fn reads_data(&mut self, span: Span) {
        self.notes(does::DATA);
        if let Place::Plain(what) = self.place {
            self.wrong(span, format!("{what} cannot read data yet"));
        } else if self.place == Place::Outside {
            self.wrong_hint(
                span,
                "The code of an action cannot use data",
                "Give the action what it needs as an input",
            );
        }
    }

    pub(super) fn row(&self, table: usize) -> Type {
        let d = &self.data[table];
        let name = d.name.rsplit('.').next().unwrap_or(&d.name);
        Type::Record(name.into(), d.fields.clone())
    }

    pub(super) fn data_call(&mut self, table: usize, of: &Expr, name: &Name, args: &[Arg]) -> Type {
        let def = self.data[table].clone();
        let row = self.row(table);
        let shown = row.show();
        match name.text.as_str() {
            op @ ("add" | "set") => {
                self.changes(name.span, "change data");
                let me = self
                    .agent
                    .as_ref()
                    .map(|a| a.name.clone())
                    .unwrap_or_default();
                if !self.writers[table].is_empty() && !self.writers[table].contains(&me) {
                    self.wrong_hint(
                        of.span,
                        format!("`{me}` may not write `{shown}`"),
                        format!("Its writer is {}", self.writers[table].join(", ")),
                    );
                }
                match (op, def.key) {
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
                            format!("`{shown}` has no `key`, so records can only be added"),
                            "Use `add`, or mark a field with `key`",
                        );
                    }
                    _ => {}
                }
                let args = self.plain(args);
                if args.len() != def.fields.len() {
                    let fields: Vec<(&str, Type)> = def
                        .fields
                        .iter()
                        .map(|(n, t)| (n.as_str(), t.clone()))
                        .collect();
                    self.input_count(name.span, &format!("{shown}.{op}"), &fields, args.len());
                }
                for (i, e) in args.iter().enumerate() {
                    let (n, ty) = def
                        .fields
                        .get(i)
                        .map_or(("this", Type::Any), |(n, t)| (n, t.clone()));
                    self.want(e, &ty, &format!("The field `{n}`"));
                }
                self.op(Op::Data {
                    table,
                    op: if op == "add" {
                        DataOp::Add
                    } else {
                        DataOp::Set
                    },
                });
                Type::Unit
            }
            op @ ("has" | "get") => {
                self.reads_data(of.span);
                // `has` on data with a single field needs no key to be clear.
                let field = def
                    .key
                    .or((op == "has" && def.fields.len() == 1).then_some(0));
                let args = self.plain(args);
                let ty = field.map_or(Type::Any, |i| def.fields[i].1.clone());
                if field.is_none() {
                    self.wrong_hint(
                        name.span,
                        format!("`{shown}` has no `key` to look up"),
                        format!("Use `{shown}.any(x => ...)`"),
                    );
                }
                match args.as_slice() {
                    [e] => self.want(e, &ty, "The key"),
                    _ => {
                        self.wrong(name.span, format!("`{op}` takes one value"));
                    }
                }
                self.op(Op::Data {
                    table,
                    op: if op == "has" {
                        DataOp::Has
                    } else {
                        DataOp::Get
                    },
                });
                if op == "has" {
                    Type::Bool
                } else {
                    Type::option(row)
                }
            }
            op @ ("any" | "filter") => {
                self.reads_data(of.span);
                self.op(Op::Data {
                    table,
                    op: DataOp::All,
                });
                self.each(op, name.span, row, args)
            }
            op @ ("all" | "latest" | "size") => {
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
                self.wrong_hint(
                    name.span,
                    format!("Data has nothing called `{other}`"),
                    "It has add, set, get, all, latest, any, has and size",
                )
            }
        }
    }
}
