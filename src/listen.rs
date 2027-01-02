//! The ways in which `karta run` waits for something to do.

use karta::adapters::{Chat, ConsoleChat};
use karta::engine::Handle;
use karta::program::Program;
use karta::settings::Settings;
use karta::store::EngineError;
use karta::web::{self, About, Hooks};
use karta::webchat::{No, WebChat};
use std::io::BufRead;
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Why the engine ended.
type Ended = Result<(), EngineError>;

pub enum Way {
    /// A person types messages.
    Talk,
    /// Everything comes from webhooks.
    Hooks,
}

pub fn way(program: &Program, page: bool) -> Result<Way, String> {
    let own = program.outside.hooks.iter().any(|h| h.event == "Message");
    if own && page {
        return Err("This program gets its messages from a webhook of its own, so the chat page cannot send any. Run it without --web".into());
    }
    let mut routes = program.agents.iter().flat_map(|a| &a.routes);
    let typed = !own && routes.any(|r| r.event == "Message");
    Ok(if typed || program.outside.hooks.is_empty() {
        Way::Talk
    } else {
        Way::Hooks
    })
}

/// Takes the port before the start, so that a taken port changes nothing.
fn port_for(program: &Program, port: u16) -> Result<Option<TcpListener>, String> {
    (!program.outside.hooks.is_empty())
        .then(|| web::listen(port))
        .transpose()
}

fn show_hooks(program: &Program, address: &str) {
    for h in &program.outside.hooks {
        let signed = if h.signed.is_some() {
            "signed"
        } else {
            "not signed"
        };
        println!("Webhook {address}{} gives {}, {signed}.", h.path, h.event);
    }
}

fn open_hooks(
    listener: TcpListener,
    program: &Arc<Program>,
    handle: &Handle,
    settings: &Arc<Settings>,
) -> Result<(), String> {
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    if let Some(hooks) = Hooks::new(program, handle) {
        web::serve_hooks(listener, hooks, settings.clone())?;
    }
    show_hooks(program, &format!("http://{address}"));
    Ok(())
}

/// Messages are typed here. Ends with the input.
pub fn console(
    port: u16,
    chat: &Arc<ConsoleChat>,
    program: &Arc<Program>,
    settings: &Arc<Settings>,
    start: impl FnOnce(Arc<dyn Chat>) -> Result<Handle, String>,
) -> Result<(Ended, Option<i64>), String> {
    let listener = port_for(program, port)?;
    let handle = start(chat.clone())?;
    if let Some(listener) = listener {
        open_hooks(listener, program, &handle, settings)?;
    }
    println!("Type a message and press return. End with ctrl-D.");
    read_console(chat, &handle)?;
    let idle = handle.idle();
    Ok((handle.stop(), idle.ok().and_then(|i| i.next)))
}

/// Only webhooks, until ctrl-C.
pub fn hooks(
    port: u16,
    chat: Arc<ConsoleChat>,
    program: &Arc<Program>,
    settings: &Arc<Settings>,
    start: impl FnOnce(Arc<dyn Chat>) -> Result<Handle, String>,
) -> Result<Ended, String> {
    let listener = port_for(program, port)?;
    let stop = ctrl_c()?;
    let handle = start(chat)?;
    if let Some(listener) = listener {
        open_hooks(listener, program, &handle, settings)?;
    }
    println!("End with ctrl-C.");
    while !stop.load(Ordering::SeqCst) && handle.is_running() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let ended = handle.stop();
    println!();
    Ok(ended)
}

fn ctrl_c() -> Result<Arc<AtomicBool>, String> {
    let stop = Arc::new(AtomicBool::new(false));
    // In this order, a second ctrl-C ends the process at once, should the clean way hang.
    let signal = signal_hook::consts::SIGINT;
    signal_hook::flag::register_conditional_shutdown(signal, 130, stop.clone())
        .and_then(|_| signal_hook::flag::register(signal, stop.clone()))
        .map_err(|e| format!("Cannot listen for ctrl-C: {e}"))?;
    Ok(stop)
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
pub fn page(
    port: u16,
    people: Option<&[String]>,
    db: &Path,
    about: About,
    program: &Arc<Program>,
    start: impl FnOnce(Arc<dyn Chat>) -> Result<Handle, String>,
) -> Result<Ended, String> {
    let listener = web::listen(port)?;
    let mut file = db.as_os_str().to_owned();
    // Ends like the other files that SQLite keeps next to the main one.
    file.push("-chat");
    let chat = WebChat::open(Path::new(&file), people, true, None).map_err(|no| {
        let why = match no {
            No::Wrong(why) | No::Clash(why) => why,
            No::Broken(e) => e.to_string(),
        };
        format!("Cannot use {}: {why}", Path::new(&file).display())
    })?;
    let chat = Arc::new(chat);

    let stop = ctrl_c()?;

    let handle = start(chat.clone())?;
    let address = web::serve(
        listener,
        chat.clone(),
        db,
        about,
        handle.door(),
        Hooks::new(program, &handle),
    )?;
    show_hooks(program, address.trim_end_matches('/'));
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
        Err(_) => Err(EngineError::Other("the chat broke".into())),
    }))
}
