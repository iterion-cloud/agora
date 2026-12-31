//! The side of the daemon: what it has to do, and the socket that asks for it.

use crate::{
    peer,
    say::say,
    status::Owner,
    wire::{
        self, ANSWER_BYTES, Ask, GOT, HAND_OVER, NEXT, Next, REQUEST_BYTES, REST, Reply, STATUS,
        STOP, Version, WAIT,
    },
};
use agora_contract::{
    harness::{
        Claim, Claimed, Done, Error, Event, Inbox, Join, Joined, Letter, MEMBERS, Outcome, Read,
        Refusal, Request, Send, Waiting, read,
    },
    ids::{Number, Program, Session},
    relay,
};
use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use std::{
    fs::{self, DirBuilder, File, TryLockError},
    io::{self, ErrorKind},
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt},
        net::{UnixListener, UnixStream},
    },
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

/// How many programs are served at once. Each watch keeps one.
const CONNECTIONS: usize = 256;

/// How many times in a row the socket may fail to give a connection: five
/// seconds, for a machine that has no descriptor left.
const FAILURES: usize = 50;

/// How long a start waits for the lock of its folder. A command of the owner takes it for an
/// instant, to know whether a daemon runs there.
const LOOKED: Duration = Duration::from_secs(1);

/// Which program asks. The agent chose none of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// Its working directory, that the kernel gives, without any link in it.
    pub folder: PathBuf,
    /// As its adapter calls it. Nothing when the adapter does not say.
    pub program: Option<Program>,
}

/// Why nothing was done.
#[derive(Debug)]
pub enum Fault {
    /// The agent can do something about it.
    Refused(Refusal),
    /// The daemon could not, and did nothing. The agent reads this text, as it reads a
    /// hint: it holds no word that someone else chose.
    Failed(String),
}

impl From<Refusal> for Fault {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

/// What a watch learns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heard {
    /// Where to go on from.
    pub position: Number,
    /// Nothing when none came in time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<Event>,
}

/// What the daemon does for the programs. `docs/daemon.md` says what each side
/// can count on. Calls come from several threads at once.
pub trait Service: Sync {
    fn join(&self, caller: &Caller, join: Join) -> Result<Joined, Fault>;
    fn inbox(&self, caller: &Caller, inbox: Inbox) -> Result<Waiting, Fault>;
    fn read(&self, caller: &Caller, read: Read) -> Result<Letter, Fault>;
    /// The program has the letter that it asked for: its message waits no more, and its
    /// `read` receipt leaves. This does not come for a letter that was lost on its way, and can
    /// come for a call that was cancelled in its last milliseconds.
    fn got(&self, caller: &Caller, read: Read);
    /// The watch has printed the event that `next` gave with this position. This never comes
    /// for one that a watch had no time to print.
    fn heard(&self, caller: &Caller, session: Option<&Session>, position: Number);
    fn send(&self, caller: &Caller, send: Send) -> Result<Outcome, Fault>;
    fn claim(&self, caller: &Caller, claim: Claim) -> Result<Claimed, Fault>;
    fn done(&self, caller: &Caller, done: Done) -> Result<Outcome, Fault>;

    /// The first event after `after`, of this session, or of every session that
    /// this program joined from this folder. It waits for one, up to `wait`.
    fn next(
        &self,
        caller: &Caller,
        session: Option<&Session>,
        after: Option<Number>,
        wait: Duration,
    ) -> Result<Heard, Fault>;
}

/// The socket of the daemon. One daemon has it at a time.
pub struct Server {
    listener: UnixListener,
    /// Held until the process ends, however it ends.
    _lock: File,
}

