//! What runs on the machine of an agent: the book, behind a lock, saved after each change. It
//! answers the programs, and tells the keepers what leaves. See `docs/daemon.md`, "The book".

use crate::{
    book::{Book, Followed, Given, Machine, Me},
    room::{Came, Desk, Order, Room, Standing},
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
        let daemon = Self { book: Mutex::new(book), changed: Condvar::new(), store, machine, stir };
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

    /// One transaction: what it changes is stored before anyone sees it. When that fails,
    /// nothing changed.
    fn act<T>(&self, change: impl FnOnce(&mut Book, &Given) -> T) -> io::Result<T> {
        let given = Given::new(self.machine.clock() / 1000, &self.machine);
        let mut book = self.book();
        let mut next = book.clone();
        let answer = change(&mut next, &given);
        let stirred = next.stirred();
        if next != *book {
            self.save(&next)?;
            *book = next;
            self.changed.notify_all();
        }
        // A keeper that is stirred may call at once.
        drop(book);
        stirred.iter().for_each(&self.stir);
        Ok(answer)
    }

    /// The same for a tool.
    fn tool<T>(
        &self,
        call: impl FnOnce(&mut Book, &Given) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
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
        let forgotten = || Fault::Failed("this session was forgotten meanwhile".into());
        let is_over = |outcome: &Outcome| !matches!(outcome, Outcome::Queued { .. });
        let look = |book: &mut Book| {
            let outcome = book.outcome(session, n);
            let waits = outcome.as_ref().is_some_and(|one| !is_over(one)) && book.is_near(n);
            (!waits).then_some(outcome)
        };
        if let Some(outcome) = self.until(SOON, look)
            && outcome.as_ref().is_none_or(is_over)
        {
            return outcome.ok_or_else(forgotten);
        }
        let waited = self.act(|book, _| {
            book.waited(session, n);
            book.outcome(session, n)
        });
        // The text is safe, whatever becomes of this mark.
        let outcome = waited.unwrap_or_else(|_| self.book().outcome(session, n));
        outcome.ok_or_else(forgotten)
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
        self.act(|book, given| book.entered(room, by, at, given))?
    }
    fn came(&self, room: Room<'_>, came: Came<'_>) -> io::Result<()> {
        self.act(|book, given| book.came(room, came, given))?
    }
    fn next(&self, room: Room<'_>, waiting: &[RequestId]) -> io::Result<Order> {
        self.act(|book, given| book.next(room, waiting, given))?
    }
    fn queued(&self, log: &LogId, request: &RequestId) -> io::Result<()> {
        self.act(|book, _| book.queued(log, request))?
    }
    fn dropped(&self, log: &LogId, request: &RequestId) -> io::Result<()> {
        self.act(|book, _| book.dropped(log, request))?
    }
    fn stands(&self, log: &LogId, standing: Standing) -> io::Result<()> {
        self.act(|book, given| book.stands(log, &standing, given))?
    }
}

impl<S: Store, M: Machine, F: Fn(&LogId) + Send + Sync + 'static> Service for Daemon<S, M, F> {
    fn join(&self, caller: &Caller, join: Join) -> Result<Joined, Fault> {
        self.tool(|book, given| book.join(caller, join, given))
    }

    fn inbox(&self, caller: &Caller, inbox: Inbox) -> Result<Waiting, Fault> {
        self.tool(|book, given| book.inbox(caller, inbox, given))
    }

    fn read(&self, caller: &Caller, read: Read) -> Result<Letter, Fault> {
        self.tool(|book, given| book.read(caller, read, given))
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
        let n = self.tool(|book, given| book.send(caller, send, given))?;
        self.outcome(&session, n)
    }

    fn claim(&self, caller: &Caller, claim: Claim) -> Result<Claimed, Fault> {
        let session = claim.session.clone();
        let (n, at) = self.tool(|book, given| book.claim(caller, claim, given))?;
        let look = |book: &mut Book| {
            let given = Given::new(self.machine.clock() / 1000, &self.machine);
            book.claimed(&session, (n, &at), &given)
        };
        if let Some(claimed) = self.until(CLAIMED, look) {
            return claimed;
        }
        self.tool(|book, given| {
            let late = || Err(Fault::Failed(crate::book::LATE.into()));
            book.claimed(&session, (n, &at), given).unwrap_or_else(|| {
                book.cancel(n);
                late()
            })
        })
    }

    fn done(&self, caller: &Caller, done: Done) -> Result<Outcome, Fault> {
        let session = done.session.clone();
        let n = self.tool(|book, given| book.done(caller, done, given))?;
        self.outcome(&session, n)
    }

    fn next(
        &self,
        caller: &Caller,
        session: Option<&Session>,
        after: Option<Number>,
        wait: Duration,
    ) -> Result<Heard, Fault> {
        let (hears, heard) = self.tool(|book, given| book.watch(caller, session, after, given))?;
        if heard.event.is_some() {
            return Ok(heard);
        }
        let look = |book: &mut Book| {
            Some(book.hears(&hears, heard.position)).filter(|heard| heard.event.is_some())
        };
        Ok(self.until(wait, look).unwrap_or(heard))
    }
}
