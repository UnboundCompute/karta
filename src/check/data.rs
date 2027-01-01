//! Types, and the declaration of saved data.

use super::fields::can_hide;
use super::words::a;
use super::{Checker, Place};
use crate::ast;
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::records::names;
use crate::value::Type;

impl Checker<'_> {
    pub(super) fn type_of(&mut self, t: &TypeName) -> Type {
        let simple = match t.name.text.as_str() {
            "List" | "Option" => {
                let Some(of) = &t.of else {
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
            "Text" => Type::Text,
            "Int" => Type::Int,
            "Bool" => Type::Bool,
            "Duration" => Type::Duration,
            "Time" => Type::Time,
            "Person" => Type::Person,
            "Id" => Type::Id,
            "Money" => return self.wrong(t.name.span, "Money is not supported yet"),
            "Stream" => return self.wrong(t.name.span, "Streams are not supported yet"),
            other => {
                if t.of.is_none()
                    && let Some(table) = self.find_data(other)
                {
                    return Type::Data(self.data[table].name.clone());
                }
                return self.wrong_hint(
                    t.name.span,
                    format!("There is no type `{other}`"),
                    "The types are Text, Int, Bool, Duration, Time, Person, Id, List, Option and the program's own data",
                );
            }
        };
        if t.of.is_some() {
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
    pub(super) fn data_names(&mut self, file: &File) {
        for (d, agent) in data_of(file) {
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

    pub(super) fn data_defs(&mut self, file: &File) {
        let agents: Vec<&str> = file.agents.iter().map(|a| a.name.text.as_str()).collect();
        for (i, (d, agent)) in data_of(file).enumerate() {
            self.data_def(i, d, agent, &agents);
        }
    }

    fn data_def(&mut self, table: usize, d: &ast::Data, agent: Option<&str>, agents: &[&str]) {
        self.unique(d.fields.iter().map(|f| &f.name));
        let mut key = None;
        for (i, f) in d.fields.iter().enumerate() {
            let mut ty = self.type_in(agent, &f.ty);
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
        self.data[table].more.outside = d.outside.as_ref().and_then(|o| self.outside(d, o));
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
    }

    /// Data in an agent may point to other data of that agent.
    fn type_in(&mut self, agent: Option<&str>, t: &TypeName) -> Type {
        self.within = agent.map(String::from);
        let ty = self.type_of(t);
        self.within = None;
        ty
    }

    fn outside(&mut self, d: &ast::Data, o: &OutsideDecl) -> Option<OutsideDef> {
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
    pub(super) fn fill(&mut self, e: &Expr, ty: &Type, what: &str) {
        let t = self.value(e);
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
        if let Place::Plain(what) = self.place {
            self.wrong(span, format!("{what} cannot read data yet"));
        }
    }

    pub(super) fn row(&self, table: usize) -> Type {
        Type::Data(self.data[table].name.clone())
    }
}

/// All data of a program, with the agent it belongs to.
fn data_of(file: &File) -> impl Iterator<Item = (&ast::Data, Option<&str>)> {
    file.data.iter().map(|d| (d, None)).chain(
        file.agents
            .iter()
            .flat_map(|a| a.data.iter().map(|d| (d, Some(a.name.text.as_str())))),
    )
}
