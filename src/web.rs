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

use crate::adapters::lock;
use crate::store::{self, EngineError};
use crate::webchat::{No, WebChat};
use rusqlite::Connection;
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PAGE: &str = include_str!("web/index.html");
const STYLE: &str = include_str!("web/app.css");
const SCRIPT: &str = include_str!("web/app.js");
const ICON: &str = include_str!("web/icon.svg");

const MAX_HEAD: usize = 16 << 10;
const MAX_HEADERS: usize = 64;
const MAX_BODY: usize = 64 << 10;
const MAX_CONNECTIONS: usize = 64;
/// For reading a whole request, and again for writing the whole answer.
const WITHIN: Duration = Duration::from_secs(5);
const REPORTS: i64 = 50;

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

/// What the page shows about the program.
pub struct About {
    /// The name of the file, without its folder.
    pub file: String,
    /// The name of each model in the program, and at its service.
    pub models: Vec<(String, String)>,
}

pub struct Site {
    chat: Arc<WebChat>,
    /// The file of the engine, only to read. So looking never holds up the engine.
    engine: Mutex<Connection>,
    about: About,
    token: String,
    /// The values of `Host` that mean this server.
    hosts: Vec<String>,
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct Answer {
    status: u16,
    kind: &'static str,
    body: String,
}

fn refuse(status: u16, why: impl Into<String>) -> Answer {
    Answer {
        status,
        kind: "application/json",
        body: json!({ "error": why.into() }).to_string(),
    }
}

fn data(body: &Json) -> Answer {
    Answer {
        status: 200,
        kind: "application/json",
        body: body.to_string(),
    }
}

impl From<No> for Answer {
    fn from(no: No) -> Answer {
        match no {
            No::Wrong(why) => refuse(400, why),
            No::Clash(why) => refuse(409, why),
            No::Broken(e) => e.into(),
        }
    }
}

impl From<EngineError> for Answer {
    fn from(e: EngineError) -> Answer {
        refuse(500, e.to_string())
    }
}

impl Request {
    /// The one value of a header. `Err` if it is there more than once, because then others may
    /// have read another one.
    fn header(&self, name: &str) -> Result<Option<&str>, Answer> {
        let mut found = self.headers.iter().filter(|(n, _)| n == name);
        match (found.next(), found.next()) {
            (_, Some(_)) => Err(refuse(400, format!("{name} is there twice"))),
            (first, None) => Ok(first.map(|(_, v)| v.as_str())),
        }
    }

