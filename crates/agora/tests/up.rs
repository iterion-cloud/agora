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
    room::Standing,
    up::{Control, Down, KEY, Relay, SEED, Setup, TOKEN, up, vault_name},
};
use agora_client::{Error, Transport};
use agora_contract::{
    ids::{DeviceId, LogId},
    relay::{Audience, Chain, Kind, Ready, Stock, Wait},
};
use agora_vault::{Key, Vault};
use bench::{Player, TestDesk, homes, inside};
use crowd::{AGENT, Crowd};
use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

struct Direct {
    crowd: Arc<Crowd>,
    device: DeviceId,
    away: Arc<AtomicBool>,
}
impl Transport for Direct {
    fn request(&self, how: &str, path: &str, body: Option<&[u8]>) -> Result<(u16, Vec<u8>), Error> {
        if self.away.load(Relaxed) {
            return Err(Error::Transport);
        }
        let answer = self.crowd.g.world.send(&self.device, how, path, body);
        answer.map(|a| (a.status, a.body)).map_err(|_| Error::Transport)
    }
}
impl Relay for Direct {
    fn wait(&self, wait: &Wait, _: Instant) -> Result<Ready, Error> {
        let body = serde_json::to_vec(wait).unwrap();
        let (status, answer) = self.request("POST", "/v0/wait", Some(&body))?;
        assert_eq!(status, 200);
        Ok(serde_json::from_slice(&answer).unwrap())
    }
}

const GIVEN: [u8; 32] = [7; 32];
/// What enrolment leaves on the machine of the agent.
fn enrol(crowd: &Crowd, state: &Path) -> Setup {
    let id = crowd.id(AGENT);
    let vault = state.join("vault");
    DirBuilder::new().recursive(true).mode(0o700).create(&vault).unwrap();
    let mut vault = Vault::create(&vault, &vault_name(id.device), Key::Given(&GIVEN)).unwrap();
    vault.put(SEED, id.pair.seed.as_bytes()).unwrap();
    vault.put(KEY, id.pair.key.as_bytes()).unwrap();
    vault.put(TOKEN, b"iag_test").unwrap();
    Setup {
        state: state.to_owned(),
        device: id.device.clone(),
        organisation: crowd.g.organisation.0.key.fingerprint(),
        directory: crowd.g.log.clone(),
    }
}
struct Machine {
    crowd: Arc<Crowd>,
    setup: Setup,
    desk: TestDesk,
    away: Arc<AtomicBool>,
}
impl Machine {
    fn direct(&self) -> Direct {
        let (crowd, device) = (self.crowd.clone(), self.setup.device.clone());
        Direct { crowd, device, away: self.away.clone() }
    }
    /// Runs the machine around what the test does.
    fn run(&self, test: impl FnOnce(&Arc<Control>)) {
        let control = Arc::new(Control::new());
        thread::scope(|scope| {
            let runs = scope.spawn(|| {
                let connect = |_: &agora_transport::Token| Ok(self.direct());
                up(&self.setup, Key::Given(&GIVEN), connect, &self.desk, &control)
            });
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&control)));
            control.stop();
            let asked = Instant::now();
            runs.join().unwrap().unwrap();
            if let Err(why) = done {
                println!("{:?}\n{}", control.troubles(), self.desk.book().trace.join("\n"));
                std::panic::resume_unwind(why);
            }
            assert!(asked.elapsed() < Duration::from_secs(3), "a stop does not wait for the relay");
        });
    }
    fn until(&self, what: &str, done: impl Fn(&bench::Book) -> bool) {
        until(what, || done(&self.desk.book()));
    }
}
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "never came: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}
fn stock(machine: &Machine) -> Stock {
    let answer = machine.direct().request("GET", "/v0/key-packages", None).unwrap();
    serde_json::from_slice(&answer.1).unwrap()
}
fn stores(state: &Path, log: &LogId) -> usize {
    fs::read_dir(state.join("channels").join(log.as_str())).map_or(0, Iterator::count)
}

