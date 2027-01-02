//! The `karta` command.

#![forbid(unsafe_code)]

mod listen;

use karta::adapters::{Chat, Clock, ConsoleChat, SystemClock};
use karta::diag::{Source, clean};
use karta::engine::{self, Options};
use karta::model::{self, Providers};
use karta::program::{HIDDEN, Program};
use karta::records::migrate::{Done, migrate};
use karta::records::shape::Loss;
use karta::settings::Settings;
use karta::value::show_time;
use karta::web::About;
use karta::{check, outside, store, webchat};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

mod print;

const USAGE: &str = "Usage:
  karta check FILE              find mistakes, and list the rules
  karta run FILE [--db PATH]    talk to the program here, one message a line
  karta run FILE --web [--port N] [--people \"Name, Name\"] [--db PATH]
                                talk to it on a page in the browser
  karta run FILE [--port N]     a program with webhooks also listens on a port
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
        ["reports", "--db", db] => print::reports(Path::new(db)),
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

/// The program and the settings next to it.
fn load(path: &Path) -> Result<(Program, Settings), String> {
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
    let settings = Settings::load(folder)?;
    let program = check::compile_with(&source, folder, &settings).map_err(|errors| {
        let n = errors.len();
        let plural = if n == 1 { "" } else { "s" };
        format!("{}\n{n} mistake{plural} found", source.render_all(&errors))
    })?;
    // The settings are for the program that uses a file without an agent.
    if program.can_run() {
        settings.check(&program)?;
    }
    Ok((program, settings))
}

/// Like `load`, for a program that is to do something.
fn load_to_run(path: &Path) -> Result<(Program, Settings), String> {
    let (program, settings) = load(path)?;
    if !program.can_run() {
        let shown = path.display();
        return Err(format!(
            "{shown} has no agent, so there is nothing to run. Add an `agent`, or run the file that imports this one"
        ));
    }
    Ok((program, settings))
}

fn check_file(path: &Path) -> Result<(), String> {
    let (program, _) = load(path)?;
    println!("{} is correct.", path.display());
    if !program.can_run() {
        println!("It has no agent, so it cannot run by itself.");
    }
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
    for a in program.agents.iter().filter(|a| a.name != HIDDEN) {
        println!("\nAgent {}", a.name);
        for r in &a.rules {
            println!("  enforced  line {:<4} {}", r.line, first(&r.text));
        }
        // A reminder stands in the text of its case.
        for c in a.cases.iter().filter(|c| !c.text.is_empty()) {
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
    let (program, _) = load_to_run(file)?;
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
    let port: Option<u16> = port
        .map(str::parse)
        .transpose()
        .map_err(|_| "--port must be a number from 0 to 65535")?;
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
    let (program, settings) = load_to_run(path)?;
    let settings = Arc::new(settings);
    let way = listen::way(&program, options.web.is_some())?;
    if options.port.is_some() && options.web.is_none() && program.outside.hooks.is_empty() {
        return Err("--port is for --web, or for a program with a webhook".into());
    }
    let port = options.port.unwrap_or(settings.port);
    for name in &program.outside.secrets {
        outside::read_secret(name)?;
    }
    // Before anything else, so that no message is taken that could not be answered.
    let models = Providers::new(&program, &settings, |name| std::env::var_os(name))?;
    let mut hosts = Vec::new();
    let mut names = Vec::new();
    for m in model::used(&program, &settings) {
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
    let program = Arc::new(program);
    let hooks = program.clone();
    let models = Arc::new(models);
    let start = |chat: Arc<dyn Chat>| {
        let options = Options {
            chat,
            model: models,
            clock,
            settings: settings.clone(),
            full_sync: true,
            hook: None,
        };
        let handle = engine::start(&db, (*program).clone(), options)
            .map_err(|e| format!("Cannot use {shown}: {e}"))?;
        println!("Running {}, saved in {shown}.", path.display());
        for line in &hosts {
            println!("{line}");
        }
        if !handle.changed.is_empty() {
            println!("This program changes cases that are open:");
            for line in &handle.changed {
                println!("  {line}");
            }
        }
        Ok::<_, String>(handle)
    };

    let (stopped, next) = match options.web {
        Some(mut web) => {
            if web.people.is_none() && !settings.people.is_empty() {
                let all: Vec<&str> = settings.people.keys().map(|n| &**n).collect();
                let people = webchat::names(&all.join(","));
                web.people =
                    Some(people.map_err(|why| format!("`people` in config.yaml is wrong: {why}"))?);
            }
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            let about = About {
                file: file.into_owned(),
                models: names,
                settings: settings.clone(),
            };
            let web = listen::page(port, web.people.as_deref(), &db, about, &hooks, start)?;
            (web, None)
        }
        None => {
            let run = format!("{started}-{}", std::process::id());
            let chat = Arc::new(ConsoleChat::new("you", &run));
            match way {
                listen::Way::Talk => listen::console(port, &chat, &hooks, &settings, start)?,
                listen::Way::Hooks => (listen::hooks(port, chat, &hooks, &settings, start)?, None),
            }
        }
    };
    let conn = store::read_only(&db).map_err(|e| e.to_string())?;
    print::usage(&conn, started).map_err(|e| e.to_string())?;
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
