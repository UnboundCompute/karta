//! What `karta` prints about a run and its database.

use std::path::Path;

use karta::diag::clean;
use karta::store;
use karta::value::show_time;

pub fn usage(conn: &store::Connection, since: i64) -> Result<(), store::EngineError> {
    let mut stmt = conn.prepare(
        "SELECT model, COUNT(*), SUM(input), SUM(output), SUM(cost) FROM karta_usage WHERE at >= ?1
         GROUP BY model ORDER BY model",
    )?;
    let mut rows = stmt.query([since])?;
    let mut any = false;
    while let Some(r) = rows.next()? {
        any = true;
        let (model, calls): (String, i64) = (r.get(0)?, r.get(1)?);
        let (input, output): (i64, i64) = (r.get(2)?, r.get(3)?);
        let plural = if calls == 1 { "" } else { "s" };
        let cost = match r.get::<_, Option<i64>>(4)? {
            // Kept in billionths, shown in millionths.
            Some(c) => format!(
                ", for {}.{:06}",
                c / 1_000_000_000,
                c % 1_000_000_000 / 1000
            ),
            None => String::new(),
        };
        println!(
            "Model {} used {input} tokens in and {output} out, in {calls} call{plural}{cost}.",
            clean(&model)
        );
    }
    if !any {
        println!("No AI tokens were counted.");
    }
    Ok(())
}

pub fn reports(db: &Path) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("Cannot read {}: {e}", db.display());
    if !db.is_file() {
        return Err(format!("There is no file {}", db.display()));
    }
    let conn = store::read_only(db).map_err(|e| fail(&e))?;
    let mut stmt = conn
        .prepare("SELECT at, agent, text FROM karta_reports WHERE NOT log ORDER BY id")
        .map_err(|e| fail(&e))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| fail(&e))?;
    let mut any = false;
    for row in rows {
        let (at, agent, text) = row.map_err(|e| fail(&e))?;
        any = true;
        let agent = if agent.is_empty() {
            String::new()
        } else {
            format!("{agent}: ")
        };
        println!("{}  {}{}", show_time(at), clean(&agent), clean(&text));
    }
    if !any {
        println!("Nothing was reported.");
    }
    Ok(())
}
