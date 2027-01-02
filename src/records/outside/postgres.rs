//! Tables in a Postgres database.
//!
//! All values go there as texts that the SQL casts, and come back as `text` or `bigint`. So it
//! does not matter which of its many types a column has.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use postgres::error::SqlState;
use postgres::types::{ToSql, Type as Kind};
use postgres::{Client, Config, Row, Statement};
use rustls::ClientConfig;
use rustls::pki_types::{CertificateDer, pem::PemObject};
use tokio_postgres_rustls::MakeRustlsConnect;

use super::super::cells::Cell;
use super::super::names::quote_path;
use super::link::{Columns, Dialect, Opened, Out, Session, Why};
use crate::trust::Trust;
use crate::value::Type;

/// Statements that are kept ready.
const KEPT: usize = 256;

pub(super) fn is_address(url: &str) -> bool {
    url.starts_with("postgres://") || url.starts_with("postgresql://")
}

pub(super) fn open(url: &str, trust: &Trust) -> Out<Opened> {
    // A certificate is always checked in full, so these mean the same as `require` here.
    let url = url
        .replace("sslmode=verify-full", "sslmode=require")
        .replace("sslmode=verify-ca", "sslmode=require");
    // The address has a password in it, so it is never shown.
    let mut config: Config = url
        .parse()
        .map_err(|_| Why::Refused("this is no valid Postgres address".into()))?;
    config
        .connect_timeout(Duration::from_secs(5))
        .tcp_user_timeout(Duration::from_secs(15))
        .keepalives_idle(Duration::from_secs(30));
    if config.get_application_name().is_none() {
        config.application_name("karta");
    }
    let tls = tls(trust).map_err(Why::Refused)?;
    let mut client = config.connect(tls).map_err(|e| match why(&e) {
        // It is there, and waiting does not give it another certificate.
        Why::Lost(s) if s.contains("UnknownIssuer") => Why::Refused(s),
        why => why,
    })?;
    client
        .batch_execute("SET statement_timeout = '10s'; SET lock_timeout = '5s'")
        .map_err(|e| why(&e))?;
    let session = Pg {
        client,
        ready: HashMap::new(),
    };
    Ok(Box::new(session))
}