impl Server {
    /// Makes the folder of the socket if need be, and listens there.
    pub fn open(socket: &Path) -> io::Result<Self> {
        let no = |kind, why: &str| io::Error::new(kind, format!("{}: {why}", socket.display()));
        let folder = socket.parent().ok_or_else(|| no(ErrorKind::InvalidInput, "no folder"))?;
        if let Some(above) = folder.parent() {
            fs::create_dir_all(above)?;
        }
        match DirBuilder::new().mode(0o700).create(folder) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        let found = fs::symlink_metadata(folder)?;
        if !found.is_dir() || found.uid() != geteuid().as_raw() || found.mode() & 0o077 != 0 {
            let why = "its folder has to be a directory of this account, closed to the others";
            return Err(no(ErrorKind::PermissionDenied, why));
        }
        let (lock, start) = (File::open(folder)?, Instant::now());
        while let Err(e) = lock.try_lock() {
            match e {
                TryLockError::Error(e) => return Err(e),
                TryLockError::WouldBlock if start.elapsed() > LOOKED => {
                    return Err(no(ErrorKind::AddrInUse, "another daemon listens there"));
                }
                TryLockError::WouldBlock => thread::sleep(Duration::from_millis(10)),
            }
        }
        // The lock is ours, so a socket that is there belongs to a daemon that ended.
        match fs::symlink_metadata(socket) {
            Ok(old) if old.file_type().is_socket() => fs::remove_file(socket)?,
            Ok(_) => return Err(no(ErrorKind::AlreadyExists, "it is not a socket")),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(Self { listener: UnixListener::bind(socket)?, _lock: lock })
    }

    /// Serves every program, each on its own thread. It comes back only when the
    /// socket gives no connection any more.
    pub fn run(&self, service: &impl Service, owner: &impl Owner) -> io::Error {
        let open = &AtomicUsize::new(0);
        thread::scope(|scope| {
            let mut failures = 0;
            loop {
                let stream = match self.listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        failures += 1;
                        if failures == FAILURES {
                            return e;
                        }
                        thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                };
                failures = 0;
                // Counted here, in the order they came: the last one is the one too many.
                let full = open.fetch_add(1, Relaxed) >= CONNECTIONS;
                let place = Place(open);
                // Without a thread, the program sees its connection end.
                _ = thread::Builder::new().spawn_scoped(scope, move || {
                    let _place = place;
                    if full {
                        let full = Reply::Failed("too many programs ask at once".into());
                        _ = wire::send(&stream, &full, Instant::now() + HAND_OVER);
                        return;
                    }
                    // A service that panics ends its own answer, and not `run`.
                    _ = catch_unwind(AssertUnwindSafe(|| serve(&stream, service, owner)));
                });
            }
        })
    }
}

/// Given back even when the service panics.
struct Place<'a>(&'a AtomicUsize);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

/// What a program says that it has.
enum Held {
    Letter(Caller, Read),
    Event(Caller, Option<Session>, Number),
}

fn serve(stream: &UnixStream, service: &impl Service, owner: &impl Owner) {
    let mut held = None;
    let Some(reply) = answer(stream, service, owner, &mut held) else { return };
    // A program that left does not need its answer.
    let sent = wire::send(stream, &reply, Instant::now() + HAND_OVER);
    let Some(held) = held.filter(|_| sent.is_ok()) else { return };
    let said = wire::receive(stream, GOT.len() + 2, Instant::now() + HAND_OVER);
    if said.is_ok_and(|line| serde_json::from_slice::<&str>(&line).is_ok_and(|said| said == GOT)) {
        match held {
            Held::Letter(caller, read) => service.got(&caller, read),
            Held::Event(caller, session, at) => service.heard(&caller, session.as_ref(), at),
        }
    }
}

