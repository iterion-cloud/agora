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
    relay::{Progress, Ready, WAIT_LOGS, Wait},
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

/// How often the relay is asked for new channels.
const ROUND: Duration = Duration::from_secs(60);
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
        let quiet = |rung: &mut Rung| !rung.news && !rung.stop && rung.asked.is_empty();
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
    /// Those that the next wait may name, and how far the relay said that each one goes: news
    /// start there.
    watched: BTreeMap<LogId, Arc<Told>>,
    /// The last line of the directory that every keeper was woken for.
    lines: Number,
    /// Those that the wait under way names.
    heard: BTreeSet<LogId>,
    troubles: BTreeMap<Option<LogId>, String>,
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
        lock(&self.shared).troubles.clone()
    }
    fn trouble(&self, log: Option<&LogId>, why: Option<String>) {
        let mut shared = lock(&self.shared);
        match why {
            Some(why) => _ = shared.troubles.insert(log.cloned(), why),
            None => _ = shared.troubles.remove(&log.cloned()),
        }
    }

    fn everyone(&self) {
        lock(&self.shared).keepers.values().for_each(|bell| bell.ring(|rung| rung.news = true));
    }
    /// The bell of a new keeper. It rings at once when all is stopping.
    fn keeper(&self, log: &LogId) -> Arc<Bell> {
        let mut shared = lock(&self.shared);
        let bell = Arc::new(Bell::default());
        bell.ring(|rung| rung.stop = shared.stopped);
        shared.keepers.insert(log.clone(), bell.clone());
        bell
    }
    fn has(&self, log: &LogId) -> bool {
        lock(&self.shared).keepers.contains_key(log)
    }
    /// What the relay says of this log. It can be read, so the next waits may name it.
    fn told(&self, log: &LogId) -> Arc<Told> {
        lock(&self.shared).watched.entry(log.clone()).or_default().clone()
    }
    /// The same for one that keeps the account itself.
    fn watch(&self, log: &LogId, told: Arc<Told>) {
        lock(&self.shared).watched.insert(log.clone(), told);
    }
    /// The directory, and as many others as one wait may name: another part each time.
    fn part(&self, directory: &LogId, turn: usize) -> BTreeMap<LogId, Number> {
        let mut shared = lock(&self.shared);
        let others = shared.watched.iter().filter(|(log, _)| *log != directory);
        let count = shared.watched.len();
        let from = if count > WAIT_LOGS { turn * (WAIT_LOGS - 1) % count } else { 0 };
        let others = others.clone().skip(from).chain(others.take(from)).take(WAIT_LOGS - 1);
        let part = shared.watched.get_key_value(directory).into_iter().chain(others);
        let part: BTreeMap<_, _> = part.map(|(log, told)| (log.clone(), told.last())).collect();
        shared.heard = part.keys().cloned().collect();
        part
    }
    /// How long a keeper may leave its log alone.
    fn patience(&self, log: &LogId) -> Duration {
        let shared = lock(&self.shared);
        let turns = shared.watched.len() > WAIT_LOGS;
        if turns || shared.heard.contains(log) { REREAD } else { UNHEARD }
    }
    /// What a wait said. A log that cannot be read leaves the next ones, until a keeper or the
    /// door reads it again.
    fn heard(&self, directory: &LogId, ready: Ready) {
        let mut shared = lock(&self.shared);
        let mut news = ready.unavailable;
        shared.watched.retain(|log, _| !news.contains(log));
        for (log, last) in ready.logs {
            let mut is_news = shared.watched.entry(log.clone()).or_default().hear(last);
            if log == *directory {
                // The one keeper that read this line already has told nobody.
                is_news |= last > shared.lines;
                shared.lines = last.max(shared.lines);
            }
            if is_news {
                news.push(log);
            }
        }
        drop(shared);
        for log in news {
            // A line of the directory may take out a member of any channel.
            if log == *directory { self.everyone() } else { self.news(&log) }
        }
    }
}

/// Runs one agent of this machine until `Control::stop`. A process calls it once for each,
/// with a folder and a control of their own: nothing is shared. The caller makes the way to the relay from the token of the
/// vault, and catches the signals of the system. The relay may be away: all of it goes on
/// trying, and each keeper says where its channel stands.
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
        let (way, shared, log) = (relay.clone(), control.clone(), directory.clone());
        // It holds nothing but the way to the relay, and a wait cannot be cut: nobody waits for
        // this one.
        thread::Builder::new().spawn(move || listen(&*way, &shared, &log))?;
        let (relay, machine, follow) = (&*relay, &machine, &follow);
        let (running, next) = (BTreeMap::new(), BTreeMap::new());
        let (done, late) = (None, Late::default());
        let ways = Ways { relay, machine, follow, desk, control };
        Door { scope, ways, stores, arrivals, running, next, done, late }.run()
    })
}

struct Stops<'a>(&'a Control);
impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

