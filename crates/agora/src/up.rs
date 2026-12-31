//! What runs on a machine that is in the directory: its keys, the way to the relay, and one
//! keeper for each channel. See `docs/daemon.md`.

use crate::{
    follow::{self, Follow, Told, folder},
    keeper::{Decision, Keeper, Next, Place, REREAD, identity, words},
    room::{Desk, Standing},
};
use agora_awslc::AwsLc;
use agora_client::{Arrival, Arrivals, Error, Look, Transport, logs};
use agora_contract::{
    ids::{DeviceId, Digest, LogId, Number},
    relay::{Audience, Log, Progress, Ready, WAIT_LOGS, Wait},
};
use agora_core::{
    group,
    keys::{Key as PublicKey, Machine, Pair, Seed},
};
use agora_transport::{Https, Invalid, Token};
use agora_vault::{Key, Vault};
use openmls_traits::random::OpenMlsRand;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{self, File},
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, Scope, ScopedJoinHandle},
    time::{Duration, Instant, SystemTime},
};

/// The entries of the vault that enrolment writes: the seed of the device, its public key,
/// and the token that the relay knows it by.
pub const SEED: &str = "seed";
pub const KEY: &str = "key";
pub const TOKEN: &str = "token";
/// The key of the store of the key packages. This module writes it.
const ARRIVALS: &str = "arrivals";

/// How often the relay is asked for its logs, and how far each one goes. That is also how late an
/// entry is read, at most, when no wait tells of it.
const ROUND: Duration = Duration::from_secs(60);
/// How long the round that follows a news waits: anyone can write in a public log, at any time.
const CALM: Duration = Duration::from_secs(2);
/// How long one wait lasts. The next one names what is new here.
const LISTEN: Duration = Duration::from_secs(30);
/// Without an answer to a wait for that long, the owner is told.
const DEAF: Duration = Duration::from_secs(90);
/// How often the desk is asked, at least: a limit for an hour passes with time.
const ASK: Duration = Duration::from_secs(60);
/// How often a log is read while no wait names it yet: the one under way is not cut. How soon,
/// too, one is read again that does not show yet all that the relay spoke of.
const UNHEARD: Duration = Duration::from_secs(5);
/// How often the clocks are compared: one of them stops while the machine sleeps.
const TICK: Duration = Duration::from_secs(10);
const SLEPT: Duration = Duration::from_secs(30);
const DAY: u64 = 24 * 3600;

/// The vault of a device goes by this name.
pub fn vault_name(device: &DeviceId) -> String {
    format!("device {device}")
}

/// What the owner settled when this machine came in the directory.
#[derive(Clone, Debug)]
pub struct Setup {
    /// Where the daemon keeps all it has for this agent.
    pub state: PathBuf,
    pub device: DeviceId,
    /// The fingerprint of the key of the organisation, that a person gave.
    pub organisation: Digest,
    /// The log of the directory. A relay that was restored has another one, and the owner
    /// compares it with a person first.
    pub directory: LogId,
}

/// The way to the relay. A test gives one in memory.
pub trait Relay: Transport + Send + Sync + 'static {
    /// As `Https::wait`: it returns when a log goes further or can no longer be read, or after
    /// `until`. A number lower than the one given is no news: that server lags.
    fn wait(&self, wait: &Wait, until: Instant) -> Result<Ready, Error>;
}
impl Relay for Https {
    fn wait(&self, wait: &Wait, until: Instant) -> Result<Ready, Error> {
        Ok(Https::wait(self, wait, until)?)
    }
}

/// Why nothing started, or why all of it stopped.
#[derive(Debug)]
pub enum Down {
    Vault(agora_vault::Error),
    /// The vault lacks this entry, or holds something else there.
    Entry(&'static str),
    Relay(Invalid),
    Directory(follow::Error),
    /// The directory revoked this device.
    Revoked,
    Arrivals(Error),
    Io(io::Error),
}
impl fmt::Display for Down {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vault(why) => why.fmt(f),
            Self::Entry(name) => write!(f, "the vault does not hold a good `{name}`"),
            Self::Relay(why) => write!(f, "the relay cannot be used: {why}"),
            Self::Directory(why) => why.fmt(f),
            Self::Revoked => f.write_str("this device was revoked: enrol the machine again"),
            Self::Arrivals(why) => write!(f, "the key packages of this device: {}", words(why)),
            Self::Io(why) => write!(f, "the folder of the daemon: {why}"),
        }
    }
}
impl std::error::Error for Down {}
impl From<agora_vault::Error> for Down {
    fn from(e: agora_vault::Error) -> Self {
        Self::Vault(e)
    }
}
impl From<follow::Error> for Down {
    fn from(e: follow::Error) -> Self {
        Self::Directory(e)
    }
}
impl From<Error> for Down {
    fn from(e: Error) -> Self {
        Self::Arrivals(e)
    }
}
impl From<io::Error> for Down {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

type Asked = (LogId, Decision, Sender<Result<(), Error>>);
#[derive(Default)]
struct Rung {
    news: bool,
    /// The relay says that a log goes further.
    moved: bool,
    stop: bool,
    asked: Vec<Asked>,
}
/// Wakes one thread.
#[derive(Default)]
struct Bell {
    rung: Mutex<Rung>,
    moved: Condvar,
}
/// What is under these locks is replaced in one step: a panic elsewhere leaves it whole.
fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}
impl Bell {
    fn ring(&self, how: impl FnOnce(&mut Rung)) {
        how(&mut lock(&self.rung));
        self.moved.notify_all();
    }
    /// Until something rings, up to that long. A stop stays.
    fn wait(&self, up_to: Duration) -> Rung {
        let quiet =
            |rung: &mut Rung| !rung.news && !rung.moved && !rung.stop && rung.asked.is_empty();
        let held = self.moved.wait_timeout_while(lock(&self.rung), up_to, quiet);
        let mut held = held.unwrap_or_else(PoisonError::into_inner).0;
        let stop = held.stop;
        std::mem::replace(&mut *held, Rung { stop, ..Rung::default() })
    }
}

