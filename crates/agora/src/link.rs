//! The side of the programs: one connection for each question.

use crate::{
    peer,
    wire::{self, ANSWER_BYTES, Ask, GOT, HAND_OVER, Reply},
};
use agora_contract::{harness::Refusal, ids::Program, relay::read};
use serde_json::value::RawValue;
use std::{
    env, fmt, io,
    os::unix::net::UnixStream,
    path::PathBuf,
    time::{Duration, Instant},
};

/// Where the daemon listens, for this account. It comes from the home directory
/// alone: a program starts its MCP servers with few of its variables, and
/// `XDG_RUNTIME_DIR` is not among those that Codex hands on.
pub fn socket() -> io::Result<PathBuf> {
    let home = env::home_dir().filter(|home| home.is_absolute());
    let home = home.ok_or_else(|| io::Error::other("this account has no home directory"))?;
    Ok(home.join(".local/state/agora/daemon.sock"))
}

pub struct Link {
    pub path: PathBuf,
    /// The program that runs the agent, as its adapter calls it.
    pub program: Option<Program>,
}

/// The connection that an answer came by.
pub(crate) struct By(UnixStream);

impl By {
    /// The program has the letter. If the daemon does not hear it, the message still waits.
    pub(crate) fn got(&self) {
        _ = wire::send(&self.0, &GOT, Instant::now() + HAND_OVER);
    }

    /// Waits until the daemon has done what it does of it, and closes the connection. The next
    /// question then comes after, and takes no second place.
    pub(crate) fn noted(&self) {
        _ = wire::receive(&self.0, 0, Instant::now() + HAND_OVER);
    }
}

/// The daemon gave no answer that can be used.
#[derive(Debug)]
pub enum Broken {
    /// It never had the whole question: nothing was done.
    Unreachable(io::Error),
    /// It had the question. Nobody knows whether it did it.
    Lost(io::Error),
    /// It says that it could not.
    Failed(String),
    /// It did what was asked, and its answer is too long to be given.
    TooLong,
}

impl fmt::Display for Broken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(e) => write!(f, "the daemon is out of reach: {e}"),
            Self::Lost(e) => write!(f, "the daemon did not answer: {e}"),
            Self::Failed(why) => write!(f, "the daemon could not: {why}"),
            Self::TooLong => f.write_str("the answer of the daemon is too long"),
        }
    }
}

impl Link {
    /// Asks one thing, and waits `patience` for the answer.
    pub(crate) fn ask(
        &self,
        what: &str,
        arguments: Box<RawValue>,
        patience: Duration,
    ) -> Result<Result<(Box<RawValue>, By), Refusal>, Broken> {
        let stream = UnixStream::connect(&self.path).map_err(Broken::Unreachable)?;
        // The question holds what the agent writes: only a daemon of this account
        // gets it.
        peer::same_account(&stream).map_err(Broken::Unreachable)?;
        let (format, program) = (wire::FORMAT.to_owned(), self.program.clone());
        let ask = Ask { format, program, ask: what.to_owned(), arguments };
        let sent = wire::send(&stream, &ask, Instant::now() + HAND_OVER);
        // A daemon that has no room says so without reading the question.
        let answer = wire::receive(&stream, ANSWER_BYTES, Instant::now() + patience);
        let line = match (sent, answer) {
            (_, Ok(line)) => line,
            (Err(e), Err(_)) => return Err(Broken::Unreachable(e)),
            (Ok(()), Err(e)) => return Err(Broken::Lost(e)),
        };
        let unreadable = |e: String| Broken::Lost(io::Error::new(io::ErrorKind::InvalidData, e));
        match serde_json::from_slice(&line).map_err(|e| unreadable(e.to_string()))? {
            Reply::Done(document) => Ok(Ok((document, By(stream)))),
            Reply::Refused(refusal) => {
                let refusal = read(refusal.get().as_bytes());
                Ok(Err(refusal.map_err(|e| unreadable(e.to_string()))?))
            }
            Reply::Failed(why) => Err(Broken::Failed(why)),
            Reply::TooLong => Err(Broken::TooLong),
        }
    }
}
