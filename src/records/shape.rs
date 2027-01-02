//! Makes the tables of saved records, and changes them over when the program changes.

use rusqlite::{Connection, OptionalExtension, params};

use super::book::ANYONE;
use super::cells::{inner, is_single, sql_type};
use super::convert::{change_log, value};
use super::names::quote;
use super::table::{Own, Row, Table, Which};
use crate::program::{DataDef, Program};
use crate::store::{Fault, has_table, json, unjson};
use crate::value::{RowId, Type, Value};

type Res<T> = Result<T, Fault>;

/// The name of a table while it is filled.
const NEW: &str = "karta_new";

/// Something saved that the new program has no place for.
#[derive(Clone, Debug, PartialEq)]
pub struct Loss {
    pub data: String,
    /// What is lost, and of how many records.
    pub text: String,
}

/// Why a program that loses something is not run.
pub fn refusal(lost: &[Loss]) -> String {
    let mut text = String::from("The saved records do not fit the program any more:");
    for l in lost {
        text.push_str(&format!("\n  {}: {}", l.data, l.text));
    }
    text.push_str("\nNothing was changed. Run `karta migrate FILE` to change them and accept this");
    text
}

/// Gives every `data` of the program its table in the right form. Runs inside the step of the
/// caller, who undoes it if what is lost is not wanted.
pub fn prepare(conn: &Connection, program: &Program, now: i64) -> Res<Vec<Loss>> {
    let mut lost = Vec::new();
    for def in program.data.iter().filter(|d| d.more.outside.is_none()) {
        let saved: Option<String> = conn
            .prepare_cached("SELECT def FROM karta_shapes WHERE name = ?1")?
            .query_row([&def.name], |r| r.get(0))
            .optional()?;
        let new = json(def);
        if saved.as_ref() == Some(&new) {
            continue;
        }
        match saved {
            None => create(conn, def)?,
            Some(old) => {
                let old: DataDef = unjson(&old)?;
                if form(&old) != form(def) {
                    lost.extend(rebuild(conn, &old, def, now)?);
                }
                indexes(conn, def)?;
            }
        }
        conn.prepare_cached("INSERT OR REPLACE INTO karta_shapes VALUES (?1, ?2)")?
            .execute(params![def.name, new])?;
    }
    Ok(lost)
}

pub fn create(conn: &Connection, def: &DataDef) -> Res<()> {
    if has_table(conn, &def.name)? {
        return fail(format!(
            "The database file has a table `{}` that Karta did not make. Give the data another name, or use `in db(...)` to work with that table",
            def.name
        ));
    }
    table(conn, def, &def.name)?;
    indexes(conn, def)
}

pub(super) fn fail<T>(text: String) -> Res<T> {
    Err(Fault::Error(text))
}

/// What the table itself depends on.
fn form(def: &DataDef) -> (Vec<(String, &Type)>, bool) {
    let columns = (0..def.fields.len()).map(|i| (def.column(i), &def.fields[i].1));
    (columns.collect(), def.private)
}

fn table(conn: &Connection, def: &DataDef, name: &str) -> Res<()> {
    let mut columns = vec![
        // An id is never used twice, so that nothing can point to the wrong record.
        "id INTEGER PRIMARY KEY AUTOINCREMENT".to_string(),
        "version INTEGER NOT NULL".into(),
        "created_at INTEGER NOT NULL".into(),
        "changed_at INTEGER NOT NULL".into(),
    ];
    if def.private {
        columns.push("karta_agent INTEGER NOT NULL".into());
    }
    for (i, (_, ty)) in def.fields.iter().enumerate() {
        let filled = if inner(ty).1 { "" } else { " NOT NULL" };
        columns.push(format!(
            "{} {}{filled}",
            quote(&def.column(i)),
            sql_type(ty)
        ));
    }
    let sql = format!("CREATE TABLE {} ({})", quote(name), columns.join(", "));
    Ok(conn.execute_batch(&sql)?)
}

