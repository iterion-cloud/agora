//! The daemon: several calls at once, a store that can fail, and answers that wait.

mod fake;
mod world;

use agora::{
    book::{Carried, Machine, Stands, Unreadable, inside},
    daemon::{Daemon, Store},
    room::{Came, Desk, Order, Standing},
    server::{Caller, Fault, Server, Service},
};
use agora_contract::{
    harness::{self, Error, Event, Held, Outcome},
    ids::{AgentId, LogId, Number, RequestId, Session},
    message::Content,
    relay::Position,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, BufReader},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{Receiver, channel},
    },
    thread,
    time::{Duration, Instant},
};
use world::*;

#[derive(Clone, Default)]
struct Disk {
    bytes: Arc<Mutex<Option<Vec<u8>>>>,
    is_full: Arc<AtomicBool>,
}
impl Store for Disk {
    fn load(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.bytes.lock().unwrap().clone())
    }
    fn store(&self, bytes: &[u8]) -> io::Result<()> {
        if self.is_full.load(SeqCst) {
            return Err(io::Error::other("no room in /home/someone"));
        }
        *self.bytes.lock().unwrap() = Some(bytes.to_vec());
        Ok(())
    }
}

/// The clock and the files of a test, for several threads.
struct Shared(Arc<Here>);
impl Machine for Shared {
    fn clock(&self) -> u64 {
        self.0.clock()
    }
    fn draw(&self) -> [u8; 16] {
        self.0.draw()
    }
    fn project(&self, folder: &Path) -> Result<Carried, Unreadable> {
        self.0.project(folder)
    }
    fn inside(&self, limit: &agora_contract::ids::Folder, folder: &Path) -> bool {
        self.0.inside(limit, folder)
    }
    fn holds(&self, key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
        self.0.holds(key, signed, signature)
    }
}

type Stir = Box<dyn Fn(&LogId) + Send + Sync>;
type Tested = Daemon<Disk, Shared, Stir>;

fn open(disk: &Disk, stir: Stir) -> io::Result<Tested> {
    let here = Here::default();
    here.now.store(START, SeqCst);
    Daemon::open(me(), disk.clone(), Shared(Arc::new(here)), stir)
}

/// The keepers of the daemon: they do all that they are asked, at once.
struct Keepers {
    daemon: Arc<Tested>,
    logs: World,
    stirred: Receiver<LogId>,
}
impl Keepers {
    /// The agent runs, and may write whatever it wants.
    fn new(disk: &Disk, config: Value) -> Self {
        let (tell, stirred) = channel();
        let tell = Mutex::new(tell);
        let stir = move |log: &LogId| _ = tell.lock().unwrap().send(log.clone());
        let daemon = Arc::new(open(disk, Box::new(stir)).unwrap());
        let mut keepers = Self { daemon, logs: World::new(1), stirred };
        keepers.logs.configure(config);
        (0..4).for_each(|c| keepers.turn(c));
        keepers
    }
    fn turn(&mut self, c: usize) {
        let log = self.logs.logs[c].id.clone();
        loop {
            while self.logs.keepers[c].read < self.logs.logs[c].lines.len() {
                let i = self.logs.keepers[c].read;
                let line = self.logs.logs[c].lines[i].clone();
                let (at, digest) = (i as u64 + 1, self.logs.logs[c].digest(i as u64 + 1));
                in_room(&log, &line, |room| {
                    if i == 0 {
                        let at = Position { number: number(at), digest };
                        return self.daemon.entered(room, &device(OWNER), at);
                    }
                    in_what(&line.put, |what| {
                        let time = number(line.time);
                        self.daemon.came(room, Came { number: entry(at), digest, time, what })
                    })
                })
                .unwrap();
                self.logs.keepers[c].read += 1;
            }
            let line = self.logs.logs[c].last().clone();
            match in_room(&log, &line, |room| Desk::next(&*self.daemon, room, &[])).unwrap() {
                Order::Write(bytes) => {
                    let request: RequestId = self.logs.id();
                    self.daemon.queued(&log, &request).unwrap();
                    self.logs.put(c, Put::Mine(request, bytes));
                }
                Order::Recall(_) | Order::Wait => panic!("nothing waits"),
                Order::Nothing => return,
            }
        }
    }
    /// Serves until nobody asks any more.
    fn serve(mut self) -> thread::JoinHandle<World> {
        thread::spawn(move || {
            while let Ok(log) = self.stirred.recv_timeout(Duration::from_millis(500)) {
                let c = self.logs.logs.iter().position(|one| one.id == log).unwrap();
                self.turn(c);
            }
            self.logs
        })
    }
}

