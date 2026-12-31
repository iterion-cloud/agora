//! The side of the programs: one connection for each question.

use crate::{
    peer,
    status::Status,
    wire::{self, ANSWER_BYTES, Ask, GOT, HAND_OVER, Reply, STATUS, STOP},
};
use agora_contract::{
    harness::Refusal,
    ids::{Nickname, Program},
    relay::read,
};
use serde_json::value::{RawValue, to_raw_value};
use std::{
    env, fmt,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, ErrorKind},
    os::unix::{fs::OpenOptionsExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::mpsc::channel,
    thread,
    time::{Duration, Instant},
};

const SOCKET: &str = "daemon.sock";
/// What the page writes last when it adds an agent. Without it, the folder is not one yet.
const SETUP: &str = "setup.json";
/// The order of the owner to stop, until the daemon has written it in its book.
const ORDER: &str = "stop";

/// How long the owner waits for the daemon of one agent, and for its disk each time: the socket is
/// asked whatever the disk does.
const SOON: Duration = Duration::from_secs(1);
const DISK: Duration = Duration::from_millis(400);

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

/// All that this machine has of an agent. A name that holds the rule of its type cannot lead out
/// of the folder of all.
pub fn folder(agent: &Nickname) -> io::Result<PathBuf> {
    Ok(state()?.join(agent.as_str()))
}

/// Where the daemon of this agent listens.
pub fn socket(agent: &Nickname) -> io::Result<PathBuf> {
    Ok(folder(agent)?.join(SOCKET))
}

/// Whether this agent is set up here. Its daemon refuses a link, and so does this.
pub fn is_here(agent: &Nickname) -> io::Result<bool> {
    let folder = folder(agent)?;
    let no = |why: String| io::Error::other(format!("{folder:?} is no agent: {why}"));
    match fs::symlink_metadata(&folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(no(e.to_string())),
        Ok(there) if !there.is_dir() => return Err(no("it is not a folder".into())),
        Ok(_) => {}
    }
    fs::read_dir(&folder).map_err(|e| no(e.to_string()))?;
    match fs::symlink_metadata(folder.join(SETUP)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        there => there.map(|_| true).map_err(|e| no(e.to_string())),
    }
}

/// Whether a daemon runs there. It holds the lock of its folder for as long as it does, whatever
/// became of its settings and of its socket. An error when nobody can tell.
fn is_held(folder: &Path) -> io::Result<bool> {
    // Shared: two commands do not take each other for a daemon.
    let lock = File::open(folder).map_err(TryLockError::Error);
    match lock.and_then(|folder| folder.try_lock_shared()) {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(TryLockError::Error(e)) => {
            Err(io::Error::new(e.kind(), format!("nobody can tell whether it runs: {e}")))
        }
    }
}

/// Whether the owner has something to ask there: an agent that is set up, or a daemon that runs
/// without its settings.
pub(crate) fn is_there(agent: &Nickname) -> io::Result<bool> {
    let agent = agent.clone();
    or_asked(move || Ok(is_here(&agent)? || is_held(&folder(&agent)?)?))
}
/// A folder that does not answer soon is asked all the same: an agent may run there.
fn or_asked(look: impl FnOnce() -> io::Result<bool> + Send + 'static) -> io::Result<bool> {
    match within(DISK, look) {
        Err(e) if e.kind() == ErrorKind::TimedOut => Ok(true),
        is => is,
    }
}

/// What has a name that an agent could have.
pub(crate) fn names() -> io::Result<Vec<Nickname>> {
    let state = state()?;
    let unreadable = |e: io::Error| io::Error::new(e.kind(), format!("{state:?}: {e}"));
    let entries = match fs::read_dir(&state) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        entries => entries.map_err(unreadable)?,
    };
    let mut names = vec![];
    for entry in entries {
        let name = entry.map_err(unreadable)?.file_name().into_string().ok();
        names.extend(name.and_then(|name| Nickname::try_from(name).ok()));
    }
    names.sort();
    Ok(names)
}

/// What has the name of an agent and is one, or why nobody can tell.
pub fn every() -> io::Result<Vec<(Nickname, io::Result<()>)>> {
    let is = |name: Nickname| match is_here(&name) {
        Ok(true) => Some((name, Ok(()))),
        Ok(false) => None,
        Err(why) => Some((name, Err(why))),
    };
    Ok(names()?.into_iter().filter_map(is).collect())
}

/// The agents that are set up here, whether their daemon runs or not.
pub fn agents() -> io::Result<Vec<Nickname>> {
    // Left out in silence, one would leave another agent alone, and chosen.
    let way_out = |e| io::Error::other(format!("{e}. Say which agent, with --agent"));
    every()?.into_iter().map(|(name, is)| is.map(|()| name).map_err(way_out)).collect()
}

/// The agent that was named, even before it is set up, or the only one.
pub fn agent(named: Option<Nickname>) -> Result<Nickname, String> {
    let Some(agent) = named else { return only_agent() };
    is_here(&agent).map(|_| agent).map_err(|e| e.to_string())
}

/// The only agent of this account. Between several, nothing is guessed.
pub fn only_agent() -> Result<Nickname, String> {
    let mut agents = agents().map_err(|e| e.to_string())?;
    match agents.len() {
        0 => Err("this account has no agent yet: `agora desk` adds one".into()),
        1 => Ok(agents.remove(0)),
        _ => Err(format!("say which agent, with --agent: {}", list(&agents))),
    }
}

pub fn list(agents: &[Nickname]) -> String {
    agents.iter().map(Nickname::as_str).collect::<Vec<_>>().join(", ")
}

