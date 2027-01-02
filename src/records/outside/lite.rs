//! Tables in another SQLite file.

use std::path::Path;
use std::time::Duration;

use rusqlite::functions::{Context, FunctionFlags};
use rusqlite::{Connection, ErrorCode, OpenFlags, params_from_iter};

use super::super::cells::{Cell, NUMBERS, in_order, kept};
use super::link::{Columns, Dialect, Opened, Out, Session, Why};
use crate::value::Type;

/// An address is the path of the file, and may begin with `sqlite:`.
pub(super) fn open(url: &str, own: &Path) -> Out<Opened> {
    let refused = |text: &str| Err(Why::Refused(text.into()));
    let path = match url.strip_prefix("sqlite:") {
        // `sqlite:///data/shop.db` and `sqlite://shop.db` are usual too.
        Some(rest) => rest.strip_prefix("//").unwrap_or(rest),
        None if url.contains("://") => {
            return refused("it is neither Postgres nor SQLite, and others do not work yet");
        }
        None => url,
    };
    let path = Path::new(path);
    let real = path
        .canonicalize()
        .map_err(|e| Why::Refused(format!("the SQLite file {}: {e}", path.display())))?;
    if own.canonicalize().is_ok_and(|own| own == real) {
        return refused("this is the file that Karta saves everything in. Use another one");
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(&real, flags).map_err(why)?;
    let ready = conn
        .busy_timeout(Duration::from_secs(5))
        .and_then(|()| conn.create_collation(NUMBERS, in_order))
        .and_then(|()| conn.create_scalar_function(KEPT, 2, FunctionFlags::SQLITE_UTF8, is_kept))
        .and_then(|()| conn.pragma_update(None, "foreign_keys", true))
        .and_then(|()| conn.pragma_update(None, "synchronous", "FULL"));
    ready.map_err(why)?;
    Ok(Box::new(Lite(conn)))
}

fn why(e: rusqlite::Error) -> Why {
    match e.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked | ErrorCode::DiskFull) => {
            Why::Busy(e.to_string())
        }
        _ => Why::Refused(e.to_string()),
    }
}

/// The name under which SQLite knows `is_kept`.
const KEPT: &str = "karta_kept";

/// Gives the number back if the column can keep it.
fn is_kept(given: &Context) -> rusqlite::Result<Option<String>> {
    let Some(number) = given.get(0)? else {
        return Ok(None);
    };
    let number = kept(number, given.get(1)?);
    number
        .map(Some)
        .map_err(|why| rusqlite::Error::UserFunctionError(why.into()))
}

struct Lite(Connection);

impl Session for Lite {
    fn query(&mut self, sql: &str, args: &[Cell]) -> Out<Vec<Vec<Cell>>> {
        let mut stmt = self.0.prepare_cached(sql).map_err(why)?;
        let n = stmt.column_count();
        let rows = stmt
            .query_map(params_from_iter(args), |r| {
                (0..n).map(|i| r.get(i)).collect()
            })
            .map_err(why)?;
        rows.collect::<Result<_, _>>().map_err(why)
    }

    fn run(&mut self, sql: &str, args: &[Cell]) -> Out<usize> {
        let mut stmt = self.0.prepare_cached(sql).map_err(why)?;
        stmt.execute(params_from_iter(args)).map_err(why)
    }

    fn batch(&mut self, sql: &str) -> Out<()> {
        self.0.execute_batch(sql).map_err(why)
    }

    fn columns(&mut self, table: &str) -> Out<Option<Columns>> {
        let sql = "SELECT name, CASE WHEN upper(type) = 'ANY' AND
                     (SELECT max(strict) FROM pragma_table_list(?1)) THEN '' ELSE upper(type) END
                   FROM pragma_table_xinfo(?1)";
        let mut stmt = self.0.prepare_cached(sql).map_err(why)?;
        let rows = stmt
            .query_map([table], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(why)?;
        let found: Columns = rows.collect::<Result<_, _>>().map_err(why)?;
        Ok((!found.is_empty()).then_some(found))
    }
}

pub(super) struct Sql;

/// Does a column of this kind hold times as texts, as SQLite's own functions write them?
fn is_text(kind: &str) -> bool {
    ["DATE", "TIME", "CHAR", "TEXT"]
        .iter()
        .any(|k| kind.contains(k))
}

/// What SQLite turns a number into that goes into a column of this kind. `None` if it stays
/// the text that it is.
fn number(kind: &str) -> Option<&'static str> {
    let has = |all: &[&str]| all.iter().any(|k| kind.contains(k));
    match kind {
        _ if has(&["INT"]) => Some("NUMERIC"),
        _ if kind.is_empty() || has(&["CHAR", "CLOB", "TEXT", "BLOB"]) => None,
        _ if has(&["REAL", "FLOA", "DOUB"]) => Some("REAL"),
        _ => Some("NUMERIC"),
    }
}

impl Dialect for Sql {
    fn arg(&self, n: usize) -> String {
        format!("?{n}")
    }

    fn same(&self) -> &'static str {
        "IS"
    }

    fn given_id(&self) -> &'static str {
        ""
    }

    fn read(&self, column: &str, kind: &str, ty: &Type) -> String {
        match ty {
            // Such a column may hold both.
            Type::Time if !kind.contains("INT") => format!(
                "(CASE typeof({column}) WHEN 'text'
                  THEN CAST(round((julianday({column}) - 2440587.5) * 86400000) AS INTEGER)
                  ELSE {column} END)"
            ),
            _ => column.into(),
        }
    }

    fn test(&self, column: &str, kind: &str, ty: &Type) -> String {
        match ty {
            // The column may hold real numbers, which would be compared with less digits.
            Type::Decimal => format!("CAST({column} AS TEXT) COLLATE {NUMBERS}"),
            _ => self.read(column, kind, ty),
        }
    }

    fn write(&self, kind: &str, ty: &Type, n: usize) -> String {
        match ty {
            Type::Time if is_text(kind) => {
                format!("strftime('%Y-%m-%d %H:%M:%f', ?{n} / 1000.0, 'unixepoch')")
            }
            // SQLite would round a long one and say nothing.
            Type::Decimal => match number(kind) {
                Some(to) => format!("{KEPT}(?{n}, CAST(?{n} AS {to}))"),
                None => self.arg(n),
            },
            _ => self.arg(n),
        }
    }

    fn compare(&self, _kind: &str, _ty: &Type, n: usize) -> String {
        self.arg(n)
    }

    fn begin(&self) -> &'static str {
        "BEGIN IMMEDIATE"
    }

    fn errors_stick(&self) -> bool {
        false
    }
}