fn of<T: serde::de::DeserializeOwned>(document: Value) -> T {
    serde_json::from_value(document).unwrap()
}
fn joins(daemon: &Tested) -> Session {
    daemon.join(&caller("/work/a"), of(json!({"role": "tests"}))).unwrap().session
}
fn note(session: &Session, text: &str) -> harness::Send {
    of(json!({"session": session.as_str(), "channel": "room", "kind": "note", "text": text}))
}
fn free() -> Value {
    json!({"preset": "autonomous", "limits": {"default": {"ask": []}}})
}

#[test]
fn a_call_waits_for_the_log() {
    let keepers = Keepers::new(&Disk::default(), free());
    let daemon = keepers.daemon.clone();
    let a = joins(&daemon);
    let served = keepers.serve();
    let start = Instant::now();
    let sent = daemon.send(&caller("/work/a"), note(&a, "hello")).unwrap();
    assert!(start.elapsed() < Duration::from_secs(4), "nothing told it that the log has it");
    assert!(matches!(sent, Outcome::Sent { draft: None, .. }), "{sent:?}");
    let logs = served.join().unwrap();
    assert_eq!(logs.texts(ROOM), ["hello"]);
}

#[test]
fn a_call_says_at_once_that_the_owner_is_asked_or_that_the_relay_is_away() {
    let keepers = Keepers::new(&Disk::default(), json!({}));
    let daemon = keepers.daemon.clone();
    let a = joins(&daemon);
    let start = Instant::now();
    let held = daemon.send(&caller("/work/a"), note(&a, "hello")).unwrap();
    assert!(matches!(held, Outcome::Held { why, .. } if why[..] == [Held::FirstContact]));
    for log in &keepers.logs.logs {
        daemon.stands(&log.id, Standing::Away).unwrap();
    }
    let queued = daemon.send(&caller("/work/a"), note(&a, "again")).unwrap();
    assert!(matches!(queued, Outcome::Queued { .. }));
    assert!(start.elapsed() < Duration::from_secs(4), "it waited for nothing");
    let inbox = of(json!({"session": a.as_str()}));
    assert_eq!(daemon.inbox(&caller("/work/a"), inbox).unwrap().drafts.len(), 2);
}

#[test]
fn a_claim_waits_for_the_log() {
    let mut keepers = Keepers::new(&Disk::default(), free());
    let at = keepers.logs.says(ROOM, OTHER, Content::Action, "do it", vec![]).0;
    keepers.turn(ROOM);
    let daemon = keepers.daemon.clone();
    let a = joins(&daemon);
    let served = keepers.serve();
    let claim = of(json!({"session": a.as_str(), "message": format!("room#{at}")}));
    let claimed = daemon.claim(&caller("/work/a"), claim).unwrap();
    assert_eq!(claimed.generation.get(), 1);
    served.join().unwrap();
}

