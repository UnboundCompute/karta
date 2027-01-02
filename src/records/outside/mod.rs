//! Tables that Karta did not make, in a Postgres or another SQLite database.
//!
//! A change there and Karta's own record of it are two commits. So each change is also written
//! to `karta_outside` in Karta's file, in the same transaction as everything else of its step.
//! Karta's file is saved first. Then the other database saves the changes, together with the
//! number of the last one in its small table `karta_done`. After a crash in between, that
//! number says if the changes must be made again.

mod link;
mod lite;
mod pending;
mod postgres;

use std::cell::{Cell as Shared, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::cells::Cell;
use super::table::Db;
use crate::program::{DataDef, Program};
use crate::store::{Fault, write_report};
use crate::trust::Trust;
use crate::value::{RowId, Type, Value};
use link::{Link, Why};

type Res<T> = Result<T, Fault>;

/// How long a database that did not answer is left alone.
const REST: Duration = Duration::from_secs(5);

/// The connections, by the name of the environment variable with the address.
#[derive(Default)]
pub struct Outsides {
    /// Its number.
    file: i64,
    /// Karta's own file, which nobody may use through the back door.
    own: PathBuf,
    /// Who may sign the certificate of a database.
    trust: Trust,
    links: RefCell<BTreeMap<String, Arc<Mutex<Link>>>>,
    down: RefCell<BTreeMap<String, (Instant, String)>>,
    /// There may be changes that are not noted as done yet.
    open: Shared<bool>,
    spent: Shared<Duration>,
}

/// One change, to be able to make it again.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Redo {
    pub def: DataDef,
    pub id: RowId,
    pub old: Option<Vec<Value>>,
    pub new: Option<Vec<Value>>,
}

fn lock(link: &Mutex<Link>) -> MutexGuard<'_, Link> {
    link.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// Trusts these authorities too.
    pub fn trusting(mut self, trust: &Trust) -> Outsides {
        self.trust = trust.clone();
        self
    }

    /// How long was spent waiting for other databases.
    pub fn spent(&self) -> Duration {
        self.spent.get()
    }

    fn timed<T>(&self, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let out = f();
        self.spent.set(self.spent.get() + start.elapsed());
        out
    }

    fn link(&self, address: &str) -> Res<Arc<Mutex<Link>>> {
        if let Some(link) = self.links.borrow().get(address) {
            return Ok(link.clone());
        }
        if let Some((since, why)) = self.down.borrow().get(address)
            && since.elapsed() < REST
        {
            return Err(Fault::Error(why.clone()));
        }
        match self.timed(|| Link::open(address, &self.own, self.file, &self.trust)) {
            Ok(link) => {
                self.down.borrow_mut().remove(address);
                let link = Arc::new(Mutex::new(link));
                let mut links = self.links.borrow_mut();
                links.insert(address.into(), link.clone());
                Ok(link)
            }
            Err(why) => {
                let why = format!("The database in {address} cannot be used: {why}");
                let now = (Instant::now(), why.clone());
                self.down.borrow_mut().insert(address.into(), now);
                Err(Fault::Error(why))
            }
        }
    }

    /// The database of a table, for everything that reads and writes it.
    pub fn db<'a>(&'a self, tx: &'a Connection, address: &str) -> Res<Box<dyn Db + 'a>> {
        // Changes that are still to be made again come before anything new.
        if !self.links.borrow().contains_key(address) && pending::any(tx, Some(address))? {
            self.open.set(true);
            return Err(Fault::Error(format!(
                "The database in {address} does not have all earlier changes yet"
            )));
        }
        Ok(Box::new(Away {
            all: self,
            address: address.into(),
            link: self.link(address)?,
        }))
    }

    /// Notes a change that was just made.
    pub fn note(&self, tx: &Connection, address: &str, change: &Redo) -> Res<()> {
        let link = self.link(address)?;
        let mut link = lock(&link);
        link.last = pending::add(tx, address, link.last, change)?;
        Ok(())
    }

    /// Ends what one step did, the same way as the step itself.
    pub fn end_step(&self, good: bool) {
        for link in self.links.borrow().values() {
            self.timed(|| lock(link).end_step(good));
        }
    }

    /// Karta's file is saved, so now the changes are saved here too. What does not work now is
    /// done later from `karta_outside`.
    pub fn save(&self) {
        let mut lost = Vec::new();
        for (address, link) in self.links.borrow().iter() {
            let mut link = lock(link);
            if !link.is_open() {
                continue;
            }
            self.open.set(true);
            if self.timed(|| link.save()).is_err() {
                lost.push(address.clone());
            }
        }
        for address in lost {
            self.links.borrow_mut().remove(&address);
        }
    }

    /// Is there something for `settle` to do?
    pub fn is_due(&self) -> bool {
        self.open.get()
            && self
                .down
                .borrow()
                .values()
                .all(|(t, _)| t.elapsed() >= REST)
    }

    /// When to try again, if a database did not answer.
    pub fn retry(&self) -> Option<Duration> {
        let down = self.down.borrow();
        let left = down.values().map(|(t, _)| REST.saturating_sub(t.elapsed()));
        left.max().filter(|_| self.open.get())
    }

    /// Makes the changes again that did not get through, and clears away the finished ones.
    /// Runs as a step of its own, before any other step uses these databases.
    pub fn settle(&self, tx: &Connection, now: i64) -> Res<()> {
        let mut all = true;
        for address in pending::addresses(tx)? {
            let link = match self.link(&address) {
                Ok(link) => link,
                Err(Fault::Error(_)) => {
                    all = false;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let db = Away {
                all: self,
                address: address.clone(),
                link,
            };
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
                }
                Err(pending::Stuck::Own(e)) => return Err(e),
                Err(pending::Stuck::There(why)) => {
                    self.links.borrow_mut().remove(&address);
                    let why = format!("The database in {address} cannot be used: {why}");
                    self.down
                        .borrow_mut()
                        .insert(address, (Instant::now(), why));
                    all = false;
                }
            }
        }
        self.open.set(!all);
        Ok(())
    }

    /// Are all tables and columns there that the program names?
    pub fn check(&self, program: &Program) -> Res<()> {
        for def in &program.data {
            let Some(o) = &def.more.outside else { continue };
            let link = self.link(&o.address)?;
            let mut link = lock(&link);
            let columns = self.timed(|| link.columns(&o.table));
            let columns = columns.map_err(|w| said(&o.address, w))?;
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
            let kind = columns[&o.id].to_lowercase();
            if !o.text_id && ["char", "text", "uuid"].iter().any(|k| kind.contains(k)) {
                return Err(Fault::Error(format!(
                    "The records of the table `{}` in {} are told apart by `{}`, which holds {kind} and not a number. Add the field `{}: Text` to `{}`",
                    o.table,
                    o.address,
                    o.id,
                    o.id,
                    def.short(),
                )));
            }
        }
        Ok(())
    }
}

