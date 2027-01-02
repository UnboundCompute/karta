//! The local chat page: a small HTTP server, and what the page may ask of it.
//!
//! Who may use it. The server listens on 127.0.0.1 only, so nothing from another machine gets
//! in. What is left are other websites open in the same browser, which can make the browser
//! send requests here. Four checks stand against them:
//!
//! - `Host` must be this address. A site that points its own name at 127.0.0.1, to count as the
//!   same origin, still sends its own name.
//! - `Origin`, when there is one, must be this page. Every request that changes something must
//!   have it. Browsers add it, and no script can change it.
//! - Everything below `/api/` needs a token that is random and new for each run, in a header of
//!   its own. A browser asks for permission before it lets another site send such a header, and
//!   this server never gives it.
//! - No answer allows another origin to read it, be it as data, as a script or in a frame.
//!
//! The token stands in the page itself, which the first check keeps from other sites. So the
//! page can fetch the next one by itself when karta starts again. The price is that another
//! program on this machine can fetch it too. This is a tool for testing on one's own machine,
//! and it does not guard against other programs or users there.
//!
//! The server is written here because the small ready-made ones have no limit for the time a
//! request may take or for the number of connections. Each connection carries one request and
//! is then closed, which leaves little to get wrong. `httparse` reads the first lines.

mod answer;
mod flows;
mod hook;
mod request;
mod signature;

use std::collections::BTreeMap;
use std::io;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::Connection;

use crate::adapters::lock;
use crate::engine::Door;
use crate::settings::Settings;
use crate::store;
use crate::webchat::WebChat;
use answer::{Answer, refuse};
pub use hook::Hooks;
use request::{MAX_BODY, Request, Timed, read_request};

const SAFETY: &str = "Content-Security-Policy: default-src 'none'; script-src 'self'; \
style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; \
frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types 'none'\r\n\
X-Content-Type-Options: nosniff\r\n\
X-Frame-Options: DENY\r\n\
Referrer-Policy: no-referrer\r\n\
Cross-Origin-Resource-Policy: same-origin\r\n\
Cross-Origin-Opener-Policy: same-origin\r\n\
Cache-Control: no-store\r\n\
Connection: close\r\n";

/// Is this a path of the page itself?
pub fn is_taken(path: &str) -> bool {
    path.starts_with("/api/")
        || ["/app.css", "/app.js", "/flows.js", "/files.js", "/icon.svg"].contains(&path)
}

/// What the page shows about the program.
pub struct About {
    /// The name of the file, without its folder.
    pub file: String,
    /// The name of each model in the program, and at its service.
    pub models: Vec<(String, String)>,
    pub settings: Arc<Settings>,
}

pub struct Site {
    chat: Arc<WebChat>,
    /// The file of the engine, only to read. So looking never holds up the engine.
    engine: Mutex<Connection>,
    about: About,
    /// For what somebody does to a flow.
    door: Door,
    token: String,
    /// The values of `Host` that mean this server.
    hosts: Vec<String>,
}

/// Takes the port. This comes before anything else, so a taken port changes nothing.
pub fn listen(port: u16) -> Result<TcpListener, String> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|e| {
        if e.kind() == io::ErrorKind::AddrInUse {
            format!("Port {port} is taken by another program. Choose another one with --port, or --port 0 for any free one")
        } else {
            format!("Cannot use port {port}: {e}")
        }
    })
}

/// Serves the page on threads of its own until the process ends. Gives the address.
pub fn serve(
    listener: TcpListener,
    chat: Arc<WebChat>,
    engine_file: &Path,
    about: About,
    door: Door,
    hooks: Option<Hooks>,
) -> Result<String, String> {
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let mut random = [0; 32];
    aws_lc_rs::rand::fill(&mut random).map_err(|_| "There are no random numbers to be had")?;
    let mut hosts = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    if port == 80 {
        hosts.extend(["127.0.0.1".into(), "localhost".into()]);
    }
    let settings = about.settings.clone();
    let site = Site {
        chat,
        engine: Mutex::new(store::read_only(engine_file).map_err(|e| e.to_string())?),
        about,
        door,
        token: hex(&random),
        hosts,
    };
    let all = Served {
        settings,
        site: Some(site),
        hooks,
    };
    spawn(listener, all)?;
    Ok(format!("http://127.0.0.1:{port}/"))
}