#[derive(Default)]
struct Shared {
    stopped: bool,
    keepers: BTreeMap<LogId, Arc<Bell>>,
    /// The log of the directory, and how far the relay says that it goes.
    directory: Option<(LogId, Arc<Told>)>,
    /// The last line that every keeper was woken for.
    lines: Number,
    /// The other logs that this account can read.
    logs: BTreeMap<LogId, Known>,
    /// Those that were there when the wait under way began.
    heard: BTreeSet<LogId>,
    /// When a wait was answered last.
    answered: Option<Instant>,
    troubles: BTreeMap<Option<LogId>, String>,
}
/// What the relay says of a log.
#[derive(Default)]
struct Known {
    goes: Told,
    /// Only those on its list can read it: a member may be letting this device in.
    listed: bool,
}
impl Shared {
    fn everyone(&self) {
        self.keepers.values().for_each(|bell| bell.ring(|rung| rung.news = true));
    }
    /// A line of the directory may take out a member of any channel.
    fn wake(&mut self, last: Number) {
        self.lines = last;
        self.everyone();
    }
    fn is_deaf(&self, now: Instant) -> bool {
        self.answered.is_some_and(|last| now.saturating_duration_since(last) > DEAF)
    }
}
/// How the rest of the daemon reaches what `up` runs.
#[derive(Default)]
pub struct Control {
    shared: Mutex<Shared>,
    /// Of the thread that looks for new channels.
    door: Bell,
    /// Of the one that waits for news. A wait under way is not cut.
    listener: Bell,
}
impl Control {
    pub fn new() -> Self {
        Self::default()
    }
    /// End `up`, for good. Each keeper ends its turn first.
    pub fn stop(&self) {
        let mut shared = lock(&self.shared);
        shared.stopped = true;
        let bells = shared.keepers.values().map(Arc::as_ref);
        bells.chain([&self.door, &self.listener]).for_each(|bell| bell.ring(|r| r.stop = true));
    }
    fn stopped(&self) -> bool {
        lock(&self.shared).stopped
    }
    /// The desk has something new for this channel.
    pub fn news(&self, log: &LogId) {
        let bell = lock(&self.shared).keepers.get(log).cloned();
        bell.as_deref().unwrap_or(&self.door).ring(|rung| rung.news = true);
    }
    /// What the desk calls to say so. It returns at once.
    pub fn stir(self: &Arc<Self>) -> impl Fn(&LogId) + Send + Sync + 'static {
        let control = self.clone();
        move |log| control.news(log)
    }
    /// The owner has decided. The answer comes once it is done. None comes when the daemon
    /// stops first.
    pub fn decide(&self, log: &LogId, decision: Decision) -> Receiver<Result<(), Error>> {
        let (answer, answered) = channel();
        let bell = lock(&self.shared).keepers.get(log).cloned();
        let asked = (log.clone(), decision, answer);
        bell.as_deref().unwrap_or(&self.door).ring(|rung| rung.asked.push(asked));
        answered
    }
    /// What keeps this machine from coming in a channel, or in any when none is named. In a
    /// few words of this program.
    pub fn troubles(&self) -> BTreeMap<Option<LogId>, String> {
        let shared = lock(&self.shared);
        let mut troubles = shared.troubles.clone();
        if shared.is_deaf(Instant::now()) {
            let slow = "the relay does not say what is new: it is asked once a minute";
            troubles.entry(None).or_insert_with(|| slow.to_owned());
        }
        troubles
    }
    fn trouble(&self, log: Option<&LogId>, why: Option<String>) {
        let mut shared = lock(&self.shared);
        match why {
            Some(why) => _ = shared.troubles.insert(log.cloned(), why),
            None => _ = shared.troubles.remove(&log.cloned()),
        }
    }

    fn everyone(&self) {
        lock(&self.shared).everyone();
    }
    /// The bell of a new keeper, whose log the next wait names. It rings at once when all is
    /// stopping.
    fn keeper(&self, log: &LogId) -> Arc<Bell> {
        let mut shared = lock(&self.shared);
        let bell = Arc::new(Bell::default());
        bell.ring(|rung| rung.stop = shared.stopped);
        shared.keepers.insert(log.clone(), bell.clone());
        shared.logs.entry(log.clone()).or_default();
        bell
    }
    fn has(&self, log: &LogId) -> bool {
        lock(&self.shared).keepers.contains_key(log)
    }

    /// The directory can be read, as far as that. `changed` when the owner has chosen it: its
    /// number may be lower.
    fn directory(&self, follow: &Follow, changed: bool) {
        let ledger = follow.ledger();
        let last = ledger.position().number;
        let mut shared = lock(&self.shared);
        shared.directory = Some((ledger.log().clone(), follow.told()));
        if changed || last > shared.lines {
            shared.wake(last);
        }
    }
    /// The logs that the relay lists. It is asked every minute, so none stays unheard for longer,
    /// whatever becomes of the waits. The door looks by itself at those without a keeper.
    fn listed(&self, logs: &[Log]) {
        let mut shared = lock(&self.shared);
        let shared = &mut *shared;
        let has = |one: &Log| shared.keepers.contains_key(&one.log);
        let logs: Vec<_> = logs.iter().filter(|one| !one.closed || has(one)).collect();
        let there: BTreeSet<_> = logs.iter().map(|one| &one.log).collect();
        shared.logs.retain(|log, _| there.contains(log));
        shared.troubles.retain(|log, _| log.as_ref().is_none_or(|log| there.contains(log)));
        for one in logs {
            let known = shared.logs.entry(one.log.clone()).or_default();
            known.listed = one.audience == Audience::Members;
            if known.goes.hear(one.last)
                && let Some(bell) = shared.keepers.get(&one.log)
            {
                bell.ring(|rung| rung.moved = true);
            }
        }
    }
    /// What a wait answers. A log that cannot be read leaves the next ones, until the relay lists
    /// it again.
    fn heard(&self, ready: Ready) {
        let mut shared = lock(&self.shared);
        let shared = &mut *shared;
        shared.answered = Some(Instant::now());
        for log in ready.unavailable {
            shared.logs.remove(&log);
            shared.directory.take_if(|(directory, _)| *directory == log);
            if let Some(bell) = shared.keepers.get(&log) {
                bell.ring(|rung| rung.moved = true);
            }
        }
        for (log, last) in ready.logs {
            if let Some((_, told)) = shared.directory.as_ref().filter(|(one, _)| *one == log) {
                // The one keeper that read this line already has told nobody.
                if told.hear(last) || last > shared.lines {
                    shared.wake(last);
                }
            } else if shared.logs.get(&log).is_some_and(|known| known.goes.hear(last)) {
                let bell = shared.keepers.get(&log).map_or(&self.door, Arc::as_ref);
                bell.ring(|rung| rung.moved = true);
            }
        }
    }
    /// What the next wait names, and from where. When there are too many, what others write comes
    /// after what this machine follows.
    fn names(&self) -> BTreeMap<LogId, Number> {
        let mut shared = lock(&self.shared);
        shared.answered.get_or_insert_with(Instant::now);
        shared.heard = shared.logs.keys().cloned().collect();
        let mut logs: Vec<_> = shared.logs.iter().collect();
        logs.sort_by_key(|(log, known)| (!shared.keepers.contains_key(*log), !known.listed));
        let logs = logs.into_iter().map(|(log, known)| (log, known.goes.last()));
        let directory = shared.directory.iter().map(|(log, told)| (log, told.last()));
        directory.chain(logs).take(WAIT_LOGS).map(|(log, last)| (log.clone(), last)).collect()
    }
    /// This device has read that far, or looked there in vain.
    fn went(&self, log: &LogId, last: Number) {
        if let Some(known) = lock(&self.shared).logs.get(log) {
            known.goes.hear(last);
        }
    }
    /// Whether the relay may have more of this log. A wait often tells of what was read meanwhile.
    fn goes_beyond(&self, log: &LogId, last: Number) -> bool {
        lock(&self.shared).logs.get(log).is_none_or(|known| known.goes.last() > last)
    }
    /// The owner has decided that what the relay announced was false.
    fn forget(&self, log: &LogId) {
        if let Some(known) = lock(&self.shared).logs.get(log) {
            known.goes.set(Number::default());
        }
    }
    /// How long a keeper leaves its log alone, once it has read as far as `last`. `late` counts
    /// how many times in a row the relay did not show all that it spoke of.
    fn patience(&self, log: &LogId, last: Number, late: &mut u32) -> Duration {
        let shared = lock(&self.shared);
        // No wait names it, and the list does not either.
        let Some(known) = shared.logs.get(log) else { return UNHEARD };
        known.goes.hear(last);
        *late = if known.goes.last() > last { late.saturating_add(1) } else { 0 };
        match *late {
            0 if shared.heard.contains(log) => REREAD,
            0 => UNHEARD,
            times => again(times),
        }
    }
}

