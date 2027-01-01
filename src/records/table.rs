//! Reads and writes one table, whichever database it is in.

use super::cells::{Cell, from_cell, id_cell, id_from, inner, is_single, to_cell};
use super::names::{quote, quote_path};
use crate::ast::BinOp;
use crate::program::{DataDef, Filter, With};
use crate::store::{Fault, json};
use crate::value::{RowId, Type, Value};

type Res<T> = Result<T, Fault>;

/// A database that takes SQL. An error of somebody else's database ends the step, and one of
/// Karta's own ends the engine.
pub trait Db {
    fn query(&self, sql: &str, args: &[Cell]) -> Res<Vec<Vec<Cell>>>;
    fn run(&self, sql: &str, args: &[Cell]) -> Res<usize>;
    /// How the place of a value looks, counted from 1.
    fn arg(&self, n: usize) -> String {
        format!("?{n}")
    }
    /// Equal, also when both are empty.
    fn same(&self) -> &'static str {
        "IS"
    }
    /// Goes before the values of a new record whose id is given.
    fn given_id(&self) -> &'static str {
        ""
    }
    /// The SQL that reads a column of this type.
    fn read(&self, _table: &str, column: &str, _ty: &Type) -> Res<String> {
        Ok(quote(column))
    }
    /// The SQL that turns the value at `n` into what the column holds.
    fn write(&self, _table: &str, _column: &str, _ty: &Type, n: usize) -> Res<String> {
        Ok(self.arg(n))
    }
    /// The SQL that turns the value at `n` into what `read` gives.
    fn compare(&self, _table: &str, _column: &str, _ty: &Type, n: usize) -> Res<String> {
        Ok(self.arg(n))
    }
}

/// Karta's own file.
pub struct Own<'a>(pub &'a rusqlite::Connection);

impl Db for Own<'_> {
    fn query(&self, sql: &str, args: &[Cell]) -> Res<Vec<Vec<Cell>>> {
        let mut stmt = self.0.prepare_cached(sql)?;
        let n = stmt.column_count();
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            (0..n).map(|i| r.get(i)).collect()
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    fn run(&self, sql: &str, args: &[Cell]) -> Res<usize> {
        let mut stmt = self.0.prepare_cached(sql)?;
        Ok(stmt.execute(rusqlite::params_from_iter(args))?)
    }
}

/// A record as it is saved.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: RowId,
    pub version: i64,
    pub created: i64,
    pub changed: i64,
    pub values: Vec<Value>,
}

impl Row {
    /// What `id`, `version` and so on hold.
    pub fn always(&self, name: &str) -> Option<Value> {
        Some(match (name, &self.id) {
            ("id", RowId::Int(n)) => Value::Int(*n),
            ("id", RowId::Text(s)) => Value::Text(s.clone()),
            ("version", _) => Value::Int(self.version),
            ("created_at", _) => Value::Time(self.created),
            ("changed_at", _) => Value::Time(self.changed),
            _ => return None,
        })
    }
}

pub struct Table<'a> {
    pub def: &'a DataDef,
    pub db: Box<dyn Db + 'a>,
    /// The agent whose records these are, or 0.
    pub owner: i64,
}

pub enum Which<'f> {
    All,
    One(&'f RowId),
    Filter(&'f Filter, &'f [Value]),
}

