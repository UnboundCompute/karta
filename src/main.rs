//! The `karta` command.

#![forbid(unsafe_code)]

use karta::adapters::{Chat, Clock, ConsoleChat, SystemClock};
use karta::diag::{Source, clean};
use karta::engine::{self, Options};
use karta::model::{self, Providers};
use karta::program::Program;
use karta::value::show_time;
use karta::{check, store};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "Usage:
  karta check FILE              find mistakes, and list the rules
  karta run FILE [--db PATH]    talk to the program here, one message a line
  karta reports --db PATH       show what went wrong or was reported";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["check", file] => check_file(Path::new(file)),
        ["run", file] => run(Path::new(file), None),
        ["run", file, "--db", db] | ["run", "--db", db, file] => {
            run(Path::new(file), Some(PathBuf::from(db)))
        }
        ["reports", "--db", db] => reports(Path::new(db)),
        ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn load(path: &Path) -> Result<Program, String> {
    let shown = path.display();
    let bytes = std::fs::read(path).map_err(|e| format!("Cannot read {shown}: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{shown} is not plain UTF-8 text"))?;
    let source = Source {
        name: shown.to_string(),
        text,
    };
    let folder = match path.parent() {
        Some(p) if p != Path::new("") => p,
        _ => Path::new("."),
    };
    check::compile(&source, folder).map_err(|errors| {
        let n = errors.len();
        let plural = if n == 1 { "" } else { "s" };
        format!("{}\n{n} mistake{plural} found", source.render_all(&errors))
    })
}

fn check_file(path: &Path) -> Result<(), String> {
    let program = load(path)?;
    println!("{} is correct.", path.display());
    let first = |text: &str| {
        let line = text.lines().next().unwrap_or("").trim_end();
        clean(line.strip_suffix('{').unwrap_or(line).trim_end())
    };
    if !program.forbids.is_empty() {
        println!("\nFor the whole program");
    }
    for r in &program.forbids {
        println!("  enforced  line {:<4} {}", r.line, first(&r.text));
    }
    for a in &program.agents {
        println!("\nAgent {}", a.name);
        for r in &a.rules {
            println!("  enforced  line {:<4} {}", r.line, first(&r.text));
        }
        for c in &a.cases {
            println!("  enforced  line {:<4} {}", c.line, first(&c.text));
        }
        if a.role.is_some() {
            println!("  guidance  the `role` text: the AI may not follow it");
        }
    }
    if !program.data.is_empty() {
        println!("\nNote: records older than their `keep` time are not deleted yet.");
    }
    Ok(())
}

fn run(path: &Path, db: Option<PathBuf>) -> Result<(), String> {
    let program = load(path)?;
    // Before anything else, so that no message is taken that could not be answered.
    let models = Providers::new(&program, |name| std::env::var_os(name))?;
    let mut hosts = Vec::new();
    for m in model::used(&program) {
        let key = m
            .key
            .as_ref()
            .map_or("no key".into(), |k| format!("the key in {k}"));
        hosts.push(format!(
            "Model {}: {}. Messages are sent to {}, with {key}.",
            m.name,
            m.model,
            m.host()
        ));
    }
    let db = db.unwrap_or_else(|| {
        let stem = path.file_stem().unwrap_or_default();
        PathBuf::from(stem).with_extension("db")
    });
    let shown = db.display().to_string();
    let clock = Arc::new(SystemClock);
    let started = clock.now();
    let run = format!("{started}-{}", std::process::id());
    let chat = Arc::new(ConsoleChat::new("you", &run));
    let handle = engine::start(
        &db,
        program,
        Options {
            chat: chat.clone(),
            model: Arc::new(models),
            clock,
            full_sync: true,
            hook: None,
        },
    )
    .map_err(|e| format!("Cannot use {shown}: {e}"))?;
    println!("Running {}, saved in {shown}.", path.display());
    for line in hosts {
        println!("{line}");
    }
    println!("Type a message and press return. End with ctrl-D.");

    let mut input = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        // Bytes, not text, so that one odd character does not end the talk.
        match input.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => return Err(format!("Cannot read the input: {e}")),
        }
        let Some(event) = chat.receive(&String::from_utf8_lossy(&line)) else {
            continue;
        };
        if handle.event(event).is_err() {
            break;
        }
    }
    let idle = handle.idle();
    let stopped = handle.stop();
    let conn = store::read_only(&db).map_err(|e| e.to_string())?;
    print_usage(&conn, started).map_err(|e| e.to_string())?;
    stopped.map_err(|e| format!("Stopped, because {e}"))?;
    if let Ok(engine::Idle { next: Some(t) }) = idle {
        println!(
            "Something still waits for {}. Run this again after that to go on.",
            show_time(t)
        );
    }
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM reports WHERE NOT log AND at >= ?1",
            [started],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if n > 0 {
        println!("{n} new in the report queue. See: karta reports --db {shown}");
    }
    Ok(())
}

fn print_usage(conn: &store::Connection, since: i64) -> Result<(), store::EngineError> {
    let mut stmt = conn.prepare(
        "SELECT model, COUNT(*), SUM(input), SUM(output) FROM usage WHERE at >= ?1
         GROUP BY model ORDER BY model",
    )?;
    let mut rows = stmt.query([since])?;
    let mut any = false;
    while let Some(r) = rows.next()? {
        any = true;
        let (model, calls): (String, i64) = (r.get(0)?, r.get(1)?);
        let (input, output): (i64, i64) = (r.get(2)?, r.get(3)?);
        let plural = if calls == 1 { "" } else { "s" };
        println!(
            "Model {} used {input} tokens in and {output} out, in {calls} call{plural}.",
            clean(&model)
        );
    }
    if !any {
        println!("No AI tokens were counted.");
    }
    Ok(())
}

fn reports(db: &Path) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("Cannot read {}: {e}", db.display());
    if !db.is_file() {
        return Err(format!("There is no file {}", db.display()));
    }
    let conn = store::read_only(db).map_err(|e| fail(&e))?;
    let mut stmt = conn
        .prepare("SELECT at, agent, text FROM reports WHERE NOT log ORDER BY id")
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
