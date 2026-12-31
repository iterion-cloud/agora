//! The daemon: several calls at once, a store that can fail, and answers that wait.

mod world;

use agora::{
    book::{Machine, inside},
    daemon::{Daemon, Store},
    room::{Came, Desk, Order, Standing},
    server::{Fault, Service},
};
use agora_contract::{
    harness::{self, Error, Event, Held, Outcome},
    ids::{AgentId, LogId, Number, RequestId, Session},
    message::Content,
    relay::Position,
};
use serde_json::{Value, json};
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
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
    fn project(&self, folder: &Path) -> Result<agora::book::Carried, agora::book::Unreadable> {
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
    let nothing = Service::next(&*daemon, &place, Some(&a), None, Duration::ZERO).unwrap();
    assert_eq!(nothing.event, None);
    let (watch, one) = (daemon.clone(), a.clone());
    let waits = thread::spawn(move || {
        let after = Some(nothing.position);
        Service::next(&*watch, &caller("/work/a"), Some(&one), after, Duration::from_secs(20))
            .unwrap()
    });
    keepers.logs.says(ROOM, OTHER, Content::Note, "hello", vec![to(ME, None)]);
    keepers.turn(ROOM);
    let heard = waits.join().unwrap();
    assert!(matches!(heard.event, Some(Event::Message { .. })), "{heard:?}");
    // What is there already does not wait.
    let start = Instant::now();
    let there = Service::next(&*daemon, &place, Some(&a), None, Duration::from_secs(20)).unwrap();
    assert!(there.event == heard.event && start.elapsed() < Duration::from_secs(10));
    // It is said again until it was heard.
    assert_eq!(
        Service::next(&*daemon, &place, Some(&a), None, Duration::ZERO).unwrap().event,
        heard.event
    );
    let again = Service::next(&*daemon, &place, Some(&a), None, Duration::ZERO).unwrap();
    daemon.heard(&place, Some(&a), again.position);
    let start = Instant::now();
    let wait = Duration::from_millis(50);
    let after: Option<Number> = Some(again.position);
    assert_eq!(Service::next(&*daemon, &place, Some(&a), after, wait).unwrap().event, None);
    assert!(start.elapsed() >= wait);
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
    assert!(daemon.stands(&log, Standing::Over("closed".into())).is_err());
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