#[test]
fn a_watch_hears_what_comes_while_it_waits() {
    let mut keepers = Keepers::new(&Disk::default(), free());
    let daemon = keepers.daemon.clone();
    let a = joins(&daemon);
    let place = caller("/work/a");
    let asks = |after: Option<Number>, kept: Option<&Session>, wait| {
        Service::next(&*daemon, &place, Some(&a), after, kept, wait).unwrap()
    };
    let nothing = asks(None, None, Duration::ZERO);
    assert_eq!((&nothing.keeps, &nothing.event), (&Some(a.clone()), &None));
    let (watch, one) = (daemon.clone(), a.clone());
    let waits = thread::spawn(move || {
        let (after, kept) = (Some(nothing.position), nothing.keeps.as_ref());
        let (place, wait) = (caller("/work/a"), Duration::from_secs(20));
        Service::next(&*watch, &place, Some(&one), after, kept, wait).unwrap()
    });
    keepers.logs.says(ROOM, OTHER, Content::Note, "hello", vec![to(ME, None)]);
    keepers.turn(ROOM);
    let heard = waits.join().unwrap();
    assert!(matches!(heard.event, Some(Event::Message { .. })), "{heard:?}");
    // What is there already does not wait.
    let start = Instant::now();
    let there = asks(None, None, Duration::from_secs(20));
    assert!(there.event == heard.event && start.elapsed() < Duration::from_secs(10));
    // It is said again until it was heard.
    assert_eq!(asks(None, None, Duration::ZERO).event, heard.event);
    let again = asks(None, None, Duration::ZERO);
    daemon.heard(&place, Some(&a), again.position);
    let start = Instant::now();
    let wait = Duration::from_millis(50);
    assert_eq!(asks(Some(again.position), again.keeps.as_ref(), wait).event, None);
    assert!(start.elapsed() >= wait);
    // It kept another session until now.
    let other = session("other-0000");
    assert_eq!(asks(Some(again.position), Some(&other), Duration::ZERO).event, heard.event);
}

#[test]
fn what_cannot_be_stored_did_not_happen() {
    let disk = Disk::default();
    let keepers = Keepers::new(&disk, free());
    let daemon = &keepers.daemon;
    let a = joins(daemon);
    let before = disk.bytes.lock().unwrap().clone();
    disk.is_full.store(true, SeqCst);
    let sent = daemon.send(&caller("/work/a"), note(&a, "hello"));
    // An agent reads it: no word of the system.
    assert!(matches!(&sent, Err(Fault::Failed(why)) if !why.contains("home")), "{sent:?}");
    let log = keepers.logs.logs[ROOM].id.clone();
    assert!(daemon.stands(&log, Standing::Over(words("closed"))).is_err());
    assert!(daemon.stop().is_err() && !daemon.is_stopped());
    assert_eq!(*disk.bytes.lock().unwrap(), before);
    disk.is_full.store(false, SeqCst);
    let line = keepers.logs.logs[ROOM].last().clone();
    let next = in_room(&log, &line, |room| Desk::next(&**daemon, room, &[])).unwrap();
    assert_eq!(next, Order::Nothing, "the text was never kept");
}

#[test]
fn a_daemon_starts_again_from_what_it_stored() {
    let disk = Disk::default();
    let keepers = Keepers::new(&disk, free());
    let a = joins(&keepers.daemon);
    keepers.daemon.stop().unwrap();
    assert!(keepers.daemon.is_stopped());
    drop(keepers);
    let daemon = open(&disk, Box::new(|_| ())).unwrap();
    assert!(daemon.is_stopped());
    let refused = daemon.send(&caller("/work/a"), note(&a, "hello"));
    assert_eq!(error(refused), Error::Stopped);
    assert_eq!(daemon.followed().len(), 4);
    assert_eq!(daemon.followed()[0].by, device(OWNER));

    // The book of another agent, another format, and what is no book.
    let other = agora::book::Me { agent: id::<AgentId>(3, 9), ..me() };
    let here = || Shared(Arc::new(Here::default()));
    assert!(Daemon::open(other, disk.clone(), here(), |_: &LogId| ()).is_err());
    let text = String::from_utf8(disk.bytes.lock().unwrap().clone().unwrap()).unwrap();
    for bad in [text.replace("agora.book/0", "agora.book/1"), "{}".into(), text[1..].into()] {
        *disk.bytes.lock().unwrap() = Some(bad.into_bytes());
        assert!(open(&disk, Box::new(|_| ())).is_err());
    }
}