/// Makes the indexes that the program asks for, in the place of the old ones.
fn indexes(conn: &Connection, def: &DataDef) -> Res<()> {
    let old: Vec<String> = conn
        .prepare_cached(
            "SELECT name FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL
             AND tbl_name = ?1 COLLATE NOCASE AND name LIKE 'karta\\_%' ESCAPE '\\'",
        )?
        .query_map([&def.name], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for name in old {
        conn.execute_batch(&format!("DROP INDEX {}", quote(&name)))?;
    }
    let mut made = 0;
    let mut index = |kind: &str, columns: &[String]| {
        made += 1;
        let name = quote(&format!("karta_{}_{made}", def.name));
        let (on, columns) = (quote(&def.name), columns.join(", "));
        conn.execute_batch(&format!("CREATE {kind} {name} ON {on} ({columns})"))
    };
    let mine = def.private.then(|| "karta_agent".to_string());
    if let Some(mine) = &mine {
        index("INDEX", std::slice::from_ref(mine))?;
    }
    if def.key.is_some() || def.more.keep.is_some() {
        index("INDEX", &["changed_at".into()])?;
    }
    for (i, (_, ty)) in def.fields.iter().enumerate() {
        if matches!(inner(ty).0, Type::Data(_)) {
            index("INDEX", &[quote(&def.column(i))])?;
        }
    }
    let key = def.key.map(|k| vec![k]);
    for fields in key.iter().chain(&def.more.unique) {
        let columns = fields.iter().map(|i| same_when_equal(def, *i));
        let columns: Vec<String> = mine.iter().cloned().chain(columns).collect();
        // An empty value of these is written out, and would count as one that is there twice.
        let single = fields.iter().all(|i| is_single(inner(&def.fields[*i].1).0));
        let made = index(if single { "UNIQUE INDEX" } else { "INDEX" }, &columns);
        if let Err(rusqlite::Error::SqliteFailure(e, _)) = &made
            && e.code == rusqlite::ErrorCode::ConstraintViolation
        {
            let names: Vec<&str> = fields.iter().map(|i| def.fields[*i].0.as_str()).collect();
            return fail(format!(
                "`{}` cannot be `unique` by {} yet: there are saved records with the same values. Change or remove those first",
                def.short(),
                names.join(" and ")
            ));
        }
        made?;
    }
    Ok(())
}

/// What an index has of a field. 3.0 and 3 are the same number, so the zeros at the end of a
/// number do not go into it.
fn same_when_equal(def: &DataDef, field: usize) -> String {
    let column = quote(&def.column(field));
    match inner(&def.fields[field].1).0 {
        Type::Decimal => format!(
            "(CASE WHEN instr({column}, '.') THEN rtrim(rtrim({column}, '0'), '.') ELSE {column} END)"
        ),
        _ => column,
    }
}

/// Fills the table of a `data` again in the form that its columns have today.
pub(super) fn renew(conn: &Connection, def: &DataDef) -> Res<()> {
    rebuild(conn, def, def, 0)?;
    indexes(conn, def)
}

/// Where the values of a field come from.
pub(super) struct Source {
    pub(super) from: Option<usize>,
    pub(super) lost: i64,
}

fn rebuild(conn: &Connection, old: &DataDef, new: &DataDef, now: i64) -> Res<Vec<Loss>> {
    if old.private != new.private {
        return fail(format!(
            "The data `{}` cannot move into or out of an agent",
            new.short()
        ));
    }
    let mut filled = new.clone();
    filled.name = NEW.into();
    table(conn, new, NEW)?;
    let own = |def| Table {
        def,
        db: Box::new(Own(conn)),
        owner: ANYONE,
    };
    let (source, mut target) = (own(old), own(&filled));
    let mut fields: Vec<Source> = Vec::new();
    for (name, _) in &new.fields {
        let was = new
            .field(name)
            .and_then(|i| new.more.fields.get(i)?.was.as_ref());
        fields.push(Source {
            from: old.field(name).or_else(|| old.field(was?)),
            lost: 0,
        });
    }
    let gone: Vec<usize> = (0..old.fields.len())
        .filter(|i| fields.iter().all(|f| f.from != Some(*i)))
        .collect();
    let mut dropped = vec![0i64; old.fields.len()];
    let owners = owners(conn, old)?;
    for row in source.select(Which::All, false, None)? {
        for i in &gone {
            dropped[*i] += i64::from(row.values[*i] != Value::none());
        }
        let mut values = Vec::new();
        for (i, field) in fields.iter_mut().enumerate() {
            values.push(value(&row, old, new, i, field, now)?);
        }
        if let (RowId::Int(id), true) = (&row.id, new.private) {
            target.owner = owners.get(id).copied().unwrap_or(0);
        }
        target.insert(Some(&row.id.clone()), &Row { values, ..row })?;
    }
    let last: Option<i64> = conn
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = ?1",
            [&old.name],
            |r| r.get(0),
        )
        .optional()?;
    conn.execute_batch(&format!(
        "DROP TABLE {}; ALTER TABLE {NEW} RENAME TO {}",
        quote(&old.name),
        quote(&new.name)
    ))?;
    set_last_id(conn, &new.name, last.unwrap_or(0))?;
    change_log(conn, old, new, now)?;
    let mut lost = Vec::new();
    let mut tell = |text: String, n: i64| {
        if n > 0 {
            let records = if n == 1 {
                "1 record"
            } else {
                &format!("{n} records")
            };
            let text = format!("{text}, in {records}");
            lost.push(Loss {
                data: new.short().into(),
                text,
            });
        }
    };
    for i in gone {
        let name = &old.fields[i].0;
        tell(
            format!("the field `{name}` is gone, with its values"),
            dropped[i],
        );
    }
    for (field, (name, ty)) in fields.iter().zip(&new.fields) {
        let text = format!(
            "the value of `{name}` does not fit {} and is lost",
            ty.show()
        );
        tell(text, field.lost);
    }
    Ok(lost)
}

fn owners(conn: &Connection, def: &DataDef) -> Res<std::collections::HashMap<i64, i64>> {
    if !def.private {
        return Ok(Default::default());
    }
    let sql = format!("SELECT id, karta_agent FROM {}", quote(&def.name));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn set_last_id(conn: &Connection, table: &str, last: i64) -> Res<()> {
    let n = conn.execute(
        "UPDATE sqlite_sequence SET seq = MAX(seq, ?2) WHERE name = ?1",
        params![table, last],
    )?;
    if n == 0 {
        conn.execute(
            "INSERT INTO sqlite_sequence VALUES (?1, ?2)",
            params![table, last],
        )?;
    }
    Ok(())
}
