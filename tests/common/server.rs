//! An AI service on this machine that answers as a test tells it to.

use serde_json::{Value as Json, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone)]
pub enum Reply {
    /// Status, more header lines, and the body.
    Say(u16, String, String),
    /// Exactly these bytes.
    Raw(Vec<u8>),
    /// Reads the request and says nothing until the other side leaves.
    Hang,
    /// Reads the request and ends the connection.
    Close,
    /// Says `{}` after so many milliseconds.
    Late(u64),
}

#[derive(Clone)]
pub struct Request {
    pub path: String,
    /// All header lines, in small letters up to the colon.
    pub headers: Vec<String>,
    pub body: Json,
    pub at: Instant,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut found = self.headers.iter().filter_map(|h| h.split_once(": "));
        found.find(|(n, _)| *n == name).map(|(_, v)| v)
    }
}

pub struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<Request>>>,
}

/// A good answer as the chat completions give it.
pub fn chat(text: &str) -> Reply {
    say(
        200,
        json!({
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": text },
                "finish_reason": "stop",
            }],
            "usage": { "prompt_tokens": 12, "completion_tokens": 5, "total_tokens": 17 },
        }),
    )
}

pub fn say(status: u16, body: Json) -> Reply {
    Reply::Say(status, String::new(), body.to_string())
}

impl Server {
    /// Gives these replies in turn, and the last one again and again.
    pub fn start(replies: impl IntoIterator<Item = Reply>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests: Arc<Mutex<Vec<Request>>> = Arc::default();
        let replies: VecDeque<Reply> = replies.into_iter().collect();
        let plan = Arc::new(Mutex::new(replies));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (seen, plan) = (seen.clone(), plan.clone());
                std::thread::spawn(move || serve(stream.unwrap(), &seen, &plan));
            }
        });
        Server { port, requests }
    }
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
    pub fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

fn serve(stream: TcpStream, seen: &Mutex<Vec<Request>>, plan: &Mutex<VecDeque<Reply>>) {
    let mut input = BufReader::new(stream.try_clone().unwrap());
    let mut stream = stream;
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        lines.push(line.to_string());
    }
    let first = lines.remove(0);
    let headers: Vec<String> = lines
        .iter()
        .filter_map(|l| l.split_once(": "))
        .map(|(n, v)| format!("{}: {v}", n.to_lowercase()))
        .collect();
    let mut request = Request {
        path: first,
        headers,
        body: Json::Null,
        at: Instant::now(),
    };
    let length = request.header("content-length");
    let length = length.map_or(0, |l| l.parse().unwrap());
    let mut body = vec![0; length];
    input.read_exact(&mut body).unwrap();
    request.body = serde_json::from_slice(&body).unwrap_or_default();
    let reply = {
        // Both at once, so that replies and requests stay in the same order.
        let mut seen = seen.lock().unwrap();
        seen.push(request);
        let mut plan = plan.lock().unwrap();
        if plan.len() > 1 {
            plan.pop_front().unwrap()
        } else {
            plan[0].clone()
        }
    };
    // The other side may have left, so errors do not matter.
    if let Reply::Late(ms) = reply {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let reply = match reply {
        Reply::Late(_) => say(200, json!({})),
        other => other,
    };
    match reply {
        Reply::Say(status, more, body) => {
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{more}\r\n{body}",
                body.len()
            );
        }
        Reply::Raw(bytes) => {
            let _ = stream.write_all(&bytes);
        }
        Reply::Late(_) => {}
        Reply::Hang => {
            let _ = input.read(&mut [0]);
        }
        Reply::Close => {}
    }
}
