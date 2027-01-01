//! Reads and writes saved data.

use rusqlite::{OptionalExtension, params};

use super::frame::Frame;
use super::{Res, Turn, error, weigh};
use crate::program::DataOp;
use crate::store::{Fault, json, unjson};
use crate::value::Value;

impl<'a> Turn<'a> {
    pub(super) fn data(&mut self, f: &mut Frame, table: usize, op: DataOp) -> Res<()> {
        let program = self.program;
        let Some(def) = program.data.get(table) else {
            return error("The program is damaged: unknown data");
        };
        let tx = self.desk.tx;
        let owner = if def.private { self.who()?.agent } else { 0 };
        let record = |row: String| -> Res<Value> {
            let values: Vec<Value> = unjson(&row)?;
            let names = def.fields.iter().map(|(n, _)| n.clone());
            Ok(Value::Record(names.zip(values).collect()))
        };
        // The newest record at the time of a read. A later one with a higher number was
        // written after it.
        let newest = || -> Res<i64> {
            Ok(tx
                .prepare_cached("SELECT COALESCE(MAX(seq), 0) FROM karta_data")?
                .query_row([], |r| r.get(0))?)
        };
        let whole = format!("{}/", def.name);
        let one = |key: &str| format!("{}/{key}", def.name);
        let missing = || Fault::Error("The program is damaged: a value is missing".into());
        match op {
            DataOp::All => {
                let mut stmt = tx.prepare_cached(
                    "SELECT row FROM karta_data WHERE name = ?1 AND agent = ?2 ORDER BY seq",
                )?;
                let mut rows = stmt.query(params![def.name, owner])?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    let v = record(r.get(0)?)?;
                    // Reading a record costs more than a step.
                    self.spend(8 + weigh(&v).0)?;
                    out.push(v);
                }
                f.reads.insert(whole, newest()?);
                f.push(Value::List(out));
            }
            DataOp::Latest => {
                let row: Option<String> = tx
                    .prepare_cached(
                        "SELECT row FROM karta_data WHERE name = ?1 AND agent = ?2
                         ORDER BY seq DESC LIMIT 1",
                    )?
                    .query_row(params![def.name, owner], |r| r.get(0))
                    .optional()?;
                f.reads.insert(whole, newest()?);
                f.push(match row {
                    Some(r) => Value::some(record(r)?),
                    None => Value::none(),
                });
            }
            DataOp::Size => {
                let n: i64 = tx
                    .prepare_cached(
                        "SELECT COUNT(*) FROM karta_data WHERE name = ?1 AND agent = ?2",
                    )?
                    .query_row(params![def.name, owner], |r| r.get(0))?;
                self.spend(usize::try_from(n).unwrap_or(0) / 100)?;
                f.reads.insert(whole, newest()?);
                f.push(Value::Int(n));
            }
            DataOp::Has | DataOp::Get => {
                let value = f.stack.pop().ok_or_else(missing)?;
                let row: Option<String> = if def.key.is_some() {
                    let key = json(&value);
                    f.reads.insert(one(&key), newest()?);
                    tx.prepare_cached(
                        "SELECT row FROM karta_data WHERE name = ?1 AND agent = ?2 AND key = ?3",
                    )?
                    .query_row(params![def.name, owner, key], |r| r.get(0))
                    .optional()?
                } else {
                    // Data with one field: the whole saved row is that field.
                    self.spend(64)?;
                    tx.prepare_cached(
                        "SELECT row FROM karta_data WHERE name = ?1 AND agent = ?2 AND row = ?3 LIMIT 1",
                    )?
                    .query_row(params![def.name, owner, json(&vec![value])], |r| r.get(0))
                    .optional()?
                };
                f.push(match (op, row) {
                    (DataOp::Has, row) => Value::Bool(row.is_some()),
                    (_, Some(r)) => Value::some(record(r)?),
                    (_, None) => Value::none(),
                });
            }
            DataOp::Add | DataOp::Set => {
                let who = self.who()?;
                let at = f.stack.len().checked_sub(def.fields.len());
                let values = f.stack.split_off(at.ok_or_else(missing)?);
                let key = def.key.and_then(|k| values.get(k)).map(json);
                if let Some(key) = &key {
                    let old: Option<(i64, Option<i64>)> = tx
                        .prepare_cached(
                            "SELECT seq, work FROM karta_data
                             WHERE name = ?1 AND agent = ?2 AND key = ?3",
                        )?
                        .query_row(params![def.name, owner, key], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })
                        .optional()?;
                    let read = f.reads.get(&one(key)).max(f.reads.get(&whole));
                    if let (Some((seq, by)), Some(read)) = (old, read)
                        && seq > *read
                        && (by.is_none() || by != who.work)
                    {
                        let name = def.name.rsplit('.').next().unwrap_or_default();
                        return error(format!(
                            "Conflict: `{name}` was changed by other code after this work read it"
                        ));
                    }
                    tx.prepare_cached(
                        "DELETE FROM karta_data WHERE name = ?1 AND agent = ?2 AND key = ?3",
                    )?
                    .execute(params![def.name, owner, key])?;
                }
                let row = json(&values);
                self.spend(16 + row.len() / 16)?;
                tx.prepare_cached(
                    "INSERT INTO karta_data (name, agent, key, row, work, at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?
                .execute(params![
                    def.name,
                    owner,
                    key,
                    row,
                    who.work,
                    self.desk.now
                ])?;
                f.push(Value::Unit);
            }
        }
        Ok(())
    }
}
