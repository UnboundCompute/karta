//! Puts the texts that the writer gave to fields into the form of an answer.

use serde_json::Value as Json;

use super::Shape;
use crate::program::{Detail, Note, Program};
use crate::value::Type;

impl Shape {
    /// The same form, where each field of a type of the program has its text. `self` must be
    /// the form of `ty`.
    pub fn with_notes(self, ty: &Type, notes: &[Note]) -> Shape {
        if notes.is_empty() {
            return self;
        }
        let one = |s: Shape, ty: &Type, of: &str, field: &str| {
            let s = s.with_notes(ty, notes);
            match notes.iter().find(|n| n.of == of && n.field == field) {
                Some(n) => s.noted(&n.text),
                None => s,
            }
        };
        let record = |fields: Vec<(String, Shape)>, types: &[(String, Type)], of: &str| {
            let fields = fields.into_iter().zip(types);
            Shape::Record(
                fields
                    .map(|((n, s), (_, ty))| (n.clone(), one(s, ty, of, &n)))
                    .collect(),
            )
        };
        match (self, ty) {
            (Shape::List(s), Type::List(ty)) => Shape::List(Box::new(s.with_notes(ty, notes))),
            (Shape::Option(s), Type::Option(ty)) => {
                Shape::Option(Box::new(s.with_notes(ty, notes)))
            }
            (Shape::Record(fields), Type::Record(of, types)) => record(fields, types, of),
            (Shape::Variant(all), Type::Union(of, types)) => {
                let all = all.into_iter().zip(types).map(|((name, s), (_, ty))| {
                    let of = format!("{of}.{name}");
                    let s = match (s, ty) {
                        (Some(Shape::Record(fields)), Some(Type::Record(short, types)))
                            if short.is_empty() =>
                        {
                            Some(record(fields, types, &of))
                        }
                        // A single field is the value itself and has lost its name.
                        (Some(s), Some(ty)) => {
                            let s = s.with_notes(ty, notes);
                            Some(match notes.iter().find(|n| n.of == of) {
                                Some(n) => s.noted(&n.text),
                                None => s,
                            })
                        }
                        (s, _) => s,
                    };
                    (name, s)
                });
                Shape::Variant(all.collect())
            }
            (s, _) => s,
        }
    }

    pub fn noted(self, text: &str) -> Shape {
        Shape::Noted(text.into(), Box::new(self))
    }

    /// The form of a list of inputs, with all texts of their types.
    pub fn of_inputs(all: &[(String, Type)], program: &Program) -> Shape {
        match Shape::inputs(all, &program.data) {
            Shape::Record(fields) => {
                let fields = fields.into_iter().zip(all);
                Shape::Record(
                    fields
                        .map(|((n, s), (_, ty))| (n, s.with_notes(ty, &program.notes)))
                        .collect(),
                )
            }
            other => other,
        }
    }

    /// The form in which the AI gives the details of a case.
    pub fn of_details(all: &[Detail], program: &Program) -> Shape {
        let types: Vec<(String, Type)> =
            all.iter().map(|d| (d.name.clone(), d.ty.clone())).collect();
        match Shape::of_inputs(&types, program) {
            Shape::Record(fields) => {
                let fields = fields
                    .into_iter()
                    .zip(all)
                    .map(|((n, s), d)| match &d.what {
                        Some(text) => (n, s.noted(text)),
                        None => (n, s),
                    });
                Shape::Record(fields.collect())
            }
            other => other,
        }
    }
}

/// A schema with a text, which comes before the one that it may have.
pub(super) fn describe(mut schema: Json, text: &str) -> Json {
    let all = match schema["description"].as_str() {
        Some(own) => format!("{text}. {own}"),
        None => text.to_string(),
    };
    schema["description"] = all.into();
    schema
}
