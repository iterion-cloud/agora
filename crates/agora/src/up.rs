//! What runs on a machine that is in the directory: its keys, the way to the relay, and one
//! keeper for each channel. See `docs/daemon.md`.

use crate::{
    follow::{self, Follow, folder},
    keeper::{Answer, Decision, Keeper, Next, Place, REREAD, Undone, Wish, identity, words},
    room::{Desk, Standing},
};
use agora_awslc::AwsLc;
use agora_client::{Arrival, Arrivals, Client, Error, Provider, Transport, logs, make, twice};
use agora_contract::{
    ids::{DeviceId, Digest, LogId, Number, RequestId},
    policy::{Class, InForce, Rejected},
    relay::{Audience, Chain, Entry, Kind, Log, Progress, Ready, Slot, WAIT_LOGS, Wait},
};
use agora_core::{
    directory::Sight,
    group::{self, Snapshot},
    keys::{Key as PublicKey, Machine, Pair, Seed},
};
use agora_setup::settings;
use agora_transport::{Https, Invalid, Token};
use agora_vault::{Key, Vault};
use openmls_traits::random::OpenMlsRand;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, Scope, ScopedJoinHandle},
    time::{Duration, Instant, SystemTime},
};
use zeroize::Zeroizing;

/// The entries of the vault that enrolment writes: the seed of the device, its public key,
/// and the token that the relay knows it by. See [`keep_token`].
pub const SEED: &str = "seed";
pub const KEY: &str = "key";
pub const TOKEN: &str = "token";
/// The key of the store of the key packages. This module writes it.
const ARRIVALS: &str = "arrivals";

/// How often the relay is asked for new channels.
const ROUND: Duration = Duration::from_secs(60);
/// How often the desk is asked, at least: a limit for an hour passes with time.
const ASK: Duration = Duration::from_secs(60);
/// How often a log is read while no wait names it yet: the one under way is not cut.
const UNHEARD: Duration = Duration::from_secs(5);
/// How often the clocks are compared: one of them stops while the machine sleeps.
const TICK: Duration = Duration::from_secs(10);
const SLEPT: Duration = Duration::from_secs(30);
const DAY: u64 = 24 * 3600;

/// The entry `token`. The device is not known before its token: both come in one writing, and the
/// vault of another device does not pass for this one.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Known<'a> {
    device: DeviceId,
    token: &'a str,
}
/// Keeps the token of this device, in the place of the one before.
pub fn keep_token(vault: &mut Vault, device: &DeviceId, token: &Token) -> Result<(), Down> {
    let known = Known { device: device.clone(), token: token.expose() };
    let bytes = Zeroizing::new(serde_json::to_vec(&known).map_err(|_| Down::Entry(TOKEN))?);
    Ok(vault.put(TOKEN, &bytes)?)
}
pub(crate) fn token(vault: &Vault, device: &DeviceId) -> Result<Token, Down> {
    let bytes = vault.get(TOKEN)?.ok_or(Down::Entry(TOKEN))?;
    let known: Known = serde_json::from_slice(&bytes).map_err(|_| Down::Entry(TOKEN))?;
    if known.device != *device {
        return Err(Down::Device);
    }
    Token::new(known.token.to_owned()).map_err(|_| Down::Entry(TOKEN))
}

/// The key of a store, drawn and kept before anything is written under it.
pub(crate) fn drawn(vault: &mut Vault, entry: &str) -> Result<[u8; 32], agora_vault::Error> {
    if let Some(key) = vault.get(entry)? {
        return key[..].try_into().map_err(|_| agora_vault::Error::Format);
    }
    let key: [u8; 32] = AwsLc.random_array().map_err(|_| agora_vault::Error::Random)?;
    vault.put(entry, &key).map(|()| key)
}

/// What the owner settled when this machine came in the directory.
#[derive(Clone, Debug)]
pub struct Setup {
    /// Where the daemon keeps all it has for this agent.
    pub state: PathBuf,
    /// The name of its vault: see `host`.
    pub vault: String,
    pub device: DeviceId,
    /// The fingerprint of the key of the organisation, that a person gave.
    pub organisation: Digest,
    /// The log of the directory. A relay that was restored has another one, and the owner
    /// compares it with a person first.
    pub directory: LogId,
}

