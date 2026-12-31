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
    relay::{Append, Entry, Kind, Position},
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

/// One more each time that something happens.
#[derive(Clone, Default)]
struct Clock(Rc<Cell<u64>>);

impl Clock {
    fn tick(&self) -> u64 {
        self.0.set(self.0.get() + 1);
        self.0.get()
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

/// A file that took effect in a home, or a stop: that one has none.
#[derive(Debug, PartialEq)]
struct Event {
    at: u64,
    when: u64,
    file: Option<String>,
}

struct Channel {
    clock: Clock,
    class: Class,
    policy: Option<Policy>,
    home: Option<Home>,
    last: u64,
    /// How far the page has read it.
    read: u64,
    members: BTreeSet<DeviceId>,
    /// When each device came in last, also when it was taken out since.
    came: BTreeMap<DeviceId, u64>,
    followed: Option<Active>,
    events: Vec<Event>,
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
    /// They are on their way: nobody has anything to do.
    waits: RefCell<BTreeSet<DeviceId>>,
    /// The directory has revoked these: nobody lets them in.
    revoked: RefCell<BTreeSet<DeviceId>>,
    /// When each request to let someone in came first, and how many changes they took.
    asked: RefCell<BTreeMap<RequestId, u64>>,
    changes: Cell<u32>,
    /// Which configurations took effect.
    fates: RefCell<BTreeMap<RequestId, bool>>,
    /// How far the home was read when the text of each file was shown, and when that was.
    shown: RefCell<BTreeMap<String, (u64, u64)>>,
    /// The stops of the page, for an agent or for all of them, and when.
    stopped: RefCell<Vec<(Option<AgentId>, u64)>>,
    clock: Clock,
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
            waits: RefCell::default(),
            revoked: RefCell::default(),
            asked: RefCell::default(),
            changes: Cell::default(),
            fates: RefCell::default(),
            shown: RefCell::default(),
            stopped: RefCell::default(),
            clock: Clock::default(),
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

    /// Any member can write in the directory. What they write counts for nothing, and stays there.
    fn junk(&self) {
        let mut ledger = self.ledger.borrow_mut();
        let (number, cites) = (at(ledger.position().number.get() + 1), ledger.position());
        let (time, device, kind) = (Number::default(), machine().id, Kind::Statement);
        let request = ids::request(&AwsLc).unwrap();
        let payload = b"{}".to_vec().try_into().unwrap();
        let entry = Entry { number, time, device, request, kind, cites, payload };
        assert!(ledger.read(&entry, &AwsLc).is_err());
    }

    fn book(&self) -> Notebook<Disk> {
        Notebook::open(self.disk.clone(), self.alice.id.clone()).unwrap()
    }

    /// The program shows the text of this goal, and the person reads it.
    fn shows<S: Shelf>(&self, book: &Notebook<S>, goal: &Goal) -> Digest {
        if let Goal::Agent { config, .. } | Goal::Settings { config, .. } = goal {
            let read = self.home_of(goal).map_or(0, |home| self.channels.borrow()[&home].read);
            self.shown.borrow_mut().insert(key(config), (read, self.clock.tick()));
        }
        book.digest(goal, &self.text(goal, &lang("fr")))
    }

    fn begin(&self, book: &mut Notebook<Disk>, goal: &Goal, now: u64) -> Result<GestureId, Error> {
        let read = self.shows(book, goal);
        book.begin(self, goal.clone(), lang("fr"), &read, number(now))
    }

    fn confirm(&self, book: &mut Notebook<Disk>, id: &GestureId, now: u64) {
        let read = self.shows(book, &goal(book, id));
        book.confirm(self, id, &read, number(now)).unwrap();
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
        self.home(&self.agent_of(goal)?)
    }

    fn agent_of(&self, goal: &Goal) -> Option<AgentId> {
        if let Goal::Settings { agent, .. } = goal {
            return Some(agent.clone());
        }
        let (machine, ledger) = (self.machine_of(goal)?, self.ledger.borrow());
        let last = EntryNumber::try_from(ledger.position().number.get()).ok()?;
        let Owner::Agent(agent, _) = &ledger.enrolled(&machine, last)?.owner else { return None };
        Some(agent.clone())
    }

    fn machine_of(&self, goal: &Goal) -> Option<DeviceId> {
        let Goal::Agent { name, .. } = goal else { return None };
        if name.as_str() == "scout" {
            return Some(self.scout.id.clone());
        }
        self.others.borrow().get(name).map(|machine| machine.id.clone())
    }

    /// The person stops this agent, or all of them. As the page does: the notebook first, then each
    /// home, unless the power goes.
    fn stop(&self, book: &mut Notebook<Disk>, agent: Option<&AgentId>) {
        if book.ask_again(agent).is_err() {
            return;
        }
        self.stopped.borrow_mut().push((agent.cloned(), self.clock.tick()));
        for channel in self.channels.borrow_mut().values_mut() {
            let of = channel.policy.as_ref().and_then(|policy| policy.home.as_ref());
            if of.is_some_and(|of| agent.is_none_or(|agent| agent == of)) {
                self.disk.power.through(|| channel.stops());
            }
        }
    }

    /// When the page stopped this agent.
    fn stops_of(&self, agent: &AgentId) -> Vec<u64> {
        let is = |of: &Option<AgentId>| of.as_ref().is_none_or(|of| of == agent);
        self.stopped.borrow().iter().filter(|(of, _)| is(of)).map(|(_, at)| *at).collect()
    }

    /// What `Done` says. The guests came in. Or the file took effect after all that the person had
    /// read, and after each stop that they had sent, when they confirmed it.
    fn is_done(&self, goal: &Goal) {
        let channels = self.channels.borrow();
        let (Goal::Agent { config, .. } | Goal::Settings { config, .. }) = goal else {
            let Goal::Channel { name, guests, .. } = goal else { return };
            let is = |c: &&Channel| c.policy.as_ref().is_some_and(|policy| policy.name == *name);
            let channel = channels.values().find(is).unwrap();
            assert!(guests.iter().all(|one| channel.came.contains_key(one)), "a guest is missing");
            return;
        };
        let (read, when) = self.shown.borrow()[&key(config)];
        let events = &channels[&self.home_of(goal).unwrap()].events;
        let ran = events.iter().rfind(|event| event.file == Some(key(config))).unwrap();
        let last = events.last().unwrap();
        assert!(last == ran || last.at > read, "done, and {last:?} had been read");
        let stops = self.stops_of(&self.agent_of(goal).unwrap());
        assert!(stops.iter().all(|at| *at < ran.when || *at > when), "done, and it is stopped");
    }

    /// The person confirms this on another device, that has read the home to its end.
    fn elsewhere(&self, home: &str, config: Config) {
        let mut channels = self.channels.borrow_mut();
        let home = channels.get_mut(home).unwrap();
        let agent = home.policy.as_ref().unwrap().home.clone().unwrap();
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
            home.events.iter().rev().find(|event| event.at <= home.read)
        });
        let does = last.map_or(String::new(), |Event { at, file, .. }| {
            format!(" It {} since {at}.", if file.is_some() { "runs" } else { "is stopped" })
        });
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
                clock: self.clock.clone(),
                class,
                policy: None,
                home: None,
                last: 0,
                read: 0,
                members: BTreeSet::new(),
                came: BTreeMap::new(),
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
            let now = self.clock.tick();
            let asked = *self.asked.borrow_mut().entry(request.clone()).or_insert(now);
            let (mut missing, before) = (vec![], channel.members.len());
            for one in devices {
                let came = channel.came.get(one).copied();
                if channel.members.contains(one) || came.is_some_and(|came| came >= asked) {
                    continue;
                }
                if self.revoked.borrow().contains(one) {
                    missing.push((one.clone(), Next::Refused(Why("revoked".into()))));
                } else if self.waits.borrow().contains(one) {
                    missing.push((one.clone(), Next::Later));
                } else if self.away.borrow().contains(one) {
                    missing.push((one.clone(), Next::Start(one.clone())));
                } else {
                    let is_back = channel.home.is_none() && came.is_some();
                    assert!(!is_back, "a guest who was taken out comes back");
                    channel.members.insert(one.clone());
                    channel.came.insert(one.clone(), now);
                }
            }
            if channel.members.len() > before {
                self.changes.set(self.changes.get() + 1);
                channel.lets_in();
            }
            Ok(missing)
        })
    }

    fn end(&self, agent: &AgentId) -> Answer<Position> {
        let home = self.home(agent).ok_or_else(|| Next::Refused(Why("no home".into())))?;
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
                    let shown = self.shown.borrow().get(&key(&file(sealed))).copied();
                    let (read, when) = shown.unwrap_or_default();
                    let since = |event: &&Event| event.at > read && event.at < channel.last;
                    let since = channel.events.iter().find(since);
                    assert_eq!(since, None, "its owner had read the home up to {read}");
                    let stops = self.stops_of(agent);
                    assert!(stops.iter().all(|at| *at < when), "a stop came after the click");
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
        self.events.push(Event { at: self.last, when: self.clock.tick(), file: None });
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
                let (at, when, file) = (self.last, self.clock.tick(), key(&active.config));
                self.events.push(Event { at, when, file: Some(file) });
                self.followed = Some(active);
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
                let read = town.shows(&book, &goal(&book, &id));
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

/// Two agents and channels, several gestures at once, other devices that stop an agent, set it or
/// take a guest out, machines that are away, and a program that stops anywhere.
struct Story {
    town: Town,
    book: Notebook<Disk>,
    dice: Dice,
    now: u64,
    guests: Vec<DeviceId>,
}

impl Story {
    /// One of the two agents, and what it has already.
    fn agent(&mut self) -> (Goal, Option<AgentId>, Option<String>) {
        let one = agent(["scout", "other"][self.dice.roll(2) as usize]);
        let (id, home) = (self.town.agent_of(&one), self.town.home_of(&one));
        (one, id, home)
    }

    fn goal(&mut self, count: u32) -> Goal {
        let which = self.dice.roll(4);
        if which == 0 {
            let some = 1 + self.dice.roll(7);
            let guests = self.guests.iter().enumerate().filter(|(i, _)| some & (1 << i) != 0);
            let guests: Vec<_> = guests.map(|(_, guest)| guest.clone()).collect();
            return channel_of(&format!("c{count}"), Class::Internal, Writers::Everyone, &guests);
        }
        let (Goal::Agent { name, channels, .. }, id, home) = self.agent() else { unreachable!() };
        let config = file_of(count);
        match id.filter(|_| which > 1 && home.is_some()) {
            Some(agent) => Goal::Settings { agent, config, channels },
            None => Goal::Agent { name, config, channels },
        }
    }

    /// The person stops an agent in the page, or all of them.
    fn stops(&mut self) {
        let (_, id, _) = self.agent();
        let id = id.filter(|_| self.dice.roll(2) == 0);
        self.town.stop(&mut self.book, id.as_ref());
    }

    /// The person reads the text, then presses the button. A stop may overtake the click.
    fn clicks(&mut self, goal: Goal, id: Option<&GestureId>) {
        let before = self.town.shown.borrow().clone();
        let (read, now) = (self.town.shows(&self.book, &goal), number(self.now));
        let is_overtaken = self.dice.roll(6) == 0;
        if is_overtaken {
            self.stops();
        }
        let file = self.town.disk.file.borrow().clone();
        let clicked = match id {
            Some(id) => self.book.confirm(&self.town, id, &read, now),
            None => self.book.begin(&self.town, goal, lang("fr"), &read, now).map(|_| ()),
        };
        match &clicked {
            Ok(()) => assert!(!is_overtaken, "what was shown before the stop counts"),
            Err(Error::Changed) => assert!(is_overtaken, "nothing changed"),
            Err(why) => assert!(matches!(why, Error::Vault(_) | Error::UnderWay(_)), "{why}"),
        }
        // What was never written was never confirmed.
        if clicked.is_err() && *self.town.disk.file.borrow() == file {
            self.town.shown.replace(before);
        }
    }

    fn goes(&mut self) {
        let count = u32::try_from(self.book.gestures().len()).unwrap();
        if count == 0 {
            return;
        }
        let gesture = &self.book.gestures()[self.dice.roll(count) as usize];
        let (id, goal) = (gesture.id().clone(), gesture.goal().clone());
        match self.book.go(&self.town, &id, Some(&self.town.alice), number(self.now)) {
            Ok(Next::Done) => self.town.is_done(&goal),
            Ok(Next::Confirm) if self.dice.roll(3) > 0 => self.clicks(goal, Some(&id)),
            Ok(Next::Approve) => self.town.approved.set(self.dice.roll(2) == 0),
            Ok(Next::Confirm | Next::Start(_) | Next::Later) => {}
            Ok(Next::Refused(why)) => assert_eq!(why.0, "stopped"),
            Err(Error::Vault(_)) => {}
            other => panic!("{other:?}"),
        }
    }

    /// Someone who is in a channel lets a guest in, for a while or not, or takes them out.
    fn friends(&mut self) {
        let guest = self.guests[self.dice.roll(3) as usize].clone();
        let mut channels = self.town.channels.borrow_mut();
        let rooms = channels.values_mut().filter(|c| c.home.is_none() && !c.came.is_empty());
        let mut rooms: Vec<_> = rooms.collect();
        rooms.sort_by_key(|room| room.policy.as_ref().unwrap().name.clone());
        let count = u32::try_from(rooms.len()).unwrap();
        if count > 0 {
            let room = &mut rooms[self.dice.roll(count) as usize];
            if !room.members.remove(&guest) {
                room.came.insert(guest.clone(), self.town.clock.tick());
                if self.dice.roll(2) == 0 {
                    room.members.insert(guest);
                }
            }
        }
    }

    fn step(&mut self, count: u32) {
        let left = (self.dice.roll(2) == 0).then(|| self.dice.roll(10));
        self.town.disk.power.0.set(left);
        let (one, _, home) = self.agent();
        let home_of = |home: &String| {
            RefMut::map(self.town.channels.borrow_mut(), |channels| channels.get_mut(home).unwrap())
        };
        match (self.dice.roll(30), &home) {
            (0, _) => self.now += u64::from(self.dice.roll(900)),
            (1, _) => self.now -= u64::from(self.dice.roll(200)),
            (2, _) => self.town.crossed.set(true),
            (3, _) => *self.town.text.borrow_mut() = format!("scout, {}", self.dice.roll(3)),
            (4, _) => self.town.approved.set(false),
            (5, Some(home)) => home_of(home).stops(),
            (6, Some(home)) => self.town.elsewhere(home, file_of(1000 + count)),
            // The page reads the home on its own too.
            (7, Some(home)) => home_of(home).reads(),
            (8, _) => {
                let first = self.book.gestures().first().map(|gesture| gesture.id().clone());
                _ = first.map(|id| self.book.forget(&id));
            }
            (9, _) => {
                self.town.away.borrow_mut().clear();
                self.town.waits.borrow_mut().clear();
            }
            (10 | 11, _) => {
                let machine = self.town.machine_of(&one);
                let guest = self.guests[self.dice.roll(3) as usize].clone();
                let who = machine.filter(|_| self.dice.roll(2) == 0).unwrap_or(guest);
                let how = [&self.town.away, &self.town.waits][self.dice.roll(2) as usize];
                how.borrow_mut().insert(who);
            }
            (12..=14, _) => self.friends(),
            (15..=17, _) => self.stops(),
            (18..=20, _) => {
                let goal = self.goal(count);
                self.clicks(goal, None);
            }
            _ => self.goes(),
        }
        if self.town.disk.power.0.take() == Some(0) {
            self.book = self.town.book();
        }
    }

    /// Everything works again, and the person does what is asked.
    fn ends(mut self) {
        let town = &self.town;
        town.approved.set(true);
        town.away.borrow_mut().clear();
        town.waits.borrow_mut().clear();
        while let Some(gesture) = self.book.gestures().first() {
            let (id, goal) = (gesture.id().clone(), gesture.goal().clone());
            town.end(&mut self.book, &id, self.now);
            town.is_done(&goal);
        }
        let channels = town.channels.borrow();
        let policies = channels.values().filter_map(|channel| channel.policy.as_ref());
        let (homes, rooms): (Vec<_>, Vec<_>) = policies.partition(|policy| policy.home.is_some());
        let agents: BTreeSet<_> = homes.iter().map(|policy| &policy.home).collect();
        assert_eq!(agents.len(), homes.len(), "an agent has two homes");
        let names: BTreeSet<_> = rooms.iter().map(|policy| &policy.name).collect();
        assert_eq!(names.len(), rooms.len(), "one click made two channels");
    }
}

/// `Town` holds the rules each time that a file takes effect, that a guest comes in, and that a
/// gesture is done.
#[test]
fn any_history_ends_with_the_last_word_of_the_person() {
    for seed in 1..=300 {
        let town = Town::new();
        let (book, dice) = (town.book(), Dice(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed)));
        let guests = (0..3).map(|_| machine().id).collect();
        let mut story = Story { town, book, dice, now: 10_000, guests };
        (0..70).for_each(|count| story.step(count));
        story.ends();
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
    assert!(!book.gestures()[0].was_stopped(), "only time went by");
    // Someone changed what the text says.
    *town.text.borrow_mut() = "Alice adds scout, who writes everywhere".into();
    assert_eq!(town.go(&mut book, &id, 1000), Next::Confirm);
    let old = book.digest(&agent("scout"), "Alice adds scout");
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
    // Another text asks for nobody who is in.
    *town.text.borrow_mut() = "Alice opens equipe".into();
    town.confirm(&mut book, &id, 0);
    assert_eq!(book.gestures()[0].steps(), steps);
    // Days later, and nobody has anything to confirm.
    town.away.borrow_mut().clear();
    assert_eq!(book.go(&town, &id, None, number(1 << 40)).unwrap(), Next::Done);
}

#[test]
fn whoever_can_still_come_in_is_told_first() {
    // Whichever comes first in the order of their names.
    let mut guests = [machine().id, machine().id];
    guests.sort();
    for (revoked, away) in [(0, 1), (1, 0)] {
        let town = Town::new();
        town.revoked.borrow_mut().insert(guests[revoked].clone());
        town.away.borrow_mut().insert(guests[away].clone());
        let mut book = town.book();
        let id = town.begin(&mut book, &channel(&guests), 0).unwrap();
        assert_eq!(town.go(&mut book, &id, 0), Next::Start(guests[away].clone()));
        town.away.borrow_mut().clear();
        // It runs now, and is on its way.
        town.waits.borrow_mut().insert(guests[away].clone());
        assert_eq!(town.go(&mut book, &id, 0), Next::Later);
        town.waits.borrow_mut().clear();
        assert_eq!(town.go(&mut book, &id, 0), Next::Refused(Why("revoked".into())));
        let steps = book.gestures()[0].steps();
        let states = [revoked, away].map(|guest| steps[guest + 2].1);
        assert_eq!(states, [State::Asked, State::Done]);
    }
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
    // Someone else let them in while the page waited, and took them out.
    let (town, guest) = (Town::new(), machine().id);
    town.away.borrow_mut().insert(guest.clone());
    let mut book = town.book();
    let id = town.begin(&mut book, &channel(std::slice::from_ref(&guest)), 0).unwrap();
    assert_eq!(town.go(&mut book, &id, 0), Next::Start(guest.clone()));
    let came = town.clock.tick();
    town.channels.borrow_mut().values_mut().for_each(|c| _ = c.came.insert(guest.clone(), came));
    town.away.borrow_mut().clear();
    assert_eq!(town.go(&mut book, &id, 0), Next::Done);
    assert!(town.channels.borrow().values().all(|c| c.members.is_empty()));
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

/// Someone took the machine out of the home. To add the agent again lets it in again.
#[test]
fn an_agent_that_is_added_again_gets_its_machine_back() {
    let town = Town::new();
    whole(&town, &agent("scout"));
    town.only().1.members.clear();
    whole(&town, &agent("scout"));
    assert!(town.only().1.members.contains(&town.scout.id));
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
    let read = book.digest(&agent("scout"), "another text");
    let begun = book.begin(&town, agent("scout"), lang("fr"), &read, number(0));
    assert!(matches!(begun, Err(Error::Changed)));
    let read = book.digest(&agent("other"), "Alice adds scout");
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
        let read = book.digest(&goal(&book, &begun[0]), &town.text.borrow());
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

/// After a stop, the text of a gesture is longer. A notebook that is full lets the person confirm it.
#[test]
fn a_full_notebook_lets_confirm_a_text_that_is_longer() {
    let town = Town::new();
    let mut book = town.book();
    let id = town.begin(&mut book, &channel(&[]), 0).unwrap();
    while town.begin(&mut book, &channel(&[]), 0).is_ok() {}
    // More than the room of a gesture, so more than what is left.
    town.text.replace("a".repeat(8000));
    town.confirm(&mut book, &id, 0);
    assert!(matches!(town.begin(&mut book, &channel(&[]), 0), Err(Error::Full)));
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
    let read = town.shows(&book, &goal);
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
    let french = book.digest(&agent("scout"), "Alice adds scout");
    let begun = book.begin(&town, agent("scout"), lang("en"), &french, number(0));
    assert!(matches!(begun, Err(Error::Changed)));
    let english = book.digest(&agent("scout"), "en: Alice adds scout");
    let id = book.begin(&town, agent("scout"), lang("en"), &english, number(0)).unwrap();
    assert_eq!(town.book().gestures()[0].lang(), &lang("en"));
    assert!(matches!(book.confirm(&town, &id, &french, number(0)), Err(Error::Changed)));
    book.confirm(&town, &id, &english, number(0)).unwrap();
    assert_eq!(town.go(&mut book, &id, 0), Next::Done);
}

#[test]
fn what_is_shown_is_told_apart_from_the_text() {
    assert_ne!(shown(b"draft", "text"), shown(b"draftt", "ext"));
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
        // The person reads that it is stopped, and confirms. Someone stops it once more.
        town.confirm(&mut book, &id, 3);
        town.only().1.stops();
        assert_eq!(town.go(&mut book, &id, 3), Next::Confirm, "a second stop, signed: {signed}");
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
    // Each name of the file means the channel that the person read.
    let limits = r#"{"channels":{"direction":{"send":"never"},"equipe":{"send":"ask"}}}"#;
    let config = format!(r#"{{"version":"agora.config/0","limits":{limits}}}"#);
    let config = Config::read(config.as_bytes()).unwrap();
    let log = |name: &str| (name.to_owned().try_into().unwrap(), ids::log(&AwsLc).unwrap());
    let channels: BTreeMap<_, _> = ["direction", "equipe"].map(log).into();
    let agent = town.only().0;
    whole(&town, &Goal::Settings { agent, config: config.clone(), channels: channels.clone() });
    let home = town.only().1;
    let active = home.followed.as_ref().unwrap();
    assert_eq!((&active.config, &active.channels), (&config, &channels));
}

/// The ten minutes go from the time when the text was shown, for `begin` as for `confirm`.
#[test]
fn a_gesture_has_ten_minutes_from_the_first_text() {
    let town = Town::new();
    town.approved.set(true);
    let mut book = town.book();
    let id = town.begin(&mut book, &agent("scout"), 5000).unwrap();
    assert_eq!(town.go(&mut book, &id, 5000 + GESTURE), Next::Done);
}

/// No two things are asked for under the same request.
#[test]
fn each_thing_has_a_request_of_its_own() {
    for goal in [agent("scout"), channel(&[machine().id])] {
        let town = Town::new();
        whole(&town, &goal);
        let (sent, logs) = (town.requests.borrow(), town.logs.borrow());
        let asked = town.asked.borrow();
        let each: BTreeSet<_> = sent.keys().chain(logs.keys()).chain(asked.keys()).collect();
        assert_eq!(each.len(), sent.len() + logs.len() + asked.len());
    }
}

/// An agent that is being added has no home, where a stop would be written. Whatever the step where
/// the program was, nothing goes on before the person confirms again.
#[test]
fn a_stop_asks_again_whatever_the_step() {
    for left in 2.. {
        let town = Town::new();
        town.disk.power.0.set(Some(left));
        until_the_power_goes(&town, &agent("scout"), 0);
        town.disk.power.0.set(None);
        let mut book = town.book();
        let Some(id) = book.gestures().first().map(|gesture| gesture.id().clone()) else {
            assert!(left > 20, "{left}");
            break;
        };
        town.approved.set(true);
        // The page has not read the home yet.
        town.channels.borrow_mut().values_mut().for_each(|channel| channel.read = 0);
        town.stop(&mut book, None);
        let file = town.disk.file.borrow().clone();
        let sent = || (town.counts(), town.requests.borrow().len(), town.logs.borrow().len());
        let before = sent();
        assert_eq!(town.go(&mut book, &id, 0), Next::Confirm, "{left}");
        let mut book = town.book();
        assert_eq!(town.go(&mut book, &id, 0), Next::Confirm, "{left}, opened again");
        assert!(book.gestures()[0].was_stopped(), "{left}");
        assert_eq!((sent(), &*town.disk.file.borrow()), (before, &file), "{left}");
        // Even when the settings took effect before the stop, and even when the notebook has the
        // answer: the program ended before it let go of the gesture.
        town.end(&mut book, &id, 0);
        assert!(town.only().1.runs(), "{left}");
        assert_eq!((town.counts(), town.channels.borrow().len()), ([1, 1, 1], 1), "{left}");
    }
}

#[test]
fn a_stop_of_one_agent_leaves_the_others_alone() {
    let (town, guest) = (Town::new(), machine().id);
    town.approved.set(true);
    town.away.borrow_mut().extend([town.scout.id.clone(), guest.clone()]);
    let mut book = town.book();
    let [one, two] = [0, 1].map(|_| ids::agent(&AwsLc).unwrap());
    let scout = town.begin(&mut book, &agent("scout"), 0).unwrap();
    let room = town.begin(&mut book, &channel(std::slice::from_ref(&guest)), 0).unwrap();
    let wait = |town: &Town, book: &mut Notebook<Disk>| {
        assert_eq!(town.go(book, &scout, 0), Next::Start(town.scout.id.clone()));
        assert_eq!(town.go(book, &room, 0), Next::Start(guest.clone()));
    };
    wait(&town, &mut book);
    let written = town.disk.past.borrow().len();
    town.stop(&mut book, Some(&one));
    wait(&town, &mut book);
    assert_eq!(town.disk.past.borrow().len(), written, "nothing changed");
    // Nobody knows yet which agent `other` will be.
    let other = town.begin(&mut book, &agent("other"), 0).unwrap();
    let of_one = town.begin(&mut book, &settings(&one, "quiet"), 0).unwrap();
    let of_two = town.begin(&mut book, &settings(&two, "quiet"), 0).unwrap();
    town.stop(&mut book, Some(&one));
    wait(&town, &mut book);
    for id in [&other, &of_one] {
        assert_eq!(town.go(&mut book, id, 0), Next::Confirm);
    }
    // The gesture of another agent goes on, as far as the home that it lacks.
    assert_eq!(town.go(&mut book, &of_two, 0), Next::Refused(Why("no home".into())));
}

/// A stop does not wait for its turn, so it may overtake a click.
#[test]
fn a_click_from_before_a_stop_starts_nothing() {
    let town = Town::new();
    let mut book = town.book();
    let read = town.shows(&book, &agent("scout"));
    town.stop(&mut book, None);
    let begun = book.begin(&town, agent("scout"), lang("fr"), &read, number(0));
    assert!(matches!(begun, Err(Error::Changed)));
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    let read = town.shows(&book, &agent("scout"));
    town.stop(&mut book, None);
    assert!(matches!(book.confirm(&town, &id, &read, number(0)), Err(Error::Changed)));
    assert_eq!(town.go(&mut book, &id, 0), Next::Confirm);
    // Nor once the program has started again, whatever it forgot of that stop.
    let mut book = town.book();
    let read = town.shows(&book, &agent("scout"));
    town.stop(&mut book, None);
    let mut book = town.book();
    assert!(matches!(book.confirm(&town, &id, &read, number(0)), Err(Error::Changed)));
    town.end(&mut book, &id, 0);
}

/// A full disk keeps nobody from stopping an agent, as long as this program runs.
#[test]
fn a_stop_holds_when_the_disk_fails() {
    let town = Town::new();
    town.approved.set(true);
    let mut book = town.book();
    let id = town.begin(&mut book, &agent("scout"), 0).unwrap();
    town.disk.power.0.set(Some(0));
    assert!(matches!(book.ask_again(None), Err(Error::Vault(_))));
    town.disk.power.0.set(None);
    assert_eq!(town.go(&mut book, &id, 0), Next::Confirm);
    // Asked once more, it is on the disk.
    book.ask_again(None).unwrap();
    assert_eq!(town.go(&mut town.book(), &id, 0), Next::Confirm);
}

/// The settings took effect and the answer was lost, then the agent was stopped from elsewhere. What
/// the person confirms after that starts it again.
#[test]
fn what_is_confirmed_after_a_stop_is_signed_again() {
    let town = Town::new();
    whole(&town, &agent("scout"));
    let of = town.only().0;
    let mut book = town.book();
    let id = town.begin(&mut book, &settings(&of, "quiet"), 0).unwrap();
    // It is written, then it takes effect, then the power goes.
    town.disk.power.0.set(Some(3));
    assert_eq!(town.go(&mut book, &id, 0), Next::Refused(Why("stopped".into())));
    town.disk.power.0.set(None);
    assert!(town.only().1.runs());
    town.only().1.stops();
    town.only().1.reads();
    let mut book = town.book();
    town.confirm(&mut book, &id, 1);
    assert_eq!(town.go(&mut book, &id, 1), Next::Done);
    assert!(town.only().1.runs());
}

#[test]
fn the_same_text_that_is_confirmed_twice_is_signed_once() {
    let town = Town::new();
    whole(&town, &agent("scout"));
    let of = town.only().0;
    let mut book = town.book();
    let id = town.begin(&mut book, &settings(&of, "quiet"), 0).unwrap();
    town.mute.set(true);
    assert_eq!(town.go(&mut book, &id, 0), Next::Later);
    let signed = town.disk.file.borrow().clone();
    town.confirm(&mut book, &id, 0);
    assert_eq!(*town.disk.file.borrow(), signed);
}

/// "`go` answers `Start` for one of those who are away", whoever else is on their way.
#[test]
fn whoever_has_to_start_agora_is_told_first() {
    let mut guests = [machine().id, machine().id];
    guests.sort();
    for (waits, away) in [(0, 1), (1, 0)] {
        let town = Town::new();
        town.waits.borrow_mut().insert(guests[waits].clone());
        town.away.borrow_mut().insert(guests[away].clone());
        let mut book = town.book();
        let id = town.begin(&mut book, &channel(&guests), 0).unwrap();
        assert_eq!(town.go(&mut book, &id, 0), Next::Start(guests[away].clone()));
        town.away.borrow_mut().clear();
        assert_eq!(town.go(&mut book, &id, 0), Next::Later);
        town.waits.borrow_mut().clear();
        assert_eq!(town.go(&mut book, &id, 0), Next::Done);
    }
}

/// The size of a file is looked at once, when it begins. The home may have many entries by then.
#[test]
fn the_longest_file_ends_in_an_old_home_too() {
    let town = Town::new();
    whole(&town, &agent("scout"));
    let of = town.only().0;
    (0..120).for_each(|_| town.only().1.lets_in());
    // One byte longer each time.
    let goal = |count: usize, more: usize| {
        let name = |i: usize| "a".repeat(if i < 4 { (more + 3 - i) / 4 } else { 0 });
        let one = |i: usize| format!(r#""p{i:0>4}{}":{{"person":"{i:0>32}"}}"#, name(i));
        let people: Vec<_> = (0..count).map(one).collect();
        let config = format!(r#"{{"version":"agora.config/0","people":{{{}}}}}"#, people.join(","));
        let config = Config::read(config.as_bytes()).unwrap();
        Goal::Settings { agent: of.clone(), config, channels: BTreeMap::new() }
    };
    let begins = |goal: &Goal| match town.begin(&mut town.book(), goal, 0) {
        Ok(id) => town.book().forget(&id).is_ok(),
        Err(why) => {
            assert!(matches!(why, Error::Configuration), "{why}");
            false
        }
    };
    let count = (790..820).rev().find(|count| begins(&goal(*count, 0))).unwrap();
    let more = (0..60).rev().find(|more| begins(&goal(count, *more))).unwrap();
    whole(&town, &goal(count, more));
}

/// A gesture that was forgotten sent the first line, and the person types the same paper again.
#[test]
fn a_first_line_that_is_there_is_not_sent_again() {
    // Before it or after it, any member can write what counts for nothing.
    for (before, after) in [(0, 0), (1, 0), (0, 1)] {
        let town = Town::empty();
        (0..before).for_each(|_| town.junk());
        town.enter(&town.lines()[0]).unwrap();
        (0..after).for_each(|_| town.junk());
        let mut book = town.book();
        let id = town.begin(&mut book, &Goal::Found { lines: town.lines() }, 0).unwrap();
        // Nothing leaves before the directory is read.
        town.hidden.replace(Some(Next::Later));
        assert_eq!(town.go(&mut book, &id, 0), Next::Later);
        assert!(town.requests.borrow().is_empty());
        town.hidden.replace(None);
        assert_eq!(town.go(&mut book, &id, 0), Next::Done, "{before} before, {after} after");
        let ledger = town.ledger.borrow();
        assert_eq!(ledger.position().number.get(), 2 + before + after);
        assert!(ledger.person(&town.alice_id).is_some());
    }
}

/// What a member wrote first, alone in the directory, is no first line.
#[test]
fn what_counts_for_nothing_is_no_first_line() {
    let town = Town::empty();
    town.junk();
    let mut book = town.book();
    let id = town.begin(&mut book, &Goal::Found { lines: town.lines() }, 0).unwrap();
    assert_eq!(town.go(&mut book, &id, 0), Next::Done);
    assert!(town.ledger.borrow().person(&town.alice_id).is_some());
}

/// Someone else opened the directory and has people in it: nothing is passed over.
#[test]
fn a_directory_that_is_open_is_not_opened_again() {
    let town = Town::empty();
    let lines = town.lines();
    lines.iter().for_each(|line| town.enter(line).unwrap());
    let mut book = town.book();
    let id = town.begin(&mut book, &Goal::Found { lines: town.lines() }, 0).unwrap();
    let next = town.go(&mut book, &id, 0);
    assert_eq!(next, Next::Refused(Why("the line counts for nothing: taken".into())));
    assert_eq!(book.gestures()[0].steps()[0].1, State::Asked);
}

/// Nobody knows where the first line will stand, and a line that cites another directory is refused.
#[test]
fn the_two_first_lines_cite_the_empty_directory() {
    let town = Town::empty();
    let start = town.ledger.borrow().position();
    assert_eq!(town.lines().map(|line| line.cites), [start; 2]);
}

/// The person typed a first sheet, whose first line left, then takes another one. A `World` that
/// still follows the first one shows a directory that is open, with nobody in: not this one.
#[test]
fn the_first_line_of_another_sheet_is_not_taken_for_this_one() {
    let town = Town::empty();
    town.enter(&town.lines()[0]).unwrap();
    let organisation = Organisation(Pair::generate(&AwsLc).unwrap());
    let log = town.ledger.borrow().log().clone();
    let lines = found(&log, &organisation, &town.alice_id, &town.alice, &code()).unwrap();
    let mut book = town.book();
    let id = town.begin(&mut book, &Goal::Found { lines }, 0).unwrap();
    assert!(matches!(town.go(&mut book, &id, 0), Next::Refused(_)));
    assert_eq!(book.gestures()[0].steps()[0].1, State::Asked, "it was never sent");
}

/// The lines are signed before the click. A colleague who comes meanwhile is told before they leave.
#[test]
fn a_stranger_who_comes_after_the_click_is_told() {
    let town = Town::empty();
    let mut book = town.book();
    let id = town.begin(&mut book, &Goal::Found { lines: town.lines() }, 0).unwrap();
    town.hidden.replace(Some(Next::Refused(enrol::Error::Stranger.into())));
    town.text.replace("Someone else opened this directory first".into());
    assert_eq!(town.go(&mut book, &id, 0), Next::Confirm);
    assert!(town.requests.borrow().is_empty());
    town.confirm(&mut book, &id, 0);
    assert_eq!(town.go(&mut book, &id, 0), Next::Done);
    // Once the first line has left, the second one follows: nobody leaves an organisation empty.
    let town = Town::empty();
    let mut book = town.book();
    let id = town.begin(&mut book, &Goal::Found { lines: town.lines() }, 0).unwrap();
    town.disk.power.0.set(Some(4));
    assert_eq!(town.go(&mut book, &id, 0), Next::Refused(Why("stopped".into())));
    town.disk.power.0.set(None);
    assert_eq!(town.ledger.borrow().position().number.get(), 1);
    town.text.replace("Someone else has written in this directory".into());
    assert_eq!(town.go(&mut town.book(), &id, 0), Next::Done);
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
