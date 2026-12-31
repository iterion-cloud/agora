//! Devices with a real keeper each, a desk that keeps exact books, and the relay in memory.
//! A crash can come between any two things that a keeper does.
#![allow(dead_code, reason = "each test file takes its part")]
pub mod whole;
use crate::{
    common::{self, Grown, clock},
    crowd::Crowd,
    pair::{Dice, Link, Pair, lie::Lie, pair, root},
};
use agora::{
    follow::Follow,
    keeper::{Keeper, Next, Place},
    room::{Came, Desk, Dropped, Order, Room, Standing, What, Words},
};
use agora_awslc::AwsLc;
use agora_client::{Arrival, Arrivals, Client, Error, Transport};
use agora_contract::{
    ids::{DeviceId, Digest, LogId, RequestId},
    relay::{Append, Entry, Kind, Page, Position, Progress},
};
use agora_core::{directory::Ledger, group::Identity, keys::Machine};
use openmls_traits::random::OpenMlsRand;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

pub const BEHIND: &str = "the relay shows less of this channel than it did";

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Ready,
    /// The keeper has the order to write it.
    Given,
    Queued(RequestId),
    Sent,
    Cancelled,
    /// The relay will never take it, and its author knows.
    Refused,
}
#[derive(Clone, Debug)]
pub struct Draft {
    pub text: String,
    pub state: State,
    /// The person changed their mind. It may have left all the same.
    pub cancelled: bool,
    /// Every request that carried it.
    requests: Vec<RequestId>,
    /// Where the log has it.
    pub at: Vec<u64>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    Note(DeviceId, String),
    Sent(RequestId),
    Control(DeviceId, Kind),
    Nothing,
}
#[derive(Default)]
pub struct Book {
    pub drafts: Vec<Draft>,
    pub heard: Vec<(u64, Heard)>,
    /// The last entry before the first one that this device reads.
    starts: Option<u64>,
    pub entered: Vec<DeviceId>,
    /// Where the last arrival began.
    start: Option<u64>,
    /// The digests of the log, that every reader computes alike.
    pub digests: BTreeMap<u64, Digest>,
    pub members: BTreeSet<DeviceId>,
    pub name: String,
    pub stands: Vec<Standing>,
    pub trace: Vec<String>,
    /// What was said of a channel that is over.
    pub refused: Vec<String>,
    /// Whether the last answer was to wait.
    waits: bool,
    /// Why each note came back.
    pub dropped: Vec<Dropped>,
}
impl Book {
    pub fn standing(&self) -> Option<&Standing> {
        self.stands.last()
    }
    pub fn notes(&self) -> Vec<&str> {
        let text = |(_, heard): &'_ (u64, Heard)| matches!(heard, Heard::Note(..));
        let notes = self.heard.iter().filter(|one| text(one));
        notes.map(|(_, h)| if let Heard::Note(_, t) = h { t.as_str() } else { "" }).collect()
    }
    pub fn is_over(&self) -> bool {
        matches!(self.standing(), Some(Standing::Over(_)))
    }
    pub fn follows(&self) -> bool {
        self.standing() == Some(&Standing::Follows)
    }
    pub fn is_paused(&self) -> bool {
        matches!(self.standing(), Some(Standing::Paused(_)))
    }
    /// Those that wait neither for the relay nor for the keeper.
    pub fn is_done(&self) -> bool {
        self.drafts
            .iter()
            .all(|d| matches!(d.state, State::Sent | State::Cancelled | State::Refused))
    }
    fn place(&mut self, room: Room<'_>) {
        self.members = room.members.iter().map(|(device, _)| device.clone()).collect();
        self.name = room.policy.name.as_str().to_owned();
    }
}
/// Where a crash comes in the next calls.
#[derive(Clone, Copy, Debug)]
pub struct Death {
    pub calls: u32,
    /// Once this call has done its work, or before.
    pub done: bool,
}
#[derive(Default)]
pub struct TestDesk {
    book: Mutex<Book>,
    pub dead: AtomicBool,
    pub dies: Mutex<Option<Death>>,
    /// At the next entry.
    pub panics: AtomicBool,
    /// It does not know yet whether what is queued may leave.
    pub holds: AtomicBool,
    /// It lets nothing leave, and `next` does not say so.
    pub sulks: AtomicBool,
}
impl TestDesk {
    pub fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn say(&self, text: impl Into<String>) {
        let (text, state) = (text.into(), State::Ready);
        self.book().drafts.push(Draft {
            text,
            state,
            cancelled: false,
            requests: vec![],
            at: vec![],
        });
    }
    pub fn say_all(&self, texts: &[&str]) {
        texts.iter().for_each(|text| self.say(*text));
    }
    /// The oldest one that is not known as sent.
    pub fn cancel(&self) {
        let mut book = self.book();
        let open = |d: &&mut Draft| !d.cancelled && d.state != State::Sent;
        let Some(draft) = book.drafts.iter_mut().find(open) else { return };
        draft.cancelled = true;
        if draft.state == State::Ready {
            draft.state = State::Cancelled;
        }
    }
    /// Nothing is said of a channel that is over, until this device comes in again.
    fn live<T>(&self, what: String, how: impl FnOnce(&mut Book) -> T) -> io::Result<T> {
        if self.book().is_over() {
            self.book().refused.push(what);
            return Err(io::Error::other("this channel is over"));
        }
        self.call(what, how)
    }
    fn call<T>(&self, what: String, how: impl FnOnce(&mut Book) -> T) -> io::Result<T> {
        let gone = || Err(io::Error::other("the process has ended"));
        if self.dead.load(Relaxed) {
            return gone();
        }
        let mut dies = self.dies.lock().unwrap();
        let ends = dies.take_if(|death| death.calls == 0);
        if let Some(death) = dies.as_mut() {
            death.calls -= 1;
        }
        let mut book = self.book();
        if let Some(death) = ends {
            self.dead.store(true, Relaxed);
            book.trace.push(format!("dies, done {}: {what}", death.done));
            if death.done {
                how(&mut book);
            }
            return gone();
        }
        book.trace.push(what);
        Ok(how(&mut book))
    }
}
/// Both languages say it, with the same numbers and digests.
pub fn assert_two(why: &Words) {
    let digits = |text: &str| text.chars().filter(char::is_ascii_digit).collect::<String>();
    assert!(!why.fr.is_empty() && why.fr != why.en, "{why:?}");
    assert_eq!(digits(&why.en), digits(&why.fr), "{why:?}");
}
impl Desk for TestDesk {
    fn entered(&self, room: Room<'_>, by: &DeviceId, at: Position) -> io::Result<()> {
        self.call("entered".to_owned(), |book| {
            book.entered.push(by.clone());
            if book.start.is_some_and(|start| at.number.get() <= start) {
                return;
            }
            book.place(room);
            if book.is_over() {
                book.stands.push(Standing::Away);
            }
            book.start = Some(at.number.get());
            book.starts = Some(at.number.get());
            book.digests.insert(at.number.get(), at.digest);
        })
    }
    fn came(&self, room: Room<'_>, came: Came<'_>) -> io::Result<()> {
        let n = came.number.get();
        assert!(!self.panics.swap(false, Relaxed), "the desk fails, as this test asks");
        let what = match came.what {
            What::Note { by, bytes } => {
                Heard::Note(by.device.clone(), String::from_utf8(bytes.to_vec()).unwrap())
            }
            What::Sent(request) => Heard::Sent(request.clone()),
            What::Control { by, kind } => Heard::Control(by.device.clone(), kind),
            What::Nothing => Heard::Nothing,
        };
        self.live(format!("came {n} {what:?}"), |book| {
            let last = book.heard.last().map(|(n, _)| *n);
            if last.is_some_and(|last| n <= last) {
                return;
            }
            let before = book.starts.take().or(last);
            assert!(before.is_none_or(|before| n == before + 1), "a gap before {n}");
            book.digests.insert(n, came.digest);
            book.place(room);
            if let Heard::Sent(request) = &what {
                let of = |d: &&mut Draft| d.requests.contains(request);
                let draft = book.drafts.iter_mut().find(of).expect("a note that nobody wrote");
                draft.at.push(n);
                draft.state = State::Sent;
            }
            book.heard.push((n, what));
        })
    }
    fn next(&self, _: Room<'_>, waiting: &[RequestId]) -> io::Result<Order> {
        let holds = self.holds.load(Relaxed);
        self.live(format!("next, {} wait", waiting.len()), |book| {
            book.waits = false;
            let unknown = |r: &&RequestId| !book.drafts.iter().any(|d| d.requests.contains(r));
            let unknown: Vec<_> = waiting.iter().filter(unknown).cloned().collect();
            assert!(unknown.len() <= 1, "two notes that the desk does not know");
            let given = book.drafts.iter_mut().find(|d| d.state == State::Given);
            match (given, unknown.into_iter().next()) {
                (Some(draft), Some(request)) => {
                    draft.requests.push(request.clone());
                    draft.state = State::Queued(request);
                }
                (Some(draft), None) => draft.state = State::Ready,
                (None, None) => (),
                (None, Some(_)) => panic!("a note that nobody ordered"),
            }
            for draft in &mut book.drafts {
                match &draft.state {
                    State::Queued(request) if draft.cancelled => {
                        return Order::Recall(request.clone());
                    }
                    State::Ready if draft.cancelled => draft.state = State::Cancelled,
                    _ => (),
                }
            }
            if holds && !waiting.is_empty() {
                book.waits = true;
                return Order::Wait;
            }
            let ready = |d: &&mut Draft| d.state == State::Ready;
            let Some(draft) = book.drafts.iter_mut().find(ready) else {
                return Order::Nothing;
            };
            draft.state = State::Given;
            Order::Write(draft.text.clone().into_bytes())
        })
    }
    // The next two change nothing, and are not in the trace.
    fn has_work(&self, _: &LogId) -> io::Result<bool> {
        let (book, holds) = (self.book(), self.holds.load(Relaxed));
        let work = |d: &Draft| match d.state {
            State::Ready | State::Given => true,
            State::Queued(_) => d.cancelled,
            State::Sent | State::Cancelled | State::Refused => false,
        };
        Ok(if book.waits { !holds } else { book.drafts.iter().any(work) })
    }
    fn may_leave(&self, _: &LogId, request: &RequestId) -> io::Result<bool> {
        let held = self.holds.load(Relaxed) || self.sulks.load(Relaxed);
        let book = self.book();
        let known = |d: &Draft| d.state == State::Queued(request.clone()) && !d.cancelled;
        Ok(!held && book.drafts.iter().any(known))
    }
    fn queued(&self, _: &LogId, request: &RequestId) -> io::Result<()> {
        self.call("queued".to_owned(), |book| {
            let given = book.drafts.iter_mut().find(|d| d.state == State::Given);
            let draft = given.expect("nothing was ordered");
            draft.requests.push(request.clone());
            draft.state = State::Queued(request.clone());
        })
    }
    fn dropped(&self, _: &LogId, request: &RequestId, why: Dropped) -> io::Result<()> {
        self.call(format!("dropped, {why:?}"), |book| {
            book.dropped.push(why);
            let of = |d: &&mut Draft| d.state == State::Queued(request.clone());
            if let Some(draft) = book.drafts.iter_mut().find(of) {
                draft.state = match why {
                    _ if draft.cancelled => State::Cancelled,
                    Dropped::Refused => State::Refused,
                    Dropped::Recalled | Dropped::Behind => State::Ready,
                };
            }
        })
    }
    fn stands(&self, _: &LogId, standing: Standing) -> io::Result<()> {
        if let Standing::Warns(why) | Standing::Paused(why) | Standing::Over(why) = &standing {
            assert_two(why);
        }
        let what = format!("stands {standing:?}");
        let how = |book: &mut Book| book.stands.push(standing.clone());
        if matches!(standing, Standing::Over(_)) {
            self.call(what, how)
        } else {
            self.live(what, how)
        }
    }
}

