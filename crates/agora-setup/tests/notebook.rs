//! The gestures of the page, over a relay, a daemon and a disk in memory that stop anywhere.

#[path = "../../agora-core/tests/common/mod.rs"]
mod common;

use agora_awslc::AwsLc;
use agora_contract::{
    config::{Active, Config, Home, Rejected},
    directory::{Device, Level, Owner},
    ids::{AgentId, DeviceId, Digest, LogId, Nickname, Number, PersonId, RequestId},
    policy::{Class, InForce, Invited, Policy, Writers},
    relay::{Append, Entry, Position},
};
use agora_core::{
    directory::Ledger,
    ids,
    keys::{Machine, Organisation, Pair, PersonDevice},
};
use agora_setup::{
    deposit::Deposit,
    enrol,
    notebook::{
        Error, GESTURE, GestureId, Goal, Lang, Next, Notebook, Shelf, State, Step, World, found,
        shown,
    },
};
use agora_vault::{Key, Vault};
use common::{at, code, machine, person};
use openmls_traits::{crypto::OpenMlsCrypto, types::SignatureScheme};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::DirBuilderExt,
    rc::Rc,
};
use zeroize::Zeroizing;

#[derive(Debug, PartialEq)]
struct Why(String);
impl From<enrol::Error> for Why {
    fn from(why: enrol::Error) -> Self {
        Self(why.to_string())
    }
}
type Answer<T> = Result<T, Next<Why>>;

/// Stops the program once, before or after one of the things that it writes or sends.
#[derive(Clone, Default)]
struct Power(Rc<Cell<Option<u32>>>);

impl Power {
    /// Does it, unless the program stops before. `None` when the program is stopped.
    fn through<T>(&self, act: impl FnOnce() -> T) -> Option<T> {
        let left = self.0.get();
        if left == Some(0) {
            return None;
        }
        let done = act();
        self.0.set(left.map(|left| left.saturating_sub(2)));
        (left != Some(1)).then_some(done)
    }
}

#[derive(Clone, Default)]
struct Disk {
    file: Rc<RefCell<Option<Vec<u8>>>>,
    /// Every state that it had.
    past: Rc<RefCell<Vec<Vec<u8>>>>,
    power: Power,
}

impl Shelf for Disk {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, agora_vault::Error> {
        Ok(self.file.borrow().clone().map(Zeroizing::new))
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), agora_vault::Error> {
        // The vault adds a few hundred bytes of its own.
        if bytes.len() > (1 << 20) - 1024 {
            return Err(agora_vault::Error::TooLarge);
        }
        let write = || {
            *self.file.borrow_mut() = Some(bytes.to_vec());
            self.past.borrow_mut().push(bytes.to_vec());
        };
        self.power.through(write).ok_or(agora_vault::Error::Random)
    }
}

struct Channel {
    class: Class,
    policy: Option<Policy>,
    home: Option<Home>,
    last: u64,
    members: BTreeSet<DeviceId>,
    followed: Option<Active>,
}

struct Town {
    organisation: Organisation,
    alice: PersonDevice,
    alice_id: PersonId,
    scout: Machine,
    /// The machines of the other agents.
    others: RefCell<BTreeMap<Nickname, Machine>>,
    ledger: RefCell<Ledger>,
    /// What each request carried.
    requests: RefCell<BTreeMap<RequestId, Vec<u8>>>,
    logs: RefCell<BTreeMap<RequestId, LogId>>,
    channels: RefCell<BTreeMap<String, Channel>>,
    text: RefCell<String>,
    approved: Cell<bool>,
    away: RefCell<BTreeSet<DeviceId>>,
    /// Someone else comes in the home just before the next configuration.
    crossed: Cell<bool>,
    /// No configuration is answered.
    mute: Cell<bool>,
    /// The notebook that asks is an older copy.
    old: Cell<bool>,
    disk: Disk,
}

fn holds(key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
    AwsLc.verify_signature(SignatureScheme::MLDSA87, signed, key, signature).is_ok()
}

fn digest(number: Number) -> Digest {
    [u8::try_from(number.get()).unwrap(); 48].into()
}

impl Town {
    /// Alice is not in the directory yet.
    fn empty() -> Self {
        let organisation = Organisation(Pair::generate(&AwsLc).unwrap());
        let ledger = Ledger::new(organisation.0.key.fingerprint(), ids::log(&AwsLc).unwrap());
        Self {
            organisation,
            alice: person(Level::Separate),
            alice_id: ids::person(&AwsLc).unwrap(),
            scout: machine(),
            others: RefCell::default(),
            ledger: RefCell::new(ledger),
            requests: RefCell::default(),
            logs: RefCell::default(),
            channels: RefCell::default(),
            text: RefCell::new("Alice adds scout".into()),
            approved: Cell::default(),
            away: RefCell::default(),
            crossed: Cell::default(),
            mute: Cell::default(),
            old: Cell::default(),
            disk: Disk::default(),
        }
    }