/// Runs one agent of this machine until `Control::stop`. A process calls it once for each, with
/// a folder and a control of their own: nothing is shared. The caller makes the way to the relay
/// from the token of the vault, and catches the signals of the system. The relay may be away: all
/// of it goes on trying, and each keeper says where its channel stands.
pub fn up<T: Relay>(
    setup: &Setup,
    key: Key<'_>,
    connect: impl FnOnce(&Token) -> Result<T, Invalid>,
    desk: &dyn Desk,
    control: &Arc<Control>,
) -> Result<(), Down> {
    let Setup { state, device, organisation, directory } = setup;
    folder(state)?;
    let vault = Vault::open(&state.join("vault"), &vault_name(device), key)?;
    let held = |name| vault.get(name)?.ok_or(Down::Entry(name));
    let seed = Seed::from_bytes(&held(SEED)?).map_err(|_| Down::Entry(SEED))?;
    let public = PublicKey::from_bytes(&held(KEY)?).map_err(|_| Down::Entry(KEY))?;
    let pair = Pair::restore(&AwsLc, seed, public).map_err(|_| Down::Entry(KEY))?;
    let machine = Machine { id: device.clone(), key: pair };
    let token = held(TOKEN)?;
    let token = std::str::from_utf8(&token).map_err(|_| Down::Entry(TOKEN))?;
    let token = Token::new(token.to_owned()).map_err(|_| Down::Entry(TOKEN))?;
    let relay = Arc::new(connect(&token).map_err(Down::Relay)?);
    let follow = Follow::open(&state.join("directory"), *organisation, directory.clone())?;

    let mut stores = Stores { state, name: vault_name(device), key, vault: Some(vault) };
    let arrivals = Some(stores.arrivals(device)?);
    thread::scope(|scope| {
        // Whatever ends this thread, a panic too, ends the others: the scope waits for them.
        let _stops = Stops(control);
        let (way, shared) = (relay.clone(), control.clone());
        let (relay, machine, follow) = (&*relay, &machine, &follow);
        let (running, next) = (BTreeMap::new(), BTreeMap::new());
        let (done, late) = (None, Late::default());
        let ways = Ways { relay, machine, follow, desk, control };
        let mut door = Door { scope, ways, stores, arrivals, running, next, done, late };
        door.begin()?;
        // It holds nothing but the way to the relay, and a wait cannot be cut: nobody waits for
        // this one.
        thread::Builder::new().spawn(move || listen(&*way, &shared))?;
        door.run()
    })
}