/// A keeper that is stirred may call at once, on the same thread.
#[test]
fn a_keeper_is_stirred_when_it_can_call() {
    let slot: Arc<OnceLock<Arc<Tested>>> = Arc::default();
    let (seen, calls) = (Arc::new(AtomicBool::new(false)), slot.clone());
    let told = seen.clone();
    let stir = move |_: &LogId| {
        if let Some(daemon) = calls.get() {
            told.store(!daemon.followed().is_empty(), SeqCst);
        }
    };
    let daemon = Arc::new(open(&Disk::default(), Box::new(stir)).unwrap());
    assert!(slot.set(daemon.clone()).is_ok());
    let world = World::new(1);
    let (log, line) = (world.logs[HOME].id.clone(), world.logs[HOME].last().clone());
    let at = Position { number: number(1), digest: world.logs[HOME].digest(1) };
    in_room(&log, &line, |room| daemon.entered(room, &device(OWNER), at)).unwrap();
    assert!(seen.load(SeqCst));
}

#[test]
fn a_folder_is_itself_by_any_of_its_names() {
    let home = tempfile::TempDir::new().unwrap();
    let home = home.path().canonicalize().unwrap();
    fs::create_dir_all(home.join("work/project/src")).unwrap();
    symlink(home.join("work"), home.join("link")).unwrap();
    let is =
        |limit: &str, folder: &str| inside(&limit.try_into().unwrap(), &home, &home.join(folder));
    assert!(is("~/work/project", "work/project") && is("~/work/project", "work/project/src"));
    assert!(is("~/link/project", "work/project/src"));
    assert!(!is("~/work/pro", "work/project") && !is("~/work/project", "work"));
    // One that is not there yet holds what will be in it.
    assert!(is("~/new", "new/project") && !is("~/new", "work"));
}

/// A text waits there, and the disk is out. Its folder is known by the name that it had.
#[test]
fn a_folder_that_is_gone_keeps_its_limit() {
    let home = tempfile::TempDir::new().unwrap();
    let home = home.path().canonicalize().unwrap();
    fs::create_dir_all(home.join("disk/project/src")).unwrap();
    symlink(home.join("disk/project"), home.join("project")).unwrap();
    symlink("project/../project", home.join("again")).unwrap();
    let is =
        |limit: &str, folder: &str| inside(&limit.try_into().unwrap(), &home, &home.join(folder));
    for is_out in [false, true] {
        if is_out {
            fs::rename(home.join("disk"), home.join("away")).unwrap();
        }
        assert!(is("~/project", "disk/project/src"), "{is_out}");
        assert!(is("~/project/src", "disk/project/src") && !is("~/project/src", "disk/project"));
        assert!(!is("~/project", "work"), "{is_out}");
    }
    // What is under a file is not there either.
    fs::write(home.join("file"), "").unwrap();
    assert!(is("~/file/project", "file/project") && !is("~/file/project", "work"));
    // One link after another, and one that goes up: the folder that it leaves is not there.
    assert!(is("~/again", "disk/project") && !is("~/again", "project"));
    // Nobody can tell where these lead: the limit applies.
    symlink(home.join("two"), home.join("one")).unwrap();
    symlink(home.join("one"), home.join("two")).unwrap();
    assert!(is("~/one", "work") && is("~/two/project", "work"));
    let closed = home.join("closed");
    fs::create_dir(&closed).unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    // The administrator of the machine sees through.
    let is_seen = fs::read_dir(&closed).is_ok();
    assert_eq!(is("~/closed/project", "work"), !is_seen);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
}

/// The middle of a call: the clock was just read, a file is, or a keeper is woken.
#[derive(Clone, Copy, PartialEq)]
enum At {
    Clock,
    File,
    Stir,
}
type Happens = Box<dyn FnOnce() + Send>;
/// What happens once at that moment.
#[derive(Clone, Default)]
struct Meanwhile(Arc<Mutex<Option<(At, Happens)>>>);
impl Meanwhile {
    fn is(&self, at: At) {
        let what = self.0.lock().unwrap().take_if(|what| what.0 == at);
        if let Some((_, happens)) = what {
            happens();
        }
    }
    fn is_over(&self) -> bool {
        self.0.lock().unwrap().is_none()
    }
}