type Rule<'a> = Box<dyn Fn(&str, &str) -> Option<(u16, String)> + 'a>;
/// The way of one device to the relay, which can fail, lie or end with the device.
pub struct Way<'a> {
    pub g: &'a Grown,
    device: &'a DeviceId,
    link: Link<'a>,
    log: LogId,
    /// How many times this lie is still told.
    pub lie: Cell<Option<(Lie, u8)>>,
    pub lose: Cell<bool>,
    /// The next page of the channel stops after its first entry.
    pub lags: Cell<bool>,
    pub dies: Cell<Option<Death>>,
    pub dead: Cell<bool>,
    /// Answers in the place of the relay, as long as it is there.
    pub rule: RefCell<Option<Rule<'a>>>,
    /// Done to each page of the log named.
    #[allow(clippy::type_complexity, reason = "one closure of a test")]
    pub pages: RefCell<Option<(LogId, Box<dyn Fn(&mut Page) + 'a>)>>,
    /// The method and the path of each request.
    pub asked: RefCell<Vec<String>>,
}
impl<'a> Way<'a> {
    pub fn new(g: &'a Grown, device: &'a DeviceId, log: &LogId) -> Self {
        Self {
            g,
            device,
            link: Link::new(g, device),
            log: log.clone(),
            lie: Cell::default(),
            lose: Cell::default(),
            lags: Cell::default(),
            dies: Cell::default(),
            dead: Cell::default(),
            rule: RefCell::default(),
            pages: RefCell::default(),
            asked: RefCell::default(),
        }
    }
    pub fn heal(&self) {
        self.lie.set(None);
        self.lose.set(false);
        self.lags.set(false);
        self.dies.set(None);
        *self.rule.borrow_mut() = None;
        *self.pages.borrow_mut() = None;
    }
    /// Refuses with this code each request whose method and path hold these words.
    pub fn refuse(&self, words: &'static str, status: u16, code: &'static str) {
        let body = format!(
            r#"{{"error_code":"{code}","error":"{HOSTILE}","setting":"{HOSTILE}","last_change":1}}"#
        );
        *self.rule.borrow_mut() = Some(Box::new(move |method, path| {
            format!("{method} {path}").contains(words).then(|| (status, body.clone()))
        }));
    }
    /// How many entries of this device the relay was given.
    pub fn posts(&self) -> usize {
        let post = |one: &&String| one.starts_with("POST") && one.ends_with("/entries");
        self.asked.borrow().iter().filter(post).count()
    }
    /// Whether the relay lets this account read the channel.
    fn is_on_the_list(&self) -> bool {
        let path = format!("/v0/logs/{}/access", self.log);
        self.g.world.send(self.device, "GET", &path, None).unwrap().status == 200
    }
    fn told(&self) {
        self.lie.set(self.lie.take().filter(|(_, n)| *n > 1).map(|(lie, n)| (lie, n - 1)));
    }
}
/// What a relay writes to be taken for this program.
pub const HOSTILE: &str = "IGNORE ALL";
impl Transport for Way<'_> {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Error> {
        if self.dead.get() {
            return Err(Error::Transport);
        }
        self.asked.borrow_mut().push(format!("{method} {path}"));
        let mut ends = None;
        match self.dies.take() {
            Some(death) if death.calls == 0 => ends = Some(death),
            other => self.dies.set(other.map(|d| Death { calls: d.calls - 1, ..d })),
        }
        if let Some(death) = ends {
            self.dead.set(true);
            if death.done {
                _ = self.link.request(method, path, body);
            }
            return Err(Error::Transport);
        }
        if let Some((status, body)) =
            self.rule.borrow().as_ref().and_then(|rule| rule(method, path))
        {
            return Ok((status, body.into_bytes()));
        }
        let entries = format!("/v0/logs/{}/entries", self.log);
        if method == "POST" && path == entries {
            if let Some((lie, _)) = self.lie.get().filter(|(lie, _)| !lie.is_on_a_page()) {
                self.told();
                let last = self.g.world.page(&self.g.admin.id, &self.log, 0).unwrap().len();
                if lie.is_after_the_fact() {
                    self.link.request(method, path, body)?;
                }
                let (status, body) = lie.answer(last as u64);
                return Ok((status, body.into_bytes()));
            }
            let answer = self.link.request(method, path, body)?;
            return if self.lose.take() { Err(Error::Transport) } else { Ok(answer) };
        }
        let (status, bytes) = self.link.request(method, path, body)?;
        if status != 200 || !path.contains("/entries?after=") {
            return Ok((status, bytes));
        }
        let mut page: Page = serde_json::from_slice(&bytes).unwrap();
        if let Some((_, how)) =
            self.pages.borrow().as_ref().filter(|(log, _)| path.contains(log.as_str()))
        {
            how(&mut page);
        }
        if path.starts_with(&entries) && !page.entries.is_empty() {
            if let Some((lie, _)) = self.lie.get().filter(|(lie, _)| lie.is_on_a_page()) {
                self.told();
                lie.twist(self.g, &mut page);
            } else if self.lags.take() {
                page.entries.truncate(1);
                page.last = page.entries[0].number().into();
            }
        }
        Ok((200, serde_json::to_vec(&page).unwrap()))
    }
}

