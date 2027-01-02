//! Types, and the declaration of saved data.

use super::fields::can_hide;
use super::fns::does;
use super::whole::Whole;
use super::words::a;
use super::{Checker, Place};
use crate::ast;
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::records::names;
use crate::value::Type;

impl<'a> Checker<'a> {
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
                    "The types are Text, Int, Decimal, Bool, Duration, Time, Person, Id, Json, Image, File, List, Map, Option, the program's data and its own with `type`",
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

    /// Makes the names of all data known, so that records can point to each other.
    pub(super) fn data_names(&mut self, all: &[Owned]) {
        for (d, agent) in all {
            let def = DataDef {
                name: agent.map_or(d.name.text.clone(), |a| format!("{a}.{}", d.name.text)),
                fields: Vec::new(),
                key: None,
                private: agent.is_some(),
                more: More::default(),
            };
            let same = |o: &DataDef| names::same(&o.name, &def.name) && o.name != def.name;
            if d.outside.is_none() {
                if let Some(other) = self.data.iter().find(|o| same(o)) {
                    let text = format!(
                        "`{}` and `{}` would be the same table, because a database does not tell capitals apart",
                        other.short(),
                        d.name.text
                    );
                    self.wrong(d.name.span, text);
                } else if names::is_taken(&def.name) {
                    self.wrong_hint(
                        d.name.span,
                        format!("Karta needs the name `{}` for itself", d.name.text),
                        "Choose a name that does not begin with `karta_` or `sqlite_`",
                    );
                }
            }
            self.data.push(def);
            self.writers
                .push(d.writers.iter().map(|w| w.text.clone()).collect());
        }
    }

    pub(super) fn data_def(
        &mut self,
        table: usize,
        d: &'a ast::Data,
        agent: Option<&str>,
        agents: &[&str],
    ) {
        // Data in an agent may point to other data of that agent.
        self.home = agent.unwrap_or_default().into();
        self.unique(d.fields.iter().map(|f| &f.name));
        let mut key = None;
        for (i, f) in d.fields.iter().enumerate() {
            let mut ty = self.type_of(&f.ty);
            if f.private && !matches!(ty, Type::Any) && !can_hide(&ty) {
                ty = self.wrong_hint(
                    f.name.span,
                    "Only a Text, a Person, an Id or an Int can be `private`",
                    "The AI gets a stand-in such as `[phone 1]`, which must fit in a text",
                );
            }
            self.data[table].fields.push((f.name.text.clone(), ty));
            if f.key && key.replace(i).is_some() {
                self.wrong(
                    f.name.span,
                    "Data with more than one `key` is not supported",
                );
            }
        }
        self.data[table].key = key;
        if d.fields.is_empty() {
            self.wrong(d.name.span, "Data needs at least one field");
        }
        self.data[table].more.outside = d.outside.as_ref().and_then(|o| self.foreign(d, o));
        self.field_names(table, d);
        self.field_rules(table, d);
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
        self.home.clear();
    }

    fn foreign(&mut self, d: &ast::Data, o: &OutsideDecl) -> Option<OutsideDef> {
        let mut def = OutsideDef {
            address: o.address.clone(),
            table: d.name.text.clone(),
            id: "id".into(),
            text_id: false,
        };
        let mut given = Vec::new();
        for (n, value) in &o.settings {
            match n.text.as_str() {
                "table" if !given.contains(&"table") => {
                    def.table = value.clone();
                    given.push("table");
                }
                "id" if !given.contains(&"id") => {
                    def.id = value.clone();
                    given.push("id");
                }
                "table" | "id" => {
                    self.wrong(n.span, format!("`{}` is given twice", n.text));
                }
                other => {
                    self.wrong_hint(
                        n.span,
                        format!("`db` has no setting `{other}`"),
                        "It has `table`, and `id` for the column that tells records apart",
                    );
                }
            }
        }
        if d.keep.is_some() {
            self.wrong_hint(
                o.span,
                "`keep` does not work with a table that Karta did not make",
                "Karta cannot know there when a record was changed last. Remove the `keep`",
            );
        }
        // Writing the field `id` says what kind of value it is.
        def.text_id = d
            .fields
            .iter()
            .any(|f| f.name.text == def.id && f.ty.name.text != "Int");
        Some(def)
    }

    /// A value for a field. One for an optional field needs no `Some`.
    pub(super) fn field_value(&mut self, e: &Expr, ty: &Type, what: &str) {
        let wanted = match ty {
            Type::Option(t) => t,
            t => t,
        };
        let t = match self.maybe(e, ty).unwrap_or_else(|| self.expr_as(e, wanted)) {
            Type::Unit => self.wrong(e.span, "This gives no value"),
            t => t,
        };
        match ty {
            _ if t.fits(ty) => {}
            Type::Option(inner) if t.fits(inner) => {
                self.op(Op::Some);
            }
            _ => {
                let text = format!("{what} must be {}, not {}", a(ty), a(&t));
                self.wrong(e.span, text);
            }
        }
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
        Type::Data(self.data[table].name.clone())
    }
}

/// A `data` with the agent it belongs to.
pub(super) type Owned<'f> = (&'f ast::Data, Option<&'f str>);

/// All data of a program, also what agents have from their parts.
pub(super) fn all_data<'f>(file: &'f File, agents: &[Whole<'f>]) -> Vec<Owned<'f>> {
    let mut all: Vec<Owned> = file.data.iter().map(|d| (d, None)).collect();
    for w in agents {
        let agent = w.decl.name.text.as_str();
        all.extend(w.data.iter().map(|(_, d)| (*d, Some(agent))));
    }
    all
}
