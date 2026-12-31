//! The stop of the owner, in front of a desk that a test holds back.

use agora::{
    halt::{Guard, Halts},
    room::{Came, Desk, Dropped, Order, Room, Standing},
};
use agora_contract::{
    ids::{DeviceId, LogId, RequestId},
    policy::Policy,
    relay::Position,
};
use serde_json::Value;
use std::{
    env,
    fs::{self, Permissions},
    io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    thread::{self, sleep},
    time::{Duration, Instant},
};
use tempfile::TempDir;

const SECOND: Duration = Duration::from_secs(1);

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < 20 * SECOND, "never came: {what}");
        sleep(Duration::from_millis(5));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Disk {
    Good,
    /// It answers nothing.
    Hangs,
    Full,
    Panics,
}

/// A desk that would let everything leave.
struct Free {
    disk: Mutex<Disk>,
    moved: Condvar,
    halts: AtomicUsize,
    /// Held as long as the desk does not answer whether a note may leave.
    answers: Mutex<()>,
    asked: AtomicUsize,
    gone: Arc<AtomicUsize>,
}
impl Free {
    fn set(&self, disk: Disk) {
        *self.disk.lock().unwrap() = disk;
        self.moved.notify_all();
    }
}
impl Drop for Free {
    fn drop(&mut self) {
        self.gone.fetch_add(1, SeqCst);
    }
}
impl Halts for Free {
    fn halt(&self) -> io::Result<()> {
        self.halts.fetch_add(1, SeqCst);
        let disk = self.disk.lock().unwrap();
        let disk = *self.moved.wait_while(disk, |disk| *disk == Disk::Hangs).unwrap();
        match disk {
            Disk::Full => Err(io::ErrorKind::StorageFull.into()),
            Disk::Panics => panic!("as a desk with a defect does"),
            _ => Ok(()),
        }
    }
}
impl Desk for Free {
    fn entered(&self, _: Room<'_>, _: &DeviceId, _: Position) -> io::Result<()> {
        Ok(())
    }
    fn came(&self, _: Room<'_>, _: Came<'_>) -> io::Result<()> {
        Ok(())
    }
    fn next(&self, _: Room<'_>, _: &[RequestId]) -> io::Result<Order> {
        Ok(Order::Write(b"a note".into()))
    }
    fn has_work(&self, _: &LogId) -> io::Result<bool> {
        Ok(true)
    }
    fn may_leave(&self, _: &LogId, _: &RequestId) -> io::Result<bool> {
        self.asked.fetch_add(1, SeqCst);
        drop(self.answers.lock().unwrap());
        Ok(true)
    }
    fn queued(&self, _: &LogId, _: &RequestId) -> io::Result<()> {
        Ok(())
    }
    fn dropped(&self, _: &LogId, _: &RequestId, _: Dropped) -> io::Result<()> {
        Ok(())
    }
    fn stands(&self, _: &LogId, _: Standing) -> io::Result<()> {
        Ok(())
    }
}

struct Bench {
    folder: TempDir,
    guard: Arc<Guard<Free>>,
    /// The channels whose keeper was woken.
    stirred: Arc<Mutex<Vec<LogId>>>,
    gone: Arc<AtomicUsize>,
    policy: Policy,
}
impl Bench {
    fn new(disk: Disk) -> Self {
        Self::with(disk, tempfile::tempdir().unwrap())
    }
    fn with(disk: Disk, folder: TempDir) -> Self {
        let gone = Arc::new(AtomicUsize::new(0));
        let desk = Free {
            disk: Mutex::new(disk),
            moved: Condvar::new(),
            halts: AtomicUsize::new(0),
            answers: Mutex::default(),
            asked: AtomicUsize::new(0),
            gone: gone.clone(),
        };
        let stirred = Arc::<Mutex<Vec<LogId>>>::default();
        let told = stirred.clone();
        let stir = move |log: &LogId| told.lock().unwrap().push(log.clone());
        let guard = Guard::new(desk, folder.path().to_owned(), stir);
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../agora-contract/vectors/policies.json");
        let cases: Vec<Value> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let policy = serde_json::from_value(cases[0]["document"].clone()).unwrap();
        Self { folder, guard, stirred, gone, policy }
    }
    fn next(&self) -> Order {
        let room = Room { log: &self.policy.channel, policy: &self.policy, members: &[] };
        self.guard.next(room, &[]).unwrap()
    }
    fn may_leave(&self) -> bool {
        let request = RequestId::try_from("0".repeat(32)).unwrap();
        self.guard.may_leave(&self.policy.channel, &request).unwrap()
    }
    fn has_work(&self) -> bool {
        self.guard.has_work(&self.policy.channel).unwrap()
    }
    fn halts(&self) -> usize {
        self.guard.desk().halts.load(SeqCst)
    }
    fn is_ordered(&self) -> bool {
        self.folder.path().join("stop").exists()
    }
}

