//! What runs on the machine of an agent: the book, behind a lock, saved after each change. It
//! answers the programs, and tells the keepers what leaves. See `docs/daemon.md`, "The book".

use crate::{
    book::{Book, Followed, Given, Machine, Me},
    room::{Came, Desk, Dropped, Order, Room, Standing},
    server::{Caller, Fault, Heard, Service},
};
use agora_contract::{
    harness::{
        Claim, Claimed, Done, Inbox, Join, Joined, Letter, Outcome, Read, Send as Sends, Waiting,
    },
    ids::{DeviceId, LogId, Number, RequestId, Session},
    relay::Position,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, ErrorKind},
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// Another format is refused, and never guessed.
const FORMAT: &str = "agora.book/0";

/// How long a call waits until the log has its message.
const SOON: Duration = Duration::from_secs(5);
/// The same for a claim, which has no other answer to give.
const CLAIMED: Duration = Duration::from_secs(20);
/// Each keeper asks once a minute. After a longer silence, in seconds, nobody knows what its log
/// says by now.
const SILENT: u64 = 180;

/// Where a book is kept. Nobody else can read it, nor write in it.
pub trait Store: Send + Sync {
    /// The last bytes that were stored whole. Nothing when none ever were.
    fn load(&self) -> io::Result<Option<Vec<u8>>>;
    /// When it returns, a crash loses nothing of them. An error means that the last ones are
    /// still there.
    fn store(&self, bytes: &[u8]) -> io::Result<()>;
}

#[derive(Serialize)]
struct Saved<'a> {
    format: &'a str,
    book: &'a Book,
}
#[derive(Deserialize)]
struct Format {
    format: String,
}
#[derive(Deserialize)]
struct Loaded {
    book: Book,
}

/// The daemon of one agent on this machine.
pub struct Daemon<S, M, F> {
    book: Mutex<Book>,
    /// The book has changed.
    changed: Condvar,
    store: S,
    machine: M,
    /// Wakes the keeper of a channel.
    stir: F,
    /// When each keeper called last, by the clock: another measure would not count the time that
    /// the machine sleeps.
    heard: Mutex<BTreeMap<LogId, u64>>,
}

