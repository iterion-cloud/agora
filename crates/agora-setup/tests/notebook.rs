//! The gestures of the page, over a relay, a daemon and a disk in memory that stop anywhere.

#[path = "../../agora-core/tests/common/mod.rs"]
mod common;

use agora_awslc::AwsLc;
use agora_contract::{
    config::{Active, Config, Home, Rejected},
    directory::{Device, Level, Owner},
    ids::{
        AgentId, DeviceId, Digest, EntryNumber, LogId, MessageId, Nickname, Number, PersonId,
        RequestId,
    },
    message::{Configuration, Content, Identity, MESSAGE_BYTES, Message},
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
        Error, GESTURE, Gesture, GestureId, Goal, Lang, Missing, Next, Notebook, Shelf, State,
        Step, World, found, shown,
    },
};
use agora_vault::{Key, Vault};
use common::{at, code, machine, person};
use openmls_traits::{crypto::OpenMlsCrypto, types::SignatureScheme};
use std::{
    cell::{Cell, RefCell, RefMut},
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::DirBuilderExt,
    rc::Rc,
};
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq)]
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
    /// How far the page has read it.
    read: u64,
    members: BTreeSet<DeviceId>,
    followed: Option<Active>,
    /// The stops, and the configurations that took effect.
    events: Vec<(u64, &'static str)>,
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
    /// Agora does not run there.
    away: RefCell<BTreeSet<DeviceId>>,
    /// The directory has revoked these: nobody lets them in.
    revoked: RefCell<BTreeSet<DeviceId>>,
    /// Whom each request let in, and how many changes that took.
    let_in: RefCell<BTreeMap<RequestId, BTreeSet<DeviceId>>>,
    changes: Cell<u32>,
    /// Which configurations took effect.
    fates: RefCell<BTreeMap<RequestId, bool>>,
    /// How far the home was read when the text of each file was shown.
    shown: RefCell<BTreeMap<String, u64>>,
    /// What the directory answers, when it is not the ledger.
    hidden: RefCell<Option<Next<Why>>>,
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
            revoked: RefCell::default(),
            let_in: RefCell::default(),
            changes: Cell::default(),
            fates: RefCell::default(),
            shown: RefCell::default(),
            hidden: RefCell::default(),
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

    /// The program shows the text of this goal, and the person reads it.
    fn shows(&self, goal: &Goal) -> Digest {
        if let Goal::Agent { config, .. } | Goal::Settings { config, .. } = goal {
            let read = self.home_of(goal).map_or(0, |home| self.channels.borrow()[&home].read);
            self.shown.borrow_mut().insert(key(config), read);
        }
        goal.digest(&self.text(goal, &lang("fr")))
    }

    fn begin(&self, book: &mut Notebook<Disk>, goal: &Goal, now: u64) -> Result<GestureId, Error> {
        book.begin(self, goal.clone(), lang("fr"), &self.shows(goal), number(now))
    }

    fn confirm(&self, book: &mut Notebook<Disk>, id: &GestureId, now: u64) {
        book.confirm(self, id, &self.shows(&goal(book, id)), number(now)).unwrap();
    }

    fn go(&self, book: &mut Notebook<Disk>, id: &GestureId, now: u64) -> Next<Why> {
        book.go(self, id, Some(&self.alice), number(now)).unwrap()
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

    fn home(&self, agent: &AgentId) -> Option<String> {
        let channels = self.channels.borrow();
        let of = |c: &Channel| c.policy.as_ref().and_then(|p| p.home.clone());
        channels.iter().find(|(_, c)| of(c).as_ref() == Some(agent)).map(|(log, _)| log.clone())
    }

    fn home_of(&self, goal: &Goal) -> Option<String> {
        let machine = match goal {
            Goal::Settings { agent, .. } => return self.home(agent),
            Goal::Agent { name, .. } if name.as_str() == "scout" => self.scout.id.clone(),
            Goal::Agent { name, .. } => self.others.borrow().get(name)?.id.clone(),
            _ => return None,
        };
        let ledger = self.ledger.borrow();
        let last = EntryNumber::try_from(ledger.position().number.get()).ok()?;
        let Owner::Agent(agent, _) = &ledger.enrolled(&machine, last)?.owner else { return None };
        self.home(agent)
    }

    /// The person confirms this on another device, that has read the home to its end.
    fn elsewhere(&self, config: Config) {
        let (agent, mut home) = self.only();
        let (by, after) = (self.alice.id.clone(), home.position());
        let active = Active { agent, config, channels: BTreeMap::new(), by, after };
        let active = serde_json::to_vec(&active).unwrap();
        let sealed = self.alice.authority().configuration(&AwsLc, &active).unwrap();
        assert!(home.takes(self, &sealed));
    }

    /// The only agent, and its home.
    fn only(&self) -> (AgentId, RefMut<'_, Channel>) {
        let home = RefMut::map(self.channels.borrow_mut(), |channels| {
            channels.values_mut().find(|c| c.home.is_some()).expect("a home")
        });
        (home.policy.as_ref().unwrap().home.clone().unwrap(), home)
    }

    /// What is sent is written already.
    fn send<T>(&self, steps: &[Step], piece: &str, act: impl FnOnce() -> Answer<T>) -> Answer<T> {
        let written = self.book();
        for step in steps {
            let is = |g: &Gesture| g.steps().contains(&(step.clone(), State::Asked));
            assert!(written.gestures().iter().any(is), "{step:?} was sent and is not written");
        }
        let file = String::from_utf8(self.disk.file.borrow().clone().unwrap()).unwrap();
        assert!(file.contains(piece), "{steps:?} was sent and its piece is not written");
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

    fn text(&self, goal: &Goal, lang: &Lang) -> String {
        let channels = self.channels.borrow();
        let last = self.home_of(goal).and_then(|home| {
            let home = &channels[&home];
            home.events.iter().rev().find(|(at, _)| *at <= home.read)
        });
        let does = last.map_or(String::new(), |(at, what)| format!(" It {what} since {at}."));
        let text = format!("{}{does}", self.text.borrow());
        if *lang == Lang::Fr { text } else { format!("en: {text}") }
    }

    fn machine(&self, name: &Nickname) -> Answer<Deposit> {
        self.send(&[Step::Machine], "", || {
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
        self.hidden.borrow().clone().map_or_else(|| Ok(self.ledger.borrow().clone()), Err)
    }

    fn post(&self, line: &Append) -> Answer<Ledger> {
        let payload = String::from(line.payload.clone());
        self.send(&[Step::Line], &payload, || {
            match self.carries(&line.request, payload.as_bytes()) {
                None => return Err(Next::Refused(Why("reused".into()))),
                Some(true) => {
                    self.enter(line).map_err(|why| Next::Refused(Why(why.to_string())))?
                }
                Some(false) => {}
            }
            Ok(self.ledger.borrow().clone())
        })
    }

    fn make(&self, request: &RequestId, class: Class) -> Answer<LogId> {
        self.send(&[Step::Make], "", || {
            let mut logs = self.logs.borrow_mut();
            let log = logs.entry(request.clone()).or_insert_with(|| ids::log(&AwsLc).unwrap());
            let new = || Channel {
                class,
                policy: None,
                home: None,
                last: 0,
                read: 0,
                members: BTreeSet::new(),
                followed: None,
                events: vec![],
            };
            self.channels.borrow_mut().entry(log.to_string()).or_insert_with(new);
            Ok(log.clone())
        })
    }

    fn open(&self, log: &LogId, sealed: &[u8]) -> Answer<()> {
        self.send(&[Step::Open], &base64(sealed), || {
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

    fn invite(
        &self,
        log: &LogId,
        request: &RequestId,
        devices: &[DeviceId],
    ) -> Answer<Missing<Why>> {
        let steps: Vec<_> = devices.iter().map(|one| Step::Enter(Some(one.clone()))).collect();
        self.send(&steps, "", || {
            let mut channels = self.channels.borrow_mut();
            let channel = channels.get_mut(log.as_str()).unwrap();
            assert!(channel.policy.is_some());
            let each: BTreeSet<_> = devices.iter().collect();
            assert_eq!(each.len(), devices.len(), "a device is there twice");
            let mut let_in = self.let_in.borrow_mut();
            let let_in = let_in.entry(request.clone()).or_default();
            let (mut missing, before) = (vec![], channel.members.len());
            for one in devices.iter().filter(|one| !let_in.contains(one)) {
                if self.revoked.borrow().contains(one) {
                    missing.push((one.clone(), Next::Refused(Why("revoked".into()))));
                } else if self.away.borrow().contains(one) {
                    missing.push((one.clone(), Next::Start(one.clone())));
                } else {
                    channel.members.insert(one.clone());
                }
            }
            let_in.extend(devices.iter().filter(|one| channel.members.contains(one)).cloned());
            if channel.members.len() > before {
                self.changes.set(self.changes.get() + 1);
                channel.lets_in();
            }
            Ok(missing)
        })
    }

    fn end(&self, agent: &AgentId) -> Answer<Position> {
        let home = self.home(agent).expect("its home");
        let mut channels = self.channels.borrow_mut();
        let home = channels.get_mut(&home).unwrap();
        home.reads();
        Ok(home.position())
    }

    fn configure(&self, agent: &AgentId, request: &RequestId, sealed: &[u8]) -> Answer<bool> {
        let (sent, home) = (base64(sealed), self.home(agent).expect("its home"));
        self.send(&[Step::Configure], &sent, || {
            if self.mute.get() {
                return Err(Next::Later);
            }
            let new = self.carries(request, sent.as_bytes());
            if new.expect("a request comes from what is signed") {
                let mut channels = self.channels.borrow_mut();
                let channel = channels.get_mut(&home).unwrap();
                if self.crossed.take() {
                    channel.lets_in();
                }
                let took_effect = channel.takes(self, sealed);
                if took_effect {
                    // "One that was confirmed before the stop does not [start the agent again],
                    // since the stop came after what its owner had read." See `docs/home.md`.
                    let read = self.shown.borrow().get(&key(&file(sealed))).copied().unwrap_or(0);
                    let since = |(at, _): &&(u64, &str)| *at > read && *at < channel.last;
                    let since = channel.events.iter().find(since);
                    assert_eq!(since, None, "its owner had read the home up to {read}");
                }
                channel.reads();
                self.fates.borrow_mut().insert(request.clone(), took_effect);
            }
            Ok(self.fates.borrow()[request])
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

    fn reads(&mut self) {
        self.read = self.last;
    }

    fn position(&self) -> Position {
        let number = number(self.last);
        Position { number, digest: digest(number) }
    }

    fn stops(&mut self) {
        self.last += 1;
        self.home.as_mut().unwrap().stop(number(self.last));
        self.events.push((self.last, "is stopped"));
    }

    fn runs(&self) -> bool {
        !self.home.as_ref().unwrap().stopped()
    }

    /// The next entry of the home is this configuration. Whether it takes effect.
    fn takes(&mut self, town: &Town, sealed: &[u8]) -> bool {
        self.last += 1;
        let ledger = town.ledger.borrow();
        let last = at(ledger.position().number.get());
        let device = |device: &DeviceId| ledger.device(device, last);
        let known = |number| Some(digest(number));
        let author = (number(self.last), &town.alice.id);
        match self.home.as_mut().unwrap().follow(author, sealed, known, device, holds) {
            Ok(active) => {
                self.followed = Some(active);
                self.events.push((self.last, "runs"));
                true
            }
            Err(why) => {
                assert_eq!(why, Rejected::After);
                false
            }
        }
    }
}

fn key(config: &Config) -> String {
    serde_json::to_string(config).unwrap()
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
    serde_json::from_value(lang.into()).unwrap()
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
    channel_of("equipe", Class::Internal, Writers::Everyone, guests)
}

/// As the page makes it when it shows the text.
fn channel_of(name: &str, class: Class, writers: Writers, guests: &[DeviceId]) -> Goal {
    let (id, name) = (ids::request(&AwsLc).unwrap(), name.to_owned().try_into().unwrap());
    Goal::Channel { id, name, class, writers, guests: guests.to_vec() }
}

fn number(now: u64) -> Number {
    now.try_into().unwrap()
}

/// Begins, or goes on with what the disk has, until the end.
fn whole(town: &Town, goal: &Goal) {
    whole_at(town, goal, 0);
}

fn whole_at(town: &Town, goal: &Goal, now: u64) {
    let mut book = town.book();
    let id = match book.gestures().first() {
        Some(gesture) => gesture.id().clone(),
        None => town.begin(&mut book, goal, now).unwrap(),
    };
    town.end(&mut book, &id, now);
    assert!(town.book().gestures().is_empty());
}

/// Runs until the power goes, or until the end: true.
fn until_the_power_goes(town: &Town, wanted: &Goal, now: u64) -> bool {
    let mut book = town.book();
    let id = match book.gestures().first() {
        Some(gesture) => gesture.id().clone(),
        None => match town.begin(&mut book, wanted, now) {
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
                let read = town.shows(&goal(&book, &id));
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
            // A piece that is signed again is one request more.
            assert_eq!(town.requests.borrow().len(), [2, 2, 0][which], "{which}, {left}");
            match which {
                0 => {
                    assert_eq!((lines, made), (2, 0));
                    assert!(town.ledger.borrow().settled());
                }
                1 => assert_eq!((lines, made, town.counts()), (1, 1, [1, 1, 1])),
                _ => {
                    assert_eq!((lines, made, town.changes.get()), (0, 1, 1));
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

/// A file that no other one is like.
fn file_of(count: u32) -> Config {
    let person = format!(r#""n{count}":{{"person":"{count:0>32}"}}"#);
    let config = format!(r#"{{"version":"agora.config/0","people":{{{person}}}}}"#);
    Config::read(config.as_bytes()).unwrap()
}

/// `Town::configure` holds the rule of `docs/home.md` each time that a configuration takes effect.
#[test]
fn any_history_ends_with_one_agent_and_the_last_word_of_the_person() {
    for seed in 1..=80 {
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed));
        let (town, mut now) = (Town::new(), 10_000);
        for count in 0..16 {
            let has_home = town.counts()[1] == 1;
            match dice.roll(11) {
                0 => now += u64::from(dice.roll(1500)),
                1 => now -= u64::from(dice.roll(600)),
                2 => town.crossed.set(true),
                3 => *town.text.borrow_mut() = format!("scout, {}", dice.roll(3)),
                4 => {
                    let mut book = town.book();
                    if let Some(gesture) = book.gestures().first() {
                        let id = gesture.id().clone();
                        book.forget(&id).unwrap();
                    }
                }
                5..=7 if has_home => town.only().1.stops(),
                8 if has_home => town.elsewhere(file_of(1000 + count)),
                // The page reads the home on its own too.
                9 if has_home => town.only().1.reads(),
                _ => {}
            }
            let (config, channels) = (file_of(count), BTreeMap::new());
            let goal = if has_home && dice.roll(3) > 0 {
                Goal::Settings { agent: town.only().0, config, channels }
            } else {
                Goal::Agent { name: "scout".to_owned().try_into().unwrap(), config, channels }
            };
            town.disk.power.0.set(Some(dice.roll(20)));
            until_the_power_goes(&town, &goal, now);
            town.disk.power.0.set(None);
        }
        whole_at(&town, &agent("scout"), now);
        assert_eq!((town.counts(), town.channels.borrow().len()), ([1, 1, 1], 1), "seed {seed}");
    }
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
    let states: Vec<_> = book.gestures()[0].steps().into_iter().map(|(_, state)| state).collect();
    assert_eq!(states[3..], [State::Done, State::Asked, State::Ahead]);
    town.away.borrow_mut().clear();
    // The same confirmation, sent again, gives no more time: it is the time of the text.
    town.confirm(&mut book, &id, 5000);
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
    // The machine is there, then the line is signed: the power goes at its sending.
    town.disk.power.0.set(Some(6));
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
    // One change for those who are there, and nothing to write as long as nobody comes.
    let (changes, written) = (town.changes.get(), town.disk.past.borrow().len());
    assert_eq!(town.go(&mut book, &id, 0), Next::Start(guests[0].clone()));
    assert_eq!((changes, town.disk.past.borrow().len()), (1, written));
    // Days later, and nobody has anything to confirm.
    town.away.borrow_mut().clear();
    assert_eq!(book.go(&town, &id, None, number(1 << 40)).unwrap(), Next::Done);
}

#[test]
fn whoever_can_still_come_in_is_told_first() {
    let town = Town::new();
    let guests = [machine().id, machine().id];
    town.revoked.borrow_mut().insert(guests[0].clone());
    town.away.borrow_mut().insert(guests[1].clone());
    let mut book = town.book();
    let id = town.begin(&mut book, &channel(&guests), 0).unwrap();
    assert_eq!(town.go(&mut book, &id, 0), Next::Start(guests[1].clone()));
    town.away.borrow_mut().clear();
    assert_eq!(town.go(&mut book, &id, 0), Next::Refused(Why("revoked".into())));
    let steps = book.gestures()[0].steps();
    assert_eq!((steps[2].1, steps[3].1), (State::Asked, State::Done));
}

#[test]
fn a_guest_who_is_named_twice_comes_in_once() {
    let (town, guest) = (Town::new(), machine().id);
    whole(&town, &channel(&[guest.clone(), guest]));
    assert_eq!(town.changes.get(), 1);
}

#[test]
fn a_guest_who_was_taken_out_stays_out() {
    let mut lost = 0;
    for left in 0.. {
        let (town, guest) = (Town::new(), [machine().id]);
        let goal = channel(&guest);
        town.disk.power.0.set(Some(left));
        let done = until_the_power_goes(&town, &goal, 0);
        town.disk.power.0.set(None);
        let is_in = || town.channels.borrow().values().any(|c| c.members.contains(&guest[0]));
        // They came in, and the notebook does not know it.
        if is_in() && !town.book().gestures().is_empty() {
            lost += 1;
            town.channels.borrow_mut().values_mut().for_each(|c| c.members.clear());
            whole(&town, &goal);
            assert!(!is_in(), "{left}");
        }
        if done {
            break;
        }
    }
    assert!(lost > 0);
}

#[test]
fn the_same_click_is_the_same_channel() {
    let town = Town::new();
    let guest = [machine().id];
    let goal = channel(&guest);
    whole(&town, &goal);
    // Someone took the guest out, then the page sends the same click again.
    town.channels.borrow_mut().values_mut().for_each(|c| c.members.clear());
    whole(&town, &goal);
    let members = || town.channels.borrow().values().map(|c| c.members.len()).sum::<usize>();
    assert_eq!((town.channels.borrow().len(), members()), (1, 0));
    // The same words that are shown another time, then the same number with other words.
    whole(&town, &channel(&guest));
    let Goal::Channel { id, name, writers, guests, .. } = goal else { panic!() };
    whole(&town, &Goal::Channel { id, name, class: Class::Restricted, writers, guests });
    assert_eq!((town.channels.borrow().len(), members()), (3, 2));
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
    let equipe = channel(&[]);
    town.begin(&mut book, &equipe, 0).unwrap();
    assert!(matches!(town.begin(&mut book, &equipe, 0), Err(Error::UnderWay(_))));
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
    // What weighs is the signatures, then the file, with a text that says all of it.
    for (count, text, least) in [(1, 20, 10), (580, 5000, 2)] {
        let town = Town::new();
        town.approved.set(true);
        town.text.replace("a".repeat(text));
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
fn many_channels_can_wait_for_someone() {
    let town = Town::new();
    let guests: Vec<_> = (0..20).map(|_| machine().id).collect();
    town.away.borrow_mut().insert(guests[0].clone());
    let mut book = town.book();
    // Until there is no room left. The disk never refuses what they sign.
    let mut waiting = 0;
    let full = loop {
        match town.begin(&mut book, &channel(&guests), 0) {
            Ok(id) => assert_eq!(town.go(&mut book, &id, 0), Next::Start(guests[0].clone())),
            Err(why) => break why,
        }
        waiting += 1;
    };
    assert!(matches!(full, Error::Full), "{full}");
    assert!(waiting >= 40, "{waiting}");
}

/// "A file that makes a longer one cannot be confirmed. The client says so before it asks." See
/// `docs/home.md`.
#[test]
fn a_file_begins_only_if_a_message_can_hold_it() {
    let town = Town::new();
    let begins = |count: &u16| match town.begin(&mut town.book(), &with_people("a", *count), 0) {
        Ok(id) => town.book().forget(&id).is_ok(),
        Err(why) => {
            assert!(matches!(why, Error::Configuration), "{why}");
            false
        }
    };
    let most = (500..700).rev().find(begins).unwrap();
    whole(&town, &with_people("a", most));
    let active = town.requests.borrow().values().max_by_key(|sent| sent.len()).unwrap().clone();
    let active = String::from_utf8(active).unwrap().try_into().unwrap();
    let message = Message {
        id: MessageId::try_from("0".repeat(32)).unwrap(),
        text: "a".repeat(500),
        session: None,
        to: vec![],
        reply_to: None,
        hops: 0,
        content: Content::Configuration(Configuration { active }),
    };
    let message = message.write(&Identity::Person(town.alice_id.clone())).unwrap();
    assert!(message.len() + 600 > MESSAGE_BYTES, "{most} people take {}", message.len());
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
    let goal = channel(&[]);
    let read = town.shows(&goal);
    let id = book.begin(&town, goal, lang("fr"), &read, number(0)).unwrap();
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
    for (old, new) in [
        ("agora.notebook/0", "agora.notebook/1"),
        ("\"gestures\"", "\"more\":1,\"gestures\""),
        ("{},{}]", "{}]"),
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
        let of = town.only().0;
        let sent = town.requests.borrow().len();
        // Someone comes in the home first, so the file is signed twice.
        town.crossed.set(true);
        town.disk.power.0.set(Some(left));
        let done = until_the_power_goes(&town, &settings(&of, "quiet"), 0);
        town.disk.power.0.set(None);
        let Goal::Settings { config, .. } = settings(&of, "quiet") else { panic!() };
        let quiet = || town.only().1.followed.as_ref().unwrap().config == config;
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

/// "One that was confirmed before the stop does not [start the agent again], since the stop came
/// after what its owner had read." See `docs/home.md`. Whoever writes a `World` plays it too.
#[test]
fn a_stop_after_the_click_holds() {
    // Before the signature, then between the signature and the sending.
    for signed in [false, true] {
        let town = Town::new();
        whole(&town, &agent("scout"));
        let of = town.only().0;
        let mut book = town.book();
        let id = town.begin(&mut book, &settings(&of, "quiet"), 0).unwrap();
        if signed {
            town.mute.set(true);
            assert_eq!(town.go(&mut book, &id, 0), Next::Later);
            town.mute.set(false);
        }
        town.only().1.stops();
        if signed {
            // It comes too late, and the home is read with it.
            assert_eq!(town.go(&mut book, &id, 1), Next::Later);
        }
        assert_eq!(town.go(&mut book, &id, 2), Next::Confirm, "signed: {signed}");
        assert!(!town.only().1.runs(), "signed: {signed}");
        // The person reads that it is stopped, and confirms.
        town.confirm(&mut book, &id, 3);
        assert_eq!(town.go(&mut book, &id, 3), Next::Done);
        assert!(town.only().1.runs());
    }
}

#[test]
fn a_stop_holds_for_an_agent_that_is_being_added() {
    let town = Town::new();
    town.approved.set(true);
    town.away.borrow_mut().insert(town.scout.id.clone());
    let mut book = town.book();
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    assert_eq!(town.go(&mut book, &id, 0), Next::Start(town.scout.id.clone()));
    town.only().1.stops();
    town.away.borrow_mut().clear();
    assert_eq!(town.go(&mut book, &id, 1), Next::Confirm);
    assert!(!town.only().1.runs());
}

#[test]
fn an_agent_that_is_being_added_gets_no_other_settings() {
    let town = Town::new();
    town.approved.set(true);
    town.away.borrow_mut().insert(town.scout.id.clone());
    let mut book = town.book();
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    assert_eq!(town.go(&mut book, &id, 0), Next::Start(town.scout.id.clone()));
    let of = town.only().0;
    let begun = town.begin(&mut book, &settings(&of, "quiet"), 0);
    assert!(matches!(begun, Err(Error::UnderWay(under)) if under == id));
}

/// What is signed says each thing that the person read.
#[test]
fn what_is_signed_is_what_was_read() {
    for (class, writers) in [
        (Class::Public, Writers::People),
        (Class::Internal, Writers::Everyone),
        (Class::Restricted, Writers::Admins),
    ] {
        let town = Town::new();
        whole(&town, &channel_of("annonces", class, writers, &[]));
        let channels = town.channels.borrow();
        let policy = channels.values().next().unwrap().policy.as_ref().unwrap();
        let signed = (policy.name.as_str(), policy.class, policy.writers);
        assert_eq!(signed, ("annonces", class, writers));
        assert_eq!(policy.admins, std::slice::from_ref(&town.alice_id));
    }
    let (town, config) = (Town::new(), file_of(7));
    let name = "scout".to_owned().try_into().unwrap();
    whole(&town, &Goal::Agent { name, config: config.clone(), channels: BTreeMap::new() });
    assert_eq!(town.only().1.followed.as_ref().unwrap().config, config);
}

/// A gesture that was forgotten sent the first line, and the person types the same paper again.
#[test]
fn a_first_line_that_is_there_is_not_sent_again() {
    let town = Town::empty();
    town.enter(&town.lines()[0]).unwrap();
    let mut book = town.book();
    let id = town.begin(&mut book, &Goal::Found { lines: town.lines() }, 0).unwrap();
    // Nothing leaves before the directory is read.
    town.hidden.replace(Some(Next::Later));
    assert_eq!(town.go(&mut book, &id, 0), Next::Later);
    assert!(town.requests.borrow().is_empty());
    town.hidden.replace(None);
    assert_eq!(town.go(&mut book, &id, 0), Next::Done);
    let ledger = town.ledger.borrow();
    assert_eq!(ledger.position().number.get(), 2);
    assert!(ledger.person(&town.alice_id).is_some());
}

/// Anyone can write first in an empty directory: that keeps nobody from opening it.
#[test]
fn a_stranger_in_the_directory_holds_nothing_back() {
    let town = Town::empty();
    let mut book = town.book();
    let id = town.begin(&mut book, &Goal::Found { lines: town.lines() }, 0).unwrap();
    town.hidden.replace(Some(Next::Refused(enrol::Error::Stranger.into())));
    assert_eq!(town.go(&mut book, &id, 0), Next::Done);
}
