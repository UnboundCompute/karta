//! The `karta` command.

#![forbid(unsafe_code)]

use karta::adapters::{Chat, Clock, ConsoleChat, SystemClock};
use karta::diag::{Source, clean};
use karta::engine::{self, Handle, Options};
use karta::model::{self, Providers};
use karta::program::Program;
use karta::records::migrate::{Done, migrate};
use karta::records::shape::Loss;
use karta::value::show_time;
use karta::web::{self, About};
use karta::webchat::{self, No, WebChat};
use karta::{check, store};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const PORT: u16 = 8420;

const USAGE: &str = "Usage:
  karta check FILE              find mistakes, and list the rules
  karta run FILE [--db PATH]    talk to the program here, one message a line
  karta run FILE --web [--port N] [--people \"Name, Name\"] [--db PATH]
                                talk to it on a page in the browser
  karta migrate FILE [--db PATH]
                                change saved records that do not fit FILE any more
  karta reports --db PATH       show what went wrong or was reported";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["check", file] => check_file(Path::new(file)),
        ["run", rest @ ..] => run_options(rest).and_then(run),
        ["migrate", file] => change_over(Path::new(file), None),
        ["migrate", file, "--db", db] => change_over(Path::new(file), Some(Path::new(db))),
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
    Ok(())
}

/// The file that a program is saved in if nothing else is said.
fn database(program: &Path) -> PathBuf {
    let stem = program.file_stem().unwrap_or_default();
    PathBuf::from(stem).with_extension("db")
}

fn change_over(file: &Path, db: Option<&Path>) -> Result<(), String> {
    let program = load(file)?;
    let db = db.map_or_else(|| database(file), Path::to_path_buf);
    let shown = db.display();
    if !db.is_file() {
        return Err(format!("There is no file {shown}"));
    }
    let ask = |lost: &[Loss]| {
        println!("This changes the records in {shown}, and cannot be undone:");
        for l in lost {
            println!("  {}: {}", clean(&l.data), clean(&l.text));
        }
        println!("Go on? Type yes or no.");
        let mut answer = String::new();
        let read = std::io::stdin().read_line(&mut answer);
        read.is_ok() && answer.trim().eq_ignore_ascii_case("yes")
    };
    println!(
        "{}",
        match migrate(&db, &program, SystemClock.now(), ask)? {
            Done::Fits => "The saved records fit the program. Nothing is lost.",
            Done::Changed => "Done.",
            Done::Left => "Nothing was changed.",
        }
    );
    Ok(())
}

struct Run {
    file: PathBuf,
    db: Option<PathBuf>,
    web: Option<Web>,
}

struct Web {
    port: u16,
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
    if !is_web && (port.is_some() || people.is_some()) {
        return Err("--port and --people only work together with --web".into());
    }
    let web = if is_web {
        let port = match port {
            None => PORT,
            Some(p) => p
                .parse()
                .map_err(|_| "--port must be a number from 0 to 65535")?,
        };
        let people = people
            .map(webchat::names)
            .transpose()
            .map_err(|why| format!("--people is wrong: {why}"))?;
        Some(Web { port, people })
    } else {
        None
    };
    Ok(Run {
        file: file.ok_or(USAGE)?,
        db: db.map(PathBuf::from),
        web,
    })
}

fn run(options: Run) -> Result<(), String> {
    let path = &options.file;
    let program = load(path)?;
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
    let db = options.db.unwrap_or_else(|| database(path));
    let shown = db.display().to_string();
    let clock = Arc::new(SystemClock);
    let started = clock.now();
    let models = Arc::new(models);
    let start = |chat: Arc<dyn Chat>| {
        let options = Options {
            chat,
            model: models,
            clock,
            groups: karta::records::groups::Groups::default(),
            full_sync: true,
            hook: None,
        };
        let handle =
            engine::start(&db, program, options).map_err(|e| format!("Cannot use {shown}: {e}"))?;
        println!("Running {}, saved in {shown}.", path.display());
        for line in &hosts {
            println!("{line}");
        }
        Ok::<_, String>(handle)
    };

    let (stopped, next) = match options.web {
        None => {
            let run = format!("{started}-{}", std::process::id());
            let chat = Arc::new(ConsoleChat::new("you", &run));
            let handle = start(chat.clone())?;
            println!("Type a message and press return. End with ctrl-D.");
            read_console(&chat, &handle)?;
            let idle = handle.idle();
            (handle.stop(), idle.ok().and_then(|i| i.next))
        }
        Some(options) => {
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            let about = About {
                file: file.into_owned(),
                models: names,
            };
            (run_web(options, &db, about, start)?, None)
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
            "SELECT COUNT(*) FROM karta_reports WHERE NOT log AND at >= ?1",
            [started],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if n > 0 {
        println!("{n} new in the report queue. See: karta reports --db {shown}");
    }
    Ok(())
}

fn read_console(chat: &ConsoleChat, handle: &Handle) -> Result<(), String> {
    let mut input = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        // Bytes, not text, so that one odd character does not end the talk.
        match input.read_until(b'\n', &mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) => return Err(format!("Cannot read the input: {e}")),
        }
        let Some(event) = chat.receive(&String::from_utf8_lossy(&line)) else {
            continue;
        };
        if handle.event(event).is_err() {
            return Ok(());
        }
    }
}

/// Runs until ctrl-C, or until the engine ends by itself. The outer error means that it did
/// not start, the inner one is why the engine ended.
fn run_web(
    options: Web,
    db: &Path,
    about: About,
    start: impl FnOnce(Arc<dyn Chat>) -> Result<Handle, String>,
) -> Result<Result<(), store::EngineError>, String> {
    let listener = web::listen(options.port)?;
    let mut file = db.as_os_str().to_owned();
    // Ends like the other files that SQLite keeps next to the main one.
    file.push("-chat");
    let chat =
        WebChat::open(Path::new(&file), options.people.as_deref(), true, None).map_err(|no| {
            let why = match no {
                No::Wrong(why) | No::Clash(why) => why,
                No::Broken(e) => e.to_string(),
            };
            format!("Cannot use {}: {why}", Path::new(&file).display())
        })?;
    let chat = Arc::new(chat);

    let stop = Arc::new(AtomicBool::new(false));
    // In this order, a second ctrl-C ends the process at once, should the clean way hang.
    let signal = signal_hook::consts::SIGINT;
    signal_hook::flag::register_conditional_shutdown(signal, 130, stop.clone())
        .and_then(|_| signal_hook::flag::register(signal, stop.clone()))
        .map_err(|e| format!("Cannot listen for ctrl-C: {e}"))?;

    let handle = start(chat.clone())?;
    let address = web::serve(listener, chat.clone(), db, about)?;
    println!("Open {address} in a browser on this machine. End with ctrl-C.");

    let broken = std::thread::scope(|s| {
        let giving = s.spawn(|| chat.hand_over(&handle));
        while !stop.load(Ordering::SeqCst) && handle.is_running() && !giving.is_finished() {
            std::thread::sleep(Duration::from_millis(50));
        }
        chat.close();
        giving.join()
    });
    // An AI call may take minutes, so nothing is waited for. Unfinished work is saved and
    // goes on in the next run.
    let ended = handle.stop();
    println!();
    Ok(ended.and(match broken {
        Ok(result) => result,
        Err(_) => Err(store::EngineError::Other("the chat broke".into())),
    }))
}

fn print_usage(conn: &store::Connection, since: i64) -> Result<(), store::EngineError> {
    let mut stmt = conn.prepare(
        "SELECT model, COUNT(*), SUM(input), SUM(output) FROM karta_usage WHERE at >= ?1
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