/// Leaves the order to stop in the folder of an agent. It is durable when this returns.
fn order(folder: &Path) -> io::Result<()> {
    let mut file = OpenOptions::new();
    let made = file.create(true).write(true).mode(0o600).open(folder.join(ORDER));
    // Whatever has that name already stops the next start.
    if let Err(why) = made
        && !is_ordered(folder).unwrap_or(false)
    {
        return Err(why);
    }
    File::open(folder)?.sync_all()
}
/// Whether an order waits there.
pub(crate) fn is_ordered(folder: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(folder.join(ORDER)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        there => there.map(|_| true),
    }
}
/// Only once the book of the agent says that it is stopped.
pub(crate) fn forget_order(folder: &Path) -> io::Result<()> {
    match fs::remove_file(folder.join(ORDER)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        gone => gone?,
    }
    File::open(folder)?.sync_all()
}

/// Whether the daemon of an agent heard its owner.
#[derive(Debug)]
pub enum Heard {
    Now,
    /// It does not run.
    Off,
    /// It runs, and gave no answer in time that can be used.
    Silent(String),
}
/// What became of an order to stop.
#[derive(Debug)]
pub struct Stopped {
    pub heard: Heard,
    /// The order is on the disk: it lasts, whatever ends.
    pub written: io::Result<()>,
}

/// Runs this apart, and waits for it that long. What comes later is lost. When the account has no
/// thread left, it runs here and takes its time: what the owner asks comes first.
fn within<T, F>(wait: Duration, act: F) -> io::Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> io::Result<T> + Send + 'static,
{
    // The thread is given its work once it is there: until then, the work stays here.
    let ((give, given), (tell, told)) = (channel::<F>(), channel());
    let apart = move || given.recv().map(|act| tell.send(act()));
    if thread::Builder::new().spawn(apart).is_err() {
        return act();
    }
    _ = give.send(act);
    told.recv_timeout(wait).unwrap_or_else(|_| Err(ErrorKind::TimedOut.into()))
}

/// Asks the daemon of the agent in this folder. Nothing when it does not run.
fn ask_owner(
    folder: &Path,
    what: &'static str,
    wait: Duration,
) -> io::Result<Option<Box<RawValue>>> {
    let link = Link { path: folder.join(SOCKET), program: None };
    let folder = folder.to_owned();
    within(wait, move || {
        let nothing = to_raw_value(&())?;
        match link.ask(what, nothing, wait) {
            Ok(Ok((document, _))) => Ok(Some(document)),
            Ok(Err(refusal)) => Err(io::Error::other(refusal.hint)),
            Err(Broken::Unreachable(e))
                if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) =>
            {
                if is_held(&folder)? {
                    let why = format!("it runs, and its socket is out of reach: {e}");
                    return Err(io::Error::other(why));
                }
                Ok(None)
            }
            Err(broken) => Err(io::Error::other(broken.to_string())),
        }
    })
}

/// Leaves the order to stop on the disk, before anyone is asked: when the daemon does not run, or
/// ends now, the next one finds it.
pub fn write_order(folder: &Path) -> io::Result<()> {
    let folder = folder.to_owned();
    within(DISK, move || order(&folder))
}

/// Stops the agent in this folder, within a second. `written` comes from [`write_order`].
pub fn stop(folder: &Path, written: io::Result<()>) -> Stopped {
    let heard = match ask_owner(folder, STOP, SOON) {
        Ok(Some(_)) => Heard::Now,
        Ok(None) => Heard::Off,
        Err(why) => Heard::Silent(why.to_string()),
    };
    Stopped { heard, written }
}

/// Where the agent in this folder stands, within a second and without the relay. Nothing when its
/// daemon does not run.
pub fn status(folder: &Path) -> io::Result<Option<Status>> {
    let Some(document) = ask_owner(folder, STATUS, SOON)? else { return Ok(None) };
    let read = read(document.get().as_bytes());
    read.map(Some).map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))
}

/// The order to stop that the owner finds in the folder of an agent.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Order {
    Absent,
    /// It came or went while the daemon was asked.
    Moves,
    Waits,
}
/// The same, with that order. The daemon takes it away at any moment, so it is looked for before and
/// after.
pub(crate) fn status_and_order(folder: &Path) -> io::Result<(Option<Status>, Order)> {
    let looks = || {
        let folder = folder.to_owned();
        within(DISK, move || is_ordered(&folder)).unwrap_or(false)
    };
    let (before, status) = (looks(), status(folder)?);
    let order = match (before, looks()) {
        (false, false) => Order::Absent,
        (true, true) => Order::Waits,
        _ => Order::Moves,
    };
    Ok((status, order))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::Permissions, os::unix::fs::PermissionsExt};

    #[test]
    fn a_folder_that_does_not_answer_is_asked_all_the_same() {
        let (start, slow) = (Instant::now(), Duration::from_secs(5));
        let look = move || {
            thread::sleep(slow);
            Ok(false)
        };
        assert!(or_asked(look).unwrap(), "an agent is left out without a word");
        assert!(start.elapsed() < slow / 2, "it holds the command");
    }

    /// As on a disk without locks.
    #[test]
    fn a_lock_that_nobody_can_look_at_does_not_say_that_nothing_runs() {
        let folder = tempfile::tempdir().unwrap();
        let shut = |mode| fs::set_permissions(folder.path(), Permissions::from_mode(mode)).unwrap();
        shut(0o300);
        let status = status(folder.path());
        shut(0o700);
        assert!(status.unwrap_err().to_string().contains("nobody can tell whether it runs"));
    }
}