/// A folder of `/net` answers when the test lets it.
struct Far {
    here: Arc<Here>,
    gate: Arc<(Mutex<bool>, Condvar)>,
    meanwhile: Meanwhile,
}
impl Far {
    fn waits(&self, folder: &Path) {
        if folder.starts_with("/net") {
            self.meanwhile.is(At::File);
            let is_shut = self.gate.0.lock().unwrap();
            drop(self.gate.1.wait_while(is_shut, |is_shut| *is_shut).unwrap());
        }
    }
}
impl Machine for Far {
    fn clock(&self) -> u64 {
        let now = self.here.clock();
        self.meanwhile.is(At::Clock);
        now
    }
    fn draw(&self) -> [u8; 16] {
        self.here.draw()
    }
    fn project(&self, folder: &Path) -> Result<Carried, Unreadable> {
        self.waits(folder);
        self.here.project(folder)
    }
    fn inside(&self, limit: &agora_contract::ids::Folder, folder: &Path) -> bool {
        self.waits(folder);
        self.here.inside(limit, folder)
    }
    fn holds(&self, key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
        self.here.holds(key, signed, signature)
    }
}

type Steps = Daemon<Disk, Far, Stir>;

/// A daemon whose keepers are called one step at a time.
struct Bench {
    daemon: Arc<Steps>,
    disk: Disk,
    here: Arc<Here>,
    gate: Arc<(Mutex<bool>, Condvar)>,
    meanwhile: Meanwhile,
    world: World,
}
impl Bench {
    fn new() -> Self {
        let here = Arc::new(Here::default());
        here.now.store(START, SeqCst);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let meanwhile = Meanwhile::default();
        let far = Far { here: here.clone(), gate: gate.clone(), meanwhile: meanwhile.clone() };
        let woken = meanwhile.clone();
        let stir: Stir = Box::new(move |_| woken.is(At::Stir));
        let disk = Disk::default();
        let daemon = Arc::new(Daemon::open(me(), disk.clone(), far, stir).unwrap());
        let mut world = World::new(1);
        world.configure(free());
        let mut bench = Self { daemon, disk, here, gate, meanwhile, world };
        [HOME, ROOM].iter().for_each(|c| bench.reads(*c));
        bench
    }
    fn log(&self, c: usize) -> LogId {
        self.world.logs[c].id.clone()
    }
    fn reads(&mut self, c: usize) {
        let log = self.log(c);
        while self.world.keepers[c].read < self.world.logs[c].lines.len() {
            let i = self.world.keepers[c].read;
            let line = &self.world.logs[c].lines[i];
            let (at, digest) = (i as u64 + 1, self.world.logs[c].digest(i as u64 + 1));
            in_room(&log, line, |room| {
                if i == 0 {
                    let at = Position { number: number(at), digest };
                    return self.daemon.entered(room, &device(OWNER), at);
                }
                in_what(&line.put, |what| {
                    let time = number(line.time);
                    self.daemon.came(room, Came { number: entry(at), digest, time, what })
                })
            })
            .unwrap();
            self.world.keepers[c].read += 1;
        }
        assert_eq!(self.next(c, &[]), Order::Nothing);
    }
    fn next(&self, c: usize, waiting: &[RequestId]) -> Order {
        self.asks(c, waiting).unwrap()
    }
    fn asks(&self, c: usize, waiting: &[RequestId]) -> io::Result<Order> {
        let line = self.world.logs[c].last();
        in_room(&self.log(c), line, |room| Desk::next(&*self.daemon, room, waiting))
    }
    fn later(&self, seconds: u64) {
        self.here.now.fetch_add(seconds, SeqCst);
    }
    /// The next time that a call comes there.
    fn during(&self, at: At, happens: impl FnOnce() + Send + 'static) {
        *self.meanwhile.0.lock().unwrap() = Some((at, Box::new(happens)));
    }
    fn stands(&self, c: usize) -> Stands {
        let mut followed = self.daemon.followed().into_iter();
        followed.find(|one| one.log == self.log(c)).unwrap().stands
    }
}