    fn new() -> Self {
        let town = Self::empty();
        for line in town.lines() {
            town.enter(&line).unwrap();
        }
        town
    }

    fn lines(&self) -> [Append; 2] {
        let log = self.ledger.borrow().log().clone();
        found(&log, &self.organisation, &self.alice_id, &self.alice, &code()).unwrap()
    }

    fn enter(&self, line: &Append) -> Result<(), agora_core::directory::Error> {
        let mut ledger = self.ledger.borrow().clone();
        let Append { request, kind, cites, payload } = line.clone();
        let number = at(ledger.position().number.get() + 1);
        let (time, device) = (Number::default(), self.alice.id.clone());
        ledger.read(&Entry { number, time, device, request, kind, cites, payload }, &AwsLc)?;
        *self.ledger.borrow_mut() = ledger;
        Ok(())
    }

    fn book(&self) -> Notebook<Disk> {
        Notebook::open(self.disk.clone(), self.alice.id.clone()).unwrap()
    }

    fn begin(&self, book: &mut Notebook<Disk>, goal: &Goal, now: u64) -> Result<GestureId, Error> {
        let read = goal.digest(&self.text.borrow());
        book.begin(self, goal.clone(), lang("fr"), &read, now.try_into().unwrap())
    }

    fn confirm(&self, book: &mut Notebook<Disk>, id: &GestureId, now: u64) {
        let read = goal(book, id).digest(&self.text.borrow());
        book.confirm(self, id, &read, now.try_into().unwrap()).unwrap();
    }

    fn go(&self, book: &mut Notebook<Disk>, id: &GestureId, now: u64) -> Next<Why> {
        book.go(self, id, Some(&self.alice), now.try_into().unwrap()).unwrap()
    }

    /// Does what each answer asks for, until the gesture is done.
    fn end(&self, book: &mut Notebook<Disk>, id: &GestureId, now: u64) {
        for _ in 0..12 {
            match self.go(book, id, now) {
                Next::Done => return,
                Next::Confirm => self.confirm(book, id, now),
                Next::Approve => self.approved.set(true),
                Next::Start(device) => _ = self.away.borrow_mut().remove(&device),
                Next::Later => {}
                Next::Refused(_) if self.old.get() => {}
                other => panic!("{other:?}"),
            }
        }
        panic!("it does not end: {:?}", book.gestures());
    }

    fn home(&self, agent: &AgentId) -> String {
        let channels = self.channels.borrow();
        let of = |c: &Channel| c.policy.as_ref().and_then(|p| p.home.clone());
        channels.iter().find(|(_, c)| of(c).as_ref() == Some(agent)).unwrap().0.clone()
    }

    /// What is sent is written already.
    fn send<T>(&self, step: &Step, piece: &str, act: impl FnOnce() -> Answer<T>) -> Answer<T> {
        let written = self.book();
        let is =
            |g: &agora_setup::notebook::Gesture| g.steps().contains(&(step.clone(), State::Asked));
        assert!(written.gestures().iter().any(is), "{step:?} was sent and is not written");
        let file = String::from_utf8(self.disk.file.borrow().clone().unwrap()).unwrap();
        assert!(file.contains(piece), "{step:?} was sent and its piece is not written");
        let stopped = || Err(Next::Refused(Why("stopped".into())));
        self.disk.power.through(act).unwrap_or_else(stopped)
    }

    /// True when this request is new, and `None` when it carried something else.
    fn carries(&self, request: &RequestId, content: &[u8]) -> Option<bool> {
        let mut requests = self.requests.borrow_mut();
        let new = !requests.contains_key(request);
        let same = requests.entry(request.clone()).or_insert_with(|| content.to_vec()) == content;
        assert!(same || self.old.get(), "signed twice");
        same.then_some(new)
    }

    /// The agents of the directory, the homes, and the configurations that count.
    fn counts(&self) -> [usize; 3] {
        let ledger = self.ledger.borrow();
        let last = at(ledger.position().number.get());
        let agents = ledger.enrolled(&self.scout.id, last).map_or(0, |_| 1);
        let channels = self.channels.borrow();
        let homes = channels.values().filter(|c| c.home.is_some()).count();
        [agents, homes, channels.values().filter(|c| c.followed.is_some()).count()]
    }
}

impl World for Town {
    type Why = Why;

    fn text(&self, _: &Goal, lang: &Lang) -> String {
        let text = self.text.borrow().clone();
        if lang.as_str() == "fr" { text } else { format!("{lang}: {text}") }
    }