struct Stops<'a>(&'a Control);
impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

fn listen(relay: &impl Relay, control: &Control) {
    while !control.stopped() {
        let after = control.names();
        let quiet = if after.is_empty() {
            Duration::from_secs(1)
        } else {
            // It only asks: a panic leaves nothing half done.
            let ask = || relay.wait(&Wait { after }, Instant::now() + LISTEN);
            match catch_unwind(AssertUnwindSafe(ask)) {
                Ok(Ok(ready)) => {
                    control.heard(ready);
                    continue;
                }
                Ok(Err(Error::Transport)) => Duration::from_secs(1),
                // Not to be asked again at once.
                _ => ROUND,
            }
        };
        control.listener.wait(quiet);
    }
}

/// The vault and the folders of what it opens.
struct Stores<'a> {
    state: &'a Path,
    name: String,
    key: Key<'a>,
    /// Nothing once it has to be opened again.
    vault: Option<Vault>,
}
impl Stores<'_> {
    /// The key of a store, drawn and kept before anything is written under it.
    fn key(&mut self, entry: &str) -> Result<[u8; 32], agora_vault::Error> {
        let mut vault = match self.vault.take() {
            Some(vault) => vault,
            None => Vault::open(&self.state.join("vault"), &self.name, self.key)?,
        };
        let key = match vault.get(entry) {
            Ok(Some(key)) => key[..].try_into().map_err(|_| agora_vault::Error::Format),
            Ok(None) => {
                let key: [u8; 32] = AwsLc.random_array().map_err(|_| agora_vault::Error::Random)?;
                vault.put(entry, &key).map(|()| key)
            }
            Err(e) => Err(e),
        };
        if !matches!(key, Err(agora_vault::Error::Reopen)) {
            self.vault = Some(vault);
        }
        key
    }
    fn arrivals(&mut self, device: &DeviceId) -> Result<Arrivals, Down> {
        let (key, root) = (self.key(ARRIVALS)?, self.state.join("arrivals"));
        folder(&root)?;
        // A store that is there is never made again, whatever its opening says.
        Ok(match Arrivals::create(&root, key, device.clone()) {
            Err(Error::Exists) => Arrivals::open(&root, key, device.clone())?,
            made => made?,
        })
    }
    fn channels(&self) -> PathBuf {
        self.state.join("channels")
    }
    fn channel(&self, log: &LogId) -> PathBuf {
        self.channels().join(log.as_str())
    }
    /// Where the store of an arrival waits until the arrivals know that its welcome has served:
    /// no keeper starts from there, and the same welcome never serves again after a crash.
    fn waiting(&self, log: &LogId, nth: u64) -> PathBuf {
        self.channel(log).join(format!("{nth}.new"))
    }
    /// A crash left one there.
    fn waits(&self, log: &LogId, nth: u64) -> bool {
        self.waiting(log, nth).join("state").exists()
    }
    /// The store of a channel, in this folder. A device that comes in again needs another one:
    /// `nth` counts them.
    fn place(&mut self, log: &LogId, nth: u64, root: PathBuf) -> Result<Place, Down> {
        let key = self.key(&format!("channel {log} {nth}"))?;
        folder(&root)?;
        Ok(Place { log: log.clone(), root, key })
    }
    /// The channels where this device came in, and the last store of each.
    fn known(&self) -> io::Result<BTreeMap<LogId, u64>> {
        folder(&self.channels())?;
        let mut known = BTreeMap::new();
        for channel in fs::read_dir(self.channels())? {
            let channel = channel?;
            let log = channel.file_name().into_string().ok();
            let Some(log) = log.and_then(|name| LogId::try_from(name).ok()) else { continue };
            for store in fs::read_dir(channel.path())? {
                let store = store?;
                let nth = store.file_name().to_str().and_then(|name| name.parse::<u64>().ok());
                if let Some(nth) = nth.filter(|_| store.path().join("state").exists()) {
                    let last = known.entry(log.clone()).or_insert(nth);
                    *last = nth.max(*last);
                }
            }
        }
        Ok(known)
    }
}

