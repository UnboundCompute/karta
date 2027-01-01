//! Reads and writes saved records.

use super::frame::Frame;
use super::{Res, Turn, error, weigh};
use crate::ast::BinOp;
use crate::program::{DataDef, DataOp, Filter, Pick, RowOp, With};
use crate::records::book::{ANYONE, Book, gone};
use crate::records::forget;
use crate::records::log::{self, By};
use crate::records::table::{Row, Which};
use crate::store::{Fault, json};
use crate::value::{RowId, Value};

/// More than a turn could look at, so nothing is lost by not reading on.
const MANY: usize = 250_000;
/// The marks of single fields that a piece of work can hold before they are taken together.
const MARKS: usize = 2000;

fn missing() -> Fault {
    Fault::Error("The program is damaged: a value is missing".into())
}

impl<'a> Turn<'a> {
    /// The data as the newest program has it, because that is the form of the file. Work that
    /// began with an older program finds its fields there by name.
    pub(super) fn def(&self, name: &str) -> Res<&'a DataDef> {
        let find = |p: &'a crate::program::Program| p.data.iter().find(|d| d.name == name);
        match find(self.newest).or_else(|| find(self.program)) {
            Some(def) => Ok(def),
            None => error("The program is damaged: unknown data"),
        }
    }

    fn def_at(&self, table: usize) -> Res<&'a DataDef> {
        match self.program.data.get(table) {
            Some(def) => self.def(&def.name),
            None => error("The program is damaged: unknown data"),
        }
    }

    pub(super) fn book(&self) -> Book<'a> {
        Book {
            desk: self.desk,
            newest: self.newest,
        }
    }

    fn owner(&self, def: &DataDef) -> Res<i64> {
        Ok(if def.private { self.who()?.agent } else { 0 })
    }

    fn by(&mut self) -> Res<By> {
        let who = self.who()?;
        Ok(By {
            agent: self.desk.agent_name(who.agent)?,
            person: self.viewer()?,
            work: who.work,
            event: who.event,
            turn: who.turn,
        })
    }

    fn keep_row(&mut self, def: &DataDef, row: Row) -> Value {
        let id = row.id.clone();
        self.rows.insert((def.name.clone(), id.clone()), row);
        Value::Ref(def.name.clone(), id)
    }

    /// The record as it is now, or `None` if it was removed.
    fn fetch(&mut self, def: &DataDef, id: &RowId) -> Res<Option<Row>> {
        let key = (def.name.clone(), id.clone());
        if let Some(row) = self.rows.get(&key) {
            return Ok(Some(row.clone()));
        }
        self.spend(32)?;
        let row = self.book().table(def, ANYONE)?.one(id)?;
        if let Some(row) = &row {
            self.rows.insert(key, row.clone());
        }
        Ok(row)
    }

    /// The record that a value points to, for somebody who may see it.
    pub(super) fn follow(&mut self, data: &str, id: &RowId) -> Res<(&'a DataDef, Row)> {
        let def = self.def(data)?;
        let Some(row) = self.fetch(def, id)? else {
            return error(gone(def));
        };
        let person = self.viewer()?;
        if !self.sees(def, &row, person.as_deref())? {
            return error(format!(
                "`{}` may not see this `{}`",
                person.unwrap_or_default(),
                def.short()
            ));
        }
        Ok((def, row))
    }

    pub(super) fn read_field(
        &mut self,
        f: &mut Frame,
        data: &str,
        id: &RowId,
        name: &str,
    ) -> Res<Value> {
        let def = self.def(data)?;
        if name == "id" && def.field("id").is_none() {
            // This is known without looking.
            return Ok(match id {
                RowId::Int(n) => Value::Int(*n),
                RowId::Text(s) => Value::Text(s.clone()),
            });
        }
        let (def, row) = self.follow(data, id)?;
        if let Some(i) = def.field_or_old(name) {
            let v = row.values[i].clone();
            self.spend(weigh(&v).0)?;
            self.mark(f, def, id, &def.fields[i].0)?;
            self.note_private(def, i, &v)?;
            return Ok(v);
        }
        match row.always(name) {
            Some(v) => Ok(v),
            None => error(format!(
                "A `{}` no longer has a field `{name}`",
                def.short()
            )),
        }
    }

    /// Writes down that this work knows a value, to find out later if it is out of date.
    pub(super) fn mark(&self, f: &mut Frame, def: &DataDef, id: &RowId, field: &str) -> Res<()> {
        if self.quiet > 0 || self.who.is_none_or(|w| w.work.is_none()) {
            return Ok(());
        }
        let newest = log::newest(self.desk.tx)?;
        let one = format!("{}#", def.name);
        if f.reads.len() > MARKS {
            // Together they are as old as the oldest of them.
            let old = f
                .reads
                .range(one.clone()..)
                .take_while(|(k, _)| k.starts_with(&one));
            let oldest = old.map(|(_, seq)| *seq).min().unwrap_or(newest);
            f.reads.retain(|k, _| !k.starts_with(&one));
            f.reads.insert(format!("{one}*"), oldest);
        }
        f.reads.insert(format!("{one}{id}.{field}"), newest);
        Ok(())
    }

    /// Fails if somebody else has changed a field since this work has read it, and this work
    /// is about to write that field from what it knows.
    fn is_fresh(&self, f: &Frame, def: &DataDef, old: &Row, new: &[Value]) -> Res<()> {
        let who = self.who()?;
        let all = f.reads.get(&format!("{}#*", def.name));
        let mut entries: Option<Vec<log::Entry>> = None;
        for (i, (name, _)) in def.fields.iter().enumerate() {
            let one = f.reads.get(&format!("{}#{}.{name}", def.name, old.id));
            let Some(read) = one.max(all).copied() else {
                continue;
            };
            if old.values[i] == new[i] {
                continue;
            }
            if entries.is_none() {
                entries = Some(log::of_record(self.desk.tx, &def.name, &old.id)?);
            }
            let others = entries.iter().flatten().filter(|e| {
                e.seq > read
                    && e.by.turn != who.turn
                    && (e.by.work.is_none() || e.by.work != who.work)
            });
            let differs = |e: &log::Entry| match (&e.old, &e.new) {
                (Some(a), Some(b)) => a.values(def, 0).get(i) != b.values(def, 0).get(i),
                _ => true,
            };
            if others.into_iter().any(differs) {
                return conflict(def);
            }
        }
        Ok(())
    }

    pub(super) fn rows(&mut self, f: &mut Frame, table: usize, op: &RowOp) -> Res<()> {
        let def = self.def_at(table)?;
        match op {
            RowOp::Add | RowOp::Set => {
                let Some(Value::Record(given)) = f.stack.pop() else {
                    return Err(missing());
                };
                let v = self.put(f, def, given, matches!(op, RowOp::Set))?;
                f.push(v);
            }
            RowOp::ById => {
                let id = match f.stack.pop().ok_or_else(missing)? {
                    Value::Int(n) => RowId::Int(n),
                    Value::Text(s) | Value::Id(s) | Value::Person(s) => RowId::Text(s),
                    _ => return error("This is no id"),
                };
                let owner = self.owner(def)?;
                let row = self.book().table(def, owner)?.one(&id)?;
                self.spend(32)?;
                let v = self.found(def, row)?;
                f.push(v);
            }
            RowOp::Find { filter, args, pick } => {
                let at = f.stack.len().checked_sub(*args).ok_or_else(missing)?;
                let args = f.stack.split_off(at);
                let v = self.find(f, def, filter.as_ref(), &args, *pick)?;
                f.push(v);
            }
        }
        Ok(())
    }

    /// `Some` if it is there and may be seen.
    fn found(&mut self, def: &DataDef, row: Option<Row>) -> Res<Value> {
        let Some(row) = row else {
            return Ok(Value::none());
        };
        let person = self.viewer()?;
        if !self.sees(def, &row, person.as_deref())? {
            return Ok(Value::none());
        }
        Ok(Value::some(self.keep_row(def, row)))
    }

    fn find(
        &mut self,
        f: &mut Frame,
        def: &'a DataDef,
        filter: Option<&Filter>,
        args: &[Value],
        pick: Pick,
    ) -> Res<Value> {
        let owner = self.owner(def)?;
        let table = self.book().table(def, owner)?;
        let which = || filter.map_or(Which::All, |f| Which::Filter(f, args));
        f.reads
            .insert(format!("{}/", def.name), log::newest(self.desk.tx)?);
        let person = self.viewer()?;
        let open = def.is_open() || person.is_none();
        self.spend(64)?;
        if open && pick == Pick::Size {
            let n = table.count(which())?;
            self.spend(usize::try_from(n).unwrap_or(0) / 100)?;
            return Ok(Value::Int(n));
        }
        let limit = if open && !matches!(pick, Pick::List) {
            1
        } else {
            MANY
        };
        let rows = table.select(which(), pick == Pick::Last, Some(limit))?;
        if rows.len() == MANY {
            return error(format!(
                "There are too many `{}` to read at once",
                def.short()
            ));
        }
        let mut out = Vec::new();
        for row in rows {
            // Reading a record costs more than a step.
            self.spend(8 + row.values.iter().map(|v| weigh(v).0).sum::<usize>())?;
            if open || self.sees(def, &row, person.as_deref())? {
                out.push(self.keep_row(def, row));
                if matches!(pick, Pick::First | Pick::Last | Pick::Any) {
                    break;
                }
            }
        }
        Ok(match pick {
            Pick::List => Value::List(out),
            Pick::Size => Value::Int(i64::try_from(out.len()).unwrap_or(i64::MAX)),
            Pick::Any => Value::Bool(!out.is_empty()),
            Pick::First | Pick::Last => out.pop().map_or_else(Value::none, Value::some),
        })
    }

    /// Adds a record. With `replace`, one with the same key gets the new values instead.
    fn put(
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
                if let (Some(read), Some((seq, work, turn))) =
                    (read, log::last(self.desk.tx, &def.name, &id)?)
                    && seq > read
                    && turn != by.turn
                    && (work.is_none() || work != by.work)
                {
                    return conflict(def);
                }
                let Some(old) = table.one(&id)? else {
                    return error(gone(def));
                };
                self.is_fresh(f, def, &old, &values)?;
                let row = book.change(def, owner, &old, values, &by, None)?;
                return Ok(self.keep_row(def, row));
            }
        }
        let row = book.add(def, owner, values, &by)?;
        Ok(self.keep_row(def, row))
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
                return error(format!(
                    "A `{}` no longer has a field `{name}`",
                    def.short()
                ));
            };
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
        let (Some(Value::Record(given)), Some(of)) = (f.stack.pop(), f.stack.pop()) else {
            return Err(missing());
        };
        let (def, owner, old) = self.target(of)?;
        let values = self.fill(def, given, Some(&old))?;
        self.is_fresh(f, def, &old, &values)?;
        let by = self.by()?;
        let row = self.book().change(def, owner, &old, values, &by, None)?;
        Ok(self.keep_row(def, row))
    }

    pub(super) fn remove_record(&mut self, f: &mut Frame) -> Res<()> {
        let of = f.stack.pop().ok_or_else(missing)?;
        let (def, owner, row) = self.target(of)?;
        let by = self.by()?;
        self.book().remove(def, owner, &row, &by, None)?;
        self.rows.remove(&(def.name.clone(), row.id));
        Ok(())
    }

    /// Every change of a record, the first one first. Works for a removed one too.
    pub(super) fn record_changes(&mut self, f: &mut Frame) -> Res<Value> {
        let Some(Value::Ref(data, id)) = f.stack.pop() else {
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

    /// The operations of programs that were compiled before records had tables of their own,
    /// and looking up by a key.
    pub(super) fn data(&mut self, f: &mut Frame, table: usize, op: DataOp) -> Res<()> {
        let find = |pick| RowOp::Find {
            filter: None,
            args: 0,
            pick,
        };
        match op {
            DataOp::All => self.rows(f, table, &find(Pick::List)),
            DataOp::Latest => self.rows(f, table, &find(Pick::Last)),
            DataOp::Size => self.rows(f, table, &find(Pick::Size)),
            DataOp::Has | DataOp::Get => {
                let def = self.def_at(table)?;
                let value = f.stack.pop().ok_or_else(missing)?;
                let field = def.key.unwrap_or(0);
                let owner = self.owner(def)?;
                let read = format!("{}/{}", def.name, json(&value));
                f.reads.insert(read, log::newest(self.desk.tx)?);
                self.spend(32)?;
                let name = def.fields[field].0.clone();
                let filter = Filter::Compare(BinOp::Eq, name, With::Arg(0));
                let args = [value];
                let which = Which::Filter(&filter, &args);
                let book = self.book();
                let mut v = Value::none();
                // Several records can have the value if it is not a key.
                for row in book.table(def, owner)?.select(which, false, Some(MANY))? {
                    v = self.found(def, Some(row))?;
                    if v != Value::none() {
                        break;
                    }
                }
                f.push(match op {
                    DataOp::Has => Value::Bool(v != Value::none()),
                    _ => v,
                });
                Ok(())
            }
            DataOp::Add | DataOp::Set => {
                let fields = &self.program.data.get(table).ok_or_else(missing)?.fields;
                let at = f.stack.len().checked_sub(fields.len());
                let values = f.stack.split_off(at.ok_or_else(missing)?);
                let names = fields.iter().map(|(n, _)| n.clone());
                let def = self.def_at(table)?;
                self.put(f, def, names.zip(values).collect(), true)?;
                f.push(Value::Unit);
                Ok(())
            }
        }
    }
}

fn conflict<T>(def: &DataDef) -> Res<T> {
    error(format!(
        "Conflict: `{}` was changed by other code after this work read it",
        def.short()
    ))
}
