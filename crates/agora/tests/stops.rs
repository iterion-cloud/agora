//! The stop of the owner against crashes, against questions under way, and against an owner who lets
//! the agent go on: histories drawn at random. What may not happen comes from the pages:
//! `docs/daemon.md`, "Stopping, and looking", and `docs/home.md`, "What the agent follows".
#![cfg(feature = "daemon")]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;

use agora::{
    halt::{Guard, Halts},
    room::{Came, Desk, Dropped, Order, Room, Standing},
};
use agora_contract::{
    ids::{DeviceId, LogId, RequestId},
    policy::Policy,
    relay::Position,
};
use pair::Dice;
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const STOPPED: &str = "stopped";
const RUNS: &str = "runs";

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "never came: {what}");
        thread::sleep(Duration::from_micros(200));
    }
}

/// A desk whose book is one word on the disk. It can be late at each step.
struct Word {
    book: PathBuf,
    stopped: Mutex<bool>,
    dice: Mutex<Dice>,
    asked: AtomicUsize,
    /// How many questions have their answer, and did not give it yet.
    answers: AtomicUsize,
}
impl Word {
    fn open(place: &Path, seed: u64) -> Self {
        let book = place.join("book");
        let stopped = Mutex::new(fs::read_to_string(&book).unwrap() == STOPPED);
        let dice = Mutex::new(Dice::new(seed));
        Self { book, stopped, dice, asked: AtomicUsize::new(0), answers: AtomicUsize::new(0) }
    }
    fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap()
    }
    /// One transaction.
    fn write(&self, word: &str) -> io::Result<()> {
        let mut stopped = self.stopped.lock().unwrap();
        let next = self.book.with_extension("next");
        fs::write(&next, word)?;
        fs::rename(next, &self.book)?;
        *stopped = word == STOPPED;
        Ok(())
    }
    fn nap(&self) {
        let micros = {
            let mut dice = self.dice.lock().unwrap();
            dice.roll(2) * dice.roll(2500)
        };
        thread::sleep(Duration::from_micros(micros));
    }
}
impl Halts for Word {
    fn halt(&self) -> io::Result<()> {
        self.nap();
        self.write(STOPPED)?;
        self.nap();
        Ok(())
    }
}
impl Desk for Word {
    fn entered(&self, _: Room<'_>, _: &DeviceId, _: Position) -> io::Result<()> {
        Ok(())
    }
    fn came(&self, _: Room<'_>, _: Came<'_>) -> io::Result<()> {
        Ok(())
    }
    fn next(&self, _: Room<'_>, _: &[RequestId]) -> io::Result<Order> {
        self.asked.fetch_add(1, SeqCst);
        Ok(if self.is_stopped() { Order::Wait } else { Order::Write(b"a note".into()) })
    }
    fn has_work(&self, _: &LogId) -> io::Result<bool> {
        Ok(!self.is_stopped())
    }
    fn may_leave(&self, _: &LogId, _: &RequestId) -> io::Result<bool> {
        let may = !self.is_stopped();
        self.answers.fetch_add(1, SeqCst);
        self.nap();
        self.answers.fetch_sub(1, SeqCst);
        Ok(may)
    }
    fn queued(&self, _: &LogId, _: &RequestId) -> io::Result<()> {
        Ok(())
    }
    fn dropped(&self, _: &LogId, _: &RequestId, _: Dropped) -> io::Result<()> {
        Ok(())
    }
    fn stands(&self, _: &LogId, _: Standing) -> io::Result<()> {
        Ok(())
    }
}