    fn machine(&self, name: &Nickname) -> Answer<Deposit> {
        self.send(&Step::Machine, "", || {
            if !self.approved.get() {
                return Err(Next::Approve);
            }
            if name.as_str() == "scout" {
                return Ok(Deposit::machine(&self.scout));
            }
            let mut others = self.others.borrow_mut();
            Ok(Deposit::machine(others.entry(name.clone()).or_insert_with(machine)))
        })
    }

    fn directory(&self) -> Answer<Ledger> {
        Ok(self.ledger.borrow().clone())
    }

    fn post(&self, line: &Append) -> Answer<Ledger> {
        let payload = String::from(line.payload.clone());
        self.send(&Step::Line, &payload, || {
            match self.carries(&line.request, payload.as_bytes()) {
                None => return Err(Next::Refused(Why("reused".into()))),
                Some(true) => {
                    self.enter(line).map_err(|why| Next::Refused(Why(why.to_string())))?
                }
                Some(false) => {}
            }
            self.directory()
        })
    }

    fn make(&self, request: &RequestId, class: Class) -> Answer<LogId> {
        self.send(&Step::Make, "", || {
            let mut logs = self.logs.borrow_mut();
            let log = logs.entry(request.clone()).or_insert_with(|| ids::log(&AwsLc).unwrap());
            let new = || Channel {
                class,
                policy: None,
                home: None,
                last: 0,
                members: BTreeSet::new(),
                followed: None,
            };
            self.channels.borrow_mut().entry(log.to_string()).or_insert_with(new);
            Ok(log.clone())
        })
    }

    fn open(&self, log: &LogId, sealed: &[u8]) -> Answer<()> {
        self.send(&Step::Open, &base64(sealed), || {
            let owner = Owner::Person(self.alice_id.clone());
            let invited = Invited { author: &owner, newcomer: &owner };
            let ledger = self.ledger.borrow();
            let last = at(ledger.position().number.get());
            let key = |device: &DeviceId| {
                let Device { owner, authority, .. } = ledger.device(device, last)?;
                Some((owner.person().clone(), authority.clone()?))
            };
            let policy = InForce::open(sealed, log, invited, key, holds).unwrap().policy;
            let mut channels = self.channels.borrow_mut();
            let channel = channels.get_mut(log.as_str()).unwrap();
            assert_eq!(policy.class, channel.class);
            if channel.policy.is_none() {
                channel.home =
                    policy.home.clone().map(|a| Home::new(a, self.alice_id.clone(), 0u8.into()));
                channel.policy = Some(policy);
            } else {
                assert_eq!(channel.policy, Some(policy));
            }
            Ok(())
        })
    }

    fn invite(&self, log: &LogId, device: &DeviceId) -> Answer<()> {
        self.send(&Step::Enter(Some(device.clone())), "", || {
            if self.away.borrow().contains(device) {
                return Err(Next::Start(device.clone()));
            }
            let mut channels = self.channels.borrow_mut();
            let channel = channels.get_mut(log.as_str()).unwrap();
            assert!(channel.policy.is_some());
            if channel.members.insert(device.clone()) {
                channel.lets_in();
            }
            Ok(())
        })
    }

    fn end(&self, agent: &AgentId) -> Answer<Position> {
        let home = self.home(agent);
        let number = Number::try_from(self.channels.borrow()[&home].last).unwrap();
        Ok(Position { number, digest: digest(number) })
    }

    fn configure(&self, agent: &AgentId, request: &RequestId, sealed: &[u8]) -> Answer<bool> {
        let (sent, home) = (base64(sealed), self.home(agent));
        self.send(&Step::Configure, &sent, || {
            if self.mute.get() {
                return Err(Next::Later);
            }
            let mut channels = self.channels.borrow_mut();
            let channel = channels.get_mut(&home).unwrap();
            let same = |f: &Option<Active>| f.as_ref().is_some_and(|f| f.config == file(sealed));
            if self.carries(request, sent.as_bytes()) != Some(true) {
                return Ok(same(&channel.followed));
            }
            if self.crossed.take() {
                channel.lets_in();
            }
            channel.last += 1;
            let (ledger, at_) = (self.ledger.borrow(), Number::try_from(channel.last).unwrap());
            let last = at(ledger.position().number.get());
            let device = |device: &DeviceId| ledger.device(device, last);
            let known = |number| Some(digest(number));
            let author = (at_, &self.alice.id);
            match channel.home.as_mut().unwrap().follow(author, sealed, known, device, holds) {
                Ok(active) => channel.followed = Some(active),
                Err(why) => assert_eq!(why, Rejected::After),
            }
            Ok(same(&channel.followed))
        })
    }
}

impl Channel {
    fn lets_in(&mut self) {
        self.last += 1;
        if let Some(home) = &mut self.home {
            home.lets_in(self.last.try_into().unwrap());
        }
    }
}