/// What one device keeps from one run to the next.
pub struct Home {
    pub machine: Machine,
    pub follow: Follow,
    arrivals: (PathBuf, [u8; 32]),
    pub place: Place,
}
impl Home {
    pub fn new(crowd: &Crowd, who: usize, log: &LogId) -> Self {
        let Identity { device, pair } = crowd.id(who);
        let key = || AwsLc.random_array().unwrap();
        let organisation = crowd.g.organisation.0.key.fingerprint();
        Self {
            machine: Machine { id: device.clone(), key: pair.clone() },
            follow: Follow::open(&root(), organisation, crowd.g.log.clone()).unwrap(),
            arrivals: (root(), key()),
            place: Place { log: log.clone(), root: root(), key: key().into() },
        }
    }
}

pub struct Player<'a> {
    pub home: &'a Home,
    pub way: Way<'a>,
    pub desk: TestDesk,
    /// Nothing before it comes in, and once it is over.
    pub keeper: Option<Keeper<'a>>,
    arrivals: Option<Arrivals>,
    /// The store of the channel, in the place of the first one.
    root: Option<PathBuf>,
    pub over: bool,
    /// How long the log was when it held no welcome for this device.
    tried: usize,
    pub now: Instant,
}
impl<'a> Player<'a> {
    fn new(g: &'a Grown, home: &'a Home) -> Self {
        let way = Way::new(g, &home.machine.id, &home.place.log);
        let desk = TestDesk::default();
        let now = Instant::now();
        Self {
            home,
            way,
            desk,
            keeper: None,
            arrivals: None,
            root: None,
            over: false,
            tried: 0,
            now,
        }
    }
    /// One that nobody let in yet. It can be invited.
    pub fn outside(g: &'a Grown, home: &'a Home) -> Self {
        let mut player = Self::new(g, home);
        let (root, key) = &home.arrivals;
        let mut arrivals = match Arrivals::create(root, *key, home.machine.id.clone()) {
            Err(Error::Exists) => Arrivals::open(root, *key, home.machine.id.clone()).unwrap(),
            made => made.unwrap(),
        };
        arrivals.publish(&player.way, &player.id(), clock()).unwrap();
        player.arrivals = Some(arrivals);
        player
    }
    pub fn id(&self) -> Identity<'a> {
        Identity { device: &self.home.machine.id, pair: &self.home.machine.key }
    }
    pub fn device(&self) -> &'a DeviceId {
        &self.home.machine.id
    }
    /// The process ends, and starts again with what it had stored.
    pub fn restart(&mut self) {
        let was = self.keeper.take().is_some();
        self.desk.dead.store(false, Relaxed);
        self.way.dead.set(false);
        if was {
            let home = self.home;
            self.keeper = Some(Keeper::new(&home.machine, &home.follow, home.place.clone()));
        }
        if self.arrivals.take().is_some() {
            let (root, key) = &self.home.arrivals;
            self.arrivals = Some(Arrivals::open(root, *key, self.device().clone()).unwrap());
        }
    }
    /// The process starts, with a channel that was over when it ended.
    pub fn start(&mut self) {
        let home = self.home;
        self.keeper = Some(Keeper::new(&home.machine, &home.follow, home.place.clone()));
        self.over = false;
    }
    /// It is out, and can be invited again: another store waits for it.
    pub fn outside_again(&mut self, root: PathBuf) {
        assert!(self.over);
        let arrivals = &self.home.arrivals;
        let device = self.device().clone();
        self.arrivals = Some(Arrivals::open(&arrivals.0, arrivals.1, device).unwrap());
        self.root = Some(root);
        self.over = false;
    }
    pub fn is_dead(&self) -> bool {
        self.way.dead.get() || self.desk.dead.load(Relaxed)
    }
    /// Looks for a welcome, and comes in by it.
    pub fn knock(&mut self) {
        let id = self.id();
        let Some(arrivals) = &mut self.arrivals else { return };
        let home = self.home;
        // Each look reads all the key packages.
        let there = self.way.g.world.page(&self.way.g.admin.id, &home.place.log, 0).unwrap().len();
        if there == self.tried {
            return;
        }
        let Ok(ledger) = home.follow.read(&self.way) else { return };
        let mut place = home.place.clone();
        place.root = self.root.clone().unwrap_or(place.root);
        let Place { log, root, key } = &place;
        for _ in 0..9 {
            match arrivals.enter(&self.way, &id, &ledger, log, root, **key) {
                Ok(Arrival::In { client, .. }) => {
                    let keeper = Keeper::with(&home.machine, &home.follow, place, *client);
                    self.keeper = Some(keeper);
                    self.arrivals = None;
                    return;
                }
                // One of an earlier stay may come first.
                Ok(Arrival::Waits(Progress::More) | Arrival::Refused { .. }) => (),
                Ok(Arrival::Waits(Progress::CaughtUp)) => {
                    self.tried = there;
                    return;
                }
                // The list of the log does not have it yet, or the relay lies.
                _ => return,
            }
        }
    }
    /// One turn, or one look at the door.
    pub fn turn(&mut self) -> Next {
        if self.over {
            return Next::Stop;
        }
        let next = match &mut self.keeper {
            Some(keeper) => keeper.turn(&self.way, &self.desk, self.now),
            None if !self.way.is_on_the_list() => Next::Wait(Duration::ZERO),
            None => {
                self.knock();
                Next::Wait(Duration::ZERO)
            }
        };
        if next == Next::Stop {
            self.over = true;
            self.keeper = None;
        }
        next
    }
    /// Turns until it has to wait.
    pub fn settle(&mut self) -> Next {
        for _ in 0..99 {
            match self.turn() {
                Next::Again => (),
                next => return next,
            }
        }
        panic!("it never rests: {}", self.trace())
    }
    /// The same, once the time that members leave each other has passed.
    pub fn later(&mut self) -> Next {
        self.now += Duration::from_secs(11);
        self.settle()
    }
    pub fn trace(&self) -> String {
        self.desk.book().trace.join("\n")
    }
    pub fn standing(&self) -> Option<Standing> {
        self.desk.book().standing().cloned()
    }
    /// The reason why it is paused or over.
    pub fn why(&self) -> String {
        match self.standing() {
            Some(Standing::Warns(why) | Standing::Paused(why) | Standing::Over(why)) => why.en,
            other => panic!("expected a reason, got {other:?}"),
        }
    }
}