/// Nothing for a program of another account, or for one that never asks. `held` is what the
/// program will say that it has, once this answer reached it.
fn answer(
    stream: &UnixStream,
    service: &impl Service,
    owner: &impl Owner,
    held: &mut Option<Held>,
) -> Option<Reply> {
    peer::same_account(stream).ok()?;
    let line = match wire::receive(stream, REQUEST_BYTES, Instant::now() + HAND_OVER) {
        Err(e) if e.kind() == ErrorKind::InvalidData => {
            return Some(Reply::Failed("this question is too long".into()));
        }
        line => line.ok()?,
    };
    let failed = |why: String| Some(Reply::Failed(why));
    match serde_json::from_slice::<Version>(&line) {
        Ok(version) if version.format == wire::FORMAT => {}
        Ok(_) => {
            let format = wire::FORMAT;
            return failed(format!("the daemon speaks {format}. Start this program again"));
        }
        Err(_) => return failed("this is not a question".into()),
    }
    let Ok(ask) = serde_json::from_slice::<Ask>(&line) else {
        return failed("this is not a question".into());
    };
    // Wherever the owner types it, even in a folder that is gone or on a disk that does not answer:
    // nobody looks at that folder first.
    match ask.ask.as_str() {
        STOP => {
            owner.stop();
            return reply(Ok(()));
        }
        STATUS => return reply(Ok(owner.status())),
        _ => {}
    }
    let folder = match peer::folder(stream) {
        Ok(folder) => folder,
        Err(e) => return failed(format!("it cannot tell in which folder this program works: {e}")),
    };
    let caller = &Caller { folder, program: ask.program };
    let given = &ask.arguments;
    let reply = match ask.ask.as_str() {
        "agora_join" => tool(given, |r| service.join(caller, r).map(shown)),
        "agora_inbox" => tool(given, |r| service.inbox(caller, r)),
        "agora_read" => tool(given, |r: Read| {
            let whole = service.read(caller, r.clone())?;
            *held = Some(Held::Letter(caller.clone(), r));
            Ok(whole)
        }),
        "agora_send" => tool(given, |r| service.send(caller, r)),
        "agora_claim" => tool(given, |r| service.claim(caller, r)),
        "agora_done" => tool(given, |r| service.done(caller, r)),
        NEXT => match relay::read::<Next>(given.get().as_bytes()) {
            Ok(next) => {
                let wait = if next.rest { REST } else { WAIT };
                let heard = service.next(caller, next.session.as_ref(), next.after, wait);
                if let Ok(Heard { position, event: Some(_) }) = &heard {
                    *held = Some(Held::Event(caller.clone(), next.session, *position));
                }
                reply(heard)
            }
            Err(e) => failed(e.to_string()),
        },
        _ => failed("it does not know this question".into()),
    };
    if let Some(Reply::TooLong) = reply {
        say(&format!("agora: the answer to {} is too long to be given", ask.ask));
    }
    reply
}

fn tool<Q: Request, A: Serialize>(
    given: &RawValue,
    act: impl FnOnce(Q) -> Result<A, Fault>,
) -> Option<Reply> {
    let refused = |error| Fault::Refused(Refusal { error, hint: hint(error).into() });
    reply(read(given.get().as_bytes()).map_err(refused).and_then(act))
}

/// As many members as an agent is shown.
fn shown(mut joined: Joined) -> Joined {
    for channel in joined.channels.iter_mut().filter(|channel| channel.members.len() > MEMBERS) {
        channel.members.truncate(MEMBERS);
        channel.more = true;
    }
    joined
}

/// What to do about arguments that no service sees.
fn hint(error: Error) -> &'static str {
    match error {
        Error::TextTooLong => "The text takes more than 16 KiB. Shorten it, or send it in parts.",
        _ => {
            "These are not the arguments of this tool, or the text is empty. Read its schema, \
             then call it again."
        }
    }
}

/// An answer that is too long may be the one of a call that took effect: the program must
/// not hear that nothing was done.
fn reply(result: Result<impl Serialize, Fault>) -> Option<Reply> {
    let (raw, wrap): (_, fn(_) -> _) = match &result {
        Ok(done) => (to_raw_value(done), Reply::Done),
        Err(Fault::Refused(refusal)) => (to_raw_value(refusal), Reply::Refused),
        Err(Fault::Failed(why)) => return Some(Reply::Failed(why.clone())),
    };
    let raw = raw.ok()?;
    // What wraps the document in its line takes a few bytes.
    Some(if raw.get().len() < ANSWER_BYTES - 64 { wrap(raw) } else { Reply::TooLong })
}