/// A `.agora.yaml` on a disk that does not answer.
#[test]
fn a_stop_waits_for_no_file() {
    let mut bench = Bench::new();
    // The settings name a folder too.
    let limits = json!({"default": {"ask": []}, "projects": {"~/work": {"send": "ask"}}});
    bench.world.configure(json!({"preset": "autonomous", "limits": limits}));
    bench.reads(HOME);
    let slow = caller("/net/project");
    let join = |topic: &str| of::<harness::Join>(json!({"role": topic}));
    bench.daemon.join(&slow, join("a")).unwrap();
    // A message waits for a session of that folder.
    bench.world.says(ROOM, OTHER, Content::Note, "hello", vec![to(ME, None)]);
    bench.reads(ROOM);
    *bench.gate.0.lock().unwrap() = true;
    let daemon = bench.daemon.clone();
    let stuck = thread::spawn(move || daemon.join(&caller("/net/project"), join("b")).unwrap());
    thread::sleep(Duration::from_millis(100));
    let (tell, told) = channel();
    let daemon = bench.daemon.clone();
    thread::spawn(move || tell.send(daemon.stop().is_ok()));
    let stopped = told.recv_timeout(Duration::from_secs(5));
    *bench.gate.0.lock().unwrap() = false;
    bench.gate.1.notify_all();
    assert_eq!(stopped, Ok(true));
    stuck.join().unwrap();
    assert!(bench.daemon.is_stopped());
}

/// The machine slept, or the keeper of the home is gone. The room is read first.
#[test]
fn a_home_whose_keeper_is_silent_is_not_read() {
    // The clock can be set back too.
    for (seconds, back, waits) in [(180, false, false), (181, false, true), (HOUR, true, true)] {
        let mut bench = Bench::new();
        let a = joins_in(&bench.daemon, "/work/a");
        let note = note(&a, "hello");
        bench.daemon.send(&caller("/work/a"), note).unwrap();
        let mut waiting = vec![];
        while let Order::Write(_) = bench.next(ROOM, &waiting) {
            let request: RequestId = bench.world.id();
            bench.daemon.queued(&bench.log(ROOM), &request).unwrap();
            waiting.push(request);
        }
        if back {
            bench.here.now.fetch_sub(seconds, SeqCst);
        } else {
            bench.later(seconds);
        }
        // Nobody wrote it down until now.
        assert_eq!(bench.daemon.has_work(&bench.log(HOME)).unwrap(), waits);
        assert_eq!(bench.daemon.may_leave(&bench.log(ROOM), &waiting[0]).unwrap(), !waits);
        assert_eq!(bench.daemon.has_work(&bench.log(ROOM)).unwrap(), waits);
        // Asking again changes nothing: only a reading does.
        assert_eq!(bench.daemon.has_work(&bench.log(HOME)).unwrap(), waits);
        let order = if waits { Order::Wait } else { Order::Nothing };
        assert_eq!(bench.next(ROOM, &waiting), order);
        assert!(!bench.daemon.has_work(&bench.log(ROOM)).unwrap());
        bench.reads(HOME);
        assert_eq!(bench.next(ROOM, &waiting), Order::Nothing);
        assert!(bench.daemon.may_leave(&bench.log(ROOM), &waiting[0]).unwrap());
    }
}

/// The room goes on while the keeper of the home says nothing.
#[test]
fn a_keeper_that_is_gone_holds_what_waits() {
    let mut bench = Bench::new();
    for _ in 0..4 {
        bench.later(MINUTE);
        bench.daemon.has_work(&bench.log(ROOM)).unwrap();
    }
    bench.reads(ROOM);
    assert_eq!((bench.stands(HOME), bench.stands(ROOM)), (Stands::Away, Stands::Follows));
    // One that asks once a minute has said something.
    bench.reads(HOME);
    for _ in 0..4 {
        bench.later(MINUTE);
        [HOME, ROOM].iter().for_each(|c| _ = bench.daemon.has_work(&bench.log(*c)).unwrap());
    }
    joins_in(&bench.daemon, "/work/a");
    assert_eq!((bench.stands(HOME), bench.stands(ROOM)), (Stands::Follows, Stands::Follows));
}