/// Serves only webhooks, without the page.
pub fn serve_hooks(
    listener: TcpListener,
    hooks: Hooks,
    settings: Arc<Settings>,
) -> Result<(), String> {
    let all = Served {
        settings,
        site: None,
        hooks: Some(hooks),
    };
    spawn(listener, all)
}

fn spawn(listener: TcpListener, all: Served) -> Result<(), String> {
    std::thread::Builder::new()
        .name("karta page".into())
        .spawn(move || accept(&listener, &Arc::new(all)))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Everything on one port.
struct Served {
    settings: Arc<Settings>,
    site: Option<Site>,
    hooks: Option<Hooks>,
}

impl Served {
    fn max_body(&self, r: &Request) -> usize {
        match self.hooks.as_ref().and_then(|h| h.find(&r.path)) {
            Some(hook) => Hooks::max_body(hook),
            // Only the page itself may send so much.
            None if r.path == "/api/send" && self.site.as_ref().is_some_and(|s| s.knows(r)) => {
                hook::MAX_FILES
            }
            None => MAX_BODY,
        }
    }

    fn answer(&self, r: &Request) -> Result<Answer, Answer> {
        if let Some(hooks) = &self.hooks
            && let Some(hook) = hooks.find(&r.path)
        {
            return hooks.answer(hook, r);
        }
        match &self.site {
            Some(site) => site.answer(r),
            None => Err(refuse(404, "There is nothing here")),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// When all places are taken, the connection that has been open longest is closed. A normal
/// request takes a moment, so that one is slow or broken, and nobody has to wait for it.
fn accept(listener: &TcpListener, site: &Arc<Served>) {
    let open: Arc<Mutex<BTreeMap<u64, TcpStream>>> = Arc::default();
    for number in 0.. {
        let Ok((stream, _)) = listener.accept() else {
            // For example no more file handles. Some will be free in a moment.
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let Ok(copy) = stream.try_clone() else {
            continue;
        };
        {
            let mut open = lock(&open);
            if open.len() >= site.settings.web_connections
                && let Some((_, oldest)) = open.pop_first()
            {
                let _ = oldest.shutdown(Shutdown::Both);
            }
            open.insert(number, copy);
        }
        let (site, mine) = (site.clone(), open.clone());
        let started = std::thread::Builder::new().spawn(move || {
            // The browser notices a lost answer and asks again, so errors do not matter.
            let _ = talk(stream, &site);
            lock(&mine).remove(&number);
        });
        if started.is_err() {
            lock(&open).remove(&number);
        }
    }
}

fn talk(stream: TcpStream, site: &Served) -> io::Result<()> {
    // For reading a whole request, and again for writing the whole answer.
    let within = site.settings.web_timeout;
    let mut stream = Timed(stream, Instant::now() + within);
    let answer = match read_request(&mut stream, |r| site.max_body(r))? {
        Ok(request) => site.answer(&request).unwrap_or_else(|no| no),
        Err(no) => no,
    };
    stream.1 = Instant::now() + within;
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}; charset=utf-8\r\nContent-Length: {}\r\n{SAFETY}\r\n",
        answer.status,
        if answer.status == 200 { "OK" } else { "No" },
        answer.kind,
        answer.body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(answer.body.as_bytes())?;
    stream.0.shutdown(Shutdown::Write)?;
    // Closing with something unread would throw the answer away on the other side.
    stream.1 = Instant::now() + Duration::from_secs(1);
    io::copy(&mut stream.take(1 << 20), &mut io::sink())?;
    Ok(())
}
