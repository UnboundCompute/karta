//! Reads one request, with limits on its size and time.

use std::io;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use super::answer::{Answer, refuse};

const MAX_HEAD: usize = 16 << 10;
const MAX_HEADERS: usize = 64;
pub(super) const MAX_BODY: usize = 64 << 10;

pub(super) struct Request {
    pub(super) method: String,
    pub(super) path: String,
    query: String,
    pub(super) headers: Vec<(String, String)>,
    pub(super) body: Vec<u8>,
}

impl Request {
    /// The one value of a header. `Err` if it is there more than once, because then others may
    /// have read another one.
    pub(super) fn header(&self, name: &str) -> Result<Option<&str>, Answer> {
        let mut found = self.headers.iter().filter(|(n, _)| n == name);
        match (found.next(), found.next()) {
            (_, Some(_)) => Err(refuse(400, format!("{name} is there twice"))),
            (first, None) => Ok(first.map(|(_, v)| v.as_str())),
        }
    }

    pub(super) fn query(&self, name: &str) -> Option<&str> {
        let mut pairs = self.query.split('&').filter_map(|p| p.split_once('='));
        pairs.find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    pub(super) fn number(&self, name: &str) -> Option<i64> {
        self.query(name)?.parse().ok()
    }
}

/// A connection with a time by which everything must be done, however small the pieces are.
pub(super) struct Timed(pub(super) TcpStream, pub(super) Instant);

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

pub(super) fn read_request(
    stream: &mut Timed,
    max_body: impl Fn(&Request) -> usize,
) -> io::Result<Result<Request, Answer>> {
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
    if length > max_body(&request) {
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
