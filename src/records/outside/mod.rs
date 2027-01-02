//! Tables that Karta did not make, in a Postgres or another SQLite database.
//!
//! A change there and Karta's own record of it are two commits. So each change is also written
//! to `karta_outside` in Karta's file, in the same transaction as everything else of its step.
//! Karta's file is saved first. Then the other database saves the changes, together with the
//! number of the last one in its small table `karta_done`. After a crash in between, that
//! number says if the changes must be made again.
//!
//! Each database has a thread of its own. `steps` tells what happens when it is slow.

mod aside;
mod line;
mod link;
mod lite;
mod pending;
mod postgres;
mod steps;
mod worker;

use std::cell::{Cell as Shared, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::cells::Cell;
use super::names::quote;
use super::table::Db;
use crate::program::{DataDef, Program};
use crate::store::{EngineError, Fault, write_report};
use crate::value::{RowId, Type, Value};
use line::{Known, Line};
use link::{Columns, Dialect};
use steps::Steps;
pub use steps::{Key, Whose};
use worker::{Ask, REST, Reply, Worker};

type Res<T> = Result<T, Fault>;

/// Called when a database has answered that nobody waited for any more.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The databases, by the name of the environment variable with the address.
#[derive(Default)]
pub struct Outsides {
    /// Its number.
    file: i64,
    /// Karta's own file, which nobody may use through the back door.
    own: PathBuf,
    wake: Option<Wake>,
    lines: RefCell<BTreeMap<String, Line>>,
    steps: RefCell<Steps>,
    /// There may be changes that are not noted as done yet.
    open: Shared<bool>,
    spent: Shared<Duration>,
    /// The newest program has such tables.
    used: Shared<bool>,
    /// Until when the time of this step is counted in `spent`, as far as it only repeats.
    mark: Shared<Option<Instant>>,
}

/// One change, to be able to make it again.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Redo {
    pub def: DataDef,
    pub id: RowId,
    pub old: Option<Vec<Value>>,
    pub new: Option<Vec<Value>>,
}

impl Outsides {
    pub fn new(own: &Path, file: i64) -> Outsides {
        Outsides {
            file,
            own: own.to_path_buf(),
            // The last engine may have been stopped in the middle.
            open: Shared::new(true),
            ..Outsides::default()
        }
    }

    pub fn waking(self, wake: Wake) -> Outsides {
        Outsides {
            wake: Some(wake),
            ..self
        }
    }

    /// How long was spent waiting for other databases.
    pub fn spent(&self) -> Duration {
        self.spent.get()
    }

    fn spend(&self, since: Instant) {
        self.spent.set(self.spent.get() + since.elapsed());
    }

    /// Asks a database, on its own thread. An `Aside` says that this step is undone and runs
    /// again when the answer is there.
    fn call(&self, address: &str, ask: Ask) -> Res<Reply> {
        let aside = || Err(Fault::Engine(EngineError::Aside));
        let (mut lines, mut steps) = (self.lines.borrow_mut(), self.steps.borrow_mut());
        if steps.now.as_ref().is_some_and(|s| s.aside) {
            return aside();
        }
        lines
            .entry(address.to_string())
            .or_insert_with(|| self.connect(address));
        let start = Instant::now();
        let mine = steps.claim(&mut lines, address);
        self.spend(start);
        let Some(line) = lines.get_mut(address).filter(|_| mine) else {
            return aside();
        };
        loop {
            match line.known(&ask) {
                Known::Answer(a) => {
                    // What only repeats takes no time from the turn.
                    if let Some(mark) = self.mark.replace(Some(Instant::now())) {
                        self.spend(mark);
                    }
                    return a.result.map_err(Fault::Error);
                }
                Known::Other => {
                    steps.start_over();
                    return aside();
                }
                Known::New => {}
            }
            line.ask(ask.clone());
            let start = Instant::now();
            let left = steps.now.as_ref().and_then(|s| s.left);
            let came = line.wait(left);
            self.spend(start);
            self.mark.set(Some(Instant::now()));
            if let Some(step) = &mut steps.now {
                step.left = left.map(|l| l.saturating_sub(start.elapsed()));
                step.aside |= !came;
            }
            if !came {
                return aside();
            }
        }
    }

    fn connect(&self, address: &str) -> Line {
        Line::new(|late| Worker {
            address: address.into(),
            own: self.own.clone(),
            file: self.file,
            late,
            wake: self.wake.clone(),
            link: None,
            down: None,
        })
    }

    /// The database of a table, for everything that reads and writes it.
    pub fn db<'a>(&'a self, tx: &'a Connection, address: &str) -> Res<Box<dyn Db + 'a>> {
        // Changes that are still to be made again come before anything new.
        let whole = {
            let mut lines = self.lines.borrow_mut();
            let steps = self.steps.borrow();
            let can_wait = steps.now.as_ref().is_some_and(|s| s.left.is_some());
            lines.get_mut(address).is_some_and(|l| {
                // While they are being saved, `call` puts the step aside.
                if l.saving && !can_wait {
                    l.wait(None);
                }
                l.whole || l.saving
            })
        };
        if !whole && pending::any(tx, Some(address))? {
            self.open.set(true);
            // If it is not down, they are made again soon.
            let is_up = self.away(address).line(|l| l.down.is_none());
            if is_up && self.steps.borrow_mut().wait_for(address) {
                return Err(Fault::Engine(EngineError::Aside));
            }
            return Err(Fault::Error(format!(
                "The database in {address} does not have all earlier changes yet"
            )));
        }
        let away = self.away(address);
        if !whole {
            away.line(|l| l.whole = true);
        }
        Ok(Box::new(away))
    }

