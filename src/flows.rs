//! The commands that show open flows and change them.

use std::path::{Path, PathBuf};

use karta::command::{self, Ask, Did};
use karta::diag::clean;
use karta::engine::to_cancel;
use karta::store::{self, Connection, EngineError, unjson};
use karta::value::{Value, show_time};
use karta::work::{Change, Flow, all_flows, done_and_open, waiting_for};

/// How many failed flows are shown.
const FAILED: usize = 10;

fn open(db: &Path) -> Result<Connection, String> {
    let shown = db.display();
    if !db.is_file() {
        return Err(format!("There is no file {shown}"));
    }
    let conn = store::read_only(db).map_err(|e| format!("Cannot read {shown}: {e}"))?;
    let known = store::has_table(&conn, "karta_questions").map_err(|e| e.to_string())?;
    if !known {
        return Err(format!(
            "{shown} has no flows. It is not a file of karta, or it was last used by an older version. Then run the program once"
        ));
    }
    Ok(conn)
}

/// The open flows, oldest first: whom each is for, where it is, and what it waits for.
pub fn list(db: &Path) -> Result<(), String> {
    let conn = open(db)?;
    let text = drawn(&conn).map_err(|e| format!("Cannot read {}: {e}", db.display()))?;
    print!("{text}");
    Ok(())
}

fn drawn(conn: &Connection) -> Result<String, EngineError> {
    let mut out = String::new();
    let asked_to_end = to_cancel(conn)?;
    for f in all_flows(conn, false)?.iter().rev() {
        let (kind, key): (String, String) = conn.query_row(
            "SELECT kind, key FROM karta_agents WHERE id = ?1",
            [f.agent],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let key: Value = unjson(&key)?;
        let state = match &*f.state {
            _ if asked_to_end.contains(&f.id) => "cancelled as soon as the program runs",
            "gone" => "stopped, because its case is not in the program any more",
            state => state,
        };
        let step = match &*f.step {
            "" => "before its first step".to_string(),
            step => format!("at step {step}"),
        };
        let mut lines = vec![
            format!("Flow {}: {}, {step}, {state}", f.id, f.name),
            format!("    for {} in {kind}({})", f.person, key.show()),
            format!("    began {}", show_time(f.started)),
        ];
        lines.extend(f.error.iter().map(|why| format!("    error: {why}")));
        // An instruction for the AI waits for words, and not for an answer.
        let asked = waiting_for(conn, f.id)?.into_iter();
        for (q, people) in asked.filter(|(q, _)| q.talk == 0) {
            let people = match people.is_empty() {
                true => "nobody yet".to_string(),
                false => people.join(", "),
            };
            lines.push(format!("    question {} to {people}: {}", q.id, q.purpose));
            lines.push(format!("        needs {}", q.form()));
            if let Some(items) = q.items {
                let (done, open) = done_and_open(items, &q.parts);
                let (done, open) = (numbers(&done), numbers(&open));
                lines.push(format!("        answered: {done}, still open: {open}"));
            }
        }
        for line in lines {
            // What people wrote must not look like lines of this list.
            out.push_str(&clean(&line).replace('\n', " "));
            out.push('\n');
        }
    }
    if out.is_empty() {
        out.push_str("No flow is open.\n");
    }
    let mut failed = all_flows(conn, true)?;
    failed.retain(|f| matches!(&*f.state, "failed" | "reverted"));
    if !failed.is_empty() {
        out.push_str("\nThe last that failed, which `karta retry` can run again:\n");
    }
    for f in failed.iter().take(FAILED) {
        let why = f.error.as_deref().unwrap_or("no reason is saved");
        let line = format!("Flow {}: {}, for {}: {why}", f.id, f.name, f.person);
        out.push_str(&clean(&line).replace('\n', " "));
        out.push('\n');
    }
    Ok(out)
}

fn numbers(all: &[usize]) -> String {
    let all: Vec<String> = all.iter().map(usize::to_string).collect();
    match all.is_empty() {
        true => "none".into(),
        false => all.join(", "),
    }
}

/// The value of `--db`, and the rest.
fn with_db<'a>(args: &[&'a str]) -> Result<(Vec<&'a str>, PathBuf), String> {
    let mut rest = args.to_vec();
    let Some(at) = rest.iter().position(|a| *a == "--db") else {
        return Err("Say which database with --db PATH".into());
    };
    if at + 1 >= rest.len() {
        return Err("--db needs a value".into());
    }
    let db = rest.remove(at + 1);
    rest.remove(at);
    Ok((rest, PathBuf::from(db)))
}

/// `karta pause 3`, `karta pause ana` or `karta pause --person 3`.
pub fn change(what: &str, args: &[&str]) -> Result<(), String> {
    let change = command::change_of(what).ok_or("There is no such command")?;
    let (rest, db) = with_db(args)?;
    let person = match rest[..] {
        ["--person", person] => person,
        [one] if !one.starts_with("--") => match one.parse::<i64>() {
            Ok(flow) => return change_one(&db, flow, &change, what),
            Err(_) => one,
        },
        _ => {
            return Err(format!(
                "Say which flow, by its number from `karta flows`, or whose: karta {what} 3 --db PATH"
            ));
        }
    };
    let conn = open(&db)?;
    let fits = |f: &Flow| match change {
        Change::Pause => f.state == "open",
        Change::Resume => f.state == "paused",
        Change::Retry => matches!(&*f.state, "failed" | "reverted"),
        Change::Cancel => matches!(&*f.state, "open" | "paused" | "gone"),
    };
    let flows = || -> Result<Vec<Flow>, String> {
        let mut all = all_flows(&conn, true).map_err(|e| e.to_string())?;
        all.retain(|f| f.person == person && fits(f));
        all.reverse();
        Ok(all)
    };
    let first = flows()?;
    if first.is_empty() {
        let person = clean(person);
        return Err(format!(
            "{person} has no flow that this fits. Nothing was done"
        ));
    }
    for f in first {
        // One change can end others, such as a case inside another one.
        if flows()?.iter().any(|now| now.id == f.id) {
            change_one(&db, f.id, &change, what)?;
        }
    }
    Ok(())
}

fn change_one(db: &Path, flow: i64, change: &Change, what: &str) -> Result<(), String> {
    open(db)?;
    let did = command::give(db, &Ask::Flow(flow, change.clone()))?;
    let now = match change {
        Change::Pause => "is paused. Answers to it are still saved",
        Change::Resume => "goes on",
        Change::Retry => "runs again. What people answered is not asked again",
        Change::Cancel => "is cancelled. What it did is being taken back",
    };
    match did {
        Did::Now => println!("Flow {flow} {now}."),
        Did::AtStart => println!(
            "Saved. The program is not running, so the {what} of flow {flow} is the first thing it does when it starts."
        ),
    }
    Ok(())
}

pub fn answer(args: &[&str]) -> Result<(), String> {
    let (rest, db) = with_db(args)?;
    let wrong =
        "Say which question, by its number from `karta flows`: karta answer 7 \"yes\" --db PATH";
    let [question, text] = rest[..] else {
        return Err(wrong.into());
    };
    let question = question.parse().map_err(|_| wrong)?;
    open(&db)?;
    command::give(&db, &Ask::Answer(question, text.into()))?;
    println!("Question {question} is answered.");
    Ok(())
}
