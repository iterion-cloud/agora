//! A whole machine, with its threads, against the relay in memory.
#![cfg(feature = "daemon")]
mod bench;
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/crowd/mod.rs"]
mod crowd;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
use agora::{
    keeper::Decision,
    room::{Came, Desk, Dropped, Order, Room, Standing},
    up::{Control, Down, KEY, SEED, Setup, TOKEN, up, vault_name},
};
use agora_client::Error;
use agora_contract::{
    frame::Point,
    ids::{DeviceId, LogId, RequestId},
    relay::{Entry, Kind, Position, Slot},
};
use agora_vault::{Key, Vault};
use bench::{
    Book, Player, TestDesk, homes, inside,
    whole::{
        GIVEN, Machine, Told, copy, enrol, invite, let_in, published, remove, stock, stores, until,
    },
};
use common::Grown;
use crowd::{AGENT, Crowd};
use std::{
    fs,
    io::{self, ErrorKind},
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

fn say(alice: &mut Player<'_>, text: &str) {
    alice.desk.say(text);
    alice.settle();
}

#[test]
fn a_machine_comes_in_speaks_stops_and_goes_on() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let log = a.place.log.clone();
    let mut alice = inside(&crowd.g, &a);
    alice.settle();
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, AGENT, state.path());
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    agent.line.away.store(true, Relaxed);
    let device = agent.setup.device.clone();
    agent.run(|control| {
        // The relay is away at first, and what keeps this machine out is told.
        until("a trouble", || !control.troubles().is_empty());
        assert_eq!(stock(&copy(&agent)).available.get(), 0);
        agent.line.away.store(false, Relaxed);
        control.news(&log);
        until("the key packages", || stock(&agent).last_resort);
        until("the troubles pass", || control.troubles().is_empty());
        invite(&mut alice, &device);
        control.news(&log);
        agent.until("it is in", Book::follows);
        assert_eq!(agent.desk.book().entered, std::slice::from_ref(&a.machine.id));
        // Nobody rings here: the relay says that the log moved.
        alice.desk.say("hello");
        alice.settle();
        agent.until("a note", |book| book.notes() == ["hello"]);
        agent.desk.say("hello, Alice");
        control.stir()(&log);
        agent.until("the answer", Book::is_done);
        // A keeper that panics leaves its store as it was, and another one goes on.
        agent.desk.panics.store(true, Relaxed);
        alice.desk.say("are you there?");
        alice.settle();
        control.news(&log);
        agent.until("a failure", |book| matches!(book.standing(), Some(Standing::Paused(_))));
        control.news(&log);
        agent.until("the note", |book| book.notes().len() == 2);
        let nothing = control.decide(&log, Decision::Skip(common::at(99))).recv().unwrap();
        assert!(matches!(nothing, Err(Error::NotWaiting)));
    });
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["hello, Alice"]);
    alice.desk.say("while you were off");
    alice.settle();
    agent.run(|control| {
        agent.until("the rest", |book| book.notes().len() == 3);
        assert_eq!(stores(state.path(), &log), 1);
        // Taken out, then let in again: another store, and the same channel.
        remove(&mut alice, &device);
        control.news(&log);
        agent.until("it is out", Book::is_over);
        invite(&mut alice, &device);
        until("it is in again", || {
            control.news(&log);
            agent.desk.book().entered.len() == 2
        });
        assert_eq!(stores(state.path(), &log), 2);
        alice.desk.say("again");
        alice.settle();
        control.news(&log);
        agent.until("a note", |book| book.notes().last() == Some(&"again"));
        // The last store is the one that goes on after a failure.
        agent.desk.panics.store(true, Relaxed);
        alice.desk.say("still there?");
        alice.settle();
        control.news(&log);
        agent.until("a failure", |book| matches!(book.standing(), Some(Standing::Paused(_))));
        control.news(&log);
        agent.until("the last note", |book| book.notes().last() == Some(&"still there?"));
    });
}