fn listen(relay: &impl Relay, control: &Control, directory: &LogId) {
    let mut turn = 0;
    while !control.stopped() {
        let after = control.part(directory, turn);
        turn += 1;
        let quiet = if after.is_empty() {
            Duration::from_secs(1)
        } else {
            match relay.wait(&Wait { after }, Instant::now() + REREAD) {
                Ok(ready) => {
                    control.heard(directory, ready);
                    continue;
                }
                Err(Error::Transport) => Duration::from_secs(1),
                // Not to be asked again at once.
                Err(_) => ROUND,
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
    fn run(mut self) -> Result<(), Down> {
        let control = self.ways.control;
        for (log, nth) in self.stores.known()? {
            self.next.insert(log.clone(), nth + 1);
            self.start(&log, Duration::ZERO)?;
        }
        let (mut last, mut clocks) = (None::<Instant>, Clocks::now());
        while !control.stopped() {
            let slept = clocks.slept();
            if slept {
                // Its connections are dead, and it has heard nothing.
                control.everyone();
            }
            let rest = if self.late.times == 0 { ROUND } else { again(self.late.times) };
            if slept || last.is_none_or(|last| last.elapsed() >= rest) {
                let done = self.round();
                control.trouble(None, done.err().map(|why| why.to_string()));
                last = Some(Instant::now());
            }
            let rung = control.door.wait(TICK.min(rest));
            for (log, decision, answer) in rung.asked {
                // Whoever asked may be gone.
                _ = answer.send(self.decide(&log, decision));
                last = None;
            }
            if rung.news {
                last = None;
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
                Ok(_) => Ok(()),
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
        let now = Clocks::now().wall;
        if self.done.is_none_or(|last| now.abs_diff(last) >= DAY) {
            self.daily(now)?;
            self.done = Some(now);
        }
        control.watch(follow.read(relay)?.log(), follow.told());
        let mut late = BTreeMap::new();
        for one in logs(relay, &machine.id)? {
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
            // Its next entry will tell.
            control.told(&one.log).hear(looked.max(one.last));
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

    /// What a machine owes to the relay at each start, then every day.
    fn daily(&mut self, now: u64) -> Result<(), Down> {
        let Ways { relay, machine, .. } = self.ways;
        let done = self.arrivals()?.publish(relay, &identity(machine), now);
        self.settle(done).map(|_| ())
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
        let quiet = !rung.news && rung.asked.is_empty() && Instant::now() < next;
        for (_, decision, answer) in rung.asked {
            if matches!(decision, Decision::Forget) {
                // What the relay announced here too.
                ways.control.told(keeper.log()).set(Number::default());
            }
            // Whoever asked may be gone.
            _ = answer.send(keeper.decide(ways.relay, ways.desk, decision));
        }
        // The turn finds the same error again, and tells it.
        if quiet && !keeper.is_asked(ways.desk).unwrap_or(true) {
            continue;
        }
        let wait = match keeper.turn(ways.relay, ways.desk, Instant::now()) {
            Next::Again => Duration::ZERO,
            Next::Wait(wait) => {
                let mut patience = ways.control.patience(keeper.log());
                if let Some(last) = keeper.followed() {
                    let told = ways.control.told(keeper.log());
                    told.hear(last);
                    // The relay spoke of more, and no wait says it again.
                    late = if told.last() > last { late + 1 } else { 0 };
                    if late > 0 {
                        patience = patience.min(again(late));
                    }
                }
                wait.min(patience)
            }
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

    #[test]
    fn every_log_has_its_turn_and_the_directory_is_in_each() {
        let control = Control::new();
        for n in 0..600 {
            control.told(&log(n));
        }
        let parts: Vec<_> = (0..4).map(|turn| control.part(&log(300), turn)).collect();
        assert!(parts.iter().all(|part| part.len() == WAIT_LOGS && part.contains_key(&log(300))));
        // Each keeps to its turn: there are too many to read them all the time.
        assert!((0..600).all(|n| control.patience(&log(n)) == REREAD));
        let all: BTreeSet<_> = parts.iter().flat_map(BTreeMap::keys).collect();
        assert_eq!(all.len(), 600);
    }

    #[test]
    fn a_log_that_cannot_be_read_leaves_the_next_waits() {
        let (control, bell) = (Control::new(), log(1));
        let bell = control.keeper(&bell);
        for n in 0..3 {
            control.told(&log(n));
        }
        let logs = [(log(2), 5u8.into())].into();
        control.heard(&log(0), Ready { logs, unavailable: vec![log(1)] });
        assert!(bell.wait(Duration::ZERO).news);
        // Without a keeper, it is for the door.
        assert!(control.door.wait(Duration::ZERO).news);
        let part = control.part(&log(0), 0);
        assert_eq!(part, [(log(0), 0u8.into()), (log(2), 5u8.into())].into());
        control.told(&log(3));
        assert_eq!([2, 3].map(|n| control.patience(&log(n))), [REREAD, UNHEARD]);
        // A line of the directory is for everyone.
        assert!(!bell.wait(Duration::ZERO).news);
        control.heard(&log(0), Ready { logs: [(log(0), 1u8.into())].into(), unavailable: vec![] });
        assert!(bell.wait(Duration::ZERO).news);
        control.stop();
        assert!(bell.wait(REREAD).stop && control.keeper(&log(2)).wait(REREAD).stop);
    }
}
