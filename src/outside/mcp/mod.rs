//! Tools of MCP servers: a command that talks over its input and output, or an address.
//!
//! Speaks the revision of 2026-07-28, which has no handshake, and with older servers the
//! one with `initialize`.

mod rpc;
mod stdio;
mod web;

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use super::http::Gone;
use super::run::{Given, evaluate};
use super::{Cleaner, Reply, json as json_value, private};
use crate::program::{Code, Program, ServerDef};
use crate::settings::Settings;
use crate::value::Value;
use rpc::Said;

/// A server may have to be downloaded before it starts.
const OPEN_WITHIN: Duration = Duration::from_secs(120);
/// A server that hands out more pages of tools than this is going round in circles.
const MAX_PAGES: usize = 100;

/// The longest pause before a server that keeps ending is started again. One that stayed up
/// for this long counts as healthy.
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// A tool as an AI is told about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// A JSON schema of the inputs.
    pub input: Json,
}

#[derive(Clone)]
enum Link {
    Process(Arc<stdio::Process>),
    Site(Arc<web::Site>),
}

impl Link {
    fn ask(&self, method: &str, params: Json, left: Duration) -> Result<Said, Gone> {
        match self {
            Link::Process(p) => p.ask(method, params, left),
            Link::Site(s) => s.ask(method, params, left),
        }
    }
    fn is_open(&self) -> bool {
        match self {
            Link::Process(p) => p.is_open(),
            Link::Site(s) => s.is_open(),
        }
    }

    fn forgot_us(&self) -> bool {
        matches!(self, Link::Site(s) if s.forgot_us())
    }