fn order(folder: &Path) {
    fs::write(folder.join("stop"), "").unwrap();
}

#[test]
fn a_stop_holds_before_the_disk_has_it() {
    let bench = Bench::new(Disk::Hangs);
    assert!(bench.may_leave() && bench.has_work() && matches!(bench.next(), Order::Write(_)));
    order(bench.folder.path());
    let start = Instant::now();
    bench.guard.stop();
    assert!(start.elapsed() < SECOND, "the stop waited for the disk");
    assert_eq!(bench.next(), Order::Wait, "a text is written after the stop");
    assert!(!bench.may_leave(), "a note leaves after the stop");
    assert!(!bench.has_work(), "the keepers are called for nothing");
    until("the desk hears of it", || bench.halts() == 1);
    assert!(bench.guard.is_raised(), "the desk is still at it");
    assert!(bench.is_ordered(), "the order went before the desk had it");
    assert!(bench.stirred.lock().unwrap().is_empty());

    // From then on, the desk itself holds what has to be held.
    bench.guard.desk().set(Disk::Good);
    until("the desk has it", || !bench.guard.is_raised());
    until("the order goes", || !bench.is_ordered());
    until("the keeper is woken", || {
        *bench.stirred.lock().unwrap() == [bench.policy.channel.clone()]
    });
    assert!(bench.may_leave());
}

/// The desk said yes, and a whole stop fits in before its answer comes: it came, it was written, and
/// nothing holds here any more. The keeper asks before the stop, or while the desk writes it.
#[test]
fn a_whole_stop_fits_in_no_answer() {
    for stops_first in [false, true] {
        let bench = Bench::new(Disk::Hangs);
        let desk = bench.guard.desk();
        thread::scope(|scope| {
            let late = desk.answers.lock().unwrap();
            if stops_first {
                bench.guard.stop();
            }
            let asks = scope.spawn(|| bench.may_leave());
            until("the question", || desk.asked.load(SeqCst) == 1 || asks.is_finished());
            if !stops_first {
                bench.guard.stop();
            }
            desk.set(Disk::Good);
            until("the desk has it", || !bench.guard.is_raised());
            drop(late);
            assert!(!asks.join().unwrap(), "a note leaves after the stop");
        });
    }
}

#[test]
fn an_order_that_waits_stops_the_next_start() {
    let folder = tempfile::tempdir().unwrap();
    order(folder.path());
    let bench = Bench::with(Disk::Hangs, folder);
    assert_eq!(bench.next(), Order::Wait);
    bench.guard.desk().set(Disk::Good);
    until("the order goes", || !bench.is_ordered());
    assert_eq!(bench.halts(), 1);
    // Nothing is left of it for the start after.
    let Bench { folder, .. } = bench;
    assert!(!Bench::with(Disk::Good, folder).guard.is_raised());
}

/// Nobody can tell whether an order waits.
#[test]
fn a_folder_that_cannot_be_read_stops_the_start() {
    let folder = tempfile::tempdir().unwrap();
    fs::set_permissions(folder.path(), Permissions::from_mode(0o000)).unwrap();
    let bench = Bench::with(Disk::Hangs, folder);
    let order = bench.next();
    fs::set_permissions(bench.folder.path(), Permissions::from_mode(0o700)).unwrap();
    assert_eq!(order, Order::Wait);
}