/// A `.agora.yaml` takes four minutes, and each keeper asks once a minute meanwhile.
#[test]
fn a_file_that_is_slow_makes_no_keeper_silent() {
    let bench = Bench::new();
    let (keepers, here) = (bench.daemon.clone(), bench.here.clone());
    let logs = [HOME, ROOM].map(|c| bench.log(c));
    bench.during(At::File, move || {
        for _ in 0..4 {
            here.now.fetch_add(MINUTE, SeqCst);
            logs.iter().for_each(|log| assert!(!keepers.has_work(log).unwrap()));
        }
    });
    joins_in(&bench.daemon, "/net/project");
    assert!(bench.meanwhile.is_over(), "no file was read");
    assert_eq!((bench.stands(HOME), bench.stands(ROOM)), (Stands::Follows, Stands::Follows));
}

/// The machine falls asleep in the middle of a call. Its owner can have stopped the agent since.
#[test]
fn a_night_that_begins_during_a_call_counts() {
    for is_asking in [true, false] {
        let bench = Bench::new();
        let here = bench.here.clone();
        bench.during(At::Clock, move || _ = here.now.fetch_add(8 * HOUR, SeqCst));
        if is_asking {
            assert!(!bench.daemon.has_work(&bench.log(HOME)).unwrap());
        } else {
            assert_eq!(bench.next(HOME, &[]), Order::Nothing);
        }
        joins_in(&bench.daemon, "/work/a");
        assert_eq!(bench.stands(HOME), Stands::Away, "{is_asking}");
    }
}

/// The machine wakes up, and what the keeper of the home read cannot be stored.
#[test]
fn a_call_that_was_not_stored_leaves_its_keeper_silent() {
    let bench = Bench::new();
    bench.later(8 * HOUR);
    bench.disk.is_full.store(true, SeqCst);
    assert!(bench.asks(HOME, &[]).is_err());
    bench.disk.is_full.store(false, SeqCst);
    joins_in(&bench.daemon, "/work/a");
    assert_eq!(bench.stands(HOME), Stands::Away);
}

/// The machine wakes up. Another call comes as soon as one keeper has read its log.
#[test]
fn a_channel_that_was_just_read_stays_read() {
    let mut bench = Bench::new();
    bench.later(8 * HOUR);
    let daemon = bench.daemon.clone();
    bench.during(At::Stir, move || _ = joins_in(&daemon, "/work/a"));
    bench.reads(ROOM);
    assert!(bench.meanwhile.is_over(), "nobody was woken");
    assert_eq!((bench.stands(HOME), bench.stands(ROOM)), (Stands::Away, Stands::Follows));
}

#[cfg(target_os = "linux")]
#[test]
fn a_folder_that_is_no_text_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let bench = Bench::new();
    let folder = std::ffi::OsStr::from_bytes(b"/work/caf\xe9").to_owned().into();
    let caller = Caller { folder, program: None, above: vec![] };
    let join = of(json!({"role": "tests"}));
    assert_eq!(error(bench.daemon.join(&caller, join)), harness::Error::NotAllowed);
}

/// A thousand sessions join while a call waits for the log.
#[test]
fn a_text_of_a_session_that_is_forgotten_is_queued() {
    let bench = Bench::new();
    let a = joins_in(&bench.daemon, "/work/a");
    let daemon = bench.daemon.clone();
    let waits = thread::spawn(move || daemon.send(&caller("/work/a"), note(&a, "hello")));
    thread::sleep(Duration::from_millis(300));
    bench.later(1);
    (0..1000).for_each(|_| _ = joins_in(&bench.daemon, "/work/b"));
    let sent = waits.join().unwrap().unwrap();
    assert!(matches!(sent, Outcome::Queued { .. }), "{sent:?}");
    assert!(matches!(bench.next(ROOM, &[]), Order::Write(_)));
}
fn joins_in(daemon: &Steps, folder: &str) -> Session {
    daemon.join(&caller(folder), of(json!({"role": "tests"}))).unwrap().session
}

