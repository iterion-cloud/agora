//! Whole machines, with their threads, their vault and their folders.
use super::{Book, Death, Player, TestDesk};
use crate::{
    crowd::{AGENT, Crowd},
    pair::now,
};
use agora::{
    keeper::Keeper,
    room::{Came, Desk, Dropped, Order, Room, Standing},
    up::{Control, KEY, Relay, SEED, Setup, keep_token, up},
};
use agora_client::{Client, Error, Transport};
use agora_contract::{
    ids::{DeviceId, LogId, Number, RequestId},
    relay::{Page, Position, Ready, Refusal, Stock, Wait},
};
use agora_transport::Token;
use agora_vault::{Key, Vault};
use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder},
    io,
    os::unix::fs::DirBuilderExt,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

/// What the test does to the way of a machine to the relay.
#[derive(Default)]
pub struct Line {
    pub away: AtomicBool,
    /// The machine ends at one of its next writes, before the relay has it or after.
    pub dies: Mutex<Option<Death>>,
    /// The answer to the next request that has this method and path.
    pub instead: Mutex<Option<(&'static str, String, String)>>,
    pages: Mutex<Option<Twist>>,
    rule: Mutex<Option<Rule>>,
    /// The method and the path of each request.
    asked: Mutex<Vec<String>>,
    waits: Mutex<Vec<(BTreeMap<LogId, Number>, Duration)>>,
}
type Twist = Box<dyn FnMut(&LogId, &mut Page) + Send>;
type Rule = Box<dyn FnMut(&str, &str) -> Option<(u16, &'static str)> + Send>;
impl Line {
    /// Done to each page of a log, the one of the directory too.
    pub fn twist(&self, how: impl FnMut(&LogId, &mut Page) + Send + 'static) {
        *self.pages.lock().unwrap() = Some(Box::new(how));
    }
    /// Answers a method and a path in the place of the relay, or lets them go.
    pub fn rule(
        &self,
        how: impl FnMut(&str, &str) -> Option<(u16, &'static str)> + Send + 'static,
    ) {
        *self.rule.lock().unwrap() = Some(Box::new(how));
    }
    pub fn heal(&self) {
        *self.pages.lock().unwrap() = None;
        *self.rule.lock().unwrap() = None;
    }
    /// The pages of this log come from a server that has nothing after this number yet. It
    /// answers how many of them would have shown more.
    pub fn lag(&self, log: &LogId, at: u64) -> Arc<AtomicUsize> {
        let short = Arc::new(AtomicUsize::new(0));
        let (log, count) = (log.clone(), short.clone());
        self.twist(move |of, page| {
            if *of == log && page.last.get() > at {
                page.entries.retain(|slot| slot.number().get() <= at);
                page.last = at.try_into().unwrap();
                count.fetch_add(1, Relaxed);
            }
        });
        short
    }
    /// From where each wait named each log, and how long it could last.
    pub fn waits(&self) -> Vec<(BTreeMap<LogId, Number>, Duration)> {
        self.waits.lock().unwrap().clone()
    }
    /// From where the last wait names this log.
    pub fn waits_from(&self, log: &LogId) -> Option<u64> {
        self.waits.lock().unwrap().last()?.0.get(log).map(|last| last.get())
    }
    /// How many times a page of this log was asked for.
    pub fn reads(&self, log: &LogId) -> usize {
        let page = format!("GET /v0/logs/{log}/entries?");
        self.asked.lock().unwrap().iter().filter(|one| one.starts_with(&page)).count()
    }
    /// How many times the list of the logs was asked for.
    pub fn rounds(&self) -> usize {
        self.asked.lock().unwrap().iter().filter(|one| *one == "GET /v0/logs").count()
    }
}
pub struct Direct {
    crowd: Arc<Crowd>,
    device: DeviceId,
    line: Arc<Line>,
}
impl Transport for Direct {
    fn request(&self, how: &str, path: &str, body: Option<&[u8]>) -> Result<(u16, Vec<u8>), Error> {
        if self.line.away.load(Relaxed) {
            return Err(Error::Transport);
        }
        self.line.asked.lock().unwrap().push(format!("{how} {path}"));
        let is_it = |one: &mut (&str, String, String)| one.0 == how && one.1 == path;
        if let Some((_, _, answer)) = self.line.instead.lock().unwrap().take_if(is_it) {
            return Ok((200, answer.into_bytes()));
        }
        let mut ends = None;
        if how != "GET" && path != "/v0/wait" {
            let mut dies = self.line.dies.lock().unwrap();
            ends = dies.take_if(|death| death.calls == 0);
            if let Some(death) = dies.as_mut() {
                death.calls -= 1;
            }
            self.line.away.fetch_or(ends.is_some(), Relaxed);
        }
        if ends.is_some_and(|death| !death.done) {
            return Err(Error::Transport);
        }
        if let Some(rule) = self.line.rule.lock().unwrap().as_mut()
            && let Some((status, text)) = rule(how, path)
        {
            return Ok((status, text.into()));
        }
        let answer = self.crowd.g.world.send(&self.device, how, path, body);
        if ends.is_some() {
            return Err(Error::Transport);
        }
        let mut answer = answer.map_err(|_| Error::Transport)?;
        let log =
            path.strip_prefix("/v0/logs/").and_then(|path| path.split_once("/entries?after="));
        if let Some((log, _)) = log.filter(|_| answer.status == 200)
            && let Some(twist) = self.line.pages.lock().unwrap().as_mut()
        {
            let mut page = serde_json::from_slice(&answer.body).unwrap();
            twist(&log.to_owned().try_into().unwrap(), &mut page);
            answer.body = serde_json::to_vec(&page).unwrap();
        }
        Ok((answer.status, answer.body))
    }
}
impl Relay for Direct {
    /// As `Https::wait`: a log that goes less far is asked again from there.
    fn wait(&self, wait: &Wait, until: Instant) -> Result<Ready, Error> {
        let lasts = until.saturating_duration_since(Instant::now());
        self.line.waits.lock().unwrap().push((wait.after.clone(), lasts));
        let mut shown = wait.clone();
        loop {
            let body = serde_json::to_vec(&shown).unwrap();
            let (status, answer) = self.request("POST", "/v0/wait", Some(&body))?;
            if status != 200 {
                let why: Refusal = serde_json::from_slice(&answer).unwrap();
                return Err(Error::Refused(why.into()));
            }
            let ready: Ready = serde_json::from_slice(&answer).unwrap();
            let news = ready.logs.iter().any(|(log, last)| *last > wait.after[log]);
            if news || !ready.unavailable.is_empty() || Instant::now() >= until {
                return Ok(ready);
            }
            shown.after.extend(ready.logs);
        }
    }
}

pub const GIVEN: [u8; 32] = [7; 32];
pub const NAME: &str = "agent helper";
/// What enrolment leaves on the machine of this one.
pub fn enrol(crowd: &Crowd, who: usize, state: &Path) -> Setup {
    let id = crowd.id(who);
    let vault = state.join("vault");
    DirBuilder::new().recursive(true).mode(0o700).create(&vault).unwrap();
    let mut vault = Vault::create(&vault, NAME, Key::Given(&GIVEN)).unwrap();
    vault.put(SEED, id.pair.seed.as_bytes()).unwrap();
    vault.put(KEY, id.pair.key.as_bytes()).unwrap();
    keep_token(&mut vault, id.device, &Token::new("iag_test".to_owned()).unwrap()).unwrap();
    Setup {
        state: state.to_owned(),
        vault: NAME.into(),
        device: id.device.clone(),
        organisation: crowd.g.organisation.0.key.fingerprint(),
        directory: crowd.g.log.clone(),
    }
}

/// A desk whose story a failure prints.
pub trait Told: Desk {
    fn story(&self) -> String;
}
impl Told for TestDesk {
    fn story(&self) -> String {
        self.book().trace.join("\n")
    }
}
/// One desk for each channel.
#[derive(Default)]
pub struct Desks(Mutex<BTreeMap<LogId, Arc<TestDesk>>>);
impl Desks {
    pub fn of(&self, log: &LogId) -> Arc<TestDesk> {
        self.0.lock().unwrap().entry(log.clone()).or_default().clone()
    }
    pub fn until(&self, log: &LogId, what: &str, done: impl Fn(&Book) -> bool) {
        until(what, || done(&self.of(log).book()));
    }
}
impl Told for Desks {
    fn story(&self) -> String {
        let all = self.0.lock().unwrap();
        all.iter().map(|(log, desk)| format!("--- {log}\n{}\n", desk.story())).collect()
    }
}
impl Desk for Desks {
    fn entered(&self, room: Room<'_>, by: &DeviceId, at: Position) -> io::Result<()> {
        self.of(room.log).entered(room, by, at)
    }
    fn came(&self, room: Room<'_>, came: Came<'_>) -> io::Result<()> {
        self.of(room.log).came(room, came)
    }
    fn next(&self, room: Room<'_>, waiting: &[RequestId]) -> io::Result<Order> {
        self.of(room.log).next(room, waiting)
    }
    fn has_work(&self, log: &LogId) -> io::Result<bool> {
        self.of(log).has_work(log)
    }
    fn may_leave(&self, log: &LogId, request: &RequestId) -> io::Result<bool> {
        self.of(log).may_leave(log, request)
    }
    fn queued(&self, log: &LogId, request: &RequestId) -> io::Result<()> {
        self.of(log).queued(log, request)
    }
    fn dropped(&self, log: &LogId, request: &RequestId, why: Dropped) -> io::Result<()> {
        self.of(log).dropped(log, request, why)
    }
    fn stands(&self, log: &LogId, standing: Standing) -> io::Result<()> {
        self.of(log).stands(log, standing)
    }
}

pub struct Machine<D = TestDesk> {
    crowd: Arc<Crowd>,
    pub setup: Setup,
    pub desk: D,
    pub line: Arc<Line>,
}
impl<D: Told> Machine<D> {
    pub fn new(crowd: &Arc<Crowd>, setup: Setup, desk: D) -> Self {
        Self { crowd: crowd.clone(), setup, desk, line: Arc::default() }
    }
    pub fn direct(&self) -> Direct {
        let (crowd, device) = (self.crowd.clone(), self.setup.device.clone());
        Direct { crowd, device, line: self.line.clone() }
    }
    /// Runs the machine around what the test does.
    pub fn run<R>(&self, test: impl FnOnce(&Arc<Control>) -> R) -> R {
        let control = Arc::new(Control::new());
        thread::scope(|scope| {
            let runs = scope.spawn(|| {
                let connect = |_: &Token| Ok(self.direct());
                up(&self.setup, Key::Given(&GIVEN), connect, &self.desk, &control)
            });
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&control)));
            control.stop();
            let asked = Instant::now();
            runs.join().unwrap().unwrap();
            control.troubles().values().for_each(super::assert_two);
            let done = done.unwrap_or_else(|why| {
                println!("{:?}\n{}", control.troubles(), self.desk.story());
                std::panic::resume_unwind(why)
            });
            assert!(asked.elapsed() < Duration::from_secs(3), "a stop does not wait for the relay");
            done
        })
    }
}
impl Machine {
    pub fn until(&self, what: &str, done: impl Fn(&Book) -> bool) {
        until(what, || done(&self.desk.book()));
    }
}
pub fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "never came: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}
pub fn stock<D: Told>(machine: &Machine<D>) -> Stock {
    let answer = machine.direct().request("GET", "/v0/key-packages", None).unwrap();
    serde_json::from_slice(&answer.1).unwrap()
}
pub fn stores(state: &Path, log: &LogId) -> usize {
    fs::read_dir(state.join("channels").join(log.as_str())).map_or(0, Iterator::count)
}
/// The agent, off. Its key packages are at the relay.
pub fn published(crowd: &Arc<Crowd>, state: &Path) -> Machine {
    let agent = Machine::new(crowd, enrol(crowd, AGENT, state), TestDesk::default());
    agent.run(|_| until("the key packages", || stock(&agent).last_resort));
    agent
}
/// The same device, whose way to the relay is good.
pub fn copy(machine: &Machine) -> Machine {
    Machine::new(&machine.crowd, machine.setup.clone(), TestDesk::default())
}