/// What every keeper is given.
struct Ways<'e, T> {
    relay: &'e T,
    machine: &'e Machine,
    follow: &'e Follow,
    desk: &'e dyn Desk,
    control: &'e Control,
}
impl<T> Clone for Ways<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Ways<'_, T> {}

/// Lets this device in the channels where a member invites it, and starts their keepers.
struct Door<'s, 'e, T> {
    scope: &'s Scope<'s, 'e>,
    ways: Ways<'e, T>,
    stores: Stores<'e>,
    /// Nothing once it has to be opened again.
    arrivals: Option<Arrivals>,
    running: BTreeMap<LogId, ScopedJoinHandle<'s, ()>>,
    /// Which store of a channel the next arrival makes.
    next: BTreeMap<LogId, u64>,
    /// When the work of the day was done, in seconds since 1970: a clock that goes on while the
    /// machine sleeps.
    done: Option<u64>,
    late: Late,
}
/// The logs that the last round left before their end, and where: a server may lag behind the one
/// that gave the list, or the relay never says the same thing twice.
#[derive(Default)]
struct Late {
    logs: BTreeMap<LogId, Number>,
    /// How many rounds in a row left the same ones at the same places.
    times: u32,
}
impl<T: Relay> Door<'_, '_, T> {
    /// What is known already: the first wait names it.
    fn begin(&mut self) -> Result<(), Down> {
        self.ways.control.directory(self.ways.follow, false);
        for (log, nth) in self.stores.known()? {
            self.next.insert(log.clone(), nth + 1);
            self.start(&log, Duration::ZERO)?;
        }
        Ok(())
    }
    fn run(mut self) -> Result<(), Down> {
        let control = self.ways.control;
        let (mut last, mut clocks) = (Instant::now(), Clocks::now());
        let mut next = last;
        while !control.stopped() {
            if clocks.slept() {
                // Its connections are dead, and it has heard nothing.
                control.everyone();
                next = Instant::now();
            }
            if Instant::now() >= next {
                let done = self.round();
                control.trouble(None, done.err().map(|why| why.to_string()));
                last = Instant::now();
                next = last + if self.late.times == 0 { ROUND } else { again(self.late.times) };
            }
            let rung = control.door.wait(TICK.min(next.saturating_duration_since(Instant::now())));
            if rung.moved {
                next = next.min(last + CALM);
            }
            if rung.news || !rung.asked.is_empty() {
                next = Instant::now();
            }
            for (log, decision, answer) in rung.asked {
                // Whoever asked may be gone.
                _ = answer.send(self.decide(&log, decision));
            }
        }
        // The next start looks from there.
        Ok(self.arrivals()?.keep()?)
    }

    fn arrivals(&mut self) -> Result<&mut Arrivals, Down> {
        if self.arrivals.is_none() {
            self.arrivals = Some(self.stores.arrivals(&self.ways.machine.id)?);
        }
        self.arrivals.as_mut().ok_or(Down::Arrivals(Error::Reopen))
    }
    /// Its last change may not be durable: only another opening tells.
    fn settle<R>(&mut self, done: Result<R, Error>) -> Result<R, Down> {
        if let Err(Error::Reopen) = done {
            self.arrivals = None;
        }
        Ok(done?)
    }

    /// For a channel without a keeper: only a welcome can be waiting there.
    fn decide(&mut self, log: &LogId, decision: Decision) -> Result<(), Error> {
        match (decision, &mut self.arrivals) {
            (Decision::Directory(to), _) => match self.ways.follow.change(self.ways.relay, to) {
                Ok(_) => {
                    self.ways.control.directory(self.ways.follow, true);
                    Ok(())
                }
                Err(follow::Error::Relay(why)) => Err(why),
                Err(follow::Error::Store(why)) => Err(why.into()),
                Err(_) => Err(Error::NotWaiting),
            },
            (Decision::Skip(number), Some(arrivals)) => arrivals.skip(log, number),
            _ => Err(Error::NotWaiting),
        }
    }

    fn round(&mut self) -> Result<(), Down> {
        let Ways { relay, machine, follow, desk, control } = self.ways;
        let ended = self.running.keys().filter(|log| !control.has(log));
        let ended: Vec<_> = ended.cloned().collect();
        for log in ended {
            let ended = self.running.remove(&log).map(ScopedJoinHandle::join);
            if let Some(Err(_)) = ended {
                // Its store is as its last transaction left it. It rests, or wakes with news.
                self.start(&log, ROUND)?;
                let why = "the keeper of this channel failed, and starts again".to_owned();
                desk.stands(&log, Standing::Paused(why))?;
            }
        }
        // What one part of the work meets does not hold the others.
        let directory = follow.read(relay);
        if let Ok(ledger) = &directory {
            control.directory(follow, false);
            if ledger.revoked(&machine.id).is_some() {
                return Err(Down::Revoked);
            }
        }
        let daily = self.daily();
        let logs = logs(relay, &machine.id).map_err(Down::from);
        let looked = logs.and_then(|logs| self.look(logs));
        directory?;
        daily.and(looked)
    }