    fn tools(&self, left: Duration) -> Result<Vec<Tool>, String> {
        let end = Instant::now() + left;
        let (mut out, mut cursor) = (Vec::new(), None::<Json>);
        for _ in 0..MAX_PAGES {
            let params = cursor
                .take()
                .map_or_else(|| json!({}), |c| json!({ "cursor": c }));
            let left = end.saturating_duration_since(Instant::now());
            let page = match self.ask("tools/list", params, left) {
                Ok(Said::Result(page)) => page,
                Ok(Said::Error { message, .. }) => return Err(message),
                Err(Gone::Never(why) | Gone::Lost(why)) => return Err(why),
            };
            let tools = page.get("tools").and_then(Json::as_array);
            for t in tools.into_iter().flatten() {
                let text = |n: &str| t.get(n).and_then(Json::as_str).unwrap_or_default();
                out.push(Tool {
                    name: text("name").into(),
                    description: text("description").into(),
                    input: t.get("inputSchema").cloned().unwrap_or_else(|| json!({})),
                });
            }
            cursor = page.get("nextCursor").filter(|c| c.is_string()).cloned();
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }
}

#[derive(Default)]
struct Slot {
    link: Option<Link>,
    opening: bool,
    /// Why it did not open the last time.
    wrong: Option<String>,
    /// When it was started, and how often in a row it did not last.
    started: Option<Instant>,
    falls: u32,
}

impl Slot {
    /// How long to wait before starting it. The first start and the first restart are at once,
    /// then the pause doubles, so a broken server does not keep the machine busy.
    fn pause(&self) -> Duration {
        let Some(started) = self.started else {
            return Duration::ZERO;
        };
        let pause = match self.falls {
            0 | 1 => Duration::ZERO,
            n => LONGEST_PAUSE.min(Duration::from_secs(1 << (n - 2).min(6))),
        };
        pause.saturating_sub(started.elapsed())
    }
}

#[derive(Default)]
struct Place {
    slot: Mutex<Slot>,
    changed: Condvar,
}

/// The open connections, one for each server. They are shared by all actions.
#[derive(Default)]
pub struct Servers {
    places: Mutex<BTreeMap<String, Arc<Place>>>,
    /// What `config.yaml` says, for all code that runs outside a turn.
    pub(super) settings: Arc<Settings>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Servers {
    pub fn new(settings: Arc<Settings>) -> Servers {
        Servers {
            settings,
            ..Servers::default()
        }
    }

    /// Opens all servers of the program in the background, so that the first use is quick.
    pub fn open(&self, program: &Arc<Program>) {
        for def in &program.outside.servers {
            let place = self.place(def);
            let slot = lock(&place.slot);
            if !slot.opening && slot.link.is_none() {
                start(&place, slot, program, &self.settings, def);
            }
        }
    }

    /// The tools of a server, for the AI.
    pub fn tools(
        &self,
        program: &Arc<Program>,
        server: &str,
        within: Duration,
    ) -> Result<Vec<Tool>, String> {
        let end = Instant::now() + within;
        let ask = |link: &Link| link.tools(end.saturating_duration_since(Instant::now()));
        let link = self.link(program, server, end)?;
        let mut tools = ask(&link);
        if tools.is_err() && link.forgot_us() {
            tools = ask(&self.link(program, server, end)?);
        }
        tools.map_err(|why| Cleaner::new(&program.outside.secrets).text(why))
    }

    pub(super) fn call(
        &self,
        program: &Arc<Program>,
        server: &str,
        tool: &str,
        args: Vec<(String, Value)>,
        left: Duration,
    ) -> Reply {
        let end = Instant::now() + left;
        let link = match self.link(program, server, end) {
            Ok(link) => link,
            Err(why) => return Reply::Failed(why),
        };
        // An input left out by the writer is not sent, and neither is `None`.
        let args: serde_json::Map<String, Json> = args
            .into_iter()
            .filter(|(_, v)| *v != Value::none())
            .map(|(n, v)| (n, json_value::write(&v, true)))
            .collect();
        let params = json!({ "name": tool, "arguments": args });
        let ask = |link: &Link| {
            let left = end.saturating_duration_since(Instant::now());
            link.ask("tools/call", params.clone(), left)
        };
        let mut said = ask(&link);
        // Once only: a server that forgets every session would never be done.
        if matches!(said, Err(Gone::Never(_))) && link.forgot_us() {
            said = match self.link(program, server, end) {
                Ok(link) => ask(&link),
                Err(why) => return Reply::Failed(why),
            };
        }
        match said {
            Ok(Said::Result(r)) => result(server, r),
            Ok(Said::Error { message, .. }) => Reply::Failed(format!("{server}: {message}")),
            Err(Gone::Never(why)) => Reply::Failed(format!("{server}: {why}")),
            Err(Gone::Lost(why)) => Reply::Lost(format!("{server}: {why}")),
        }
    }

    fn place(&self, def: &ServerDef) -> Arc<Place> {
        // A changed program may give the same name to another server.
        let id = serde_json::to_string(def).unwrap_or_default();
        lock(&self.places).entry(id).or_default().clone()
    }

    /// The connection, opened again if the server has died.
    fn link(&self, program: &Arc<Program>, server: &str, end: Instant) -> Result<Link, String> {
        let defs = &program.outside.servers;
        let Some(def) = defs.iter().find(|d| d.name == server) else {
            return Err(format!("There is no MCP server called `{server}`"));
        };
        let place = self.place(def);
        let mut slot = lock(&place.slot);
        let mut asked = slot.opening;
        loop {
            match &slot.link {
                Some(link) if link.is_open() => return Ok(link.clone()),
                _ => slot.link = None,
            }
            if !slot.opening {
                if asked {
                    let why = slot.wrong.clone().unwrap_or_else(|| "it has ended".into());
                    return Err(format!("The MCP server `{server}` did not start: {why}"));
                }
                let pause = slot.pause();
                if !pause.is_zero() {
                    if pause > end.saturating_duration_since(Instant::now()) {
                        let why = slot.wrong.as_deref().unwrap_or("it has ended");
                        return Err(format!(
                            "The MCP server `{server}` keeps ending, and is started again in {} seconds: {why}",
                            pause.as_secs() + 1
                        ));
                    }
                    slot = wait(&place, slot, pause);
                    asked = slot.opening;
                    continue;
                }
                start(&place, slot, program, &self.settings, def);
                asked = true;
                slot = lock(&place.slot);
                continue;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("The MCP server `{server}` has not started yet"));
            }
            slot = wait(&place, slot, left);
        }
    }
}

fn wait<'a>(place: &'a Place, slot: MutexGuard<'a, Slot>, time: Duration) -> MutexGuard<'a, Slot> {
    let woken = place.changed.wait_timeout(slot, time);
    woken.unwrap_or_else(PoisonError::into_inner).0
}

/// Opening has its own thread and time, so an action that gives up does not end it.
fn start(
    place: &Arc<Place>,
    mut slot: MutexGuard<'_, Slot>,
    program: &Arc<Program>,
    settings: &Arc<Settings>,
    def: &ServerDef,
) {
    let lasted = slot.started.is_some_and(|s| s.elapsed() > LONGEST_PAUSE);
    slot.falls = match slot.started {
        None => 0,
        Some(_) if lasted => 1,
        Some(_) => slot.falls + 1,
    };
    slot.started = Some(Instant::now());
    slot.opening = true;
    slot.wrong = None;
    let (place, program, def) = (place.clone(), program.clone(), def.clone());
    let settings = settings.clone();
    std::thread::spawn(move || {
        let clean = Cleaner::new(&program.outside.secrets);
        let opened = open(&program, &settings, &def).map_err(|why| clean.text(why));
        let mut slot = lock(&place.slot);
        slot.opening = false;
        match opened {
            Ok(link) => slot.link = Some(link),
            Err(why) => slot.wrong = Some(why),
        }
        drop(slot);
        place.changed.notify_all();
    });
}

fn open(program: &Arc<Program>, settings: &Arc<Settings>, def: &ServerDef) -> Result<Link, String> {
    let given = |code: &Option<Code>| match code {
        Some(code) => evaluate(
            program,
            &Arc::new(Servers::new(settings.clone())),
            code,
            Given::default(),
            Duration::from_secs(1),
        )
        .map(|(v, _)| v),
        None => Ok(Value::Record(Vec::new())),
    };
    let end = Instant::now() + OPEN_WITHIN;
    if def.is_url() {
        let headers = super::http::headers(given(&def.headers)?)?;
        return web::Site::open(&def.place, headers, &settings.trust, end)
            .map(|s| Link::Site(Arc::new(s)));
    }
    let Value::Record(env) = given(&def.env)? else {
        return Err("`env` needs names and values".into());
    };
    let env: Vec<(String, String)> = env
        .into_iter()
        .map(|(n, v)| (n, super::plain(&v)))
        .collect();
    stdio::Process::open(&def.place, &private(program), &env, end)
        .map(|p| Link::Process(Arc::new(p)))
}

/// A result has texts for people and AIs, and may have a value for programs.
fn result(server: &str, r: Json) -> Reply {
    if r.get("resultType").and_then(Json::as_str) == Some("input_required") {
        return Reply::Failed(format!(
            "{server}: the tool asks the user for more, which is not supported"
        ));
    }
    let parts = r.get("content").and_then(Json::as_array);
    let texts: Vec<&str> = parts
        .into_iter()
        .flatten()
        .filter_map(|p| p.get("text").and_then(Json::as_str))
        .collect();
    let text = texts.join("\n");
    if r.get("isError") == Some(&Json::Bool(true)) {
        return Reply::Failed(format!("{server}: {text}"));
    }
    let value = match r.get("structuredContent") {
        Some(j) if json_value::fits(j) => j.clone(),
        // Many servers write JSON into the text instead.
        _ => json_value::read(text.as_bytes()).unwrap_or(Json::Null),
    };
    // The AI reads only the text.
    let text = match text.is_empty() && !value.is_null() {
        true => value.to_string(),
        false => text,
    };
    Reply::Done(Value::Record(vec![
        ("text".into(), Value::Text(text)),
        ("json".into(), Value::Json(value)),
    ]))
}
