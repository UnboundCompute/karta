//! One connection, and the transaction that is open on it.

use std::collections::HashMap;
use std::path::Path;

use super::super::cells::Cell;
use super::{lite, postgres};
use crate::trust::Trust;
use crate::value::Type;

/// Why something did not work.
#[derive(Debug)]
pub(super) enum Why {
    /// The database has said no.
    Refused(String),
    /// It could not right now.
    Busy(String),
    /// Nobody knows, because there was no answer. Trying again later may help.
    Lost(String),
}

impl Why {
    pub fn text(&self) -> &str {
        let (Why::Refused(s) | Why::Busy(s) | Why::Lost(s)) = self;
        s
    }

    pub fn is_lost(&self) -> bool {
        matches!(self, Why::Lost(_))
    }
}

pub(super) type Out<T> = Result<T, Why>;
pub(super) type Columns = HashMap<String, String>;

pub(super) trait Session: Send {
    fn query(&mut self, sql: &str, args: &[Cell]) -> Out<Vec<Vec<Cell>>>;
    fn run(&mut self, sql: &str, args: &[Cell]) -> Out<usize>;
    fn batch(&mut self, sql: &str) -> Out<()>;
    /// The columns of a table with their types, or `None` if there is no such table.
    fn columns(&mut self, table: &str) -> Out<Option<Columns>>;
}

/// How the two kinds of databases write the same thing.
pub(super) trait Dialect: Send {
    fn arg(&self, n: usize) -> String;
    fn same(&self) -> &'static str;
    /// Goes before the values of a new record whose id is given.
    fn given_id(&self) -> &'static str;
    fn read(&self, column: &str, kind: &str, ty: &Type) -> String;
    /// Reads a column to compare it with what `compare` gives.
    fn test(&self, column: &str, kind: &str, ty: &Type) -> String;
    fn write(&self, kind: &str, ty: &Type, n: usize) -> String;
    fn compare(&self, kind: &str, ty: &Type, n: usize) -> String;
    /// Begins a transaction that will write.
    fn begin(&self) -> &'static str;
    /// Can nothing more be done in a transaction after an error?
    fn errors_stick(&self) -> bool;
}

/// Has one row for each Karta file that works with this database.
const DONE: &str = "CREATE TABLE karta_done (file BIGINT PRIMARY KEY, seq BIGINT NOT NULL)";

/// A connection, and the SQL that it takes.
pub(super) type Opened = (Box<dyn Session>, Box<dyn Dialect>);

pub(super) struct Link {
    session: Box<dyn Session>,
    pub dialect: Box<dyn Dialect>,
    columns: HashMap<String, Columns>,
    /// A transaction is open.
    open: bool,
    /// The step that runs now has written something.
    step: bool,
    /// The connection was lost while it held changes.
    broken: bool,
    /// `karta_done` is known to be there.
    ready: bool,
    /// The last error may be gone when it is tried again.
    pub busy: bool,
    /// The number of Karta's file.
    file: i64,
    /// The number of the last change.
    pub last: i64,
}

impl Link {
    pub fn open(address: &str, own: &Path, file: i64, trust: &Trust) -> Result<Link, String> {
        let url = match std::env::var(address) {
            Ok(url) if !url.trim().is_empty() => url.trim().to_string(),
            _ => {
                return Err(format!(
                    "the environment variable {address} is not set. Give it an address such as postgres://user:password@host/name, or the path of a SQLite file"
                ));
            }
        };
        let (session, dialect) = if postgres::is_address(&url) {
            postgres::open(&url, trust)?
        } else {
            lite::open(&url, own)?
        };
        Ok(Link {
            session,
            dialect,
            columns: HashMap::new(),
            open: false,
            step: false,
            broken: false,
            ready: false,
            busy: false,
            file,
            last: 0,
        })
    }

    pub fn is_open(&self) -> bool {
        self.open || self.broken
    }

    /// Runs something, and keeps the transaction usable if it fails.
    fn guarded<T>(&mut self, f: impl FnOnce(&mut dyn Session) -> Out<T>) -> Out<T> {
        if self.broken {
            return Err(Why::Lost("the connection was lost".into()));
        }
        let guard = self.open && self.dialect.errors_stick();
        if guard {
            self.batch("SAVEPOINT karta_one")?;
        }
        match f(&mut *self.session) {
            Ok(out) => {
                if guard {
                    self.batch("RELEASE SAVEPOINT karta_one")?;
                }
                Ok(out)
            }
            Err(why) => {
                self.busy = matches!(why, Why::Busy(_));
                if why.is_lost() {
                    self.broken = self.open;
                } else if guard {
                    self.batch("ROLLBACK TO SAVEPOINT karta_one")?;
                }
                Err(why)
            }
        }
    }

    fn batch(&mut self, sql: &str) -> Out<()> {
        let done = self.session.batch(sql);
        if done.as_ref().is_err_and(Why::is_lost) && self.open {
            self.broken = true;
        }
        done
    }

