//! The form of saved records, as the compiler leaves it in a program.

use crate::ast::BinOp;
use crate::program::Code;
use crate::value::{Type, Value};
use serde::{Deserialize, Serialize};

/// What every record has without being written.
pub const ALWAYS: [&str; 4] = ["id", "version", "created_at", "changed_at"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DataDef {
    /// `Chat` for shared data, `Helper.Chat` for data that each instance of an agent has.
    pub name: String,
    pub fields: Vec<(String, Type)>,
    pub key: Option<usize>,
    /// Belongs to an agent.
    pub private: bool,
    /// Programs saved by older versions have none of this.
    #[serde(default)]
    pub more: More,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct More {
    /// One for each field, or none at all.
    pub fields: Vec<FieldMore>,
    pub unique: Vec<Vec<usize>>,
    /// Who may see a record. `None` for everybody.
    pub seen: Option<Vec<Seen>>,
    /// Milliseconds after the last change.
    pub keep: Option<i64>,
    pub outside: Option<OutsideDef>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FieldMore {
    pub default: Option<Preset>,
    /// The name this field had before.
    pub was: Option<String>,
    /// The AI gets a stand-in.
    pub hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Preset {
    Value(Value),
    Now,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Seen {
    pub who: SeenBy,
    /// Runs with the fields of the record as its first local values.
    pub cond: Option<Code>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SeenBy {
    All,
    /// The person, or the list of persons, in this field.
    Field(usize),
    Group(String),
}

/// A table that Karta did not make.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutsideDef {
    /// The environment variable that holds the address.
    pub address: String,
    pub table: String,
    /// The column that tells records apart.
    pub id: String,
    /// Is that a text, and not a number?
    pub text_id: bool,
}

/// What is done with records. The values come from the stack.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum RowOp {
    /// Takes a record with the given fields.
    Add,
    /// The same, and replaces the record with the same key.
    Set,
    /// Takes an id.
    ById,
    /// Takes the values that the filter compares with.
    Find {
        filter: Option<Filter>,
        args: usize,
        pick: Pick,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pick {
    List,
    First,
    Last,
    Size,
    Any,
}

/// A condition that the database can work out by itself. Fields go by name, other values by
/// their place, so no value ever becomes a part of the SQL.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Filter {
    And(Box<Filter>, Box<Filter>),
    Or(Box<Filter>, Box<Filter>),
    Not(Box<Filter>),
    /// A field that is true or false.
    Is(String),
    /// Two fields, or a field and a value.
    Compare(BinOp, String, With),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum With {
    Field(String),
    Arg(usize),
}

impl DataDef {
    /// The name as the program writes it.
    pub fn short(&self) -> &str {
        self.name.rsplit('.').next().unwrap_or(&self.name)
    }

    pub fn field(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|(n, _)| n == name)
    }

    /// Finds a field for code that may have been compiled when it had its old name.
    pub fn field_or_old(&self, name: &str) -> Option<usize> {
        self.field(name).or_else(|| {
            let was = |m: &FieldMore| m.was.as_deref() == Some(name);
            self.more.fields.iter().position(was)
        })
    }

    pub fn default(&self, field: usize) -> Option<&Preset> {
        self.more.fields.get(field)?.default.as_ref()
    }

    /// What a field holds when nothing is written for it.
    pub fn start_value(&self, field: usize, now: i64) -> Option<Value> {
        match self.default(field) {
            Some(Preset::Value(v)) => Some(v.clone()),
            Some(Preset::Now) if matches!(self.fields[field].1, Type::Option(_)) => {
                Some(Value::some(Value::Time(now)))
            }
            Some(Preset::Now) => Some(Value::Time(now)),
            None => matches!(self.fields[field].1, Type::Option(_)).then(Value::none),
        }
    }

    pub fn is_hidden(&self, field: usize) -> bool {
        self.more.fields.get(field).is_some_and(|m| m.hidden)
    }

    /// The type of a field that every record has.
    pub fn always(&self, name: &str) -> Option<Type> {
        match (name, &self.more.outside) {
            ("id", Some(o)) if o.text_id => Some(Type::Text),
            ("id", _) | ("version", None) => Some(Type::Int),
            ("created_at" | "changed_at", None) => Some(Type::Time),
            _ => None,
        }
    }

    /// The column of a field. An old program may have a field with the name of a column that
    /// each table has now, and that one is set apart.
    pub fn column(&self, field: usize) -> String {
        let name = &self.fields[field].0;
        let taken = self.more.outside.is_none() && is_always(name);
        if taken {
            format!("{name}_")
        } else {
            name.clone()
        }
    }

    /// Who may see a record does not depend on the record itself.
    pub fn is_open(&self) -> bool {
        self.more.seen.is_none()
    }

    pub fn table(&self) -> &str {
        self.more.outside.as_ref().map_or(&self.name, |o| &o.table)
    }
}

pub fn is_always(name: &str) -> bool {
    ALWAYS.iter().any(|a| a.eq_ignore_ascii_case(name))
}