#[test]
fn a_revocation_wakes_every_channel() {
    let crowd = Arc::new(Crowd::new());
    let [a, b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    invite(&mut alice, &agent.setup.device);
    agent.run(|_| {
        agent.until("it is in", Book::follows);
        pair::revoke(&crowd.g, &mut crowd.g.ledger.clone(), &b.machine.id);
        // It leaves the others up to 10 seconds first, then says it in the channel.
        let me = &agent.setup.device;
        let said = bench::Heard::Control(me.clone(), Kind::Revocation);
        agent.until("Bob is revoked here", |book| book.heard.iter().any(|(_, one)| *one == said));
    });
}

/// A vault that others can open gives no key.
fn set_mode(state: &Path, mode: u32) {
    fs::set_permissions(state.join("vault"), fs::Permissions::from_mode(mode)).unwrap();
}

/// The vault is open to others for a moment, once it gave the key of the new store.
#[test]
fn a_keeper_that_cannot_start_does_it_later() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    invite(&mut alice, &agent.setup.device);
    let (of, folder) = (log.clone(), state.path().to_owned());
    let store = folder.join("channels").join(log.as_str()).join("1.new");
    agent.line.twist(move |log, _| {
        if *log == of && store.exists() {
            set_mode(&folder, 0o755);
        }
    });
    agent.run(|control| {
        until("a trouble", || control.troubles().contains_key(&Some(log.clone())));
        assert!(agent.desk.book().entered.is_empty());
        agent.line.heal();
        set_mode(state.path(), 0o700);
        until("it is in", || {
            control.news(log);
            agent.desk.book().follows()
        });
        until("the trouble passes", || control.troubles().is_empty());
    });
}

/// The desk fails, and the vault is open to others for a moment.
#[test]
fn a_keeper_that_cannot_start_again_does_it_later() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
    let state = tempfile::tempdir().unwrap();
    let agent = let_in(&crowd, state.path(), &mut alice);
    let is_told = |control: &Control| control.troubles().contains_key(&Some(log.clone()));
    agent.run(|control| {
        say(&mut alice, "one");
        agent.until("the note", |book| book.notes() == ["one"]);
        set_mode(state.path(), 0o755);
        agent.desk.panics.store(true, Relaxed);
        say(&mut alice, "two");
        control.news(log);
        until("a trouble", || is_told(control));
        assert!(agent.desk.book().is_paused());
        set_mode(state.path(), 0o700);
        until("the other note", || {
            control.news(log);
            agent.desk.book().notes() == ["one", "two"]
        });
        until("the trouble passes", || !is_told(control));
    });
}

type Answers = Box<dyn Fn(&Standing) -> io::Result<()> + Send + Sync>;
/// A desk that does what a test asks before it writes down what it is told.
struct Hooked {
    desk: TestDesk,
    came: Box<dyn Fn() + Send + Sync>,
    stands: Answers,
}
impl Hooked {
    fn new() -> Self {
        let (came, stands) = (Box::new(|| ()), Box::new(|_: &Standing| Ok(())));
        Self { desk: TestDesk::default(), came, stands }
    }
}
impl Told for Hooked {
    fn story(&self) -> String {
        self.desk.story()
    }
}
impl Desk for Hooked {
    fn entered(&self, room: Room<'_>, by: &DeviceId, at: Position) -> io::Result<()> {
        self.desk.entered(room, by, at)
    }
    fn came(&self, room: Room<'_>, came: Came<'_>) -> io::Result<()> {
        (self.came)();
        self.desk.came(room, came)
    }
    fn next(&self, room: Room<'_>, waiting: &[RequestId]) -> io::Result<Order> {
        self.desk.next(room, waiting)
    }
    fn has_work(&self, log: &LogId) -> io::Result<bool> {
        self.desk.has_work(log)
    }
    fn may_leave(&self, log: &LogId, request: &RequestId) -> io::Result<bool> {
        self.desk.may_leave(log, request)
    }
    fn queued(&self, log: &LogId, request: &RequestId) -> io::Result<()> {
        self.desk.queued(log, request)
    }
    fn dropped(&self, log: &LogId, request: &RequestId, why: Dropped) -> io::Result<()> {
        self.desk.dropped(log, request, why)
    }
    fn stands(&self, log: &LogId, standing: Standing) -> io::Result<()> {
        (self.stands)(&standing)?;
        self.desk.stands(log, standing)
    }
}

