//! The side of the programs: one connection for each question.

use crate::{
    peer,
    wire::{self, ANSWER_BYTES, Ask, GOT, HAND_OVER, Reply},
};
use agora_contract::{
    harness::Refusal,
    ids::{Nickname, Program},
    relay::read,
};
use serde_json::value::RawValue;
use std::{
    env, fmt, fs, io,
    os::unix::net::UnixStream,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(crate) fn home() -> io::Result<PathBuf> {
    let home = env::home_dir().filter(|home| home.is_absolute());
    home.ok_or_else(|| io::Error::other("this account has no home directory"))
}

/// Where the agents of this account are, one folder each. It comes from the home directory
/// alone: a program starts its MCP servers with few of its variables, and
/// `XDG_RUNTIME_DIR` is not among those that Codex hands on.
fn state() -> io::Result<PathBuf> {
    Ok(home()?.join(".local/state/agora"))
}

/// Where the daemon of this agent listens. A name that holds the rule of its type cannot
/// lead out of the folder.
pub fn socket(agent: &Nickname) -> io::Result<PathBuf> {
    Ok(state()?.join(agent.as_str()).join("daemon.sock"))
}

/// Whether this agent has a folder here. Its daemon refuses a link, and so does this.
pub fn is_here(agent: &Nickname) -> io::Result<bool> {
    let folder = state()?.join(agent.as_str());
    let no = |why: String| io::Error::other(format!("{folder:?} is no agent: {why}"));
    match fs::symlink_metadata(&folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(no(e.to_string())),
        Ok(there) if !there.is_dir() => return Err(no("it is not a folder".into())),
        Ok(_) => {}
    }
    fs::read_dir(&folder).map(|_| true).map_err(|e| no(e.to_string()))
}

/// The agents that have a folder here, whether their daemon runs or not.
pub fn agents() -> io::Result<Vec<Nickname>> {
    let state = state()?;
    let unreadable = |e: io::Error| io::Error::new(e.kind(), format!("{state:?}: {e}"));
    let entries = match fs::read_dir(&state) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        entries => entries.map_err(unreadable)?,
    };
    let mut agents = vec![];
    for entry in entries {
        let entry = entry.map_err(unreadable)?;
        let name = entry.file_name().into_string().ok();
        let Some(name) = name.and_then(|name| Nickname::try_from(name).ok()) else { continue };
        // Left out in silence, it would leave another agent alone, and chosen.
        let way_out = |e| io::Error::other(format!("{e}. Say which agent, with --agent"));
        if is_here(&name).map_err(way_out)? {
            agents.push(name);
        }
    }
    agents.sort();
    Ok(agents)
}

/// The agent that was named, even before its daemon makes its folder, or the only one.
pub fn agent(named: Option<Nickname>) -> Result<Nickname, String> {
    let Some(agent) = named else { return only_agent() };
    is_here(&agent).map(|_| agent).map_err(|e| e.to_string())
}

/// The only agent of this account. Between several, nothing is guessed.
pub fn only_agent() -> Result<Nickname, String> {
    let mut agents = agents().map_err(|e| e.to_string())?;
    match agents.len() {
        0 => Err("this account has no agent yet: its daemon makes its folder".into()),
        1 => Ok(agents.remove(0)),
        _ => Err(format!("say which agent, with --agent: {}", list(&agents))),
    }
}

pub fn list(agents: &[Nickname]) -> String {
    agents.iter().map(Nickname::as_str).collect::<Vec<_>>().join(", ")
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