/// The file of a sealed configuration: the second of its three fields.
fn file(sealed: &[u8]) -> Config {
    let first = |rest: &[u8]| {
        let size = u64::from_be_bytes(rest[..8].try_into().unwrap());
        let (one, rest) = rest[8..].split_at(size.try_into().unwrap());
        (one.to_vec(), rest.to_vec())
    };
    Active::read(&first(&first(sealed).1).0).unwrap().config
}

fn lang(lang: &str) -> Lang {
    lang.to_owned().try_into().unwrap()
}

fn base64(bytes: &[u8]) -> String {
    agora_contract::ids::Payload::try_from(bytes.to_vec()).unwrap().into()
}

fn goal(book: &Notebook<Disk>, id: &GestureId) -> Goal {
    book.gestures().iter().find(|g| g.id() == id).unwrap().goal().clone()
}

fn agent(name: &str) -> Goal {
    let config = Config::read(br#"{"version":"agora.config/0"}"#).unwrap();
    Goal::Agent { name: name.to_owned().try_into().unwrap(), config, channels: BTreeMap::new() }
}

fn channel(guests: &[DeviceId]) -> Goal {
    Goal::Channel {
        name: "equipe".to_owned().try_into().unwrap(),
        class: Class::Internal,
        writers: Writers::Everyone,
        guests: guests.to_vec(),
    }
}

fn number(now: u64) -> Number {
    now.try_into().unwrap()
}

/// Begins, or goes on with what the disk has, until the end.
fn whole(town: &Town, goal: &Goal) {
    let mut book = town.book();
    let id = match book.gestures().first() {
        Some(gesture) => gesture.id().clone(),
        None => town.begin(&mut book, goal, 0).unwrap(),
    };
    town.end(&mut book, &id, 0);
    assert!(town.book().gestures().is_empty());
}

/// Runs until the power goes, or until the end: true.
fn until_the_power_goes(town: &Town, goal: &Goal, now: u64) -> bool {
    let mut book = town.book();
    let id = match book.gestures().first() {
        Some(gesture) => gesture.id().clone(),
        None => match town.begin(&mut book, goal, now) {
            Ok(id) => id,
            Err(why) => {
                assert!(matches!(why, Error::Vault(_)), "{why}");
                return false;
            }
        },
    };
    loop {
        match book.go(town, &id, Some(&town.alice), number(now)) {
            Ok(Next::Done) => return true,
            Ok(Next::Approve) => town.approved.set(true),
            Ok(Next::Later) => {}
            Ok(Next::Confirm) => {
                let read = goal.digest(&town.text.borrow());
                if book.confirm(town, &id, &read, number(now)).is_err() {
                    return false;
                }
            }
            Ok(Next::Refused(why)) => {
                assert_eq!(why.0, "stopped");
                return false;
            }
            Err(Error::Vault(_)) => return false,
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_stop_anywhere_changes_nothing() {
    let guests = [machine().id, machine().id];
    for which in 0..3 {
        for left in 0.. {
            let town = if which == 0 { Town::empty() } else { Town::new() };
            let goal = match which {
                0 => Goal::Found { lines: town.lines() },
                1 => agent("scout"),
                _ => channel(&guests),
            };
            let before = town.ledger.borrow().position().number.get();
            town.disk.power.0.set(Some(left));
            let done = until_the_power_goes(&town, &goal, 0);
            town.disk.power.0.set(None);
            if !done {
                // The power may go after the last thing that is written.
                if left == 0
                    || town.disk.file.borrow().is_none()
                    || !town.book().gestures().is_empty()
                {
                    whole(&town, &goal);
                }
            }
            let lines = town.ledger.borrow().position().number.get() - before;
            let made = town.channels.borrow().len();
            match which {
                0 => {
                    assert_eq!((lines, made), (2, 0));
                    assert!(town.ledger.borrow().settled());
                }
                1 => assert_eq!((lines, made, town.counts()), (1, 1, [1, 1, 1])),
                _ => {
                    assert_eq!((lines, made), (0, 1));
                    let channels = town.channels.borrow();
                    assert!(
                        channels.values().all(|c| c.members == guests.iter().cloned().collect())
                    );
                }
            }
            if done {
                assert!(left > 10, "{left}");
                break;
            }
        }
    }
}

/// The same numbers for the same seed.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        u32::try_from(self.0 % u64::from(sides)).unwrap()
    }
}

#[test]
fn any_history_ends_with_one_agent_and_one_home() {
    for seed in 1..=60 {
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed));
        let (town, goal, mut now) = (Town::new(), agent("scout"), 10_000);
        for _ in 0..12 {
            match dice.roll(6) {
                0 => now += u64::from(dice.roll(1500)),
                1 => now -= u64::from(dice.roll(700)),
                2 => town.crossed.set(true),
                3 => *town.text.borrow_mut() = format!("scout, {}", dice.roll(3)),
                4 => {
                    let mut book = town.book();
                    if let Some(gesture) = book.gestures().first() {
                        let id = gesture.id().clone();
                        book.forget(&id).unwrap();
                    }
                }
                _ => {}
            }
            town.disk.power.0.set(Some(dice.roll(24)));
            until_the_power_goes(&town, &goal, now);
            town.disk.power.0.set(None);
        }
        whole_at(&town, &goal, now);
        assert_eq!((town.counts(), town.channels.borrow().len()), ([1, 1, 1], 1), "seed {seed}");
    }
}