fn is_failure(standing: &Standing) -> bool {
    matches!(standing, Standing::Paused(why) if why.en.contains("failed"))
}

/// Its owner answers as soon as the desk hears of the failure, before another keeper is there.
#[test]
fn news_that_come_with_a_failure_wake_the_next_keeper() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
    let state = tempfile::tempdir().unwrap();
    let setup = let_in(&crowd, state.path(), &mut alice).setup;
    let control = Arc::new(OnceLock::<Arc<Control>>::new());
    let (to, of) = (control.clone(), log.clone());
    let stands = move |standing: &Standing| {
        if is_failure(standing) {
            to.wait().news(&of);
        }
        Ok(())
    };
    let desk = Hooked { stands: Box::new(stands), ..Hooked::new() };
    let agent = Machine::new(&crowd, setup, desk);
    let book = || agent.desk.desk.book();
    agent.run(|running| {
        assert!(control.set(running.clone()).is_ok());
        until("it follows", || book().follows());
        agent.desk.desk.panics.store(true, Relaxed);
        say(&mut alice, "one");
        until("the note", || book().notes() == ["one"]);
    });
}

/// The desk cannot write the failure down at first. Then it takes longer than the new keeper
/// needs to speak.
#[test]
fn a_failure_is_told_before_the_next_keeper_starts() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
    let state = tempfile::tempdir().unwrap();
    let setup = let_in(&crowd, state.path(), &mut alice).setup;
    let tries = AtomicUsize::new(0);
    let stands = move |standing: &Standing| {
        if !is_failure(standing) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(300));
        if tries.fetch_add(1, Relaxed) > 0 { Ok(()) } else { Err(io::Error::other("no room")) }
    };
    let desk = Hooked { stands: Box::new(stands), ..Hooked::new() };
    let agent = Machine::new(&crowd, setup, desk);
    let book = || agent.desk.desk.book();
    agent.run(|control| {
        until("it follows", || book().follows());
        agent.desk.desk.panics.store(true, Relaxed);
        say(&mut alice, "one");
        until("the note", || {
            control.news(log);
            book().notes() == ["one"]
        });
        // The door answers once it has nothing left to say.
        let nobody = LogId::try_from("0".repeat(32)).unwrap();
        assert!(control.decide(&nobody, Decision::Forget).recv().is_ok());
        assert!(book().stands.iter().any(is_failure));
        until("the last word", || book().follows());
    });
}

/// It holds a keeper until the stop, then fails. `run` asks that `up` ends well.
#[test]
fn a_desk_that_fails_as_all_stops_changes_nothing() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let setup = let_in(&crowd, state.path(), &mut alice).setup;
    let (control, busy) =
        (Arc::new(OnceLock::<Arc<Control>>::new()), Arc::new(AtomicBool::new(false)));
    let (stopping, holds) = (control.clone(), busy.clone());
    let came = move || {
        holds.store(true, Relaxed);
        // The door answers as long as it is there.
        let nobody = LogId::try_from("0".repeat(32)).unwrap();
        while stopping.wait().decide(&nobody, Decision::Forget).recv().is_ok() {}
        panic!("the desk fails, as this test asks");
    };
    let agent = Machine::new(&crowd, setup, Hooked { came: Box::new(came), ..Hooked::new() });
    agent.run(|running| {
        assert!(control.set(running.clone()).is_ok());
        say(&mut alice, "one");
        until("the desk is busy", || busy.load(Relaxed));
    });
}