impl<S: Store, M: Machine, F: Fn(&LogId) + Send + Sync + 'static> Daemon<S, M, F> {
    /// Opens the book of this agent, or begins one. `stir` is told each channel whose keeper
    /// has to ask what comes next: it only has to wake it.
    pub fn open(me: Me, store: S, machine: M, stir: F) -> io::Result<Self> {
        let no = |why: String| io::Error::new(ErrorKind::InvalidData, why);
        let clock = machine.clock();
        let mut book = match store.load()? {
            None => Book::new(me.clone(), clock),
            Some(bytes) => {
                let bad = |e: serde_json::Error| no(format!("the book cannot be read: {e}"));
                let Format { format } = serde_json::from_slice(&bytes).map_err(bad)?;
                if format != FORMAT {
                    return Err(no(format!(
                        "this program reads {FORMAT}, and the book is another"
                    )));
                }
                serde_json::from_slice::<Loaded>(&bytes).map_err(bad)?.book
            }
        };
        if *book.me() != me {
            return Err(no("this book is the one of another agent".into()));
        }
        book.start(&Given::new(clock / 1000, &machine));
        let stirred = book.stirred();
        let daemon = Self {
            book: Mutex::new(book),
            changed: Condvar::new(),
            store,
            machine,
            stir,
            heard: Mutex::default(),
        };
        daemon.save(&daemon.book())?;
        stirred.iter().for_each(&daemon.stir);
        Ok(daemon)
    }

    // A call that panics changed its own copy.
    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn save(&self, book: &Book) -> io::Result<()> {
        self.store.store(&serde_json::to_vec(&Saved { format: FORMAT, book })?)
    }

    /// What this call would make of the book, and when it was judged. The files are read while
    /// nobody waits: a call that lacks one is made again, on a new copy, once it is read.
    fn tries<T>(
        &self,
        call: impl Fn(&mut Book, &Given) -> T,
    ) -> (MutexGuard<'_, Book>, Book, T, u64) {
        let mut given = Given::new(0, &self.machine);
        loop {
            let book = self.book();
            // A file, or the call before this one, can take minutes while the keepers go on.
            given.now = self.machine.clock() / 1000;
            let mut next = book.clone();
            given.holds(true);
            let heard = self.heard();
            let is_silent =
                |log: &LogId| heard.get(log).is_none_or(|at| given.now.abs_diff(*at) > SILENT);
            next.silent(is_silent);
            drop(heard);
            let answer = call(&mut next, &given);
            if !given.lacks() {
                return (book, next, answer, given.now);
            }
            drop(book);
            given.completes();
        }
    }

    fn heard(&self) -> MutexGuard<'_, BTreeMap<LogId, u64>> {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One transaction: what it changes is stored before anyone sees it. When that fails,
    /// nothing changed.
    fn act<T>(&self, call: impl Fn(&mut Book, &Given) -> T) -> io::Result<T> {
        self.acts(None, call)
    }

    /// The same, by the keeper of this channel when there is one.
    fn acts<T>(
        &self,
        keeper: Option<&LogId>,
        call: impl Fn(&mut Book, &Given) -> T,
    ) -> io::Result<T> {
        let (mut book, mut next, answer, now) = self.tries(call);
        let stirred = next.stirred();
        if next != *book {
            self.save(&next)?;
            *book = next;
            self.changed.notify_all();
        }
        // Before the next call, which could find it silent. The machine can sleep at any point:
        // its silence begins when this call was judged.
        if let Some(log) = keeper {
            self.heard().insert(log.clone(), now);
        }
        // A keeper that is stirred may call at once.
        drop(book);
        stirred.iter().for_each(&self.stir);
        Ok(answer)
    }

    /// The same for the keeper of this channel.
    fn keeper<T>(
        &self,
        log: &LogId,
        call: impl Fn(&mut Book, &Given) -> io::Result<T>,
    ) -> io::Result<T> {
        self.acts(Some(log), call)?
    }

    /// The same for a tool.
    fn tool<T>(
        &self,
        caller: &Caller,
        call: impl Fn(&mut Book, &Given) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        if caller.folder.to_str().is_none() {
            return Err(crate::book::unnamed());
        }
        // The words of the system could hold the name of a folder.
        let failed = |_| Fault::Failed("the daemon could not save it. Try again later".into());
        self.act(call).map_err(failed)?
    }

    /// Looks at the book each time it changes, until there is an answer or the time is over.
    fn until<T>(&self, wait: Duration, look: impl Fn(&mut Book) -> Option<T>) -> Option<T> {
        let end = Instant::now() + wait;
        let mut book = self.book();
        loop {
            if let Some(found) = look(&mut book) {
                return Some(found);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let woken = self.changed.wait_timeout(book, left);
            book = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// What became of a text, once the log has it, the owner is asked, or it takes too long.
    fn outcome(&self, session: &Session, n: u64) -> Result<Outcome, Fault> {
        // The session was forgotten meanwhile. Its text leaves all the same.
        let queued = || Outcome::Queued { draft: crate::book::draft(n) };
        let is_over = |outcome: &Outcome| !matches!(outcome, Outcome::Queued { .. });
        let look = |book: &mut Book| {
            let outcome = book.outcome(session, n);
            let waits = outcome.as_ref().is_some_and(|one| !is_over(one)) && book.is_near(n);
            (!waits).then_some(outcome)
        };
        if let Some(outcome) = self.until(SOON, look)
            && outcome.as_ref().is_none_or(is_over)
        {
            return Ok(outcome.unwrap_or_else(queued));
        }
        let waited = self.act(|book, _| {
            book.waited(session, n);
            book.outcome(session, n)
        });
        // The text is safe, whatever becomes of this mark.
        let outcome = waited.unwrap_or_else(|_| self.book().outcome(session, n));
        Ok(outcome.unwrap_or_else(queued))
    }

    /// The owner stops the agent on this machine, whatever the relay does.
    pub fn stop(&self) -> io::Result<()> {
        self.act(|book, given| book.halt(given))
    }

    /// Whether the agent is stopped, by its owner or for want of a home.
    pub fn is_stopped(&self) -> bool {
        self.book().is_stopped()
    }

    /// The channels, for the owner: who let this device in, and what holds one back.
    pub fn followed(&self) -> Vec<Followed> {
        self.book().followed()
    }
}

impl<S: Store, M: Machine, F: Fn(&LogId) + Send + Sync + 'static> Desk for Daemon<S, M, F> {
    fn entered(&self, room: Room<'_>, by: &DeviceId, at: Position) -> io::Result<()> {
        self.keeper(room.log, |book, given| book.entered(room, by, at, given))
    }
    fn came(&self, room: Room<'_>, came: Came<'_>) -> io::Result<()> {
        self.keeper(room.log, |book, given| book.came(room, came, given))
    }
    fn next(&self, room: Room<'_>, waiting: &[RequestId]) -> io::Result<Order> {
        self.keeper(room.log, |book, given| book.next(room, waiting, given))
    }
    fn has_work(&self, log: &LogId) -> io::Result<bool> {
        let (book, _, answer, now) = self.tries(|book, given| {
            io::Result::Ok((book.has_work(log, given)?, book.is_followed(log)))
        });
        let (has_work, is_followed) = answer?;
        // One that was silent too long stays so until it has read its log.
        if is_followed {
            self.heard().insert(log.clone(), now);
        }
        drop(book);
        Ok(has_work)
    }
    fn may_leave(&self, log: &LogId, request: &RequestId) -> io::Result<bool> {
        Ok(self.tries(|book, given| book.may_leave(log, request, given)).2)
    }
    fn queued(&self, log: &LogId, request: &RequestId) -> io::Result<()> {
        self.keeper(log, |book, _| book.queued(log, request))
    }
    fn dropped(&self, log: &LogId, request: &RequestId, why: Dropped) -> io::Result<()> {
        self.keeper(log, |book, given| book.dropped(log, request, why, given))
    }
    fn stands(&self, log: &LogId, standing: Standing) -> io::Result<()> {
        self.keeper(log, |book, given| book.stands(log, &standing, given))
    }
}

impl<S: Store, M: Machine, F: Fn(&LogId) + Send + Sync + 'static> Service for Daemon<S, M, F> {
    fn join(&self, caller: &Caller, join: Join) -> Result<Joined, Fault> {
        self.tool(caller, |book, given| book.join(caller, join.clone(), given))
    }

    fn inbox(&self, caller: &Caller, inbox: Inbox) -> Result<Waiting, Fault> {
        self.tool(caller, |book, given| book.inbox(caller, inbox.clone(), given))
    }

    fn read(&self, caller: &Caller, read: Read) -> Result<Letter, Fault> {
        self.tool(caller, |book, given| book.read(caller, read.clone(), given))
    }

    fn got(&self, caller: &Caller, read: Read) {
        // Without it, the message waits again: nothing is lost.
        _ = self.act(|book, given| book.got(caller, &read, given));
    }

    fn heard(&self, caller: &Caller, session: Option<&Session>, position: Number) {
        // Without it, the event is said again.
        _ = self.act(|book, given| book.heard(caller, session, position, given));
    }

    fn send(&self, caller: &Caller, send: Sends) -> Result<Outcome, Fault> {
        let session = send.session.clone();
        let n = self.tool(caller, |book, given| book.send(caller, send.clone(), given))?;
        self.outcome(&session, n)
    }

    fn claim(&self, caller: &Caller, claim: Claim) -> Result<Claimed, Fault> {
        let session = claim.session.clone();
        let (n, at) = self.tool(caller, |book, given| book.claim(caller, claim.clone(), given))?;
        let look = |book: &mut Book| {
            let given = Given::new(self.machine.clock() / 1000, &self.machine);
            book.claimed(&session, (n, &at), &given)
        };
        if let Some(claimed) = self.until(CLAIMED, look) {
            return claimed;
        }
        self.tool(caller, |book, given| {
            let late = || Err(Fault::Failed(crate::book::LATE.into()));
            book.claimed(&session, (n, &at), given).unwrap_or_else(|| {
                book.cancel(n);
                late()
            })
        })
    }

    fn done(&self, caller: &Caller, done: Done) -> Result<Outcome, Fault> {
        let session = done.session.clone();
        let n = self.tool(caller, |book, given| book.done(caller, done.clone(), given))?;
        self.outcome(&session, n)
    }

    fn next(
        &self,
        caller: &Caller,
        session: Option<&Session>,
        after: Option<Number>,
        kept: Option<&Session>,
        wait: Duration,
    ) -> Result<Heard, Fault> {
        let (hears, heard) =
            self.tool(caller, |book, given| book.watch(caller, session, after, kept, given))?;
        if heard.event.is_some() {
            return Ok(heard);
        }
        let look = |book: &mut Book| {
            Some(book.hears(&hears, heard.position)).filter(|heard| heard.event.is_some())
        };
        Ok(self.until(wait, look).unwrap_or(heard))
    }
}