fn whole_at(town: &Town, goal: &Goal, now: u64) {
    let mut book = town.book();
    let id = match book.gestures().first() {
        Some(gesture) => gesture.id().clone(),
        None => town.begin(&mut book, goal, now).unwrap(),
    };
    town.end(&mut book, &id, now);
}

#[test]
fn an_older_copy_adds_nothing() {
    let town = Town::new();
    whole(&town, &agent("scout"));
    let (past, lines) = (town.disk.past.take(), town.ledger.borrow().position());
    town.old.set(true);
    for (i, copy) in past.into_iter().enumerate() {
        *town.disk.file.borrow_mut() = Some(copy);
        if town.book().gestures().is_empty() {
            continue;
        }
        whole(&town, &agent("scout"));
        assert_eq!((town.counts(), town.channels.borrow().len()), ([1, 1, 1], 1), "copy {i}");
        assert_eq!(town.ledger.borrow().position(), lines, "copy {i}");
    }
}

#[test]
fn an_older_copy_never_gives_a_request_twice() {
    // The relay had the line, and the copy of the disk is of before the signature.
    let town = Town::new();
    town.approved.set(true);
    let mut book = town.book();
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    let copy = town.disk.file.borrow().clone();
    let hidden = town.ledger.borrow().clone();
    town.end(&mut book, &id, 0);
    let known = town.requests.borrow().len();
    *town.disk.file.borrow_mut() = copy;
    // A server that is behind does not show the line yet.
    *town.ledger.borrow_mut() = hidden;
    town.old.set(true);
    assert_eq!(town.go(&mut town.book(), &id, 0), Next::Refused(Why("reused".into())));
    assert_eq!(town.requests.borrow().len(), known);
}

#[test]
fn what_is_not_signed_is_confirmed_again() {
    let town = Town::new();
    let mut book = town.book();
    let id = town.begin(&mut book, &agent("scout"), 1000).unwrap();
    assert_eq!(town.go(&mut book, &id, 1000), Next::Approve);
    town.approved.set(true);
    let sent = || town.requests.borrow().len();
    // The clock went forward, during a sleep too, or back.
    assert_eq!(town.go(&mut book, &id, 1001 + GESTURE), Next::Confirm);
    assert_eq!(town.go(&mut book, &id, 999), Next::Confirm);
    // Someone changed what the text says.
    *town.text.borrow_mut() = "Alice adds scout, who writes everywhere".into();
    assert_eq!(town.go(&mut book, &id, 1000), Next::Confirm);
    let old = agent("scout").digest("Alice adds scout");
    assert!(matches!(book.confirm(&town, &id, &old, number(1000)), Err(Error::Changed)));
    assert_eq!((sent(), town.go(&mut book, &id, 1000)), (0, Next::Confirm));
    town.confirm(&mut book, &id, 5000);
    town.away.borrow_mut().insert(town.scout.id.clone());
    // The last second counts.
    assert_eq!(town.go(&mut book, &id, 5000 + GESTURE), Next::Start(town.scout.id.clone()));
    town.away.borrow_mut().clear();
    assert_eq!(town.go(&mut book, &id, 5001 + GESTURE), Next::Confirm);
    town.confirm(&mut book, &id, 9000);
    assert_eq!(town.go(&mut book, &id, 9000), Next::Done);
}

#[test]
fn only_the_open_session_of_this_device_signs() {
    let town = Town::new();
    town.approved.set(true);
    let mut book = town.book();
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    assert_eq!(book.go(&town, &id, None, number(0)).unwrap(), Next::Unlock);
    let other = person(Level::Separate);
    assert_eq!(book.go(&town, &id, Some(&other), number(0)).unwrap(), Next::Unlock);
    assert!(town.requests.borrow().is_empty());
    // What is signed leaves without the person, however late.
    let lines = Town::empty();
    let mut book = lines.book();
    let goal = Goal::Found { lines: lines.lines() };
    let id = lines.begin(&mut book, &goal, 0).unwrap();
    assert_eq!(book.go(&lines, &id, None, number(1 << 40)).unwrap(), Next::Done);
}