#[test]
fn a_machine_comes_in_speaks_stops_and_goes_on() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let log = a.place.log.clone();
    let mut alice = inside(&crowd.g, &a);
    alice.settle();
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, state.path());
    let (desk, away) = (TestDesk::default(), Arc::new(AtomicBool::new(true)));
    let agent = Machine { crowd: crowd.clone(), setup, desk, away };
    let device = agent.setup.device.clone();
    let invite = |alice: &mut Player| {
        let to = std::slice::from_ref(&device);
        alice.keeper.as_mut().unwrap().invite(&alice.way, to).unwrap().unwrap();
        alice.settle();
    };
    agent.run(|control| {
        // The relay is away at first, and what keeps this machine out is told.
        until("a trouble", || !control.troubles().is_empty());
        assert_eq!(stock(&Machine { away: Arc::default(), ..copy(&agent) }).available.get(), 0);
        agent.away.store(false, Relaxed);
        control.news(&log);
        until("the key packages", || stock(&agent).last_resort);
        until("the troubles pass", || control.troubles().is_empty());
        invite(&mut alice);
        control.news(&log);
        agent.until("it is in", |book| book.standing() == Some(&Standing::Follows));
        assert_eq!(agent.desk.book().entered, std::slice::from_ref(&a.machine.id));
        // Nobody rings here: the relay says that the log moved.
        alice.desk.say("hello");
        alice.settle();
        agent.until("a note", |book| book.notes() == ["hello"]);
        agent.desk.say("hello, Alice");
        control.stir()(&log);
        agent.until("the answer", bench::Book::is_done);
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
        agent.until("it is out", bench::Book::is_over);
        invite(&mut alice);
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
/// The store of the channel was made, and the process ended before it wrote down that the
/// welcome had served.
#[test]
fn a_welcome_that_has_served_does_not_bring_a_device_back() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, state.path());
    let (desk, away) = (TestDesk::default(), Arc::default());
    let agent = Machine { crowd: crowd.clone(), setup, desk, away };
    let to = [agent.setup.device.clone()];
    agent.run(|_| until("the key packages", || stock(&agent).last_resort));
    let (kept, before) = (state.path().join("arrivals/state"), state.path().join("before"));
    fs::copy(&kept, &before).unwrap();
    alice.settle();
    alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
    alice.settle();
    let follows = |book: &bench::Book| book.standing() == Some(&Standing::Follows);
    agent.run(|_| agent.until("it is in", follows));
    fs::copy(&before, &kept).unwrap();
    remove(&mut alice, &to[0]);
    agent.run(|control| {
        agent.until("it is out", bench::Book::is_over);
        alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
        alice.settle();
        alice.desk.say("again");
        alice.settle();
        until("it is in again", || {
            control.news(&a.place.log);
            agent.desk.book().notes() == ["again"]
        });
        assert!(agent.desk.book().refused.is_empty());
    });
}
fn copy(machine: &Machine) -> Machine {
    let Machine { crowd, setup, away, .. } = machine;
    let (crowd, setup, away) = (crowd.clone(), setup.clone(), away.clone());
    Machine { crowd, setup, desk: TestDesk::default(), away }
}
fn remove(alice: &mut Player, target: &DeviceId) {
    let (home, id) = (alice.home, alice.id());
    alice.settle();
    alice.keeper = None;
    let place = home.place.clone();
    let device = home.machine.id.clone();
    let mut client =
        agora_client::Client::open(&place.root, place.key, device, place.log.clone()).unwrap();
    client.pull(&alice.way).unwrap();
    client.remove(&id, pair::now(&home.follow.ledger()), target).unwrap();
    drop(client);
    alice.keeper = Some(agora::keeper::Keeper::new(&home.machine, &home.follow, place));
    alice.settle();
}

#[test]
fn a_revocation_wakes_every_channel() {
    let crowd = Arc::new(Crowd::new());
    let [a, b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    alice.settle();
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, state.path());
    let agent =
        Machine { crowd: crowd.clone(), desk: TestDesk::default(), away: Arc::default(), setup };
    // A first run publishes the packages.
    agent.run(|_| until("the key packages", || stock(&agent).last_resort));
    let to = [agent.setup.device.clone()];
    alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
    alice.settle();
    agent.run(|_| {
        agent.until("it is in", |book| book.standing() == Some(&Standing::Follows));
        // The listener takes the directory in its next wait.
        alice.desk.say("a note, so that this wait ends");
        alice.settle();
        agent.until("the note", |book| book.notes().len() == 1);
        let mut ledger = crowd.g.ledger.clone();
        pair::revoke(&crowd.g, &mut ledger, &b.machine.id);
        // It leaves the others up to 10 seconds first, then says it in the channel.
        let me = &agent.setup.device;
        let said = bench::Heard::Control(me.clone(), Kind::Revocation);
        agent.until("Bob is revoked here", |book| book.heard.iter().any(|(_, one)| *one == said));
    });
}

/// A newcomer to the directory leaves its keys in a log of its own.
#[test]
fn the_deposit_of_a_newcomer_is_no_channel() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, state.path());
    let (desk, away) = (TestDesk::default(), Arc::default());
    let agent = Machine { crowd: crowd.clone(), setup, desk, away };
    let (g, me) = (&crowd.g, std::slice::from_ref(&agent.setup.device));
    let make = |audience, first: &[u8]| {
        let log = g.world.channel(&g.admin.id, audience, me).unwrap();
        let (cites, payload) = (Chain::start(&log).position(), first.to_vec().try_into().unwrap());
        g.world.post(&g.admin.id, &log, &g.world.append(Kind::Join, cites, payload)).unwrap();
        log
    };
    let deposit = make(Audience::Members, br#"{"kind":"person"}"#);
    // Anyone could write that in a public channel, which stays one.
    let public = make(Audience::Organisation, br#"{"kind":"person"}"#);
    // The relay lists the logs in their order: once this one was looked at, so was the first.
    let mut frames = std::iter::repeat_with(|| make(Audience::Members, b"\0\0"));
    let frame = frames.find(|log| *log > deposit).unwrap();
    agent.run(|_| {
        until("the others", || [&public, &frame].iter().all(|log| stores(state.path(), log) == 1));
    });
    assert_eq!(stores(state.path(), &deposit), 0);
    let entries = |log| g.world.page(&g.admin.id, log, 0).unwrap().len();
    assert_eq!([entries(&deposit), entries(&frame)], [1, 1]);
}

/// The one whose relay is away, or that never started, does nothing to the other.
#[test]
fn two_agents_of_one_process_live_and_stop_apart() {
    let crowd = Arc::new(Crowd::new());
    let states = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [one, two] = states.each_ref().map(|state| Machine {
        crowd: crowd.clone(),
        desk: TestDesk::default(),
        away: Arc::default(),
        setup: enrol(&crowd, state.path()),
    });
    one.away.store(true, Relaxed);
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
fn a_machine_that_was_not_enrolled_does_not_start() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, state.path());
    let agent =
        Machine { crowd: crowd.clone(), desk: TestDesk::default(), away: Arc::default(), setup };
    let start = |key: &[u8; 32]| {
        let connect = |_: &agora_transport::Token| Ok(agent.direct());
        up(&agent.setup, Key::Given(key), connect, &agent.desk, &Arc::new(Control::new()))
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
