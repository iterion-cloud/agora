//! What goes over the socket: one line of JSON each way, then the connection ends.

use agora_contract::ids::{Number, Program, Session};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{
    io::{self, ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

pub const FORMAT: &str = "agora.daemon/0";

/// The most one request weighs. A text of 16 KiB takes 96 KiB when a program
/// writes each of its characters as an escape.
pub(crate) const REQUEST_BYTES: usize = 256 * 1024;

/// The most one answer weighs.
pub(crate) const ANSWER_BYTES: usize = 1024 * 1024;

/// How long one side has to hand a whole line over.
pub(crate) const HAND_OVER: Duration = Duration::from_secs(5);

/// How long the daemon keeps a watch waiting before it says that nothing came.
pub(crate) const WAIT: Duration = Duration::from_secs(20);

/// How long the daemon looks for more, for a watch that has printed something.
pub(crate) const REST: Duration = Duration::from_millis(200);

/// What a program says on the same connection once it has the letter, or once it printed the
/// event. Nothing comes when the call was cancelled, or when the program ended.
pub(crate) const GOT: &str = "got";

/// What a watch asks, beside the names of the six tools.
pub(crate) const NEXT: &str = "next";

/// The only field that every version has.
#[derive(Deserialize)]
pub(crate) struct Version {
    pub format: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ask {
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<Program>,
    /// A tool, or [`NEXT`].
    pub ask: String,
    /// As the agent wrote them: only the daemon judges them.
    pub arguments: Box<RawValue>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Next {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Session>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Number>,
    /// The session that the watch kept there, as the last answer said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<Session>,
    /// The watch ends once nothing more waits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rest: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Reply {
    Done(Box<RawValue>),
    /// A `Refusal` of `agora.harness/0`.
    Refused(Box<RawValue>),
    /// The daemon could not do it. In its own words.
    Failed(String),
    /// It did what was asked, and its answer is longer than a program takes.
    TooLong,
}

fn left(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() { Err(ErrorKind::TimedOut.into()) } else { Ok(left) }
}

pub(crate) fn send(
    mut stream: &UnixStream,
    message: &impl Serialize,
    deadline: Instant,
) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    let mut rest = &line[..];
    while !rest.is_empty() {
        // macOS refuses a time limit once the other end is closed. Nothing waits then.
        _ = stream.set_write_timeout(Some(left(deadline)?));
        match stream.write(rest) {
            Ok(n) => rest = &rest[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Reads one line. The deadline is for all of it: a line that comes one byte at a
/// time does not get more.
pub(crate) fn receive(
    mut stream: &UnixStream,
    limit: usize,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    let (mut line, mut some) = (Vec::new(), [0; 8192]);
    loop {
        // As in `send`.
        _ = stream.set_read_timeout(Some(left(deadline)?));
        let n = match stream.read(&mut some) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let end = some[..n].iter().position(|b| *b == b'\n');
        line.extend_from_slice(&some[..end.unwrap_or(n)]);
        if line.len() > limit {
            return Err(io::Error::new(ErrorKind::InvalidData, "a line that is too long"));
        }
        if end.is_some() {
            return Ok(line);
        }
    }
}