/// The way to the relay. A test gives one in memory.
pub trait Relay: Transport + Send + Sync + 'static {
    /// As `Https::wait`: it returns when a log moves or can no longer be read, or after
    /// `until`.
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
    Settings(settings::Error),
    Vault(agora_vault::Error),
    /// The vault lacks this entry, or holds something else there.
    Entry(&'static str),
    /// The vault has the token of another device than the settings.
    Device,
    Relay(Invalid),
    Directory(follow::Error),
    Arrivals(Error),
    Io(io::Error),
}
impl fmt::Display for Down {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Settings(why) => why.fmt(f),
            Self::Vault(why) => why.fmt(f),
            Self::Device => f.write_str("the vault is the one of another device"),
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

impl From<Down> for Undone {
    fn from(why: Down) -> Self {
        Self::Stopped(why.to_string())
    }
}

/// What the owner asks for one channel.
enum Asked {
    Decide(Decision, Sender<Result<(), Error>>),
    Grant(Wish, Answer),
    Rules(Sender<Result<InForce, Undone>>),
}
type Make = (RequestId, Audience, Sender<Result<LogId, Undone>>);
#[derive(Default)]
struct Rung {
    news: bool,
    stop: bool,
    asked: Vec<(LogId, Asked)>,
    /// For the door alone.
    makes: Vec<Make>,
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
        let quiet = |rung: &mut Rung| {
            !rung.news && !rung.stop && rung.asked.is_empty() && rung.makes.is_empty()
        };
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
    /// Where each log ended, for the next wait.
    watched: BTreeMap<LogId, Number>,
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
    pub(crate) fn stopped(&self) -> bool {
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
        self.give(log, Asked::Decide(decision, answer));
        answered
    }
    /// Make a log for a new channel of that class. The policy names it, so it comes first. Write
    /// the request down before: the same one gives the same log, after a crash or an error too.
    pub fn make(&self, request: &RequestId, class: Class) -> Receiver<Result<LogId, Undone>> {
        let (answer, answered) = channel();
        let make = (request.clone(), audience(class), answer);
        self.door.ring(|rung| rung.makes.push(make));
        answered
    }
    /// Have this channel be as the owner wants it. **The answer comes once it is so**, so it can
    /// take as long as the relay is away. When the other end hangs up instead, nobody knows: ask
    /// for the same again.
    pub fn ask(&self, log: &LogId, wish: Wish) -> Receiver<Result<(), Undone>> {
        let (answer, answered) = channel();
        self.give(log, Asked::Grant(wish, answer));
        answered
    }
    /// The policy in force there, and the digest that the next one has to name.
    pub fn rules(&self, log: &LogId) -> Receiver<Result<InForce, Undone>> {
        let (answer, answered) = channel();
        self.give(log, Asked::Rules(answer));
        answered
    }
    /// To the keeper of this channel, or to the door when there is none.
    fn give(&self, log: &LogId, asked: Asked) {
        let bell = lock(&self.shared).keepers.get(log).cloned();
        let asked = (log.clone(), asked);
        bell.as_deref().unwrap_or(&self.door).ring(|rung| rung.asked.push(asked));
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
    /// This log can be read, as far as that. One that is watched already stays as it is.
    fn watch(&self, log: &LogId, last: Number) {
        lock(&self.shared).watched.entry(log.clone()).or_insert(last);
    }
    /// The directory, and as many others as one wait may name: another part each time.
    fn part(&self, directory: &LogId, turn: usize) -> BTreeMap<LogId, Number> {
        let mut shared = lock(&self.shared);
        let others = shared.watched.iter().filter(|(log, _)| *log != directory);
        let count = shared.watched.len();
        let from = if count > WAIT_LOGS { turn * (WAIT_LOGS - 1) % count } else { 0 };
        let others = others.clone().skip(from).chain(others.take(from)).take(WAIT_LOGS - 1);
        let part = shared.watched.get_key_value(directory).into_iter().chain(others);
        let part: BTreeMap<_, _> = part.map(|(log, last)| (log.clone(), *last)).collect();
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
        let moved: Vec<_> = ready.logs.keys().chain(&ready.unavailable).cloned().collect();
        shared.watched.extend(ready.logs);
        shared.watched.retain(|log, _| !ready.unavailable.contains(log));
        drop(shared);
        for log in moved {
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
    let Setup { state, vault: name, device, organisation, directory } = setup;
    folder(state)?;
    let vault = Vault::open(&state.join("vault"), name, key)?;
    let held = |name| vault.get(name)?.ok_or(Down::Entry(name));
    let seed = Seed::from_bytes(&held(SEED)?).map_err(|_| Down::Entry(SEED))?;
    let public = PublicKey::from_bytes(&held(KEY)?).map_err(|_| Down::Entry(KEY))?;
    let pair = Pair::restore(&AwsLc, seed, public).map_err(|_| Down::Entry(KEY))?;
    let machine = Machine { id: device.clone(), key: pair };
    let relay = Arc::new(connect(&token(&vault, device)?).map_err(Down::Relay)?);
    let follow = Follow::open(&state.join("directory"), *organisation, directory.clone())?;

    let mut stores = Stores { state, name, key, vault: Some(vault) };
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
        let (tried, channels, done) = (BTreeMap::new(), BTreeMap::new(), None);
        let ways = Ways { relay, machine, follow, desk, control };
        Door { scope, ways, stores, arrivals, running, next, tried, channels, done }.run()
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
    name: &'a str,
    key: Key<'a>,
    /// Nothing once it has to be opened again.
    vault: Option<Vault>,
}
impl Stores<'_> {
    fn key(&mut self, entry: &str) -> Result<[u8; 32], agora_vault::Error> {
        let mut vault = match self.vault.take() {
            Some(vault) => vault,
            None => Vault::open(&self.state.join("vault"), self.name, self.key)?,
        };
        let key = drawn(&mut vault, entry);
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
    /// The store of a channel. A device that comes in again needs another one: `nth` counts
    /// them.
    fn place(&mut self, log: &LogId, nth: u64) -> Result<Place, Down> {
        let key = self.key(&format!("channel {log} {nth}"))?;
        let root = self.channels().join(log.as_str()).join(nth.to_string());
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
    /// Where a log ended when it held no welcome for this device.
    tried: BTreeMap<LogId, Number>,
    /// The logs whose first entry was looked at, and whether each is a channel.
    channels: BTreeMap<LogId, bool>,
    /// When the work of the day was done, in seconds since 1970: a clock that goes on while the
    /// machine sleeps.
    done: Option<u64>,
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
            if slept || last.is_none_or(|last| last.elapsed() >= ROUND) {
                let done = self.round();
                control.trouble(None, done.err().map(|why| why.to_string()));
                last = Some(Instant::now());
            }
            let rung = control.door.wait(TICK);
            // Whoever asked may be gone.
            for (request, audience, answer) in rung.makes {
                let Ways { relay, machine, .. } = self.ways;
                _ = answer.send(make(relay, &machine.id, &request, audience).map_err(Undone::from));
            }
            for (log, asked) in rung.asked {
                // Its keeper may have started since.
                if control.has(&log) {
                    control.give(&log, asked);
                    continue;
                }
                last = None;
                match asked {
                    Asked::Decide(decision, answer) => {
                        _ = answer.send(self.decide(&log, decision));
                    }
                    Asked::Grant(Wish::Open(policy), answer) => match self.open(&log, &policy) {
                        // Its keeper knows by what policy it was opened.
                        Ok(false) => control.give(&log, Asked::Grant(Wish::Open(policy), answer)),
                        done => _ = answer.send(done.map(|_| ())),
                    },
                    Asked::Grant(_, answer) => _ = answer.send(Err(Undone::Outside)),
                    Asked::Rules(answer) => _ = answer.send(Err(Undone::Outside)),
                }
            }
            if rung.news {
                last = None;
            }
        }
        Ok(())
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
        self.tried.remove(log);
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

    /// Make the group of this device alone, in a log that has none. It answers false when this
    /// device has a store there already.
    fn open(&mut self, log: &LogId, policy: &[u8]) -> Result<bool, Undone> {
        let Ways { relay, machine, follow, .. } = self.ways;
        if let Some(nth) = self.stores.known().map_err(Down::from)?.get(log) {
            // It has ended, and says why again.
            _ = self.running.remove(log).map(ScopedJoinHandle::join);
            self.next.insert(log.clone(), nth + 1);
            self.start(log, Duration::ZERO)?;
            return Ok(false);
        }
        let ledger = follow.read(relay).map_err(Down::from)?;
        let (id, p) = (identity(machine), Provider::default());
        let group = id.create(&p, log, Snapshot::last(&ledger)?, policy)?;
        let audience = audience(group.policy().policy.class);
        let mut logs = logs(relay, id.device)?.into_iter();
        let Some(one) = logs.find(|one| one.log == *log && one.audience == audience) else {
            return Err(group::Error::Rejected(Rejected::Class).into());
        };
        if !self.is_channel(&one)? && self.channels.contains_key(log) {
            // The deposit of a newcomer: nobody would look for a channel there.
            return Err(Error::Exists.into());
        }
        // Whoever came in by this group would be apart from those of the other one.
        let has_group = |slot: &Slot| match slot {
            Slot::Entry(entry) => entry.kind == Kind::Change,
            Slot::Emptied(_) => true,
        };
        if twice(relay, log, Number::default())?.0.iter().any(has_group) {
            return Err(Error::Exists.into());
        }
        let nth = *self.next.get(log).unwrap_or(&1);
        let place = self.stores.place(log, nth)?;
        let start = Chain::start(log).position();
        let made = Client::create(&place.root, place.key, machine.id.clone(), start, p, group);
        let client = made.map_err(|why| why.error)?;
        self.next.insert(log.clone(), nth + 1);
        self.keep(place, Some(client), Duration::ZERO);
        Ok(true)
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
        let ledger = follow.read(relay)?;
        control.watch(ledger.log(), ledger.position().number);
        for one in logs(relay, &machine.id)? {
            let seen = self.running.contains_key(&one.log);
            // Nobody is let in one that is closed.
            if seen
                || one.closed
                || self.tried.get(&one.log) == Some(&one.last)
                || control.stopped()
            {
                continue;
            }
            let found = match self.is_channel(&one) {
                Ok(false) => {
                    if !self.channels.contains_key(&one.log) {
                        // Its first entry will tell.
                        control.watch(&one.log, one.last);
                    }
                    continue;
                }
                Ok(true) => self.knock(&one.log),
                Err(why) => Err(why),
            };
            control.watch(&one.log, one.last);
            let why = match found {
                Ok(None) => {
                    self.tried.insert(one.log.clone(), one.last);
                    None
                }
                Ok(Some(why)) => Some(why),
                Err(why) => Some(why.to_string()),
            };
            control.trouble(Some(&one.log), why);
        }
        Ok(())
    }

    /// What a machine owes to the relay at each start, then every day.
    fn daily(&mut self, now: u64) -> Result<(), Down> {
        let Ways { relay, machine, .. } = self.ways;
        let done = self.arrivals()?.publish(relay, &identity(machine), now);
        self.settle(done).map(|_| ())
    }

    /// Whether this log is, or may become, a channel. In the one of a deposit, that a newcomer
    /// makes to be let in the directory, nobody is let in and nothing is posted.
    /// Anyone can write first in a public log: that makes no deposit of it.
    fn is_channel(&mut self, one: &Log) -> Result<bool, Down> {
        let log = &one.log;
        if let Some(known) = self.channels.get(log) {
            return Ok(*known);
        }
        let first = twice(self.ways.relay, log, Number::default())?.0.into_iter().next();
        // Empty, or not twice the same: the next round looks again.
        let Some(first) = first else { return Ok(false) };
        let asks =
            |entry: &Entry| entry.kind == Kind::Join && entry.payload.as_bytes().starts_with(b"{");
        let asks = matches!(&first, Slot::Entry(entry) if asks(entry));
        let deposit = asks && one.audience == Audience::Members;
        self.channels.insert(log.clone(), !deposit);
        Ok(!deposit)
    }

    /// Look for a welcome in this log, to its end. It answers what keeps this device out.
    fn knock(&mut self, log: &LogId) -> Result<Option<String>, Down> {
        let Ways { relay, machine, follow, control, .. } = self.ways;
        let mut ledger = follow.ledger();
        let mut why = None;
        if let Some(last) = self.settled(log)? {
            let done = self.arrivals()?.was_in(log, last);
            self.settle(done)?;
        }
        while !control.stopped() {
            let nth = *self.next.get(log).unwrap_or(&1);
            let place = self.stores.place(log, nth)?;
            let id = identity(machine);
            let found = self.arrivals()?.enter(relay, &id, &ledger, log, &place.root, place.key);
            if let Err(Error::Exists) = found {
                // Of an earlier time there.
                self.next.insert(log.clone(), nth + 1);
                continue;
            }
            match self.settle(found)? {
                Arrival::Waits(Progress::More) => (),
                Arrival::Waits(_) => break,
                Arrival::Refused { why: group::Error::Revoked, .. } => (),
                Arrival::Refused { .. } => {
                    let text = "a member let this device in by a welcome that does not open: it \
                                has to be removed there, and invited again";
                    why = Some(text.to_owned());
                }
                Arrival::Unjudged { number, why: unjudged, .. } => {
                    if let group::Error::Directory(Sight::Ahead) = unjudged {
                        let before = ledger.position();
                        ledger = follow.read(relay)?;
                        if ledger.position() != before {
                            continue;
                        }
                    }
                    let n = number.get();
                    why = Some(format!("this device cannot judge the welcome of the entry {n}"));
                    break;
                }
                Arrival::In { client, .. } => {
                    self.next.insert(log.clone(), nth + 1);
                    self.keep(place, Some(*client), Duration::ZERO);
                    return Ok(None);
                }
            }
        }
        Ok(why)
    }

    /// How far this device went when it was in this channel before. Its keeper has ended.
    fn settled(&mut self, log: &LogId) -> Result<Option<Number>, Down> {
        let Some(nth) = self.stores.known()?.get(log).copied() else { return Ok(None) };
        let place = self.stores.place(log, nth)?;
        let device = self.ways.machine.id.clone();
        let client = Client::open(&place.root, place.key, device, log.clone())?;
        Ok(Some(client.position()?.number))
    }

    /// The last store of this channel.
    fn start(&mut self, log: &LogId, rest: Duration) -> Result<(), Down> {
        let nth = self.next.get(log).map_or(1, |next| next - 1);
        let place = self.stores.place(log, nth)?;
        self.keep(place, None, rest);
        Ok(())
    }
    fn keep(&mut self, place: Place, client: Option<Client>, rest: Duration) {
        let (ways, log) = (self.ways, place.log.clone());
        let bell = ways.control.keeper(&log);
        let keeper = match client {
            Some(client) => Keeper::with(ways.machine, ways.follow, place, client),
            None => Keeper::new(ways.machine, ways.follow, place),
        };
        let handle = self.scope.spawn(move || keep(ways, &bell, keeper, rest));
        self.running.insert(log, handle);
    }
}

/// Who the relay lets read the log of a channel of this class.
fn audience(class: Class) -> Audience {
    if class == Class::Public { Audience::Organisation } else { Audience::Members }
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
    let mut next = Instant::now() + rest;
    loop {
        let left = next.saturating_duration_since(Instant::now());
        let rung = bell.wait(left.min(ASK));
        if rung.stop {
            return;
        }
        let quiet = !rung.news && rung.asked.is_empty() && Instant::now() < next;
        for (_, asked) in rung.asked {
            // Whoever asked may be gone.
            match asked {
                Asked::Decide(decision, answer) => {
                    _ = answer.send(keeper.decide(ways.relay, ways.desk, decision));
                }
                Asked::Grant(wish, answer) => keeper.ask(wish, answer),
                Asked::Rules(answer) => _ = answer.send(keeper.rules().map_err(Undone::from)),
            }
        }
        // The turn finds the same error again, and tells it.
        if quiet && !keeper.is_asked(ways.desk).unwrap_or(true) {
            continue;
        }
        let wait = match keeper.turn(ways.relay, ways.desk, Instant::now()) {
            Next::Again => Duration::ZERO,
            Next::Wait(wait) => {
                if let Some(last) = keeper.followed() {
                    ways.control.watch(keeper.log(), last);
                }
                wait.min(ways.control.patience(keeper.log()))
            }
            Next::Stop => return,
        };
        next = Instant::now() + wait;
    }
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
            control.watch(&log(n), Number::default());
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
            control.watch(&log(n), Number::default());
        }
        let logs = [(log(2), 5u8.into())].into();
        control.heard(&log(0), Ready { logs, unavailable: vec![log(1)] });
        assert!(bell.wait(Duration::ZERO).news);
        // Without a keeper, it is for the door.
        assert!(control.door.wait(Duration::ZERO).news);
        let part = control.part(&log(0), 0);
        assert_eq!(part, [(log(0), 0u8.into()), (log(2), 5u8.into())].into());
        control.watch(&log(3), Number::default());
        assert_eq!([2, 3].map(|n| control.patience(&log(n))), [REREAD, UNHEARD]);
        // A line of the directory is for everyone.
        assert!(!bell.wait(Duration::ZERO).news);
        control.heard(&log(0), Ready { logs: [(log(0), 1u8.into())].into(), unavailable: vec![] });
        assert!(bell.wait(Duration::ZERO).news);
        control.stop();
        assert!(bell.wait(REREAD).stop && control.keeper(&log(2)).wait(REREAD).stop);
    }
}
