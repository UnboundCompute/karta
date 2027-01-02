//! How a table asks a database that Karta did not make.

use super::line::Line;
use super::link::{Columns, Dialect};
use super::worker::{Ask, Reply};
use super::{Outsides, Res};
use crate::records::cells::Cell;
use crate::records::names::quote;
use crate::records::table::Db;
use crate::store::Fault;
use crate::value::Type;

/// One of these databases, for `Table`.
#[derive(Clone)]
pub(super) struct Away<'a> {
    pub all: &'a Outsides,
    pub address: String,
    pub dialect: &'static dyn Dialect,
}

impl Away<'_> {
    pub fn call(&self, ask: Ask) -> Res<Reply> {
        self.all.call(&self.address, ask)
    }

    pub fn line<T>(&self, f: impl FnOnce(&mut Line) -> T) -> T {
        let mut lines = self.all.lines.borrow_mut();
        let line = lines
            .entry(self.address.clone())
            .or_insert_with(|| self.all.connect(&self.address));
        f(line)
    }

    /// What is done with the columns of a table, which are asked for only if they are not
    /// known yet.
    pub fn columns<T>(&self, table: &str, f: impl Fn(&Columns) -> Res<T>) -> Res<T> {
        if let Some(found) = self.line(|l| l.columns(table).map(&f)) {
            return found;
        }
        match self.call(Ask::Columns(table.into()))? {
            Reply::Columns(all) => f(&all),
            _ => f(&Columns::new()),
        }
    }

    /// The type that a column has there.
    fn kind(&self, table: &str, column: &str) -> Res<String> {
        self.columns(table, |all| match all.get(column) {
            Some(kind) => Ok(kind.clone()),
            None => Err(Fault::Error(format!(
                "The database in {} says: the table `{table}` has no column `{column}`",
                self.address
            ))),
        })
    }
}

impl Db for Away<'_> {
    fn query(&self, sql: &str, args: &[Cell]) -> Res<Vec<Vec<Cell>>> {
        match self.call(Ask::Query(sql.into(), args.into()))? {
            Reply::Rows(rows) => Ok(rows),
            _ => Ok(Vec::new()),
        }
    }

    fn run(&self, sql: &str, args: &[Cell]) -> Res<usize> {
        match self.call(Ask::Run(sql.into(), args.into()))? {
            Reply::Count(n) => Ok(n),
            _ => Ok(0),
        }
    }

    fn arg(&self, n: usize) -> String {
        self.dialect.arg(n)
    }

    fn same(&self) -> &'static str {
        self.dialect.same()
    }

    fn given_id(&self) -> &'static str {
        self.dialect.given_id()
    }

    fn read(&self, table: &str, column: &str, ty: &Type) -> Res<String> {
        let kind = self.kind(table, column)?;
        Ok(self.dialect.read(&quote(column), &kind, ty))
    }

    fn test(&self, table: &str, column: &str, ty: &Type) -> Res<String> {
        let kind = self.kind(table, column)?;
        Ok(self.dialect.test(&quote(column), &kind, ty))
    }

    fn write(&self, table: &str, column: &str, ty: &Type, n: usize) -> Res<String> {
        let kind = self.kind(table, column)?;
        Ok(self.dialect.write(&kind, ty, n))
    }

    fn compare(&self, table: &str, column: &str, ty: &Type, n: usize) -> Res<String> {
        let kind = self.kind(table, column)?;
        Ok(self.dialect.compare(&kind, ty, n))
    }
}