/// The agent, from a start to the next crash.
struct Life<'p> {
    guard: Arc<Guard<Word>>,
    /// How many times its keeper was woken.
    woken: Arc<AtomicUsize>,
    place: TempDir,
    policy: &'p Policy,
}
impl<'p> Life<'p> {
    fn starts(place: TempDir, seed: u64, policy: &'p Policy) -> Self {
        let woken = Arc::new(AtomicUsize::new(0));
        let wakes = woken.clone();
        let stir = move |_: &LogId| _ = wakes.fetch_add(1, SeqCst);
        let guard = Guard::new(Word::open(place.path(), seed), place.path().to_owned(), stir);
        Self { guard, woken, place, policy }
    }
    /// What `agora stop` does: the file, then the socket.
    fn stop(&self) {
        fs::write(self.place.path().join("stop"), "").unwrap();
        self.guard.stop();
    }
    fn next(&self) -> Order {
        let room = Room { log: &self.policy.channel, policy: self.policy, members: &[] };
        self.guard.next(room, &[]).unwrap()
    }
    fn may_leave(&self) -> bool {
        let request = RequestId::try_from("0".repeat(32)).unwrap();
        self.guard.may_leave(&self.policy.channel, &request).unwrap()
    }
    /// Whether a new note leaves when the keeper asks now.
    fn speaks(&self) -> bool {
        matches!(self.next(), Order::Write(_)) && self.may_leave()
    }
    /// Nothing leaves: neither a note that is ready already, nor a new one.
    fn is_silent(&self) -> bool {
        !self.may_leave() && !self.speaks()
    }
    /// The disk, as the machine leaves it when it stops at once.
    fn crash(&self) -> TempDir {
        let next = tempfile::tempdir().unwrap();
        // The order first: it goes once the book is written, so what comes after can only add.
        let waits = self.place.path().join("stop").exists();
        fs::copy(self.place.path().join("book"), next.path().join("book")).unwrap();
        if waits {
            fs::write(next.path().join("stop"), "").unwrap();
        }
        next
    }
}

fn history(seed: u64, policy: &Policy) {
    let mut dice = Dice::new(seed);
    let place = tempfile::tempdir().unwrap();
    fs::write(place.path().join("book"), RUNS).unwrap();
    let mut life = Life::starts(place, dice.roll(1 << 40), policy);
    // What the owner said last.
    let mut stops = false;
    for step in 0..14 {
        let holds = |is_so: bool, what: &str| assert!(is_so, "history {seed}, step {step}: {what}");
        match dice.roll(6) {
            0 => {
                life.stop();
                stops = true;
                holds(life.is_silent(), "a note leaves after the stop");
            }
            // The page shows a stop once the book has it, and the owner lets the agent go on.
            1 | 2 if stops && !life.guard.is_raised() => {
                life.guard.desk().write(RUNS).unwrap();
                stops = false;
                holds(life.speaks(), "nothing leaves although the owner let it go on");
            }
            3 => {
                life = Life::starts(life.crash(), dice.roll(1 << 40), policy);
                holds(!stops || life.is_silent(), "a crash lost the stop");
                until("the start is over", || !life.guard.is_raised());
                holds(life.speaks() != stops, "the start is not as the owner left it");
            }
            4 => {
                let (may, was_late) = thread::scope(|scope| {
                    let asks = scope.spawn(|| life.may_leave());
                    thread::sleep(Duration::from_micros(dice.roll(800)));
                    life.stop();
                    // Its answer comes from here on.
                    let was_late = life.guard.desk().answers.load(SeqCst) > 0;
                    (asks.join().unwrap(), was_late)
                });
                stops = true;
                holds(!(may && was_late), "a question under way lets a note leave after the stop");
            }
            _ => {
                let desk = life.guard.desk();
                let (asked, woken) = (desk.asked.load(SeqCst), life.woken.load(SeqCst));
                // Told to wait before the desk was asked: only a word can tell it to ask again.
                if life.next() == Order::Wait && desk.asked.load(SeqCst) == asked {
                    until("a word to the keeper", || life.woken.load(SeqCst) > woken);
                }
            }
        }
    }
}

#[test]
fn no_history_undoes_what_the_owner_said() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../agora-contract/vectors/policies.json");
    let cases: Vec<Value> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let policy: Policy = serde_json::from_value(cases[0]["document"].clone()).unwrap();
    pair::histories(600, |seed| history(seed, &policy));
}
