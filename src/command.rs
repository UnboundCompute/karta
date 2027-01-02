//! How a command such as `karta pause` reaches the program that owns the database.
//!
//! A file has one owner, and only that one writes to it. So each `karta run` listens on a free
//! port of 127.0.0.1, which nothing from another machine can reach. The port and a random key,
//! new for each run, are saved in the database together with the number of the new owner. So
//! whoever may read the file may also give commands, and nobody else, and a command never
//! sees a new owner with the port of the old one.
//!
//! The program speaks first, so the key is never told to a stranger that got the port later.
//! Then each side sends one line of JSON. If nobody answers as karta, no program runs on the
//! file, and the command writes to it by itself. That only works as long as the owner is still
//! the same. If a program has started in between, the command asks that one.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

pub use crate::engine::{Ask, Did};
use crate::engine::{Door, by_hand};
use crate::store::{self, EngineError};
use crate::work::Change;

const HELLO: &str = "karta takes commands";
/// The longest line that either side reads.
const MAX: u64 = 64 << 10;
/// The thread that listens does nothing else, so it is fast.
const GREET: Duration = Duration::from_secs(5);
/// The engine may be in the middle of long code, or wait for another database.
const DO: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
struct Line {
    key: String,
    /// pause, resume, retry, cancel or answer
    what: String,
    /// The number of the flow or the question.
    id: i64,
    #[serde(default)]
    text: String,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Done,
    No(String),
    /// The engine has stopped, or it runs on another file. Nothing was done.
    NotHere,
}

pub fn change_of(what: &str) -> Option<Change> {
    Some(match what {
        "pause" => Change::Pause,
        "resume" => Change::Resume,
        "retry" => Change::Retry,
        "cancel" => Change::Cancel,
        _ => return None,
    })
}

fn word(change: &Change) -> &'static str {
    match change {
        Change::Pause => "pause",
        Change::Resume => "resume",
        Change::Retry => "retry",
        Change::Cancel => "cancel",
    }
}

/// The port of a program that is about to start.
pub struct Listener {
    socket: TcpListener,
    key: String,
}

impl Listener {
    pub fn open() -> Result<Listener, String> {
        let fail = |e| format!("Cannot open a local port for commands: {e}");
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(fail)?;
        let mut random = [0; 32];
        aws_lc_rs::rand::fill(&mut random).map_err(|_| "There are no random numbers to be had")?;
        let key = random.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Listener { socket, key })
    }

    /// What is saved in the database for those who look for it.
    pub fn place(&self) -> Result<String, String> {
        let address = self.socket.local_addr().map_err(|e| e.to_string())?;
        Ok(format!("{} {}", address.port(), self.key))
    }

    /// Takes commands until the process ends.
    pub fn serve(self, door: Door) -> Result<(), String> {
        std::thread::Builder::new()
            .name("karta commands".into())
            .spawn(move || {
                loop {
                    match self.socket.accept() {
                        // One after another. Whoever gives up only waits for the next time.
                        Ok((stream, _)) => drop(self.talk(stream, &door)),
                        Err(_) => std::thread::sleep(Duration::from_millis(50)),
                    }
                }
            })
            .map(drop)
            .map_err(|e| e.to_string())
    }

    fn talk(&self, mut stream: TcpStream, door: &Door) -> std::io::Result<()> {
        stream.set_read_timeout(Some(GREET))?;
        stream.set_write_timeout(Some(GREET))?;
        writeln!(stream, "{HELLO}")?;
        let Ok(line) = serde_json::from_str::<Line>(&read_line(&stream)?) else {
            return Ok(());
        };
        let reply = if line.key != self.key {
            Reply::NotHere
        } else {
            let done = match change_of(&line.what) {
                Some(change) => door.change_flow(line.id, change),
                None if line.what == "answer" => door.answer(line.id, &line.text),
                None => Ok(Err("This karta does not know that command".into())),
            };
            match done {
                Ok(Ok(())) => Reply::Done,
                Ok(Err(why)) => Reply::No(why),
                Err(_) => Reply::NotHere,
            }
        };
        writeln!(stream, "{}", store::json(&reply))
    }
}

fn read_line(stream: &TcpStream) -> std::io::Result<String> {
    let mut line = String::new();
    BufReader::new(stream.take(MAX)).read_line(&mut line)?;
    Ok(line)
}

/// The number of the owner, and where its program listens.
fn owner(conn: &Connection) -> Result<(i64, Option<String>), EngineError> {
    // In one look, so that both are from the same owner.
    let tx = conn.unchecked_transaction()?;
    let owner = store::meta(&tx, "owner")?.unwrap_or(0);
    let place = tx
        .query_row(
            "SELECT value FROM karta_meta WHERE name = 'commands'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok((owner, place))
}

/// Does it in the program that runs on this file, or in the file if none does.
pub fn give(db: &Path, ask: &Ask) -> Result<Did, String> {
    let fail = |e: EngineError| format!("Cannot use {}: {e}", db.display());
    let conn = store::read_only(db).map_err(fail)?;
    for _ in 0..5 {
        let (owner, place) = owner(&conn).map_err(fail)?;
        if let Some(reply) = place.and_then(|p| tell(&p, ask).transpose()) {
            return reply.map(|()| Did::Now);
        }
        match by_hand(db, owner, ask) {
            // A program has just started.
            Err(EngineError::NotOwner) => {}
            done => return done.map_err(fail)?,
        }
    }
    Err("Programs start on this file again and again. Nothing was done".into())
}

/// Nothing if no program of this file listens there.
fn tell(place: &str, ask: &Ask) -> Result<Option<()>, String> {
    let Some((port, key)) = place.split_once(' ') else {
        return Ok(None);
    };
    let Ok(port) = port.parse::<u16>() else {
        return Ok(None);
    };
    let (what, id, text) = match ask {
        Ask::Flow(id, change) => (word(change), *id, ""),
        Ask::Answer(id, text) => ("answer", *id, text.as_str()),
    };
    let line = store::json(&Line {
        key: key.into(),
        what: what.into(),
        id,
        text: text.into(),
    });
    if line.len() as u64 >= MAX {
        return Err("This text is too long for a command".into());
    }
    let Ok(mut stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) else {
        return Ok(None);
    };
    let timed = stream.set_read_timeout(Some(GREET));
    timed
        .and_then(|()| stream.set_write_timeout(Some(GREET)))
        .map_err(|e| e.to_string())?;
    match read_line(&stream) {
        Ok(hello) if hello.trim_end() == HELLO => {}
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            return Err(format!(
                "Something listens on port {port}, where the program of this file was last, but it does not answer. If the program still runs, try again in a moment. If not, start it and try again"
            ));
        }
        _ => return Ok(None),
    }
    let unknown = |_| {
        "The program did not say if this was done. Look with `karta flows`, and try again if needed"
            .to_string()
    };
    stream.set_read_timeout(Some(DO)).map_err(unknown)?;
    writeln!(stream, "{line}").map_err(unknown)?;
    let reply = read_line(&stream).map_err(unknown)?;
    match serde_json::from_str(&reply) {
        Ok(Reply::Done) => Ok(Some(())),
        Ok(Reply::No(why)) => Err(why),
        Ok(Reply::NotHere) => Ok(None),
        Err(_) => Err(unknown(ErrorKind::Other.into())),
    }
}
