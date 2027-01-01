//! Changes records, with every check that a change needs, and writes down each one.

use super::log::{self, By, Change, Kind};
use super::outside::Redo;
use super::table::{Own, Row, Table, holds};
use crate::program::{DataDef, Program};
use crate::store::Fault;
use crate::value::{RowId, Value};
use crate::work::Desk;

type Res<T> = Result<T, Fault>;

/// For a table that is read without regard to whose records they are. Ids are never the same
/// for two agents.
pub const ANYONE: i64 = -1;

pub fn fail<T>(message: impl Into<String>) -> Res<T> {
    Err(Fault::Error(message.into()))
}

pub struct Book<'a> {
    pub desk: &'a Desk<'a>,
    /// The form of the data in the file is that of the newest program.
    pub newest: &'a Program,
}

impl<'a> Book<'a> {
    pub fn def(&self, name: &str) -> Option<&'a DataDef> {
        self.newest.data.iter().find(|d| d.name == name)
    }

    pub fn table<'d>(&self, def: &'d DataDef, owner: i64) -> Res<Table<'d>>
    where
        'a: 'd,
    {
        Ok(Table {
            def,
            db: match &def.more.outside {
                None => Box::new(Own(self.desk.tx)),
                Some(o) => self.desk.outside.db(self.desk.tx, &o.address)?,
            },
            owner,
        })
    }

    pub fn add(&self, def: &DataDef, owner: i64, values: Vec<Value>, by: &By) -> Res<Row> {
        let now = self.desk.now;
        let row = Row {
            id: RowId::Int(0),
            version: 1,
            created: now,
            changed: now,
            values,
        };
        self.insert(def, owner, None, row, by, None)
    }

    /// With an id, puts back a record that was removed.
    pub fn insert(
        &self,
        def: &DataDef,
        owner: i64,
        id: Option<&RowId>,
        mut row: Row,
        by: &By,
        undoes: Option<i64>,
    ) -> Res<Row> {
        let table = self.table(def, owner)?;
        self.check(&table, &row.values, None)?;
        row.id = table.insert(id, &row)?;
        let row = written(&table, row)?;
        self.note(def, owner, Kind::Add, None, Some(&row), by, undoes)?;
        Ok(row)
    }

    pub fn change(
        &self,
        def: &DataDef,
        owner: i64,
        old: &Row,
        values: Vec<Value>,
        by: &By,
        undoes: Option<i64>,
    ) -> Res<Row> {
        let table = self.table(def, owner)?;
        self.check(&table, &values, Some(&old.id))?;
        let new = Row {
            id: old.id.clone(),
            version: old.version + 1,
            created: old.created,
            changed: self.desk.now,
            values,
        };
        if !table.update(old, &new)? {
            return match table.one(&old.id)? {
                Some(_) => fail(format!(
                    "Another program has changed this `{}` in the meantime",
                    def.short()
                )),
                None => fail(gone(def)),
            };
        }
        let new = written(&table, new)?;
        self.note(def, owner, Kind::Change, Some(old), Some(&new), by, undoes)?;
        Ok(new)
    }

    pub fn remove(
        &self,
        def: &DataDef,
        owner: i64,
        row: &Row,
        by: &By,
        undoes: Option<i64>,
    ) -> Res<()> {
        if let Some((other, _, id)) = self.holders(def, &row.id)?.into_iter().next() {
            return fail(format!(
                "This `{}` cannot be removed, because the `{}` with the id {id} points to it",
                def.short(),
                other.short()
            ));
        }
        if !self.table(def, owner)?.delete(&row.id)? {
            return fail(gone(def));
        }
        self.note(def, owner, Kind::Remove, Some(row), None, by, undoes)
    }

    #[allow(clippy::too_many_arguments)]
    fn note(
        &self,
        def: &DataDef,
        owner: i64,
        kind: Kind,
        old: Option<&Row>,
        new: Option<&Row>,
        by: &By,
        undoes: Option<i64>,
    ) -> Res<()> {
        let Some(row) = new.or(old) else {
            return Ok(());
        };
        let change = Change {
            def,
            owner,
            id: &row.id,
            kind,
            old,
            new,
            undoes,
        };
        if let Some(o) = &def.more.outside {
            let redo = Redo {
                def: def.clone(),
                id: row.id.clone(),
                old: old.map(|r| r.values.clone()),
                new: new.map(|r| r.values.clone()),
            };
            self.desk.outside.note(self.desk.tx, &o.address, &redo)?;
        }
        log::write(self.desk.tx, &change, by, self.desk.now).map(drop)
    }

    /// Everything that a record must fulfil. Checked before anything is written, so that the
    /// reason is clear.
    fn check(&self, table: &Table, values: &[Value], not: Option<&RowId>) -> Res<()> {
        let def = table.def;
        table.cells(values)?;
        for v in values {
            self.points_to_something(def, v)?;
        }
        let key = def.key.map(|k| vec![k]);
        for fields in key.iter().chain(&def.more.unique) {
            if table.twin(fields, values, not)?.is_some() {
                let names: Vec<String> = fields
                    .iter()
                    .map(|i| format!("`{}`", def.fields[*i].0))
                    .collect();
                return fail(format!(
                    "There is already {} `{}` with this {}",
                    if def.short().starts_with(['A', 'E', 'I', 'O', 'U']) {
                        "an"
                    } else {
                        "a"
                    },
                    def.short(),
                    names.join(" and ")
                ));
            }
        }
        Ok(())
    }

    fn points_to_something(&self, from: &DataDef, v: &Value) -> Res<()> {
        match v {
            Value::Ref(name, id) => {
                let Some(def) = self.def(name) else {
                    return Ok(());
                };
                match self.table(def, ANYONE)?.one(id)? {
                    Some(_) => Ok(()),
                    None => fail(format!(
                        "This `{}` would point to the `{}` with the id {id}, which no longer exists",
                        from.short(),
                        def.short()
                    )),
                }
            }
            Value::List(items) => items
                .iter()
                .try_for_each(|v| self.points_to_something(from, v)),
            Value::Variant(_, Some(v)) => self.points_to_something(from, v),
            _ => Ok(()),
        }
    }

    /// The records that point to this one, with the field that does.
    pub fn holders(&self, def: &DataDef, id: &RowId) -> Res<Vec<(&'a DataDef, usize, RowId)>> {
        let mut out = Vec::new();
        for other in &self.newest.data {
            for (i, (_, ty)) in other.fields.iter().enumerate() {
                if holds(ty, &def.name) {
                    let ids = self.table(other, ANYONE)?.points_to(i, &def.name, id)?;
                    // A record may point to itself.
                    let ids = ids
                        .into_iter()
                        .filter(|o| other.name != def.name || o != id);
                    out.extend(ids.map(|id| (other, i, id)));
                }
            }
        }
        Ok(out)
    }
}

/// The record as it is now. Another database may fill in or change values by itself.
fn written(table: &Table, row: Row) -> Res<Row> {
    if table.def.more.outside.is_none() {
        return Ok(row);
    }
    Ok(table.one(&row.id)?.unwrap_or(row))
}

pub fn gone(def: &DataDef) -> String {
    format!("This `{}` no longer exists", def.short())
}
