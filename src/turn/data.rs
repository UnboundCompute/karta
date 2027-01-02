//! Reads and writes saved records.

use super::frame::Frame;
use super::values::{field, is_about_missing};
use super::{Res, Turn, error, weigh};
use crate::ast::BinOp;
use crate::program::{DataDef, DataOp, Filter, Pick, RowOp, With};
use crate::records::book::{ANYONE, Book, gone};
use crate::records::log::{self, By};
use crate::records::table::{Row, Which};
use crate::store::json;
use crate::value::{RowId, Type, Value};

/// More than a turn could look at, so nothing is lost by not reading on.
const MANY: usize = 250_000;
/// The marks of single fields that a piece of work can hold before they are taken together.
const MARKS: usize = 2000;

impl<'a> Turn<'a> {
    /// The data as the newest program has it, because that is the form of the file. Work that
    /// began with an older program finds its fields there by name.
    pub(super) fn def(&self, name: &str) -> Res<&'a DataDef> {
        let find = |p: &'a crate::program::Program| p.data.iter().find(|d| d.name == name);
        match find(self.desk.newest).or_else(|| find(self.program)) {
            Some(def) => Ok(def),
            None => error("The program is damaged: unknown data"),
        }
    }

    pub(super) fn def_at(&self, table: usize) -> Res<&'a DataDef> {
        match self.program.data.get(table) {
            Some(def) => self.def(&def.name),
            None => error("The program is damaged: unknown data"),
        }
    }

    pub(super) fn book(&self) -> Book<'a> {
        Book { desk: self.desk }
    }

    pub(super) fn owner(&self, def: &DataDef) -> Res<i64> {
        Ok(if def.private { self.who()?.agent } else { 0 })
    }

    pub(super) fn by(&mut self) -> Res<By> {
        let who = self.who()?;
        Ok(By {
            agent: self.desk.agent_name(who.agent)?,
            person: self.viewer()?,
            work: who.work,
            event: who.event,
            turn: who.turn,
        })
    }

    pub(super) fn keep_row(&mut self, def: &DataDef, row: Row) -> Value {
        let id = row.id.clone();
        self.rows.insert((def.name.clone(), id.clone()), row);
        Value::Ref(def.name.clone(), id)
    }

    /// A record that this code sees as it was at some time.
    pub fn as_it_was(&mut self, data: &str, row: Row) -> Value {
        let id = row.id.clone();
        self.rows.insert((data.into(), id.clone()), row);
        Value::Ref(data.into(), id)
    }

    /// The record as it is now, or `None` if it was removed.
    pub(super) fn fetch(&mut self, def: &DataDef, id: &RowId) -> Res<Option<Row>> {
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
        if self.outside.is_some() {
            return error(format!(
                "This `{}` was not given to the action, because it lies too deep in an input or may not be seen. Give it as an input of its own",
                def.short()
            ));
        }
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

    /// A field of any value. That of a saved record is read from the file.
    pub(super) fn part_of(&mut self, f: &mut Frame, of: Value, name: &str) -> Res<Value> {
        match of {
            Value::Variant(n, Some(v)) if n == "Some" && !is_about_missing(name) => {
                self.part_of(f, *v, name)
            }
            Value::Ref(data, id) => self.read_field(f, &data, &id, name),
            of => match self.clocked(&of, name, &[]) {
                Some(v) => v,
                None => field(of, name),
            },
        }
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
            None => error(format!("`{}` no longer has a field `{name}`", def.short())),
        }
    }

    /// Writes down that this work knows a value, to find out later if it is out of date.
    pub(super) fn mark(&self, f: &mut Frame, def: &DataDef, id: &RowId, field: &str) -> Res<()> {
        if f.now.quiet > 0 || self.who.is_none_or(|w| w.work.is_none()) {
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
    pub(super) fn is_fresh(
        &self,
        f: &Frame,
        def: &DataDef,
        old: &Row,
        new: &[Value],
        by: &By,
    ) -> Res<()> {
        let all = f.reads.get(&format!("{}#*", def.name));
        for (i, (name, _)) in def.fields.iter().enumerate() {
            let one = f.reads.get(&format!("{}#{}.{name}", def.name, old.id));
            let Some(read) = one.max(all).copied() else {
                continue;
            };
            if old.values[i] == new[i] {
                continue;
            }
            let differs = |e: &log::Entry| match (&e.old, &e.new) {
                (Some(a), Some(b)) => a.values(def, 0).get(i) != b.values(def, 0).get(i),
                _ => true,
            };
            let later = log::since(self.desk.tx, &def.name, &old.id, read)?;
            if later.iter().any(|e| e.by.is_other(by) && differs(e)) {
                return conflict(def);
            }
        }
        Ok(())
    }

    pub(super) fn rows(&mut self, f: &mut Frame, table: usize, op: &RowOp) -> Res<()> {
        let def = self.def_at(table)?;
        match op {
            RowOp::Add | RowOp::Set => {
                let Value::Record(given) = f.pop()? else {
                    return error("The program is damaged: a record is missing");
                };
                let v = self.put(f, def, given, matches!(op, RowOp::Set))?;
                f.push(v);
            }
            RowOp::ById => {
                let id = match f.pop()? {
                    Value::Int(n) => RowId::Int(n),
                    Value::Id(s) => {
                        let whole = def.always("id") == Some(Type::Int);
                        let Some(id) = RowId::from_outside(&s, whole) else {
                            f.push(Value::none());
                            return Ok(());
                        };
                        id
                    }
                    Value::Text(s) | Value::Person(s) => RowId::Text(s),
                    _ => return error("This is no id"),
                };
                let owner = self.owner(def)?;
                let row = self.book().table(def, owner)?.one(&id)?;
                self.spend(32)?;
                let v = self.found(def, row)?;
                f.push(v);
            }
            RowOp::Find { filter, args, pick } => {
                let args = f.pop_many(*args)?;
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
                let value = f.pop()?;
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
                let Some(old) = self.program.data.get(table) else {
                    return error("The program is damaged: unknown data");
                };
                let fields = &old.fields;
                let values = f.pop_many(fields.len())?;
                let names = fields.iter().map(|(n, _)| n.clone());
                let def = self.def_at(table)?;
                self.put(f, def, names.zip(values).collect(), true)?;
                f.push(Value::Unit);
                Ok(())
            }
        }
    }
}

pub(super) fn conflict<T>(def: &DataDef) -> Res<T> {
    error(format!(
        "Conflict: `{}` was changed by other code after this work read it",
        def.short()
    ))
}