/// The relay showed this machine a false directory. Its owner approves the right one, once.
#[test]
fn the_owner_approves_a_directory_for_all_the_channels() {
    let crowd = Arc::new(Crowd::new());
    let [a, b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let agent = let_in(&crowd, state.path(), &mut alice);
    pair::revoke(&crowd.g, &mut crowd.g.ledger.clone(), &b.machine.id);
    let right = Grown::point(&crowd.g.reader(&crowd.g.admin.id));
    let directory = crowd.g.log.clone();
    agent.line.twist(move |log, page| {
        for slot in &mut page.entries {
            if let Slot::Entry(entry) = slot
                && *log == directory
                && entry.number == right.number
            {
                entry.time = 1u8.into();
            }
        }
    });
    alice.desk.say("hello");
    while !alice.desk.book().is_done() {
        alice.later();
    }
    agent.run(|control| {
        // What Alice announces cites the right one.
        agent.until("it says so", |book| {
            let two = "two directories of the organisation exist";
            matches!(book.standing(), Some(Standing::Paused(why)) if why.en.starts_with(two))
        });
        agent.line.heal();
        let asked = Instant::now();
        let nobody = Point { number: common::at(1), digest: [9; 48].into() };
        assert!(matches!(control.approve(nobody).recv(), Ok(Err(agora::follow::Error::Less))));
        control.approve(right).recv().unwrap().unwrap();
        assert!(asked.elapsed() < Duration::from_secs(5), "it waits for no round");
        agent.until("it goes on", |book| book.follows() && book.notes() == ["hello"]);
    });
}

/// The door answers a first question when a second one comes, then the stop. A keeper waits for
/// the one who asked it. `run` asks that all of them end.
#[test]
fn a_question_that_nobody_takes_does_not_hold_the_stop() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let setup = let_in(&crowd, state.path(), &mut alice).setup;
    let nobody = LogId::try_from("0".repeat(32)).unwrap();
    let control = Arc::new(OnceLock::<Arc<Control>>::new());
    let [waits, busy, asked, free] = [(); 4].map(|()| Arc::new(AtomicBool::new(false)));
    let until_set = |flag: &AtomicBool| until("a flag", || flag.load(Relaxed));
    let came = {
        let (to, nobody) = (control.clone(), nobody.clone());
        let (waits, busy, asked) = (waits.clone(), busy.clone(), asked.clone());
        move || {
            waits.store(true, Relaxed);
            until_set(&busy);
            let answer = to.wait().decide(&nobody, Decision::Forget);
            asked.store(true, Relaxed);
            _ = answer.recv();
        }
    };
    let agent = Machine::new(&crowd, setup, Hooked { came: Box::new(came), ..Hooked::new() });
    // Only a decision reads the directory from its first line.
    let (first, gate) = (format!("/v0/logs/{}/entries?after=0", crowd.g.log), free.clone());
    agent.line.rule(move |_, path| {
        if path == first {
            busy.store(true, Relaxed);
            until_set(&gate);
        }
        None
    });
    agent.run(|running| {
        assert!(control.set(running.clone()).is_ok());
        say(&mut alice, "one");
        until_set(&waits);
        let elsewhere = Point { number: common::at(1), digest: [9; 48].into() };
        let answer = running.approve(elsewhere);
        until_set(&asked);
        running.stop();
        free.store(true, Relaxed);
        assert!(answer.recv().is_ok());
    });
}