fn said(address: &str, why: Why) -> Fault {
    Fault::Error(format!("The database in {address} says: {}", why.text()))
}

/// One of these databases, for `Table`.
struct Away<'a> {
    all: &'a Outsides,
    address: String,
    link: Arc<Mutex<Link>>,
}

impl<'a> Away<'a> {
    fn again(&self) -> Away<'a> {
        Away {
            all: self.all,
            address: self.address.clone(),
            link: self.link.clone(),
        }
    }

    fn call<T>(&self, f: impl Fn(&mut Link) -> Result<T, Why>) -> Res<T> {
        let mut link = lock(&self.link);
        let mut done = self.all.timed(|| f(&mut link));
        // A connection that was idle may have been closed by the server.
        if done.as_ref().is_err_and(Why::is_lost)
            && !link.is_open()
            && let Ok(new) = self
                .all
                .timed(|| Link::open(&self.address, &self.all.own, self.all.file, &self.all.trust))
        {
            *link = new;
            done = self.all.timed(|| f(&mut link));
        }
        let keep = link.is_open();
        drop(link);
        done.map_err(|why| {
            // One that holds changes stays until Karta's file is saved. Then they are made again.
            if why.is_lost() && !keep {
                self.all.links.borrow_mut().remove(&self.address);
            }
            said(&self.address, why)
        })
    }
}

impl Db for Away<'_> {
    fn query(&self, sql: &str, args: &[Cell]) -> Res<Vec<Vec<Cell>>> {
        self.call(|l| l.query(sql, args))
    }

    fn run(&self, sql: &str, args: &[Cell]) -> Res<usize> {
        self.call(|l| l.run(sql, args))
    }

    fn arg(&self, n: usize) -> String {
        lock(&self.link).dialect.arg(n)
    }

    fn same(&self) -> &'static str {
        lock(&self.link).dialect.same()
    }

    fn given_id(&self) -> &'static str {
        lock(&self.link).dialect.given_id()
    }

    fn read(&self, table: &str, column: &str, ty: &Type) -> Res<String> {
        self.call(|l| l.read(table, column, ty))
    }

    fn test(&self, table: &str, column: &str, ty: &Type) -> Res<String> {
        self.call(|l| l.test(table, column, ty))
    }

    fn write(&self, table: &str, column: &str, ty: &Type, n: usize) -> Res<String> {
        self.call(|l| l.write(table, column, ty, n))
    }

    fn compare(&self, table: &str, column: &str, ty: &Type, n: usize) -> Res<String> {
        self.call(|l| l.compare(table, column, ty, n))
    }
}