    /// What a machine owes to the relay at each start, then every day.
    fn daily(&mut self) -> Result<(), Down> {
        let Ways { relay, machine, .. } = self.ways;
        let now = Clocks::now().wall;
        if self.done.is_some_and(|last| now.abs_diff(last) < DAY) {
            return Ok(());
        }
        let done = self.arrivals()?.publish(relay, &identity(machine), now);
        self.settle(done)?;
        self.done = Some(now);
        Ok(())
    }

    /// Look for a welcome in each of these logs where no keeper is.
    fn look(&mut self, logs: Vec<Log>) -> Result<(), Down> {
        let control = self.ways.control;
        control.listed(&logs);
        let mut late = BTreeMap::new();
        for one in logs {
            // Nobody is let in one that is closed.
            if self.running.contains_key(&one.log) || one.closed || control.stopped() {
                continue;
            }
            let waits = self.stores.waits(&one.log, self.nth(&one.log));
            if waits || self.arrivals()?.looked(&one.log) < one.last {
                let found = self.knock(&one.log);
                let why = found.unwrap_or_else(|why| Some(why.to_string()));
                control.trouble(Some(&one.log), why);
            }
            let looked = self.arrivals()?.looked(&one.log);
            control.went(&one.log, looked);
            if looked < one.last && !control.has(&one.log) {
                late.insert(one.log, looked);
            }
        }
        let times = if late.is_empty() {
            0
        } else if late == self.late.logs {
            self.late.times.saturating_add(1)
        } else {
            1
        };
        self.late = Late { logs: late, times };
        Ok(())
    }

    /// Which store of this channel comes next.
    fn nth(&self, log: &LogId) -> u64 {
        *self.next.get(log).unwrap_or(&1)
    }

    /// Look for a welcome in this log, to its end. It answers what keeps this device out.
    fn knock(&mut self, log: &LogId) -> Result<Option<String>, Down> {
        let Ways { relay, follow, control, .. } = self.ways;
        let mut why = None;
        while !control.stopped() {
            let before = self.arrivals()?.looked(log);
            // A crash may have left the store of an arrival there: it goes on first.
            let mut next = Look::Welcome;
            if !self.stores.waits(log, self.nth(log)) {
                let found = self.arrivals()?.look(relay, &follow.ledger(), log);
                next = self.settle(found)?;
            }
            let progress = match next {
                Look::Nothing(progress) => progress,
                Look::Welcome => match self.come_in(log)? {
                    None | Some(Arrival::In { .. }) => return Ok(None),
                    Some(Arrival::Waits(progress)) => progress,
                    Some(Arrival::Unjudged { number, .. }) => {
                        let n = number.get();
                        let text = format!("this device cannot judge the welcome of the entry {n}");
                        return Ok(Some(text));
                    }
                    Some(Arrival::Refused { why: group::Error::Revoked, .. }) => continue,
                    Some(Arrival::Refused { .. }) => {
                        let text = "a member let this device in by a welcome that does not open: \
                                    it has to be removed there, and invited again";
                        why = Some(text.to_owned());
                        continue;
                    }
                },
            };
            // The next round goes on when the relay shows less than its list, or never the same
            // thing twice.
            if progress != Progress::More || self.arrivals()?.looked(log) == before {
                break;
            }
        }
        Ok(why)
    }

    /// Come in by the welcome that is next in this log. Nothing once it is done: the channel has
    /// its keeper.
    fn come_in(&mut self, log: &LogId) -> Result<Option<Arrival>, Down> {
        let Ways { relay, machine, follow, .. } = self.ways;
        // Read now, since the author of the welcome may have been revoked before it. Nobody comes
        // in by a directory that cannot be read.
        let ledger = follow.read(relay)?;
        loop {
            let nth = self.nth(log);
            let place = self.stores.place(log, nth, self.stores.waiting(log, nth))?;
            let (id, arrivals) = (identity(machine), self.arrivals()?);
            let found = arrivals.enter(relay, &id, &ledger, log, &place.root, place.key);
            let is_there = self.stores.waits(log, nth);
            match found {
                // It does not open, or another welcome made it.
                Err(Error::Exists | Error::Authentication | Error::StorageFormat) if is_there => {
                    self.next.insert(log.clone(), nth + 1);
                    continue;
                }
                Ok(Arrival::In { client, .. }) => {
                    drop(client);
                    fs::rename(place.root, self.stores.channel(log).join(nth.to_string()))?;
                    self.next.insert(log.clone(), nth + 1);
                    self.start(log, Duration::ZERO)?;
                    return Ok(None);
                }
                // The welcome that made it lets nobody in any more.
                Ok(Arrival::Refused { .. } | Arrival::Waits(_)) if is_there => {
                    self.next.insert(log.clone(), nth + 1);
                }
                _ => (),
            }
            return self.settle(found).map(Some);
        }
    }

    /// The last store of this channel.
    fn start(&mut self, log: &LogId, rest: Duration) -> Result<(), Down> {
        let (nth, channel) = (self.nth(log) - 1, self.stores.channel(log));
        // Its name may come from a rename that was never made durable.
        File::open(&channel)?.sync_all()?;
        let place = self.stores.place(log, nth, channel.join(nth.to_string()))?;
        self.keep(place, rest);
        Ok(())
    }
    fn keep(&mut self, place: Place, rest: Duration) {
        let (ways, log) = (self.ways, place.log.clone());
        let bell = ways.control.keeper(&log);
        let keeper = Keeper::new(ways.machine, ways.follow, place);
        let handle = self.scope.spawn(move || keep(ways, &bell, keeper, rest));
        self.running.insert(log, handle);
    }
}