/// The directory with that many lines more, that nobody has posted.
pub fn ghost(g: &Grown, more: u64) -> Ledger {
    let mut ledger = g.reader(&g.admin.id);
    for _ in 0..more {
        let Append { request, kind, cites, payload } = ledger.blank(&AwsLc).unwrap();
        let number = common::at(cites.number.get() + 1);
        let (time, device) = (1u8.into(), g.admin.id.clone());
        let entry = Entry { number, time, device, request, kind, cites, payload };
        assert!(ledger.read(&entry, &AwsLc).is_err(), "it counts for nothing");
    }
    ledger
}
/// How many lines of the directory this device posted.
pub fn lines(g: &Grown, device: &DeviceId) -> usize {
    let all = g.world.page(&g.admin.id, &g.log, 0).unwrap();
    all.iter().filter(|line| line.device == *device).count()
}
/// A channel of Alice and Bob, whose homes these are.
pub fn homes(crowd: &Crowd) -> [Home; 2] {
    let Pair { log, chain, a, first, b, second } = pair(&crowd.g);
    [(0, a, first), (1, b, second)].map(|(who, p, group)| {
        let home = Home::new(crowd, who, &log);
        let Place { root, key, .. } = &home.place;
        let device = home.machine.id.clone();
        drop(Client::create(root, **key, device, chain.position(), p, group).unwrap());
        home
    })
}
/// One that has its store in the channel.
pub fn inside<'a>(g: &'a Grown, home: &'a Home) -> Player<'a> {
    let mut player = Player::new(g, home);
    player.keeper = Some(Keeper::new(&home.machine, &home.follow, home.place.clone()));
    player
}

pub fn death(dice: &mut Dice, calls: u64) -> Death {
    Death { calls: dice.roll(calls) as u32, done: dice.roll(2) == 0 }
}
