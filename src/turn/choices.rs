//! The records that somebody can choose from when they are asked for one.
//!
//! These are the ones that this person may see. Data without `seen by` is open to every agent,
//! but what a person is offered here also goes to the AI in their name. So if its fields name
//! people, only the records that name this person are offered.

use super::frame::Frame;
use super::{Res, Turn};
use crate::ast::BinOp;
use crate::program::{DataDef, Filter, SeenBy, With};
use crate::records::private::Pairs;
use crate::records::table::{Row, Which};
use crate::value::{RowId, Type, Value};

/// So many records are offered, the newest ones. Others can be named by their id.
const OFFERED: usize = 50;
/// So many are looked through for them, if the database cannot tell who may see them.
const LOOKED_AT: usize = 20_000;
/// A longer text in a field is cut. It only has to say which record it is.
const LONG: usize = 300;

impl Turn<'_> {
    /// All records that this person can choose, with their fields, in words for the AI.
    pub(crate) fn offer_of(&mut self, data: &str, person: &str) -> Res<String> {
        let def = self.def(data)?;
        let pairs_of = self.secret_keeper();
        let mut lines = Vec::new();
        for id in self.choices(def, person)? {
            let all = self.open_ids(&mut Frame::default(), Value::Ref(data.into(), id))?;
            let pairs = match pairs_of {
                Some(keeper) => Pairs::of(self.desk.tx, keeper)?,
                None => Pairs::default(),
            };
            let Value::Record(fields) = all else { continue };
            let fields = fields.iter().map(|(name, v)| {
                let text = pairs.hide(&v.show()).replace('\n', " ");
                match text.char_indices().nth(LONG) {
                    Some((at, _)) => format!("{name}: {}...", &text[..at]),
                    None => format!("{name}: {text}"),
                }
            });
            lines.push(format!("- {}\n", fields.collect::<Vec<_>>().join(", ")));
        }
        let short = def.short();
        Ok(match lines.len() {
            0 => format!("There is no `{short}` that they could choose.\n"),
            _ => format!(
                "They can choose one `{short}` of these, the newest first. Give its id:\n{}",
                lines.concat()
            ),
        })
    }

    /// Is every record in this answer one that the person can choose? With the words of the
    /// person, an id must have been offered or stand in them.
    pub(crate) fn may_choose(&mut self, v: &Value, person: &str, said: Option<&str>) -> Res<bool> {
        match v {
            Value::Ref(data, id) => {
                let def = self.def(data)?;
                let owner = self.owner(def)?;
                let Some(row) = self.book().table(def, owner)?.one(id)? else {
                    return Ok(false);
                };
                if !self.is_theirs(def, &row, person)? {
                    return Ok(false);
                }
                let id = id.to_string();
                let named = said.is_none_or(|text| {
                    text.split(|c: char| !(c.is_alphanumeric() || id.contains(c)))
                        .any(|word| word == id)
                });
                Ok(named || self.choices(def, person)?.contains(&row.id))
            }
            Value::List(items) => self.may_choose_all(items.iter(), person, said),
            Value::Record(all) => self.may_choose_all(all.iter().map(|(_, v)| v), person, said),
            Value::Variant(_, Some(v)) => self.may_choose(v, person, said),
            _ => Ok(true),
        }
    }

    fn may_choose_all<'v>(
        &mut self,
        all: impl Iterator<Item = &'v Value>,
        person: &str,
        said: Option<&str>,
    ) -> Res<bool> {
        for v in all {
            if !self.may_choose(v, person, said)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Is it the one record that this person can choose, so that nobody has to name it.
    pub(crate) fn is_only_choice(&mut self, v: &Value, person: &str) -> Res<bool> {
        let Value::Ref(data, id) = v else {
            return Ok(false);
        };
        let def = self.def(data)?;
        Ok(self.choices(def, person)? == [id.clone()])
    }

    fn choices(&mut self, def: &DataDef, person: &str) -> Res<Vec<RowId>> {
        let owner = self.owner(def)?;
        let table = self.book().table(def, owner)?;
        let me = [Value::Person(person.into())];
        let (which, limit) = match in_sql(def) {
            Some(filter) => (Some(filter), OFFERED),
            None => (None, LOOKED_AT),
        };
        let which = which.as_ref().map_or(Which::All, |f| Which::Filter(f, &me));
        let mut all = Vec::new();
        for row in table.select(which, true, Some(limit))? {
            if all.len() == OFFERED {
                break;
            }
            if self.is_theirs(def, &row, person)? {
                all.push(row.id);
            }
        }
        Ok(all)
    }

    fn is_theirs(&mut self, def: &DataDef, row: &Row, person: &str) -> Res<bool> {
        if def.more.seen.is_some() {
            return self.sees(def, row, Some(person));
        }
        let mut people = people_in(def).peekable();
        Ok(people.peek().is_none() || people.any(|i| super::sight::names(&row.values[i], person)))
    }
}

/// The fields that hold people.
fn people_in(def: &DataDef) -> impl Iterator<Item = usize> {
    fn holds(ty: &Type) -> bool {
        match ty {
            Type::Person => true,
            Type::Option(t) | Type::List(t) => holds(t),
            _ => false,
        }
    }
    let all = def.fields.iter().enumerate();
    all.filter(|(_, (_, ty))| holds(ty)).map(|(i, _)| i)
}

/// The same question for the database, if it is only about fields with one person.
fn in_sql(def: &DataDef) -> Option<Filter> {
    let fields: Vec<usize> = match &def.more.seen {
        Some(seen) => {
            let plain = seen.iter().map(|s| match s.who {
                SeenBy::Field(i) if s.cond.is_none() => Some(i),
                _ => None,
            });
            plain.collect::<Option<_>>()?
        }
        None => people_in(def).collect(),
    };
    let mut all = None;
    for i in fields {
        let (name, ty) = &def.fields[i];
        let single = match ty {
            Type::Option(t) => **t == Type::Person,
            t => *t == Type::Person,
        };
        if !single {
            return None;
        }
        let one = Filter::Compare(BinOp::Eq, name.clone(), With::Arg(0));
        all = Some(match all {
            Some(f) => Filter::Or(Box::new(f), Box::new(one)),
            None => one,
        });
    }
    all
}
