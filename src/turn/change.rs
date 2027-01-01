//! Changes saved records.

use super::data::conflict;
use super::frame::Frame;
use super::undo::Undo;
use super::{Res, Turn, error, weigh};
use crate::program::DataDef;
use crate::records::book::gone;
use crate::records::forget;
use crate::records::log;
use crate::records::table::Row;
use crate::store::json;
use crate::value::Value;

impl<'a> Turn<'a> {
    /// Adds a record. With `replace`, one with the same key gets the new values instead.
    pub(super) fn put(
        &mut self,
        f: &mut Frame,
        def: &'a DataDef,
        given: Vec<(String, Value)>,
        replace: bool,
    ) -> Res<Value> {
        let owner = self.owner(def)?;
        let by = self.by()?;
        let values = self.fill(def, given, None)?;
        let book = self.book();
        if let Some(key) = def.key.filter(|_| replace) {
            let table = book.table(def, owner)?;
            if let Some(id) = table.twin(&[key], &values, None)? {
                let one = format!("{}/{}", def.name, json(&values[key]));
                let whole = format!("{}/", def.name);
                let read = f.reads.get(&one).max(f.reads.get(&whole)).copied();
                if let Some(read) = read {
                    let later = log::since(self.desk.tx, &def.name, &id, read)?;
                    if later.iter().any(|e| e.by.is_other(&by)) {
                        return conflict(def);
                    }
                }
                let Some(old) = table.one(&id)? else {
                    return error(gone(def));
                };
                self.is_fresh(f, def, &old, &values, &by)?;
                let row = book.change(def, owner, &old, values, &by, None)?;
                self.noted(f)?;
                return Ok(self.keep_row(def, row));
            }
        }
        let row = book.add(def, owner, values, &by)?;
        self.noted(f)?;
        Ok(self.keep_row(def, row))
    }

    /// The change that was just made can be taken back.
    fn noted(&mut self, f: &mut Frame) -> Res<()> {
        let seq = log::newest(self.desk.tx)?;
        self.changed(f, Undo::Row(seq));
        Ok(())
    }

    /// The values of a record in order: those given, and for the others what it had or what
    /// the field starts with.
    fn fill(
        &mut self,
        def: &DataDef,
        given: Vec<(String, Value)>,
        old: Option<&Row>,
    ) -> Res<Vec<Value>> {
        let now = self.desk.now;
        let mut values: Vec<Option<Value>> = vec![None; def.fields.len()];
        for (name, v) in given {
            self.spend(weigh(&v).0)?;
            let Some(i) = def.field_or_old(&name) else {
                return error(format!("`{}` no longer has a field `{name}`", def.short()));
            };
            self.note_private(def, i, &v)?;
            values[i] = Some(v);
        }
        let mut out = Vec::new();
        for (i, v) in values.into_iter().enumerate() {
            let v = v.or_else(|| match old {
                Some(row) => row.values.get(i).cloned(),
                None => def.start_value(i, now),
            });
            match v {
                Some(v) => out.push(v),
                None => {
                    let (name, short) = (&def.fields[i].0, def.short());
                    return error(format!("The new `{short}` needs a value for `{name}`"));
                }
            }
        }
        self.spend(16)?;
        Ok(out)
    }

    /// The record to change, whoever may see it.
    fn target(&mut self, v: Value) -> Res<(&'a DataDef, i64, Row)> {
        let v = match v {
            Value::Variant(n, Some(v)) if n == "Some" => *v,
            v => v,
        };
        let Value::Ref(data, id) = v else {
            return error("This is no saved record");
        };
        let def = self.def(&data)?;
        let owner = self.owner(def)?;
        match self.fetch(def, &id)? {
            Some(row) => Ok((def, owner, row)),
            None => error(gone(def)),
        }
    }

    pub(super) fn change_record(&mut self, f: &mut Frame) -> Res<Value> {
        let (Value::Record(given), of) = (f.pop()?, f.pop()?) else {
            return error("The program is damaged: a value is missing");
        };
        let (def, owner, old) = self.target(of)?;
        let values = self.fill(def, given, Some(&old))?;
        let by = self.by()?;
        self.is_fresh(f, def, &old, &values, &by)?;
        let row = self.book().change(def, owner, &old, values, &by, None)?;
        self.noted(f)?;
        Ok(self.keep_row(def, row))
    }

    pub(super) fn remove_record(&mut self, f: &mut Frame) -> Res<()> {
        let of = f.pop()?;
        let (def, owner, row) = self.target(of)?;
        let by = self.by()?;
        self.book().remove(def, owner, &row, &by, None)?;
        self.noted(f)?;
        self.rows.remove(&(def.name.clone(), row.id));
        Ok(())
    }

    /// Every change of a record, the first one first. Works for a removed one too.
    pub(super) fn record_changes(&mut self, f: &mut Frame) -> Res<Value> {
        let Value::Ref(data, id) = f.pop()? else {
            return error("This is no saved record");
        };
        let def = self.def(&data)?;
        let now = self.desk.now;
        let entries = log::of_record(self.desk.tx, &def.name, &id)?;
        if self.fetch(def, &id)?.is_some() {
            self.follow(&data, &id)?;
        } else if let Some(last) = entries.iter().rev().find_map(|e| e.old.as_ref()) {
            let row = Row {
                id: id.clone(),
                version: last.version,
                created: last.created,
                changed: last.changed,
                values: last.values(def, now),
            };
            let person = self.viewer()?;
            if !self.sees(def, &row, person.as_deref())? {
                return error(gone(def));
            }
        }
        let mut out = Vec::new();
        for e in entries {
            let mut past = |p: &Option<log::Past>| -> Res<Value> {
                let Some(p) = p else {
                    return Ok(Value::none());
                };
                let values = p.values(def, now);
                self.spend(8 + values.iter().map(|v| weigh(v).0).sum::<usize>())?;
                for (i, v) in values.iter().enumerate() {
                    self.note_private(def, i, v)?;
                }
                let names = def.fields.iter().map(|(n, _)| n.clone());
                Ok(Value::some(Value::Record(names.zip(values).collect())))
            };
            let (old, new) = (past(&e.old)?, past(&e.new)?);
            let person = e.by.person.map(Value::Person);
            out.push(Value::Record(vec![
                ("who".into(), Value::Text(e.by.agent)),
                (
                    "person".into(),
                    person.map_or_else(Value::none, Value::some),
                ),
                ("when".into(), Value::Time(e.at)),
                ("old".into(), old),
                ("new".into(), new),
            ]));
        }
        Ok(Value::List(out))
    }

    /// Deletes the records of a person, stops what runs for them, and has the rest deleted
    /// once this work has ended.
    pub(super) fn forget(&mut self, person: &Value) -> Res<()> {
        let Value::Person(person) = person else {
            return error("`forget` takes a Person");
        };
        let who = self.who()?;
        self.spend(1000)?;
        let by = self.by()?;
        forget::records(&self.book(), person, &by)?;
        self.rows.clear();
        for (agent, name) in self.desk.cancel_for(person, who.work)? {
            if agent == who.agent {
                self.touched.push(name);
            } else {
                self.desk.settle(agent, &name)?;
            }
        }
        forget::later(self.desk.tx, person)
    }
}