    fn query(&self, name: &str) -> Option<&str> {
        let mut pairs = self.query.split('&').filter_map(|p| p.split_once('='));
        pairs.find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    fn number(&self, name: &str) -> Option<i64> {
        self.query(name)?.parse().ok()
    }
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
) -> Result<String, String> {
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let mut random = [0; 32];
    aws_lc_rs::rand::fill(&mut random).map_err(|_| "There are no random numbers to be had")?;
    let mut hosts = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    if port == 80 {
        hosts.extend(["127.0.0.1".into(), "localhost".into()]);
    }
    let site = Arc::new(Site {
        chat,
        engine: Mutex::new(store::read_only(engine_file).map_err(|e| e.to_string())?),
        about,
        token: hex(&random),
        hosts,
    });
    std::thread::Builder::new()
        .name("karta page".into())
        .spawn(move || accept(&listener, &site))
        .map_err(|e| e.to_string())?;
    Ok(format!("http://127.0.0.1:{port}/"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// When all places are taken, the connection that has been open longest is closed. A normal
/// request takes a moment, so that one is slow or broken, and nobody has to wait for it.
fn accept(listener: &TcpListener, site: &Arc<Site>) {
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
            if open.len() >= MAX_CONNECTIONS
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

/// A connection with a time by which everything must be done, however small the pieces are.
struct Timed(TcpStream, Instant);

impl Timed {
    fn left(&self) -> io::Result<Duration> {
        let left = self.1.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(left)
    }
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.left()?))?;
        self.0.read(buf)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some(self.left()?))?;
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn talk(stream: TcpStream, site: &Site) -> io::Result<()> {
    let mut stream = Timed(stream, Instant::now() + WITHIN);
    let answer = match read_request(&mut stream)? {
        Ok(request) => site.answer(&request).unwrap_or_else(|no| no),
        Err(no) => no,
    };
    stream.1 = Instant::now() + WITHIN;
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

fn read_request(stream: &mut Timed) -> io::Result<Result<Request, Answer>> {
    let mut bytes = Vec::new();
    let mut piece = [0; 4096];
    let (mut request, length, start) = loop {
        let n = match stream.read(&mut piece) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => n,
            Err(e) if is_late(&e) => return Ok(Err(refuse(408, "The request took too long"))),
            Err(e) => return Err(e),
        };
        bytes.extend_from_slice(&piece[..n]);
        match read_head(&bytes) {
            Ok(Some((_, _, start))) if start > MAX_HEAD => {}
            Ok(Some(found)) => break found,
            Ok(None) => {}
            Err(no) => return Ok(Err(no)),
        }
        if bytes.len() > MAX_HEAD {
            return Ok(Err(refuse(431, "The headers are too long")));
        }
    };
    if length > MAX_BODY {
        return Ok(Err(refuse(413, "The request is too long")));
    }
    let mut body = bytes.split_off(start);
    while body.len() < length {
        match stream.read(&mut piece) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => body.extend_from_slice(&piece[..n]),
            Err(e) if is_late(&e) => return Ok(Err(refuse(408, "The request took too long"))),
            Err(e) => return Err(e),
        }
    }
    body.truncate(length);
    request.body = body;
    Ok(Ok(request))
}

fn is_late(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

/// The request without its body, the length of the body, and where it starts. `None` if the
/// headers are not complete yet.
fn read_head(bytes: &[u8]) -> Result<Option<(Request, usize, usize)>, Answer> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut head = httparse::Request::new(&mut headers);
    let start = match head.parse(bytes) {
        Ok(httparse::Status::Complete(n)) => n,
        Ok(httparse::Status::Partial) => return Ok(None),
        Err(httparse::Error::TooManyHeaders) => return Err(refuse(431, "Too many headers")),
        Err(_) => return Err(refuse(400, "This is not HTTP")),
    };
    let target = head.path.unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let request = Request {
        method: head.method.unwrap_or_default().into(),
        path: path.into(),
        query: query.into(),
        headers: head
            .headers
            .iter()
            .map(|h| {
                let value = String::from_utf8_lossy(h.value).trim().to_string();
                (h.name.to_ascii_lowercase(), value)
            })
            .collect(),
        body: Vec::new(),
    };
    if request.header("transfer-encoding")?.is_some() {
        return Err(refuse(411, "The length of the request is missing"));
    }
    let length = match request.header("content-length")? {
        None => 0,
        // `parse` alone would take a plus sign too.
        Some(n) if n.bytes().all(|b| b.is_ascii_digit()) => n.parse().unwrap_or(usize::MAX),
        Some(_) => return Err(refuse(400, "The length of the request is wrong")),
    };
    Ok(Some((request, length, start)))
}

impl Site {
    fn answer(&self, r: &Request) -> Result<Answer, Answer> {
        let host = r.header("host")?.unwrap_or_default().to_ascii_lowercase();
        if !self.hosts.contains(&host) {
            return Err(refuse(403, "Wrong host"));
        }
        let origin = r.header("origin")?;
        if origin.is_some_and(|o| o != format!("http://{host}"))
            || (r.method != "GET" && origin.is_none())
        {
            return Err(refuse(403, "Wrong origin"));
        }
        let is_get = r.method == "GET";
        if !r.path.starts_with("/api/") {
            let (kind, body) = match r.path.as_str() {
                "/" => ("text/html", PAGE.replace("{{token}}", &self.token)),
                "/app.css" => ("text/css", STYLE.into()),
                "/app.js" => ("text/javascript", SCRIPT.into()),
                "/icon.svg" => ("image/svg+xml", ICON.into()),
                _ => return Err(refuse(404, "There is nothing here")),
            };
            if !is_get {
                return Err(refuse(405, "This can only be read"));
            }
            return Ok(Answer {
                status: 200,
                kind,
                body,
            });
        }
        let token = r.header("x-karta-token")?.unwrap_or_default();
        // Takes the same time wherever the first difference is.
        if aws_lc_rs::constant_time::verify_slices_are_equal(
            token.as_bytes(),
            self.token.as_bytes(),
        )
        .is_err()
        {
            return Err(refuse(403, "Wrong token"));
        }
        match (is_get, r.path.as_str()) {
            (true, "/api/state") => self.state(r),
            (true, "/api/messages") => {
                let person = r.number("person").ok_or_else(|| refuse(400, "Whose?"))?;
                let before = r.number("before").unwrap_or(i64::MAX);
                Ok(data(&json!(self.chat.before(person, before)?)))
            }
            (false, "/api/send" | "/api/people" | "/api/seen") if r.method == "POST" => {
                self.change(r)
            }
            (_, "/api/state" | "/api/messages" | "/api/send" | "/api/people" | "/api/seen") => {
                Err(refuse(405, "Wrong method"))
            }
            _ => Err(refuse(404, "There is nothing here")),
        }
    }

    fn change(&self, r: &Request) -> Result<Answer, Answer> {
        if r.header("content-type")? != Some("application/json") {
            return Err(refuse(415, "This must be JSON"));
        }
        if self.chat.is_closed() {
            return Err(refuse(503, "karta is stopping"));
        }
        let body: Json =
            serde_json::from_slice(&r.body).map_err(|_| refuse(400, "This is not JSON"))?;
        let wrong = || refuse(400, "Something is missing in the request");
        let text = |name: &str| body[name].as_str().ok_or_else(wrong);
        let number = |name: &str| body[name].as_i64().ok_or_else(wrong);
        let result = match r.path.as_str() {
            "/api/send" => {
                let seq = self
                    .chat
                    .accept(number("person")?, text("client")?, text("text")?)?;
                json!({ "seq": seq })
            }
            "/api/people" => json!({ "id": self.chat.add_person(text("name")?)? }),
            _ => {
                self.chat.seen(number("person")?, number("upto")?)?;
                json!({})
            }
        };
        Ok(data(&result))
    }

    /// What the page asks for again and again. `rev` is a fingerprint of everything but the
    /// messages, which is left out if the page has it. Of the open chat only messages after
    /// the last one it has are sent. Asking is simpler than keeping a stream open for each
    /// page, and after a lost connection or a restart the next answer is right by itself.
    fn state(&self, r: &Request) -> Result<Answer, Answer> {
        let thinking = self.thinking()?;
        let people: Vec<Json> = self
            .chat
            .people()?
            .iter()
            .map(|p| {
                let mut person = json!(p);
                person["thinking"] = thinking.contains(&p.name).into();
                person
            })
            .collect();
        let models: Vec<Json> = self
            .about
            .models
            .iter()
            .map(|(name, model)| json!({ "name": name, "model": model }))
            .collect();
        let mut state = json!({
            "file": self.about.file,
            "models": models,
            "people": people,
            "reports": self.reports()?,
        });
        let rev = hex(&Sha256::digest(state.to_string())[..8]);
        if r.query("rev") == Some(&rev) {
            state = json!({});
        }
        state["rev"] = rev.into();
        if let (Some(person), Some(after)) = (r.number("person"), r.number("after")) {
            state["new"] = json!(self.chat.after(person, after)?);
        }
        Ok(data(&state))
    }

    /// Who waits for an AI call: the sender of the event that led to it.
    fn thinking(&self) -> Result<Vec<String>, EngineError> {
        let conn = lock(&self.engine);
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT COALESCE(e.sender, a.starter) FROM thinks t
             JOIN work w ON w.id = t.work JOIN agents a ON a.id = w.agent
             LEFT JOIN events e ON e.seq = w.event WHERE t.state = 'asked'",
        )?;
        let names = stmt.query_map([], |r| r.get(0))?;
        Ok(names.collect::<Result<_, _>>()?)
    }

    /// The newest reports, and everything else that explains why no answer came. `note` marks
    /// what the program dealt with itself or what is normal, such as an interrupted answer.
    fn reports(&self) -> Result<Vec<Json>, EngineError> {
        let mut all: Vec<(i64, Json)> = Vec::new();
        {
            let conn = lock(&self.engine);
            // A message that no agent wants is only a log line for the engine, but for
            // somebody who waits for an answer it is the answer.
            let mut stmt = conn.prepare_cached(
                "SELECT id, at, agent, substr(text, 1, 600),
                        log AND text NOT LIKE 'Nothing took the event %'
                 FROM reports ORDER BY id DESC LIMIT ?1",
            )?;
            let mut rows = stmt.query([REPORTS])?;
            while let Some(r) = rows.next()? {
                let (id, at): (i64, i64) = (r.get(0)?, r.get(1)?);
                let (agent, text): (String, String) = (r.get(2)?, r.get(3)?);
                let note: bool = r.get(4)?;
                all.push((at, json!({ "id": format!("r{id}"), "at": at, "agent": agent, "text": text, "note": note })));
            }
            let mut stmt = conn.prepare_cached(
                "SELECT seq, at, id, sender FROM events WHERE stage = 'held'
                 ORDER BY seq DESC LIMIT ?1",
            )?;
            let mut rows = stmt.query([REPORTS])?;
            while let Some(r) = rows.next()? {
                let (seq, at): (i64, i64) = (r.get(0)?, r.get(1)?);
                let (id, sender): (String, String) = (r.get(2)?, r.get(3)?);
                let text = format!("No agent has taken {id} from {sender} yet");
                all.push((at, json!({ "id": format!("h{seq}"), "at": at, "agent": "", "text": text, "note": false })));
            }
        }
        for (_, report) in &mut all {
            let text = self.chat.explain(report["text"].as_str().unwrap_or(""))?;
            report["text"] = text.into();
        }
        all.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        Ok(all.into_iter().map(|(_, report)| report).collect())
    }
}
