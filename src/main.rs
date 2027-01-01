//! The `karta` command.

#![forbid(unsafe_code)]

mod listen;

use karta::adapters::{Chat, Clock, ConsoleChat, SystemClock};
use karta::diag::{Source, clean};
use karta::engine::{self, Options};
use karta::model::{self, Providers};
use karta::program::Program;
use karta::value::show_time;
use karta::web::About;
use karta::{check, outside, store, webchat};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

const PORT: u16 = 8420;

const USAGE: &str = "Usage:
  karta check FILE              find mistakes, and list the rules
  karta run FILE [--db PATH]    talk to the program here, one message a line
  karta run FILE --web [--port N] [--people \"Name, Name\"] [--db PATH]
                                talk to it on a page in the browser
  karta run FILE [--port N]     a program with webhooks also listens on a port
  karta reports --db PATH       show what went wrong or was reported";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["check", file] => check_file(Path::new(file)),
        ["run", rest @ ..] => run_options(rest).and_then(run),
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

struct Run {
    file: PathBuf,
    db: Option<PathBuf>,
    port: Option<u16>,
    web: Option<Web>,
}

struct Web {
    people: Option<Vec<String>>,
}

fn run_options(args: &[&str]) -> Result<Run, String> {
    let (mut file, mut db, mut port, mut people) = (None, None, None, None);
    let mut is_web = false;
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        let place = match arg {
            "--web" if !is_web => {
                is_web = true;
                continue;
            }
            "--db" => &mut db,
            "--port" => &mut port,
            "--people" => &mut people,
            _ if arg.starts_with("--") => return Err(USAGE.into()),
            _ => {
                if file.replace(PathBuf::from(arg)).is_some() {
                    return Err(USAGE.into());
                }
                continue;
            }
        };
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        if place.replace(value).is_some() {
            return Err(format!("{arg} is there twice"));
        }
    }
    if !is_web && people.is_some() {
        return Err("--people only works together with --web".into());
    }
    let port: Option<u16> = match port {
        None => None,
        Some(p) => Some(
            p.parse()
                .map_err(|_| "--port must be a number from 0 to 65535")?,
        ),
    };
    let web = if is_web {
        let people = people
            .map(webchat::names)
            .transpose()
            .map_err(|why| format!("--people is wrong: {why}"))?;
        Some(Web { people })
    } else {
        None
    };
    Ok(Run {
        file: file.ok_or(USAGE)?,
        db: db.map(PathBuf::from),
        port,
        web,
    })
}

fn run(options: Run) -> Result<(), String> {
    let path = &options.file;
    let program = load(path)?;
    let way = listen::way(&program, options.web.is_some())?;
    if options.port.is_some() && options.web.is_none() && program.outside.hooks.is_empty() {
        return Err("--port is for --web, or for a program with a webhook".into());
    }
    let port = options.port.unwrap_or(PORT);
    for name in &program.outside.secrets {
        outside::read_secret(name)?;
    }
    // Before anything else, so that no message is taken that could not be answered.
    let models = Providers::new(&program, |name| std::env::var_os(name))?;
    let mut hosts = Vec::new();
    let mut names = Vec::new();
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
        names.push((m.name.clone(), m.model.clone()));
    }
    let db = options.db.unwrap_or_else(|| {
        let stem = path.file_stem().unwrap_or_default();
        PathBuf::from(stem).with_extension("db")
    });
    let shown = db.display().to_string();
    let clock = Arc::new(SystemClock);
    let started = clock.now();
    let program = Arc::new(program);
    let hooks = program.clone();
    let models = Arc::new(models);
    let start = |chat: Arc<dyn Chat>| {
        let options = Options {
            chat,
            model: models,
            clock,
            full_sync: true,
            hook: None,
        };
        let handle = engine::start(&db, (*program).clone(), options)
            .map_err(|e| format!("Cannot use {shown}: {e}"))?;
        println!("Running {}, saved in {shown}.", path.display());
        for line in &hosts {
            println!("{line}");
        }
        Ok::<_, String>(handle)
    };

    let (stopped, next) = match options.web {
        Some(web) => {
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            let about = About {
                file: file.into_owned(),
                models: names,
            };
            let web = listen::page(port, web.people.as_deref(), &db, about, &hooks, start)?;
            (web, None)
        }
        None => {
            let run = format!("{started}-{}", std::process::id());
            let chat = Arc::new(ConsoleChat::new("you", &run));
            match way {
                listen::Way::Talk => listen::console(port, &chat, &hooks, start)?,
                listen::Way::Hooks => (listen::hooks(port, chat, &hooks, start)?, None),
            }
        }
    };
    let conn = store::read_only(&db).map_err(|e| e.to_string())?;
    print_usage(&conn, started).map_err(|e| e.to_string())?;
    stopped.map_err(|e| format!("Stopped, because {e}"))?;
    if let Some(t) = next {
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
