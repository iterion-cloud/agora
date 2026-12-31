//! One request for each connection, read within a time and a size, and its answer.
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{Shutdown, TcpStream},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// The largest head of a request.
///
/// A browser sends the cookies of every port of `127.0.0.1` here too, and what other programs left
/// must not close the page.
pub const HEAD: usize = 256 * 1024;
/// The largest body of a request.
pub const BODY: usize = 256 * 1024;
/// The cookies come in one of them.
pub const HEADERS: usize = 64;
/// How much is read at once.
const PART: usize = 16 * 1024;

/// On every answer. The policy also refuses to turn a text into HTML.
const ALWAYS: &str = "Cache-Control: no-store\r\n\
    Connection: close\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; \
    require-trusted-types-for 'script'; trusted-types 'none'\r\n\
    Cross-Origin-Opener-Policy: same-origin\r\n\
    Cross-Origin-Resource-Policy: same-origin\r\n\
    Referrer-Policy: no-referrer\r\n\
    X-Content-Type-Options: nosniff\r\n";

pub struct Answer {
    status: &'static str,
    kind: &'static str,
    more: Option<(&'static str, u64)>,
    body: Zeroizing<Vec<u8>>,
}
impl Answer {
    pub fn new(status: &'static str, kind: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self { status, kind, more: None, body: Zeroizing::new(body.into()) }
    }
    pub fn bytes(body: impl Into<Vec<u8>>) -> Self {
        Self::new("200 OK", "application/octet-stream", body)
    }
    /// A refusal, or a failure, and why.
    pub fn text(status: &'static str, why: impl Into<Vec<u8>>) -> Self {
        Self::new(status, "text/plain; charset=utf-8", why)
    }
    pub fn with(self, name: &'static str, value: u64) -> Self {
        Self { more: Some((name, value)), ..self }
    }
}

/// Why a request has no result.
pub enum Stop {
    Say(Answer),
    /// Nobody is there to hear an answer.
    Gone,
}
impl From<Answer> for Stop {
    fn from(answer: Answer) -> Self {
        Self::Say(answer)
    }
}
fn malformed(why: &str) -> Answer {
    Answer::text("400 Bad Request", why)
}

pub struct Connection {
    stream: TcpStream,
    patience: Duration,
    until: Instant,
}
impl Connection {
    /// `patience` is how long the whole request may take, then the whole answer.
    pub fn new(stream: TcpStream, patience: Duration) -> Self {
        Self { stream, patience, until: Instant::now() + patience }
    }

    /// Adds what comes next, up to `most` bytes. An answer when it takes too long.
    fn more(&mut self, bytes: &mut Vec<u8>, most: usize) -> Result<(), Stop> {
        let from = bytes.len();
        bytes.resize(from + most, 0);
        let got = loop {
            let left = self.until.saturating_duration_since(Instant::now());
            // A timeout of zero is an error, and means that the time is over.
            let read = self.stream.set_read_timeout(Some(left));
            match read.and_then(|()| self.stream.read(&mut bytes[from..])) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                read => break read,
            }
        };
        bytes.truncate(from + got.as_ref().map_or(0, |n| *n));
        match got {
            Ok(0) => Err(Stop::Gone),
            Ok(_) => Ok(()),
            Err(_) => Err(Answer::text("408 Request Timeout", "too slow").into()),
        }
    }

