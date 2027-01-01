//! Writes to one table, and the questions that come before a write.

use super::cells::{Cell, id_cell, id_from, inner, is_single, to_cell};
use super::names::quote;
use super::table::{Row, Table, Which};
use crate::ast::BinOp;
use crate::program::{Filter, With};
use crate::store::{Fault, json};
use crate::value::{RowId, Value};

type Res<T> = Result<T, Fault>;

impl Table<'_> {
    pub fn cells(&self, values: &[Value]) -> Res<Vec<Cell>> {
        let mut cells = Vec::new();
        for ((name, ty), v) in self.def.fields.iter().zip(values) {
            match to_cell(ty, v) {
                Ok(c) => cells.push(c),
                Err(why) => return self.bad(name, &why),
            }
        }
        Ok(cells)
    }

    /// Adds a record, with the given id or a new one.
    pub fn insert(&self, id: Option<&RowId>, row: &Row) -> Res<RowId> {
        let mut columns = Vec::new();
        let mut places = Vec::new();
        let mut args = Vec::new();
        let given = self.def.field(self.id_column()).filter(|_| !self.is_own());
        if let Some(id) = id.filter(|_| given.is_none()) {
            args.push(id_cell(id));
            columns.push(quote(self.id_column()));
            places.push(self.writes(self.id_column(), &self.id_type(), args.len())?);
        }
        if self.is_own() {
            for (name, n) in [
                ("version", row.version),
                ("created_at", row.created),
                ("changed_at", row.changed),
            ] {
                args.push(Cell::Integer(n));
                columns.push(name.into());
                places.push(self.db.arg(args.len()));
            }
            if self.def.private {
                args.push(Cell::Integer(self.owner));
                columns.push("karta_agent".into());
                places.push(self.db.arg(args.len()));
            }
        }
        for (i, cell) in self.cells(&row.values)?.into_iter().enumerate() {
            if cell == Cell::Null && !self.is_own() {
                // The table may fill it in by itself.
                continue;
            }
            args.push(cell);
            let column = self.def.column(i);
            places.push(self.writes(&column, &self.def.fields[i].1, args.len())?);
            columns.push(quote(&column));
        }
        let what = match columns.is_empty() {
            true => "DEFAULT VALUES".to_string(),
            false => format!(
                "({}) {}VALUES ({})",
                columns.join(", "),
                id.map_or("", |_| self.db.given_id()),
                places.join(", ")
            ),
        };
        let sql = format!(
            "INSERT INTO {} {what} RETURNING {}",
            self.sql_name(),
            self.reads(self.id_column(), &self.id_type())?
        );
        let cell = self.db.query(&sql, &args)?.pop().and_then(|mut r| r.pop());
        id_from(cell.unwrap_or(Cell::Null)).or_else(|why| self.bad("id", &why))
    }

    /// Saves the new values of a record that is there. In a table that others write too, only
    /// what is new is written, and only if nobody has changed the same fields since.
    pub fn update(&self, old: &Row, row: &Row) -> Res<bool> {
        let mut args = Vec::new();
        let mut sets = Vec::new();
        if self.is_own() {
            for (name, n) in [("version", row.version), ("changed_at", row.changed)] {
                args.push(Cell::Integer(n));
                sets.push(format!("{name} = {}", self.db.arg(args.len())));
            }
        }
        let mut still = String::new();
        let before = self.cells(&old.values)?;
        for (i, cell) in self.cells(&row.values)?.into_iter().enumerate() {
            let column = self.def.column(i);
            if !self.is_own() {
                if column == self.id_column() && before[i] != cell {
                    return self.bad(&column, "the id of a record cannot be changed");
                }
                if before[i] == cell {
                    continue;
                }
                args.push(before[i].clone());
                let ty = &self.def.fields[i].1;
                still.push_str(&format!(
                    " AND {} {} {}",
                    self.reads(&column, ty)?,
                    self.db.same(),
                    self.compares(&column, ty, args.len())?
                ));
            }
            args.push(cell);
            let value = self.writes(&column, &self.def.fields[i].1, args.len())?;
            sets.push(format!("{} = {value}", quote(&column)));
        }
        if sets.is_empty() {
            return Ok(true);
        }
        args.push(id_cell(&row.id));
        let id = self.writes(self.id_column(), &self.id_type(), args.len())?;
        let sql = format!(
            "UPDATE {} SET {} WHERE {} = {id}{still}",
            self.sql_name(),
            sets.join(", "),
            quote(self.id_column())
        );
        Ok(self.db.run(&sql, &args)? > 0)
    }

    pub fn delete(&self, id: &RowId) -> Res<bool> {
        let value = self.writes(self.id_column(), &self.id_type(), 1)?;
        let sql = format!(
            "DELETE FROM {} WHERE {} = {value}",
            self.sql_name(),
            quote(self.id_column())
        );
        Ok(self.db.run(&sql, &[id_cell(id)])? > 0)
    }

    /// Another record with the same values in these fields. Empty values are never the same.
    pub fn twin(
        &self,
        fields: &[usize],
        values: &[Value],
        not: Option<&RowId>,
    ) -> Res<Option<RowId>> {
        let mut filter: Option<Filter> = None;
        let mut args = Vec::new();
        for &i in fields {
            let (Some(v), Some((name, _))) = (values.get(i), self.def.fields.get(i)) else {
                return Ok(None);
            };
            if *v == Value::none() {
                return Ok(None);
            }
            args.push(v.clone());
            let with = With::Arg(args.len() - 1);
            let one = Filter::Compare(BinOp::Eq, name.clone(), with);
            filter = Some(match filter {
                Some(f) => Filter::And(Box::new(f), Box::new(one)),
                None => one,
            });
        }
        let Some(filter) = filter else {
            return Ok(None);
        };
        let rows = self.select(Which::Filter(&filter, &args), false, Some(2))?;
        Ok(rows.into_iter().map(|r| r.id).find(|id| Some(id) != not))
    }

    /// Does a record of this table point to the given one? Gives the first that does.
    pub fn points_to(&self, field: usize, data: &str, id: &RowId) -> Res<Vec<RowId>> {
        let ty = &self.def.fields[field].1;
        let column = self.reads(&self.def.column(field), ty)?;
        let (cond, arg) = if is_single(inner(ty).0) {
            (
                format!(
                    "{column} = {}",
                    self.compares(&self.def.column(field), ty, 1)?
                ),
                id_cell(id),
            )
        } else {
            // A quote inside a saved text is escaped, so this can only be a real pointer.
            let pointer = json(&Value::Ref(data.into(), id.clone()));
            let found = format!("replace({column}, {}, '') <> {column}", self.db.arg(1));
            (found, Cell::Text(pointer))
        };
        let sql = format!(
            "SELECT {} FROM {} WHERE {cond} ORDER BY 1",
            self.reads(self.id_column(), &self.id_type())?,
            self.sql_name()
        );
        let rows = self.db.query(&sql, &[arg])?;
        let ids = rows.into_iter().filter_map(|mut r| r.pop());
        ids.map(|c| id_from(c).or_else(|why| self.bad("id", &why)))
            .collect()
    }
}
