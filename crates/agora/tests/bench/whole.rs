//! Whole machines, with their threads, their vault and their folders.
use super::{Book, Death, TestDesk};
use crate::crowd::Crowd;
use agora::{
    room::{Came, Desk, Dropped, Order, Room, Standing},
    up::{Control, KEY, Relay, SEED, Setup, keep_token, up},
};
use agora_client::{Error, Transport};
use agora_contract::{
    ids::{DeviceId, LogId, RequestId},
    relay::{Position, Ready, Stock, Wait},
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
        atomic::{AtomicBool, Ordering::Relaxed},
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
        let answer = self.crowd.g.world.send(&self.device, how, path, body);
        if ends.is_some() {
            return Err(Error::Transport);
        }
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
    fn queued(&self, log: &LogId, request: &RequestId) -> io::Result<()> {
        self.of(log).queued(log, request)
    }
    fn has_work(&self, log: &LogId) -> io::Result<bool> {
        self.of(log).has_work(log)
    }
    fn may_leave(&self, log: &LogId, request: &RequestId) -> io::Result<bool> {
        self.of(log).may_leave(log, request)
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
/// The same device, whose way to the relay is good.
pub fn copy(machine: &Machine) -> Machine {
    Machine::new(&machine.crowd, machine.setup.clone(), TestDesk::default())
}
