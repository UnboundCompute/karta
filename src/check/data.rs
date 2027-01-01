//! Types, and the declaration of saved data.

use super::words::a;
use super::{Checker, Place, Var};
use crate::ast;
use crate::ast::*;
use crate::diag::Span;
use crate::parser::unit_ms;
use crate::program::*;
use crate::records::cells::{inner, is_single};
use crate::records::names;
use crate::value::{Type, Value};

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

    fn field_names(&mut self, table: usize, d: &ast::Data) {
        for (i, f) in d.fields.iter().enumerate() {
            let name = &f.name;
            let same = |o: &&Field| names::same(&o.name.text, &name.text);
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
            if columns[..i].iter().any(|o| names::same(o, c)) && d.short {
                let span = d.fields[i].name.span;
                self.wrong(span, format!("The name of the column `{c}` is taken"));
            }
        }
    }

    fn field_rules(&mut self, table: usize, d: &ast::Data) {
        for (i, f) in d.fields.iter().enumerate() {
            let ty = self.data[table].fields[i].1.clone();
            let default = f.default.as_ref().and_then(|e| self.preset(e, &ty));
            if d.outside.is_some() && !is_single(inner(&ty).0) {
                self.wrong_hint(
                    f.ty.name.span,
                    format!("A table that Karta did not make cannot hold {}", ty.show()),
                    "Use a Text, Int, Bool, Time, Duration, Id, Person or a record, and `?` if it may be empty",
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

    fn no_field(&mut self, table: usize, n: &Name) -> Type {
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
                None => SeenBy::Group(n.text.clone()),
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
        self.fill(e, ty, "The default");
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

fn can_hide(ty: &Type) -> bool {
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
            [Part::Plain(s)] => Value::text(s.clone()),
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