/// Alice lets this device in, up to its welcome.
pub fn invite(alice: &mut Player<'_>, device: &DeviceId) {
    alice.settle();
    let to = std::slice::from_ref(device);
    alice.keeper.as_mut().unwrap().invite(&alice.way, to).unwrap().unwrap();
    alice.settle();
}
/// The agent, off. It came in the channel of Alice, so its first wait will name it.
pub fn let_in(crowd: &Arc<Crowd>, state: &Path, alice: &mut Player<'_>) -> Machine {
    let agent = published(crowd, state);
    invite(alice, &agent.setup.device);
    agent.run(|_| agent.until("it is in", Book::follows));
    agent
}
/// Alice takes this device out. No keeper does it to one that is well.
pub fn remove(alice: &mut Player<'_>, target: &DeviceId) {
    let (home, id) = (alice.home, alice.id());
    alice.settle();
    alice.keeper = None;
    let place = home.place.clone();
    let device = home.machine.id.clone();
    let mut client = Client::open(&place.root, *place.key, device, place.log.clone()).unwrap();
    client.pull(&alice.way).unwrap();
    client.remove(&id, now(&home.follow.ledger()), target).unwrap();
    drop(client);
    alice.keeper = Some(Keeper::new(&home.machine, &home.follow, place));
    alice.settle();
}