/// However a keeper ends, a panic too, what comes for its channel is for the door from then on.
struct Leaves<'a>(&'a Control, LogId);
impl Drop for Leaves<'_> {
    fn drop(&mut self) {
        lock(&self.0.shared).keepers.remove(&self.1);
        self.0.door.ring(|rung| rung.news = true);
    }
}

fn keep<T: Relay>(ways: Ways<'_, T>, bell: &Bell, mut keeper: Keeper<'_>, rest: Duration) {
    let _leaves = Leaves(ways.control, keeper.log().clone());
    let (mut next, mut late) = (Instant::now() + rest, 0);
    loop {
        let left = next.saturating_duration_since(Instant::now());
        let rung = bell.wait(left.min(ASK));
        if rung.stop {
            return;
        }
        let beyond = |last| ways.control.goes_beyond(keeper.log(), last);
        let moved = rung.moved && keeper.followed().is_none_or(beyond);
        let is_due = moved || rung.news || !rung.asked.is_empty() || Instant::now() >= next;
        for (_, decision, answer) in rung.asked {
            let done = keeper.decide(ways.relay, ways.desk, decision);
            match decision {
                Decision::Forget => ways.control.forget(keeper.log()),
                Decision::Directory(_) if done.is_ok() => ways.control.directory(ways.follow, true),
                _ => (),
            }
            // Whoever asked may be gone.
            _ = answer.send(done);
        }
        // The turn finds the same error again, and tells it.
        if !is_due && !keeper.is_asked(ways.desk).unwrap_or(true) {
            continue;
        }
        let wait = match keeper.turn(ways.relay, ways.desk, Instant::now()) {
            Next::Again => Duration::ZERO,
            Next::Wait(wait) => match keeper.followed() {
                Some(last) => wait.min(ways.control.patience(keeper.log(), last, &mut late)),
                // It chose how long to leave alone what stops it.
                None => wait,
            },
            Next::Stop => return,
        };
        next = Instant::now() + wait;
    }
}

/// How long to leave alone a log that the relay did not show to its end that many times in a row:
/// twice as long each time, up to a minute.
fn again(times: u32) -> Duration {
    UNHEARD.saturating_mul(1 << (times - 1).min(8)).min(ROUND)
}