#[test]
fn a_signed_line_leaves_as_it_is_once_the_session_is_closed() {
    let town = Town::new();
    town.approved.set(true);
    let mut book = town.book();
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    // The machine is asked for and there, then the line is signed: the power goes at its sending.
    town.disk.power.0.set(Some(8));
    assert_eq!(town.go(&mut book, &id, 0), Next::Refused(Why("stopped".into())));
    town.disk.power.0.set(None);
    assert!(town.requests.borrow().is_empty());
    let mut book = town.book();
    // The home is not signed yet.
    assert_eq!(book.go(&town, &id, None, number(1 << 40)).unwrap(), Next::Unlock);
    assert_eq!(town.counts(), [1, 0, 0]);
}

#[test]
fn a_guest_who_is_away_holds_nobody_back() {
    let town = Town::new();
    let guests = [machine().id, machine().id, machine().id];
    town.away.borrow_mut().insert(guests[0].clone());
    let mut book = town.book();
    let id = town.begin(&mut book, &channel(&guests), 0).unwrap();
    assert_eq!(town.go(&mut book, &id, 0), Next::Start(guests[0].clone()));
    let steps = book.gestures()[0].steps();
    let entered = |i: usize| (Step::Enter(Some(guests[i].clone())), (steps[i + 2].1));
    assert_eq!(steps[2..], [entered(0), entered(1), entered(2)]);
    let states: Vec<_> = steps.iter().map(|(_, state)| *state).collect();
    assert_eq!(states, [State::Done, State::Done, State::Asked, State::Done, State::Done]);
    // Days later, and nobody has anything to confirm.
    town.away.borrow_mut().clear();
    assert_eq!(book.go(&town, &id, None, number(1 << 40)).unwrap(), Next::Done);
}

#[test]
fn an_agent_begun_again_is_the_same_one() {
    // Forgotten after each thing that was written or sent.
    for left in 2.. {
        let town = Town::new();
        town.approved.set(true);
        town.disk.power.0.set(Some(left));
        let done = until_the_power_goes(&town, &agent("scout"), 0);
        town.disk.power.0.set(None);
        let mut book = town.book();
        if let Some(gesture) = book.gestures().first() {
            let (id, steps) = (gesture.id().clone(), gesture.steps());
            let gone = book.forget(&id).unwrap();
            assert_eq!(gone.steps(), steps);
            assert!(town.book().gestures().is_empty());
            if town.counts()[0] == 1 {
                assert_ne!(steps[1].1, State::Ahead, "what left is said");
            }
            assert!(matches!(book.forget(&id), Err(Error::Unknown)));
        }
        whole(&town, &agent("scout"));
        assert_eq!((town.counts(), town.channels.borrow().len()), ([1, 1, 1], 1), "{left}");
        if done {
            break;
        }
    }
}

#[test]
fn a_configuration_that_comes_too_late_is_signed_again() {
    let town = Town::new();
    town.approved.set(true);
    town.crossed.set(true);
    let mut book = town.book();
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    assert_eq!(town.go(&mut book, &id, 0), Next::Later);
    let sent = town.requests.borrow().len();
    // It is one more signature, so the confirmation counts.
    assert_eq!(town.go(&mut book, &id, GESTURE + 1), Next::Confirm);
    town.confirm(&mut book, &id, GESTURE + 1);
    assert_eq!(town.go(&mut book, &id, GESTURE + 1), Next::Done);
    assert_eq!((town.requests.borrow().len(), town.counts()), (sent + 1, [1, 1, 1]));
}