/// Each page of the directory says that one more follows. `run` asks for a quick stop.
#[test]
fn a_directory_without_end_does_not_hold_a_stop() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let agent = Machine::new(&crowd, enrol(&crowd, AGENT, state.path()), TestDesk::default());
    let g = &crowd.g;
    let all = g.world.page(&g.admin.id, &g.log, 0).unwrap();
    let (directory, line, mut asked) = (g.log.clone(), all.last().unwrap().clone(), 0);
    agent.line.twist(move |log, page| {
        if *log == directory {
            // Each one is asked for twice.
            let number = common::at(1 + asked / 2);
            page.entries = vec![Slot::Entry(Entry { number, ..line.clone() })];
            page.last = common::at(number.get() + 1).into();
            asked += 1;
        }
    });
    agent.run(|_| until("many pages", || agent.line.reads(&g.log) > 20));
}

/// The one whose relay is away, or that never started, does nothing to the other.
#[test]
fn two_agents_of_one_process_live_and_stop_apart() {
    let crowd = Arc::new(Crowd::new());
    let states = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [one, two] = states
        .each_ref()
        .map(|state| Machine::new(&crowd, enrol(&crowd, AGENT, state.path()), TestDesk::default()));
    one.line.away.store(true, Relaxed);
    two.run(|second| {
        one.run(|first| {
            until("a trouble", || !first.troubles().is_empty());
            until("the key packages", || stock(&two).last_resort);
            let third = tempfile::tempdir().unwrap();
            let setup = Setup { state: third.path().to_owned(), ..one.setup.clone() };
            let connect = |_: &agora_transport::Token| Ok(one.direct());
            let down = up(&setup, Key::Given(&GIVEN), connect, &one.desk, &Arc::default());
            assert!(matches!(down, Err(Down::Vault(_))));
        });
        // The first one has stopped, and this one still answers.
        let log = LogId::try_from("0".repeat(32)).unwrap();
        let answer = second.decide(&log, Decision::Forget).recv().unwrap();
        assert!(matches!(answer, Err(Error::NotWaiting)));
        assert!(second.troubles().is_empty());
    });
}

#[test]
fn a_folder_open_to_others_is_refused() {
    let crowd = Arc::new(Crowd::new());
    for name in ["channels", "directory", "arrivals"] {
        let state = tempfile::tempdir().unwrap();
        let setup = enrol(&crowd, AGENT, state.path());
        let agent = Machine::new(&crowd, setup, TestDesk::default());
        let folder = state.path().join(name);
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o750)).unwrap();
        if name == "arrivals" {
            // The channels do without.
            agent.run(|control| until("a trouble", || !control.troubles().is_empty()));
            continue;
        }
        let connect = |_: &agora_transport::Token| Ok(agent.direct());
        let down = up(&agent.setup, Key::Given(&GIVEN), connect, &agent.desk, &Arc::default());
        assert!(matches!(down, Err(Down::Io(why)) if why.kind() == ErrorKind::PermissionDenied));
    }
}

#[test]
fn a_machine_that_was_not_enrolled_does_not_start() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, AGENT, state.path());
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    let start = |key: &[u8; 32]| {
        let (connect, control) = (|_: &agora_transport::Token| Ok(agent.direct()), Arc::default());
        let down = up(&agent.setup, Key::Given(key), connect, &agent.desk, &control);
        // Nobody is there to answer.
        assert!(control.decide(&crowd.g.log, Decision::Forget).recv().is_err());
        down
    };
    let shut = start(&[8; 32]);
    assert!(matches!(shut, Err(Down::Vault(agora_vault::Error::Authentication))));
    let open = || {
        let (dir, name) = (state.path().join("vault"), vault_name(&agent.setup.device));
        Vault::open(&dir, &name, Key::Given(&GIVEN)).unwrap()
    };
    // The key of someone else is not the one of this seed.
    open().put(KEY, crowd.id(0).pair.key.as_bytes()).unwrap();
    assert!(matches!(start(&GIVEN), Err(Down::Entry(KEY))));
    open().put(KEY, crowd.id(AGENT).pair.key.as_bytes()).unwrap();
    for name in [TOKEN, SEED] {
        open().remove(name).unwrap();
        assert!(matches!(start(&GIVEN), Err(Down::Entry(missing)) if missing == name));
    }
}