/// Trusts the usual authorities, those of `config.yaml`, and those in the file that
/// PGSSLROOTCERT names.
fn tls(trust: &Trust) -> Result<MakeRustlsConnect, String> {
    let mut roots = trust.roots();
    if let Some(path) = std::env::var_os("PGSSLROOTCERT") {
        let bad = |e: &dyn std::fmt::Display| format!("the certificates in PGSSLROOTCERT: {e}");
        for cert in CertificateDer::pem_file_iter(&path).map_err(|e| bad(&e))? {
            roots.add(cert.map_err(|e| bad(&e))?).map_err(|e| bad(&e))?;
        }
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(MakeRustlsConnect::new(config))
}

fn why(e: &postgres::Error) -> Why {
    let Some(db) = e.as_db_error() else {
        let mut text = e.to_string();
        let mut inner = std::error::Error::source(e);
        while let Some(i) = inner {
            let more = i.to_string();
            if !text.contains(&more) {
                text.push_str(&format!(": {more}"));
            }
            inner = i.source();
        }
        if text.contains("UnknownIssuer") {
            text.push_str(
                ". Name the file with its authority in config.yaml (`certificates: company.pem`) or in PGSSLROOTCERT",
            );
        }
        return Why::Lost(text);
    };
    let mut text = db.message().to_string();
    // After a broken rule of the table this is the whole row, with columns that the program does
    // not even name. The text already says which rule it was.
    if let Some(more) = db.detail().filter(|_| !db.code().code().starts_with("23")) {
        text.push_str(&format!(" ({more})"));
    }
    let code = db.code();
    match code.code().get(..2) {
        _ if *code == SqlState::QUERY_CANCELED => Why::Busy(text),
        Some("08" | "53" | "57") => Why::Lost(text),
        Some("40" | "55" | "25") => Why::Busy(text),
        _ => Why::Refused(text),
    }
}

struct Pg {
    client: Client,
    ready: HashMap<String, Statement>,
}

impl Pg {
    fn statement(&mut self, sql: &str) -> Out<Statement> {
        if let Some(s) = self.ready.get(sql) {
            return Ok(s.clone());
        }
        let s = self.client.prepare(sql).map_err(|e| why(&e))?;
        if self.ready.len() >= KEPT {
            self.ready.clear();
        }
        self.ready.insert(sql.into(), s.clone());
        Ok(s)
    }

    fn with<T>(
        &mut self,
        sql: &str,
        args: &[Cell],
        f: impl FnOnce(&mut Client, &Statement, &[&(dyn ToSql + Sync)]) -> Result<T, postgres::Error>,
    ) -> Out<T> {
        let statement = self.statement(sql)?;
        let args: Vec<Option<String>> = args.iter().map(text).collect();
        let args: Vec<&(dyn ToSql + Sync)> =
            args.iter().map(|a| a as &(dyn ToSql + Sync)).collect();
        f(&mut self.client, &statement, &args).map_err(|e| {
            // The table may have another form by now.
            self.ready.remove(sql);
            why(&e)
        })
    }
}

fn text(c: &Cell) -> Option<String> {
    match c {
        Cell::Null => None,
        Cell::Integer(n) => Some(n.to_string()),
        Cell::Real(n) => Some(n.to_string()),
        Cell::Text(s) => Some(s.clone()),
        Cell::Blob(_) => None,
    }
}

fn cells(row: &Row) -> Out<Vec<Cell>> {
    let bad = |e: postgres::Error| Why::Refused(e.to_string());
    let mut out = Vec::new();
    for (i, column) in row.columns().iter().enumerate() {
        out.push(if *column.type_() == Kind::INT8 {
            let n: Option<i64> = row.try_get(i).map_err(bad)?;
            n.map_or(Cell::Null, Cell::Integer)
        } else {
            let s: Option<String> = row.try_get(i).map_err(bad)?;
            s.map_or(Cell::Null, Cell::Text)
        });
    }
    Ok(out)
}

impl Session for Pg {
    fn query(&mut self, sql: &str, args: &[Cell]) -> Out<Vec<Vec<Cell>>> {
        let rows = self.with(sql, args, |c, s, a| c.query(s, a))?;
        rows.iter().map(cells).collect()
    }

    fn run(&mut self, sql: &str, args: &[Cell]) -> Out<usize> {
        let n = self.with(sql, args, |c, s, a| c.execute(s, a))?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }

    fn batch(&mut self, sql: &str) -> Out<()> {
        self.client.batch_execute(sql).map_err(|e| why(&e))
    }

    fn columns(&mut self, table: &str) -> Out<Option<Columns>> {
        let sql = "SELECT attname::text, format_type(atttypid, NULL) FROM pg_attribute
                   WHERE attrelid = to_regclass($1::text) AND attnum > 0 AND NOT attisdropped";
        let rows = self.query(sql, &[Cell::Text(quote_path(table))])?;
        let mut found = Columns::new();
        for row in rows {
            if let [Cell::Text(name), Cell::Text(kind)] = row.as_slice() {
                found.insert(name.clone(), kind.clone());
            }
        }
        Ok((!found.is_empty()).then_some(found))
    }
}

pub(super) struct Sql;

fn is_int(kind: &str) -> bool {
    matches!(kind, "smallint" | "integer" | "bigint")
}

impl Dialect for Sql {
    fn arg(&self, n: usize) -> String {
        format!("${n}::text")
    }

    fn same(&self) -> &'static str {
        "IS NOT DISTINCT FROM"
    }

    fn given_id(&self) -> &'static str {
        "OVERRIDING SYSTEM VALUE "
    }

    fn read(&self, c: &str, kind: &str, ty: &Type) -> String {
        let is_time = kind.starts_with("timestamp") || kind == "date";
        match ty {
            Type::Time if is_time => format!("floor(extract(epoch FROM {c}) * 1000)::bigint"),
            Type::Duration if kind == "interval" => {
                format!("floor(extract(epoch FROM {c}) * 1000)::bigint")
            }
            Type::Bool if kind == "boolean" => format!("{c}::int::bigint"),
            Type::Data(_) if !is_int(kind) => format!("{c}::text"),
            Type::Int | Type::Duration | Type::Time | Type::Bool | Type::Data(_) => {
                if is_int(kind) {
                    format!("{c}::bigint")
                } else {
                    // Says so if it is no whole number, and does not round it.
                    format!("trim_scale({c}::text::numeric)::text::bigint")
                }
            }
            // `money` and `double precision` have texts of their own.
            Type::Decimal => format!("{c}::numeric::text"),
            _ => format!("{c}::text"),
        }
    }

    fn test(&self, c: &str, kind: &str, ty: &Type) -> String {
        match ty {
            Type::Decimal => format!("({})::numeric", self.read(c, kind, ty)),
            _ => self.read(c, kind, ty),
        }
    }

    fn write(&self, kind: &str, ty: &Type, n: usize) -> String {
        let time = format!("to_timestamp(${n}::text::double precision / 1000)");
        match (ty, kind) {
            (Type::Time, "timestamp with time zone") => time,
            (Type::Time, "timestamp without time zone") => format!("({time} AT TIME ZONE 'UTC')"),
            (Type::Time, "date") => format!("({time} AT TIME ZONE 'UTC')::date"),
            (Type::Duration, "interval") => {
                format!("(${n}::text::bigint * interval '1 millisecond')")
            }
            (Type::Bool, "boolean") => format!("(${n}::text::int <> 0)"),
            (Type::Decimal, _) => format!("${n}::text::numeric::{kind}"),
            _ => format!("${n}::text::{kind}"),
        }
    }

    fn compare(&self, kind: &str, ty: &Type, n: usize) -> String {
        match ty {
            Type::Int | Type::Duration | Type::Time | Type::Bool => format!("${n}::text::bigint"),
            Type::Data(_) if is_int(kind) => format!("${n}::text::bigint"),
            Type::Decimal => format!("${n}::text::numeric"),
            _ => format!("${n}::text"),
        }
    }

    fn begin(&self) -> &'static str {
        // A rule that is only checked at the end would fail when nobody can be told any more.
        "BEGIN; SET CONSTRAINTS ALL IMMEDIATE"
    }

    fn errors_stick(&self) -> bool {
        true
    }
}