    pub fn query(&mut self, sql: &str, args: &[Cell]) -> Out<Vec<Vec<Cell>>> {
        if !sql.starts_with("SELECT") {
            self.before_write()?;
        }
        self.guarded(|s| s.query(sql, args))
    }

    pub fn run(&mut self, sql: &str, args: &[Cell]) -> Out<usize> {
        self.before_write()?;
        self.guarded(|s| s.run(sql, args))
    }

    pub fn is_broken(&self) -> bool {
        self.broken
    }

    pub fn begin(&mut self) -> Out<()> {
        if self.broken {
            return Err(Why::Lost("the connection was lost".into()));
        }
        if !self.open {
            self.make_ready()?;
            let begin = self.dialect.begin();
            self.batch(begin)?;
            self.open = true;
        }
        Ok(())
    }

    fn before_write(&mut self) -> Out<()> {
        self.begin()?;
        if !self.step {
            self.batch("SAVEPOINT karta_step")?;
            self.step = true;
        }
        Ok(())
    }

    fn make_ready(&mut self) -> Out<()> {
        if !self.ready {
            if self.session.columns("karta_done")?.is_none() {
                self.batch(DONE)?;
            }
            // New changes get higher numbers, or they would be taken for finished.
            self.last = self.last.max(self.read_done()?);
            self.ready = true;
        }
        Ok(())
    }

    pub fn end_step(&mut self, good: bool) {
        if !std::mem::take(&mut self.step) || self.broken {
            return;
        }
        let done = match good {
            true => self.batch("RELEASE SAVEPOINT karta_step"),
            false => self
                .batch("ROLLBACK TO SAVEPOINT karta_step")
                .and_then(|()| self.batch("RELEASE SAVEPOINT karta_step")),
        };
        // Then nothing of this group is saved here, and all of it is made again.
        self.broken |= done.is_err();
    }

    /// Notes the number of the last change, and saves. An error means that nobody knows if it
    /// was saved, and the connection must not be used again.
    pub fn save(&mut self) -> Out<()> {
        if self.broken {
            return Err(Why::Lost("the connection was lost".into()));
        }
        self.mark()?;
        self.batch("COMMIT")?;
        self.open = false;
        Ok(())
    }

    fn mark(&mut self) -> Out<()> {
        let (a, b) = (
            self.dialect.write("bigint", &Type::Int, 1),
            self.dialect.write("bigint", &Type::Int, 2),
        );
        let sql = format!(
            "INSERT INTO karta_done (file, seq) VALUES ({a}, {b})
             ON CONFLICT (file) DO UPDATE SET seq = excluded.seq
             WHERE karta_done.seq < excluded.seq"
        );
        let args = [Cell::Integer(self.file), Cell::Integer(self.last)];
        match self.session.run(&sql, &args)? {
            0 => Err(Why::Lost("another Karta has saved these changes".into())),
            _ => Ok(()),
        }
    }

    /// The number of the last change that was saved here.
    pub fn done(&mut self) -> Out<i64> {
        if self.open {
            return Err(Why::Lost("there are open changes".into()));
        }
        self.make_ready()?;
        self.read_done()
    }

    fn read_done(&mut self) -> Out<i64> {
        let sql = format!(
            "SELECT seq FROM karta_done WHERE file = {}",
            self.dialect.write("bigint", &Type::Int, 1)
        );
        let rows = self.session.query(&sql, &[Cell::Integer(self.file)])?;
        Ok(match rows.first().and_then(|r| r.first()) {
            Some(Cell::Integer(n)) => *n,
            _ => 0,
        })
    }

    pub fn columns(&mut self, table: &str) -> Out<&Columns> {
        if !self.columns.contains_key(table) {
            let Some(found) = self.guarded(|s| s.columns(table))? else {
                return Err(Why::Refused(format!("there is no table `{table}`")));
            };
            self.columns.insert(table.into(), found);
        }
        Ok(&self.columns[table])
    }

    fn kind(&mut self, table: &str, column: &str) -> Out<String> {
        match self.columns(table)?.get(column) {
            Some(kind) => Ok(kind.clone()),
            None => Err(Why::Refused(format!(
                "the table `{table}` has no column `{column}`"
            ))),
        }
    }

    pub fn read(&mut self, table: &str, column: &str, ty: &Type) -> Out<String> {
        let kind = self.kind(table, column)?;
        let quoted = super::super::names::quote(column);
        Ok(self.dialect.read(&quoted, &kind, ty))
    }

    pub fn test(&mut self, table: &str, column: &str, ty: &Type) -> Out<String> {
        let kind = self.kind(table, column)?;
        let quoted = super::super::names::quote(column);
        Ok(self.dialect.test(&quoted, &kind, ty))
    }

    pub fn compare(&mut self, table: &str, column: &str, ty: &Type, n: usize) -> Out<String> {
        let kind = self.kind(table, column)?;
        Ok(self.dialect.compare(&kind, ty, n))
    }

    pub fn write(&mut self, table: &str, column: &str, ty: &Type, n: usize) -> Out<String> {
        let kind = self.kind(table, column)?;
        Ok(self.dialect.write(&kind, ty, n))
    }
}