/// Claude Code, as far as Agora sees it: one process, that starts what the plugin of `agora connect`
/// says.
struct Terminal {
    tools: fake::Program,
    /// The monitor starts once this file is there.
    begins: PathBuf,
    lines: Receiver<String>,
}
impl Terminal {
    fn open(home: &fake::Home, name: &str) -> Self {
        let plugin = home.path().join(".claude/skills/agora/.claude-plugin/plugin.json");
        let plugin: Value = serde_json::from_slice(&fs::read(plugin).unwrap()).unwrap();
        let server = &plugin["mcpServers"]["agora"];
        let monitor = &plugin["experimental"]["monitors"][0]["command"];
        let word = |value: &Value| value.as_str().unwrap().to_owned();
        let begins = home.path().join(name);
        // One more shell stands between the program and its monitor.
        let line = "(until [ -e \"$0\" ]; do /bin/sleep 0.05; done; /bin/sh -c \"$1\" >&2; :) & \
                    shift; \"$@\"; wait";
        let mut command = Command::new("/bin/sh");
        command.args(["-c", line]).arg(&begins).args([monitor, &server["command"]].map(word));
        command.args(server["args"].as_array().unwrap().iter().map(word));
        command.env_clear().env("HOME", home.path()).current_dir(home.path());
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut tools = fake::Program::start(command);
        let said = BufReader::new(tools.child.stderr.take().unwrap());
        let (tell, lines) = channel();
        thread::spawn(move || {
            said.lines().map_while(Result::ok).all(|line| tell.send(line).is_ok());
        });
        Self { tools, begins, lines }
    }
    fn joins(&mut self) -> Session {
        let joined = self.tools.call("agora_join", r#"{"role":"tests"}"#);
        joined["structuredContent"]["session"].as_str().unwrap().try_into().unwrap()
    }
    fn finds(&mut self, of: &Session) -> usize {
        let inbox = self.tools.call("agora_inbox", &json!({"session": of}).to_string());
        inbox["structuredContent"]["messages"].as_array().unwrap().len()
    }
    fn says(&self, line: &str) {
        assert_eq!(self.lines.recv_timeout(fake::SOON).expect(line), line);
    }
}

/// Two programs work in one folder. One waits for an answer, and the other one goes on.
#[test]
fn each_program_says_the_lines_of_its_own_conversation() {
    let home = fake::Home::new();
    let connected = home.agora(&["connect", "claude-code", "--yes"]).output().unwrap();
    assert!(connected.status.success(), "{connected:?}");
    let mut bench = Bench::new();
    let (server, service) = (Server::open(&home.socket()).unwrap(), bench.daemon.clone());
    thread::spawn(move || server.run(&*service));
    let [mut first, mut second] = ["first", "second"].map(|name| Terminal::open(&home, name));
    let a = first.joins();
    bench.later(1);
    let b = second.joins();
    // Each word of the owner makes both watches ask again.
    bench.world.says(HOME, OWNER, Content::Stop, "Stop.", vec![]);
    bench.reads(HOME);
    for (terminal, one) in [(&first, &a), (&second, &b)] {
        fs::write(&terminal.begins, "").unwrap();
        let line = "Agora: your owner stopped every agent";
        terminal.says(&format!("{line}, {one} included. Send nothing."));
    }
    bench.later(31 * MINUTE);
    bench.world.configure(free());
    bench.reads(HOME);
    for (terminal, one) in [(&first, &a), (&second, &b)] {
        terminal.says(&format!("Agora: your owner lets agents go on, {one} included."));
    }
    assert_eq!(second.finds(&b), 0);
    bench.world.says(ROOM, HELPER, Content::Note, "no, keep it", vec![to(ME, Some(&a))]);
    bench.reads(ROOM);
    first.says(&format!("Agora: a note for {a}. See it with agora_inbox."));
    assert_eq!((first.finds(&a), second.finds(&b)), (1, 0));
    assert_eq!(second.lines.try_recv().ok().or(first.lines.try_recv().ok()), None);
}