    /// The head of the request, with its length: the first bytes of the body can follow it.
    pub fn head(&mut self) -> Result<(Zeroizing<Vec<u8>>, usize), Stop> {
        // It never grows, so no copy of a secret stays behind.
        let mut bytes = Zeroizing::new(Vec::with_capacity(HEAD));
        loop {
            // The end is looked for in what is new, and in the three bytes before.
            let from = bytes.len().saturating_sub(3);
            let room = (HEAD - bytes.len()).min(PART);
            match self.more(&mut bytes, room) {
                // A browser opens connections that it does not use: those end without a word.
                Err(_) if bytes.is_empty() => return Err(Stop::Gone),
                more => more?,
            }
            if let Some(at) = bytes[from..].windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok((bytes, from + at + 4));
            }
            if bytes.len() == HEAD {
                let why = "the head is too large";
                return Err(Answer::text("431 Request Header Fields Too Large", why).into());
            }
        }
    }

    /// The body, of which the start came with the head.
    pub fn body(&mut self, start: &[u8], length: usize) -> Result<Zeroizing<Vec<u8>>, Stop> {
        if start.len() > length {
            return Err(malformed("something follows the body").into());
        }
        let mut body = Zeroizing::new(Vec::with_capacity(length));
        body.extend_from_slice(start);
        while body.len() < length {
            let left = (length - body.len()).min(PART);
            self.more(&mut body, left)?;
        }
        Ok(body)
    }

    /// Whether the browser has left, once its request is read: it sends nothing more until then.
    pub fn is_gone(&self) -> bool {
        let brief = self.stream.set_read_timeout(Some(Duration::from_millis(1)));
        let heard = brief.and_then(|()| self.stream.peek(&mut [0]));
        !heard.is_err_and(|e| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
    }

    /// Gives the answer, within its own time.
    pub fn say(mut self, answer: &Answer) -> io::Result<()> {
        let Answer { status, kind, more, body } = answer;
        let more = more.map(|(name, value)| format!("{name}: {value}\r\n")).unwrap_or_default();
        let length = body.len();
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\n\
             {ALWAYS}{more}\r\n"
        );
        let until = Instant::now() + self.patience;
        for mut part in [head.as_bytes(), body] {
            while !part.is_empty() {
                let left = until.saturating_duration_since(Instant::now());
                self.stream.set_write_timeout(Some(left))?;
                match self.stream.write(part) {
                    Ok(n) => part = &part[n..],
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
        }
        self.stream.shutdown(Shutdown::Write)?;
        // Closing on a request that was not read to its end would destroy the answer on its way.
        let mut rest = Zeroizing::new(Vec::with_capacity(PART));
        while self.more(&mut rest, PART).is_ok() {
            rest.clear();
        }
        Ok(())
    }
}

/// A head that was read, and the headers that count in it.
pub struct Head<'a> {
    pub method: &'a str,
    pub target: &'a str,
    headers: Vec<httparse::Header<'a>>,
}
impl<'a> Head<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Answer> {
        let mut headers = vec![httparse::EMPTY_HEADER; HEADERS];
        let mut request = httparse::Request::new(&mut headers);
        let read = request.parse(bytes);
        let (Ok(httparse::Status::Complete(_)), Some(method), Some(target)) =
            (read, request.method, request.path)
        else {
            return Err(malformed("this is not a request"));
        };
        let count = request.headers.len();
        headers.truncate(count);
        Ok(Self { method, target, headers })
    }

    /// This header, which comes once at most.
    pub fn one(&self, name: &str) -> Result<Option<&'a str>, Answer> {
        let mut found = self.headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
        let (first, second) = (found.next(), found.next());
        if second.is_some() {
            return Err(malformed("a header comes twice"));
        }
        let value = first.map(|h| std::str::from_utf8(h.value)).transpose();
        value.map_err(|_| malformed("a header is not text"))
    }

    /// The length that the request announces for its body.
    pub fn length(&self) -> Result<usize, Answer> {
        let length = match (self.one("Transfer-Encoding")?, self.one("Content-Length")?) {
            (None, Some(n)) if n.bytes().all(|b| b.is_ascii_digit()) => n.parse().ok(),
            _ => None,
        };
        match length {
            Some(length) if length <= BODY => Ok(length),
            Some(_) => Err(Answer::text("413 Content Too Large", "the body is too large")),
            None => Err(Answer::text("411 Length Required", "the body has no length")),
        }
    }
}
