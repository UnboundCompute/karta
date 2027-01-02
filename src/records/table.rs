//! Reads and writes one table, whichever database it is in.

use super::cells::{
    Cell, decimal_from, decimal_to, from_cell, id_cell, id_from, inner, is_decimal, to_cell,
};
use super::names::{quote, quote_path};
use crate::ast::BinOp;
use crate::program::{DataDef, Filter, With};
use crate::store::Fault;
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
    pub(super) fn bad<T>(&self, field: &str, why: &str) -> Res<T> {
        let name = self.def.short();
        Err(Fault::Error(format!(
            "The field `{field}` of `{name}`: {why}"
        )))
    }

    pub(super) fn is_own(&self) -> bool {
        self.def.more.outside.is_none()
    }

    pub fn sql_name(&self) -> String {
        match &self.def.more.outside {
            Some(o) => quote_path(&o.table),
            None => quote(&self.def.name),
        }
    }

    pub(super) fn id_column(&self) -> &str {
        self.def.more.outside.as_ref().map_or("id", |o| &o.id)
    }

    pub fn id_type(&self) -> Type {
        self.def.always("id").unwrap_or(Type::Int)
    }

    /// What the column itself holds.
    fn held<'t>(&self, ty: &'t Type) -> &'t Type {
        match !self.is_own() && is_decimal(ty) {
            true => &Type::Decimal,
            false => inner(ty).0,
        }
    }

    pub(super) fn cell(&self, ty: &Type, v: &Value) -> Result<Cell, String> {
        match !self.is_own() && is_decimal(ty) {
            true => decimal_to(v),
            false => to_cell(ty, v),
        }
    }

    pub(super) fn reads(&self, column: &str, ty: &Type) -> Res<String> {
        self.db.read(self.def.table(), column, self.held(ty))
    }

    pub(super) fn writes(&self, column: &str, ty: &Type, n: usize) -> Res<String> {
        self.db.write(self.def.table(), column, self.held(ty), n)
    }

    pub(super) fn compares(&self, column: &str, ty: &Type, n: usize) -> Res<String> {
        self.db.compare(self.def.table(), column, self.held(ty), n)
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
            let value = match !self.is_own() && is_decimal(ty) {
                true => decimal_from(ty, next()),
                false => from_cell(ty, next()),
            };
            match value {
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
                        let cell = self.cell(&ty, v).or_else(|why| self.bad(name, &why))?;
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
}

/// Does a field of this type hold records of `data`?
pub fn holds(ty: &Type, data: &str) -> bool {
    match ty {
        Type::Data(name) => name == data,
        Type::List(t) | Type::Option(t) => holds(t, data),
        _ => false,
    }
}