impl Table<'_> {
    fn bad<T>(&self, field: &str, why: &str) -> Res<T> {
        let name = self.def.short();
        Err(Fault::Error(format!(
            "The field `{field}` of `{name}`: {why}"
        )))
    }

    fn is_own(&self) -> bool {
        self.def.more.outside.is_none()
    }

    pub fn sql_name(&self) -> String {
        match &self.def.more.outside {
            Some(o) => quote_path(&o.table),
            None => quote(&self.def.name),
        }
    }

    fn id_column(&self) -> &str {
        self.def.more.outside.as_ref().map_or("id", |o| &o.id)
    }

    pub fn id_type(&self) -> Type {
        self.def.always("id").unwrap_or(Type::Int)
    }

    fn reads(&self, column: &str, ty: &Type) -> Res<String> {
        self.db.read(self.def.table(), column, inner(ty).0)
    }

    fn writes(&self, column: &str, ty: &Type, n: usize) -> Res<String> {
        self.db.write(self.def.table(), column, inner(ty).0, n)
    }

    fn compares(&self, column: &str, ty: &Type, n: usize) -> Res<String> {
        self.db.compare(self.def.table(), column, inner(ty).0, n)
    }

    /// The records, in the order in which they were added.
    pub fn select(&self, which: Which, last: bool, limit: Option<usize>) -> Res<Vec<Row>> {
        let mut columns = vec![self.reads(self.id_column(), &self.id_type())?];
        if self.is_own() {
            columns.extend(["version", "created_at", "changed_at"].map(quote));
        }
        for (i, (_, ty)) in self.def.fields.iter().enumerate() {
            columns.push(self.reads(&self.def.column(i), ty)?);
        }
        let mut args = Vec::new();
        let cond = self.cond(which, &mut args)?;
        let down = if last { " DESC" } else { "" };
        let mut order = format!("{}{down}", quote(self.id_column()));
        if self.is_own() && self.def.key.is_some() {
            // `set` replaces a record, so the one that was set last comes last.
            order = format!("changed_at{down}, {order}");
        }
        let mut sql = format!(
            "SELECT {} FROM {} WHERE {cond} ORDER BY {order}",
            columns.join(", "),
            self.sql_name(),
        );
        if let Some(n) = limit {
            sql.push_str(&format!(" LIMIT {n}"));
        }
        let rows = self.db.query(&sql, &args)?;
        rows.into_iter().map(|cells| self.row(cells)).collect()
    }

    pub fn one(&self, id: &RowId) -> Res<Option<Row>> {
        Ok(self.select(Which::One(id), false, None)?.pop())
    }

    pub fn count(&self, which: Which) -> Res<i64> {
        let mut args = Vec::new();
        let cond = self.cond(which, &mut args)?;
        let sql = format!("SELECT COUNT(*) FROM {} WHERE {cond}", self.sql_name());
        match self.db.query(&sql, &args)?.pop().and_then(|mut r| r.pop()) {
            Some(Cell::Integer(n)) => Ok(n),
            Some(Cell::Text(n)) => Ok(n.parse().unwrap_or(0)),
            _ => Ok(0),
        }
    }

    fn row(&self, cells: Vec<Cell>) -> Res<Row> {
        let mut cells = cells.into_iter();
        let mut next = || cells.next().unwrap_or(Cell::Null);
        let id = id_from(next()).or_else(|why| self.bad("id", &why))?;
        let mut head = [0; 3];
        if self.is_own() {
            for h in &mut head {
                if let Cell::Integer(n) = next() {
                    *h = n;
                }
            }
        }
        let mut values = Vec::new();
        for (name, ty) in &self.def.fields {
            match from_cell(ty, next()) {
                Ok(v) => values.push(v),
                Err(why) => return self.bad(name, &why),
            }
        }
        Ok(Row {
            id,
            version: head[0],
            created: head[1],
            changed: head[2],
            values,
        })
    }

    fn cond(&self, which: Which, args: &mut Vec<Cell>) -> Res<String> {
        let own = self.def.private && self.is_own() && self.owner != super::book::ANYONE;
        let mine = match own {
            true => {
                args.push(Cell::Integer(self.owner));
                "karta_agent = ?1 AND "
            }
            false => "",
        };
        let cond = match which {
            Which::All => "1 = 1".into(),
            Which::One(id) => {
                args.push(id_cell(id));
                let value = self.writes(self.id_column(), &self.id_type(), args.len())?;
                format!("{} = {value}", quote(self.id_column()))
            }
            Which::Filter(f, values) => self.filter(f, values, args)?,
        };
        Ok(format!("{mine}({cond})"))
    }

    fn filter(&self, f: &Filter, values: &[Value], args: &mut Vec<Cell>) -> Res<String> {
        Ok(match f {
            Filter::And(l, r) => format!(
                "({} AND {})",
                self.filter(l, values, args)?,
                self.filter(r, values, args)?
            ),
            Filter::Or(l, r) => format!(
                "({} OR {})",
                self.filter(l, values, args)?,
                self.filter(r, values, args)?
            ),
            Filter::Not(x) => format!("(NOT {})", self.filter(x, values, args)?),
            Filter::Is(name) => format!("({} = 1)", self.tested(name)?.0),
            Filter::Compare(op, name, with) => {
                let (left, ty, column) = self.tested(name)?;
                let right = match with {
                    With::Field(other) => self.tested(other)?.0,
                    With::Arg(n) => {
                        let v = values.get(*n).unwrap_or(&Value::Unit);
                        let cell = to_cell(&ty, v).or_else(|why| self.bad(name, &why))?;
                        args.push(cell);
                        self.compares(&column, &ty, args.len())?
                    }
                };
                match op {
                    BinOp::Eq => format!("({left} {} {right})", self.db.same()),
                    BinOp::Ne => format!("(NOT ({left} {} {right}))", self.db.same()),
                    BinOp::Lt => format!("({left} < {right})"),
                    BinOp::Le => format!("({left} <= {right})"),
                    BinOp::Gt => format!("({left} > {right})"),
                    _ => format!("({left} >= {right})"),
                }
            }
        })
    }

    fn tested(&self, name: &str) -> Res<(String, Type, String)> {
        if let Some(i) = self.def.field_or_old(name) {
            let (ty, column) = (self.def.fields[i].1.clone(), self.def.column(i));
            return Ok((self.reads(&column, &ty)?, ty, column));
        }
        match self.def.always(name) {
            Some(ty) if name == "id" => {
                let column = self.id_column();
                Ok((self.reads(column, &ty)?, ty, column.into()))
            }
            Some(ty) => Ok((quote(name), ty, name.into())),
            None => self.bad(name, "it is no longer there"),
        }
    }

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

/// Does a field of this type hold records of `data`?
pub fn holds(ty: &Type, data: &str) -> bool {
    match ty {
        Type::Data(name) => name == data,
        Type::List(t) | Type::Option(t) => holds(t, data),
        _ => false,
    }
}