#[test]
fn a_gesture_begins_once_as_it_was_read() {
    let town = Town::new();
    let mut book = town.book();
    let read = agent("scout").digest("another text");
    let begun = book.begin(&town, agent("scout"), lang("fr"), &read, number(0));
    assert!(matches!(begun, Err(Error::Changed)));
    let read = agent("other").digest("Alice adds scout");
    let begun = book.begin(&town, agent("scout"), lang("fr"), &read, number(0));
    assert!(matches!(begun, Err(Error::Changed)));

    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    // The same agent with another file is the same gesture too.
    let config = Config::read(br#"{"version":"agora.config/0","preset":"quiet"}"#).unwrap();
    let Goal::Agent { name, channels, .. } = agent("scout") else { panic!() };
    let again = Goal::Agent { name, config, channels };
    let begun = town.begin(&mut book, &again, 0);
    assert!(matches!(begun, Err(Error::UnderWay(under)) if under == id));
    town.begin(&mut book, &agent("other"), 0).unwrap();
    town.begin(&mut book, &channel(&[]), 0).unwrap();
    assert!(matches!(town.begin(&mut book, &channel(&[]), 0), Err(Error::UnderWay(_))));
    town.begin(&mut book, &Goal::Found { lines: town.lines() }, 0).unwrap();
    let begun = town.begin(&mut book, &Goal::Found { lines: town.lines() }, 0);
    assert!(matches!(begun, Err(Error::UnderWay(_))));

    // A channel that the file does not name: no client would follow it.
    let Goal::Agent { config, .. } = agent("scout") else { panic!() };
    let extra = [("equipe".to_owned().try_into().unwrap(), ids::log(&AwsLc).unwrap())];
    let name = "third".to_owned().try_into().unwrap();
    let wrong = Goal::Agent { name, config, channels: extra.into() };
    assert!(matches!(town.begin(&mut book, &wrong, 0), Err(Error::Configuration)));
    assert_eq!(town.book().gestures(), book.gestures());
    assert_eq!(book.gestures().len(), 4);
}

/// A file whose size is all in the part that is signed again.
fn with_people(name: &str, count: u16) -> Goal {
    let people = (0..count).map(|i| format!(r#""{:a<20}{i:0>4}":{{"person":"{i:0>32}"}}"#, "p"));
    let people: Vec<_> = people.collect();
    let config = format!(r#"{{"version":"agora.config/0","people":{{{}}}}}"#, people.join(","));
    let config = Config::read(config.as_bytes()).unwrap();
    Goal::Agent { name: name.to_owned().try_into().unwrap(), config, channels: BTreeMap::new() }
}

#[test]
fn what_begins_has_the_room_to_end() {
    // What weighs is the signatures, then the file.
    for (count, least) in [(1, 10), (1200, 2)] {
        let town = Town::new();
        town.approved.set(true);
        let mut book = town.book();
        let mut begun = vec![];
        let full = loop {
            match town.begin(&mut book, &with_people(&format!("a{}", begun.len()), count), 0) {
                Ok(id) => begun.push(id),
                Err(why) => break why,
            }
        };
        assert!(matches!(full, Error::Full), "{full}");
        assert!(begun.len() >= least, "{}", begun.len());
        // A longer text does not take the room of the others.
        let short = town.text.replace("é".repeat(200_000));
        let read = goal(&book, &begun[0]).digest(&town.text.borrow());
        assert!(matches!(book.confirm(&town, &begun[0], &read, number(0)), Err(Error::Full)));
        town.text.replace(short);
        // All of them hold all that they sign at the same time.
        town.mute.set(true);
        for id in &begun {
            assert_eq!(town.go(&mut book, id, 0), Next::Later);
        }
        assert!(book.gestures().iter().all(|g| g.steps()[5].1 == State::Asked));
        // With the same text, a confirmation takes no more room.
        for id in &begun {
            town.confirm(&mut book, id, 0);
        }
        town.mute.set(false);
        for id in &begun[1..] {
            assert_eq!(town.go(&mut book, id, 0), Next::Done);
        }
        town.begin(&mut book, &with_people("last", count), 0).unwrap();
    }
}

#[test]
fn a_real_vault_keeps_it() {
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().join("vault");
    fs::DirBuilder::new().mode(0o700).create(&folder).unwrap();
    let key = [7; 32];
    let vault = Vault::create(&folder, "page-notebook", Key::Given(&key)).unwrap();
    let town = Town::new();
    let mut book = Notebook::open(vault, town.alice.id.clone()).unwrap();
    let read = channel(&[]).digest(&town.text.borrow());
    let id = book.begin(&town, channel(&[]), lang("fr"), &read, number(0)).unwrap();
    drop(book);
    let vault = Vault::open(&folder, "page-notebook", Key::Given(&key)).unwrap();
    let mut book = Notebook::open(vault, town.alice.id.clone()).unwrap();
    assert_eq!(book.gestures()[0].id(), &id);
    book.forget(&id).unwrap();
}

#[test]
fn another_file_is_not_a_notebook() {
    let town = Town::new();
    town.begin(&mut town.book(), &agent("scout"), 0).unwrap();
    let good = String::from_utf8(town.disk.file.borrow().clone().unwrap()).unwrap();
    let page = r#"{"asked":false,"void":0}"#;
    for (old, new) in [
        ("agora.notebook/0", "agora.notebook/1"),
        ("\"gestures\"", "\"more\":1,\"gestures\""),
        (&format!("{page},{page}]") as &str, &format!("{page}]") as &str),
    ] {
        assert!(good.contains(old), "{old}");
        let bad = good.replacen(old, new, 1).into_bytes();
        *town.disk.file.borrow_mut() = Some(bad);
        let opened = Notebook::open(town.disk.clone(), town.alice.id.clone());
        assert!(matches!(opened, Err(Error::Format)), "{new}");
    }
}

#[test]
fn a_directory_that_does_not_know_this_device_signs_nothing() {
    let town = Town::new();
    town.approved.set(true);
    let mut book = Notebook::open(town.disk.clone(), machine().id).unwrap();
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    let next = town.go(&mut book, &id, 0);
    assert_eq!(next, Next::Refused(enrol::Error::Revoked.into()));
    // During a restore, or before the first line, it may pass later.
    *town.ledger.borrow_mut() = Town::empty().ledger.into_inner();
    let next = town.go(&mut book, &id, 0);
    assert_eq!(next, Next::Later);
}

#[test]
fn what_is_in_memory_is_on_the_disk() {
    let town = Town::new();
    let mut book = town.book();
    town.disk.power.0.set(Some(0));
    assert!(matches!(town.begin(&mut book, &agent("scout"), 0), Err(Error::Vault(_))));
    assert!(book.gestures().is_empty());
    town.disk.power.0.set(None);
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    town.disk.power.0.set(Some(0));
    assert!(matches!(book.forget(&id), Err(Error::Vault(_))));
    assert_eq!(book.gestures(), town.book().gestures());
}

fn settings(agent: &AgentId, preset: &str) -> Goal {
    let config = format!(r#"{{"version":"agora.config/0","preset":"{preset}"}}"#);
    let config = Config::read(config.as_bytes()).unwrap();
    Goal::Settings { agent: agent.clone(), config, channels: BTreeMap::new() }
}

#[test]
fn an_agent_gets_other_settings_whatever_stops_the_program() {
    for left in 0.. {
        let town = Town::new();
        whole(&town, &agent("scout"));
        let homes = town.channels.borrow();
        let of = homes.values().next().unwrap().policy.as_ref().unwrap().home.clone().unwrap();
        drop(homes);
        let sent = town.requests.borrow().len();
        // Someone comes in the home first, so the file is signed twice.
        town.crossed.set(true);
        town.disk.power.0.set(Some(left));
        let done = until_the_power_goes(&town, &settings(&of, "quiet"), 0);
        town.disk.power.0.set(None);
        let quiet = || {
            let channels = town.channels.borrow();
            let followed = channels.values().next().unwrap().followed.clone().unwrap();
            serde_json::to_value(followed.config).unwrap()["preset"] == "quiet"
        };
        if !quiet() || !town.book().gestures().is_empty() {
            whole(&town, &settings(&of, "quiet"));
        }
        assert!(quiet());
        assert_eq!((town.requests.borrow().len(), town.counts()), (sent + 2, [1, 1, 1]), "{left}");
        if done {
            break;
        }
    }
}

#[test]
fn settings_are_one_gesture_for_each_agent() {
    let town = Town::new();
    let mut book = town.book();
    let [one, two] = [0, 1].map(|_| ids::agent(&AwsLc).unwrap());
    let id = town.begin(&mut book, &settings(&one, "quiet"), 0).unwrap();
    let begun = town.begin(&mut book, &settings(&one, "careful"), 0);
    assert!(matches!(begun, Err(Error::UnderWay(under)) if under == id));
    town.begin(&mut book, &settings(&two, "quiet"), 0).unwrap();
    // A channel that the file does not name.
    let Goal::Settings { agent, config, .. } = settings(&ids::agent(&AwsLc).unwrap(), "quiet")
    else {
        panic!()
    };
    let extra = [("equipe".to_owned().try_into().unwrap(), ids::log(&AwsLc).unwrap())];
    let wrong = Goal::Settings { agent, config, channels: extra.into() };
    assert!(matches!(town.begin(&mut book, &wrong, 0), Err(Error::Configuration)));
}

#[test]
fn a_gesture_keeps_the_language_that_was_read() {
    let town = Town::new();
    town.approved.set(true);
    let mut book = town.book();
    let french = agent("scout").digest("Alice adds scout");
    let begun = book.begin(&town, agent("scout"), lang("en"), &french, number(0));
    assert!(matches!(begun, Err(Error::Changed)));
    let english = agent("scout").digest("en: Alice adds scout");
    let id = book.begin(&town, agent("scout"), lang("en"), &english, number(0)).unwrap();
    let mut book = town.book();
    assert_eq!(book.gestures()[0].lang(), &lang("en"));
    assert!(matches!(book.confirm(&town, &id, &french, number(0)), Err(Error::Changed)));
    book.confirm(&town, &id, &english, number(0)).unwrap();
    assert_eq!(town.go(&mut book, &id, 0), Next::Done);
}

#[test]
fn what_is_shown_is_told_apart_from_the_text() {
    assert_ne!(shown(b"draft", "text"), shown(b"draftt", "ext"));
    let json = serde_json::to_vec(&agent("scout")).unwrap();
    assert_eq!(shown(&json, "text"), agent("scout").digest("text"));
}