/// The time of the world, and the one of a clock that stops while the machine sleeps.
struct Clocks {
    wall: u64,
    steady: Instant,
}
impl Clocks {
    fn now() -> Self {
        let wall = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        // Before 1970, the relay takes no package either.
        Self { wall: wall.map_or(0, |wall| wall.as_secs()), steady: Instant::now() }
    }
    /// Whether the machine slept since the last call.
    fn slept(&mut self) -> bool {
        let before = std::mem::replace(self, Self::now());
        let wall = Duration::from_secs(self.wall.saturating_sub(before.wall));
        lags(wall, self.steady - before.steady)
    }
}
fn lags(wall: Duration, steady: Duration) -> bool {
    wall > steady + SLEPT
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    fn log(n: usize) -> LogId {
        LogId::try_from(format!("{n:032x}")).unwrap()
    }

    #[test]
    fn only_a_sleep_sets_the_clocks_apart() {
        let seconds = Duration::from_secs;
        assert!(!lags(seconds(11), seconds(10)));
        assert!(!lags(seconds(0), seconds(10)));
        assert!(lags(seconds(41), seconds(10)));
    }

    fn listed(n: usize, last: u8, audience: Audience) -> Log {
        Log { log: log(n), audience, last: last.into(), closed: false }
    }
    fn ready(logs: &[(usize, u8)]) -> Ready {
        let logs = logs.iter().map(|(n, last)| (log(*n), (*last).into())).collect();
        Ready { logs, unavailable: vec![] }
    }
    fn control(directory: usize) -> (Control, Arc<Told>) {
        let (control, told) = (Control::new(), Arc::new(Told::default()));
        lock(&control.shared).directory = Some((log(directory), told.clone()));
        (control, told)
    }
    fn is_rung(bell: &Bell) -> bool {
        let rung = bell.wait(Duration::ZERO);
        rung.news || rung.moved
    }

    #[test]
    fn a_wait_names_first_what_this_machine_follows() {
        let (control, _) = control(999);
        let public = (0..200).map(|n| listed(n, 1, Audience::Organisation));
        let invited = (200..300).map(|n| listed(n, 1, Audience::Members));
        // A public channel too can be one of those that it follows.
        (300..500).for_each(|n| _ = control.keeper(&log(n)));
        let followed = (300..500).map(|n| listed(n, 1, Audience::Organisation));
        control.listed(&public.chain(invited).chain(followed).collect::<Vec<_>>());
        let names = control.names();
        let count =
            |range: std::ops::Range<usize>| range.filter(|n| names.contains_key(&log(*n))).count();
        assert_eq!([999..1000, 300..500, 200..300, 0..200].map(count), [1, 200, 55, 0]);
        assert_eq!(names.len(), WAIT_LOGS);
    }

    #[test]
    fn a_log_that_cannot_be_read_leaves_the_waits_until_the_relay_lists_it() {
        let (control, _) = control(0);
        let bell = control.keeper(&log(1));
        let list = [1, 2, 3].map(|n| listed(n, 4, Audience::Members));
        control.listed(&list);
        // The door asked for that list: only the keeper has to hear of it.
        assert!(is_rung(&bell) && !is_rung(&control.door));
        control.names();
        control.heard(Ready { unavailable: vec![log(1), log(3)], ..ready(&[(2, 5)]) });
        // Without a keeper, news are for the door, and nothing can be done for the other one.
        assert!(is_rung(&bell) && is_rung(&control.door));
        control.heard(Ready { unavailable: vec![log(3)], ..ready(&[]) });
        assert!(!is_rung(&control.door));
        let at = |all: &[(usize, u8)]| ready(all).logs;
        assert_eq!(control.names(), at(&[(0, 0), (2, 5)]));
        control.listed(&list);
        assert!(is_rung(&bell));
        // A server that lags takes nothing back.
        assert_eq!(control.names(), at(&[(0, 0), (1, 4), (2, 5), (3, 4)]));
        control.heard(ready(&[(1, 3), (2, 4)]));
        assert!(!is_rung(&bell) && !is_rung(&control.door));
        assert_eq!(control.names(), at(&[(0, 0), (1, 4), (2, 5), (3, 4)]));
        // One that is closed, or no longer there, keeps nobody out.
        let trouble = |n| control.trouble(Some(&log(n)), Some("trouble".to_owned()));
        [1, 2, 3].into_iter().for_each(trouble);
        control.listed(&[list[0].clone(), Log { closed: true, ..list[1].clone() }]);
        assert_eq!(control.troubles().into_keys().collect::<Vec<_>>(), [Some(log(1))]);
        assert_eq!(control.names(), at(&[(0, 0), (1, 4)]));
        control.stop();
        assert!(bell.wait(REREAD).stop && control.keeper(&log(2)).wait(REREAD).stop);
    }

    #[test]
    fn a_line_of_the_directory_is_for_everyone() {
        let (control, told) = control(0);
        let bells = [1, 2].map(|n| control.keeper(&log(n)));
        let all = || bells.each_ref().map(|bell| is_rung(bell));
        control.heard(ready(&[(0, 8)]));
        assert_eq!((all(), all()), ([true; 2], [false; 2]));
        // One of them read this one before the wait spoke of it.
        told.hear(9u8.into());
        control.heard(ready(&[(0, 9)]));
        assert_eq!((all(), all()), ([true; 2], [false; 2]));
        control.heard(ready(&[(0, 8)]));
        assert_eq!(all(), [false; 2]);
        // The owner chose one that ends before.
        told.set(7u8.into());
        control.heard(ready(&[(0, 8)]));
        assert_eq!(all(), [true; 2]);
    }

    #[test]
    fn a_log_is_read_again_until_it_shows_what_was_announced() {
        let ((control, _), mut late) = (control(0), 0);
        control.keeper(&log(1));
        let mut rest = |last: u8| control.patience(&log(1), last.into(), &mut late);
        // No wait names it yet.
        assert_eq!(rest(1), UNHEARD);
        control.names();
        assert_eq!(rest(1), REREAD);
        control.heard(ready(&[(1, 3)]));
        let seconds = [2, 2, 2, 2, 2, 2].map(|last| rest(last).as_secs());
        assert_eq!(seconds, [5, 10, 20, 40, 60, 60]);
        assert_eq!([rest(3), rest(4)], [REREAD; 2]);
        assert_eq!(control.names()[&log(1)], 4u8.into());
        control.forget(&log(1));
        assert_eq!(rest(2), REREAD);
    }

    #[test]
    fn the_owner_hears_that_no_wait_is_answered() {
        let (control, _) = control(0);
        let deaf = |after: Duration| lock(&control.shared).is_deaf(Instant::now() + after);
        assert!(!deaf(DEAF * 9), "nobody waits yet");
        control.names();
        assert_eq!([deaf(DEAF / 2), deaf(DEAF * 2)], [false, true]);
        lock(&control.shared).answered = None;
        control.heard(ready(&[]));
        control.names();
        assert_eq!([deaf(DEAF / 2), deaf(DEAF * 2)], [false, true]);
    }

    /// As a fault of this program would, once.
    struct Fails(AtomicUsize);
    impl Transport for Fails {
        fn request(&self, _: &str, _: &str, _: Option<&[u8]>) -> Result<(u16, Vec<u8>), Error> {
            Err(Error::Transport)
        }
    }
    impl Relay for Fails {
        fn wait(&self, _: &Wait, _: Instant) -> Result<Ready, Error> {
            assert!(self.0.fetch_add(1, Relaxed) > 0, "this wait fails, as this test asks");
            Err(Error::Transport)
        }
    }
    #[test]
    fn a_wait_that_panics_is_not_the_last_one() {
        let ((control, _), relay) = (control(0), Fails(AtomicUsize::new(0)));
        let start = Instant::now();
        thread::scope(|scope| {
            scope.spawn(|| listen(&relay, &control));
            while relay.0.load(Relaxed) < 2 && start.elapsed() < Duration::from_secs(5) {
                control.listener.ring(|rung| rung.news = true);
                thread::sleep(Duration::from_millis(1));
            }
            control.stop();
        });
        assert!(relay.0.load(Relaxed) >= 2);
    }
}