    fn away(&self, address: &str) -> Away<'_> {
        let mut lines = self.lines.borrow_mut();
        let line = lines
            .entry(address.to_string())
            .or_insert_with(|| self.connect(address));
        Away {
            all: self,
            address: address.into(),
            dialect: line.dialect,
        }
    }

    /// Notes a change that was just made.
    pub fn note(&self, tx: &Connection, address: &str, change: &Redo) -> Res<()> {
        self.away(address).line(|line| {
            line.last = pending::add(tx, address, line.last, change)?;
            line.noted = true;
            Ok(())
        })
    }

    /// Is there something for `settle` to do?
    pub fn is_due(&self) -> bool {
        self.open.get()
    }

    /// Is it too early to try this database again?
    pub fn is_resting(&self, address: &str) -> bool {
        let lines = self.lines.borrow();
        let down = lines.get(address).and_then(|l| l.down);
        down.is_some_and(|t| t.elapsed() < REST)
    }

    /// When to try again, if a database did not answer.
    pub fn retry(&self) -> Option<Duration> {
        let lines = self.lines.borrow();
        let down = lines
            .values()
            .filter(|l| l.is_quiet())
            .filter_map(|l| l.down);
        let left = down.map(|t| REST.saturating_sub(t.elapsed()));
        left.min().filter(|_| self.open.get())
    }

    /// Makes the changes again that did not get through to one database, and clears away the
    /// finished ones. Says if that worked. Runs as a step of its own, before any other step
    /// uses that database.
    pub fn settle(&self, tx: &Connection, now: i64, address: &str) -> Res<bool> {
        let db = self.away(address);
        match pending::settle(tx, &db) {
            Ok(refused) => {
                for (redo, why) in refused {
                    let text = format!(
                        "A change of the `{}` with the id {} could not be saved in {address}: {why}",
                        redo.def.short(),
                        redo.id
                    );
                    write_report(tx, now, "", false, &text)?;
                }
                db.line(|l| l.whole = true);
                Ok(true)
            }
            Err(pending::Stuck::Own(e)) => Err(e),
            Err(pending::Stuck::There(why)) => {
                db.line(|l| {
                    l.whole = false;
                    if l.down.is_none() {
                        let says = format!("The database in {address} says: ");
                        let why = why.strip_prefix(&says).unwrap_or(&why);
                        l.rest(why);
                    }
                });
                Ok(false)
            }
        }
    }

    /// Are all tables and columns there that the program names?
    pub fn check(&self, program: &Program) -> Res<()> {
        let used = program.data.iter().any(|d| d.more.outside.is_some());
        self.used.set(used);
        for def in &program.data {
            let Some(o) = &def.more.outside else { continue };
            let Reply::Columns(columns) = self.call(&o.address, Ask::Columns(o.table.clone()))?
            else {
                continue;
            };
            let fields = (0..def.fields.len()).map(|i| def.column(i));
            for name in fields.chain([o.id.clone()]) {
                if !columns.contains_key(&name) {
                    let mut there: Vec<&str> = columns.keys().map(String::as_str).collect();
                    there.sort_unstable();
                    return Err(Fault::Error(format!(
                        "The table `{}` in {} has no column `{name}`, which `{}` needs. It has: {}",
                        o.table,
                        o.address,
                        def.short(),
                        there.join(", ")
                    )));
                }
            }
        }
        Ok(())
    }
}

/// One of these databases, for `Table`.
#[derive(Clone)]
struct Away<'a> {
    all: &'a Outsides,
    address: String,
    dialect: &'static dyn Dialect,
}

impl Away<'_> {
    fn call(&self, ask: Ask) -> Res<Reply> {
        self.all.call(&self.address, ask)
    }

    fn line<T>(&self, f: impl FnOnce(&mut Line) -> T) -> T {
        let mut lines = self.all.lines.borrow_mut();
        let line = lines
            .entry(self.address.clone())
            .or_insert_with(|| self.all.connect(&self.address));
        f(line)
    }

    /// The type that a column has there.
    fn kind(&self, table: &str, column: &str) -> Res<String> {
        let find = |all: &Columns| match all.get(column) {
            Some(kind) => Ok(kind.clone()),
            None => Err(Fault::Error(format!(
                "The database in {} says: the table `{table}` has no column `{column}`",
                self.address
            ))),
        };
        if let Some(found) = self.line(|l| l.columns(table).map(find)) {
            return found;
        }
        match self.call(Ask::Columns(table.into()))? {
            Reply::Columns(all) => find(&all),
            _ => find(&Columns::new()),
        }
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

    fn write(&self, table: &str, column: &str, ty: &Type, n: usize) -> Res<String> {
        let kind = self.kind(table, column)?;
        Ok(self.dialect.write(&kind, ty, n))
    }

    fn compare(&self, table: &str, column: &str, ty: &Type, n: usize) -> Res<String> {
        let kind = self.kind(table, column)?;
        Ok(self.dialect.compare(&kind, ty, n))
    }
}
