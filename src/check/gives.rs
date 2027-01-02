//! The event that a webhook makes out of what a service has sent.

use super::Checker;
use super::words::a;
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    /// `Paid(order: ...)`: the event that a webhook gives, with all its fields by name.
    pub(super) fn make_event(&mut self, event: &str, span: Span, args: &[Arg]) -> Type {
        let ty = self.event_type(event);
        let Type::Record(_, fields) = &ty else {
            return ty;
        };
        for arg in args {
            let at = arg.name.as_ref().map_or(arg.value.span, |n| n.span);
            let known = |n: &Name| fields.iter().any(|(f, _)| *f == n.text);
            if !arg.name.as_ref().is_some_and(known) {
                let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                self.wrong_hint(
                    at,
                    format!("This is no field of `{event}`"),
                    format!("Write each with its name. They are: {}", names.join(", ")),
                );
            }
        }
        for (n, t) in fields {
            let mut given = args
                .iter()
                .filter(|a| a.name.as_ref().is_some_and(|m| m.text == *n));
            match (given.next(), given.next()) {
                (Some(arg), None) => self.event_field(&arg.value, n, t),
                (Some(_), Some(again)) => {
                    self.wrong(again.value.span, format!("The field `{n}` is given twice"));
                }
                (None, _) if matches!(t, Type::Option(_)) => {
                    self.op(Op::Const(Value::none()));
                }
                (None, _) => {
                    self.wrong(span, format!("The field `{n}` of `{event}` is missing"));
                }
            }
        }
        self.op(Op::Record(fields.iter().map(|(n, _)| n.clone()).collect()));
        ty
    }

    fn event_field(&mut self, e: &Expr, n: &str, t: &Type) {
        match t {
            Type::Person | Type::Data(_) => {
                let got = self.expr(e);
                self.by_id(e.span, n, t, got);
            }
            Type::Option(of) if matches!(**of, Type::Person | Type::Data(_)) => {
                self.change_some(e, |c, got| c.by_id(e.span, n, of, got));
            }
            _ => self.field_value(e, t, &format!("The field `{n}`")),
        }
    }

    /// A service knows a person or a record by an id, which is on the stack.
    fn by_id(&mut self, span: Span, field: &str, ty: &Type, got: Type) {
        if *ty != Type::Person {
            return self.record_by_id(span, field, ty, got);
        }
        if !matches!(got, Type::Id | Type::Text | Type::Person | Type::Any) {
            let why = format!(
                "The field `{field}` needs the id of a person, not {}",
                a(&got)
            );
            self.wrong(span, why);
        }
        self.op(Op::Reach {
            what: "person".into(),
            names: vec!["id".into()],
        });
    }

    /// A service knows a record by its id. Whether it is there shows once it is read.
    fn record_by_id(&mut self, span: Span, field: &str, ty: &Type, got: Type) {
        let Some(def) = self.data.iter().find(|d| Type::Data(d.name.clone()) == *ty) else {
            return;
        };
        let (name, id) = (def.name.clone(), def.always("id").unwrap_or(Type::Int));
        if !got.fits(&id) && got != Type::Id {
            let why = format!(
                "The field `{field}` needs the id of {}, not {}",
                a(ty),
                a(&got)
            );
            self.wrong(span, why);
        }
        self.op(Op::Const(Value::Text(name)));
        self.op(Op::Const(Value::Bool(id == Type::Text)));
        self.op(Op::Reach {
            what: "record".into(),
            names: ["id", "data", "text"].map(String::from).to_vec(),
        });
    }
}