#[test]
fn a_stop_that_cannot_be_written_holds_and_is_tried_again() {
    for disk in [Disk::Full, Disk::Panics] {
        let bench = Bench::new(disk);
        order(bench.folder.path());
        bench.guard.stop();
        until("a second try", || bench.halts() >= 2);
        assert_eq!(bench.next(), Order::Wait);
        assert!(!bench.may_leave() && bench.guard.is_raised() && bench.is_ordered());
        bench.guard.desk().set(Disk::Good);
        until("the desk has it", || !bench.guard.is_raised());
        until("the order goes", || !bench.is_ordered());
    }
}

/// The disk serves again, and the owner asks again.
#[test]
fn an_order_does_not_wait_for_the_rest_of_the_one_before() {
    let bench = Bench::new(Disk::Full);
    bench.guard.stop();
    // Four seconds follow the third one.
    until("three tries", || bench.halts() >= 3);
    bench.guard.desk().set(Disk::Good);
    let start = Instant::now();
    bench.guard.stop();
    until("the desk has it", || !bench.guard.is_raised());
    assert!(start.elapsed() < 2 * SECOND, "it waited");
}

/// As when a program took all the threads of the account. The limit is the one of a whole process,
/// so this one has a process of its own.
#[cfg(target_os = "linux")]
#[test]
fn a_stop_without_a_thread_is_written_once_there_is_one() {
    let mut alone = Command::new(env::current_exe().unwrap());
    let output = alone.args(["--exact", "without_a_thread", "--ignored"]).output().unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && said.contains("1 passed"), "{said}");
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "another test starts it"]
fn without_a_thread() {
    use nix::sys::resource::{Resource::RLIMIT_NPROC, getrlimit, setrlimit};

    let bench = Bench::new(Disk::Good);
    let (soft, hard) = getrlimit(RLIMIT_NPROC).unwrap();
    setrlimit(RLIMIT_NPROC, 1, hard).unwrap();
    bench.guard.stop();
    setrlimit(RLIMIT_NPROC, soft, hard).unwrap();
    assert_eq!(bench.halts(), 0);
    assert!(!bench.may_leave(), "a note leaves after the stop");
    until("the desk has it", || !bench.guard.is_raised());
    assert_eq!(bench.halts(), 1);
}

/// The owner may have let the agent go on between the two.
#[test]
fn an_order_during_the_writing_of_another_is_written_too() {
    let bench = Bench::new(Disk::Hangs);
    bench.guard.stop();
    until("the first one", || bench.halts() == 1);
    order(bench.folder.path());
    bench.guard.stop();
    bench.guard.desk().set(Disk::Good);
    until("the desk has it", || !bench.guard.is_raised());
    assert_eq!(bench.halts(), 2);
}

/// The desk has the stop, and the folder keeps the order: the owner can let the agent go on, and
/// it is not stopped again.
#[test]
fn an_order_that_stays_stops_once() {
    let bench = Bench::new(Disk::Good);
    order(bench.folder.path());
    fs::set_permissions(bench.folder.path(), Permissions::from_mode(0o500)).unwrap();
    bench.guard.stop();
    until("the desk has it", || !bench.guard.is_raised());
    assert!(bench.is_ordered());
    sleep(SECOND + SECOND / 2);
    let halts = bench.halts();
    fs::set_permissions(bench.folder.path(), Permissions::from_mode(0o700)).unwrap();
    assert_eq!(halts, 1);
    until("the order goes", || !bench.is_ordered());
    assert_eq!(bench.halts(), 1);
}

/// The agent starts again, and its book has to be closed first.
#[test]
fn what_writes_the_stop_does_not_keep_the_desk() {
    let bench = Bench::new(Disk::Full);
    bench.guard.stop();
    until("a try", || bench.halts() >= 1);
    let Bench { guard, gone, .. } = bench;
    drop(guard);
    let start = Instant::now();
    until("the desk is let go", || gone.load(SeqCst) == 1);
    assert!(start.elapsed() < SECOND / 2, "it was kept during the rest");
}
