//! What runs on a machine that is in the directory: its keys, the way to the relay, and one
//! keeper for each channel. See `docs/daemon.md`.

use crate::{
    follow::{self, Ends, Follow, Told, folder},
    keeper::{
        Answer, Decision, Keeper, LATER, Next, Place, REREAD, Two, Undone, Wish, identity,
        of_follow, post_blank, words,
    },
    room::{Desk, Standing, Words},
};
use agora_awslc::AwsLc;
use agora_client::{
    Arrival, Arrivals, Client, Error, Look, Provider, Transport, logs, make, twice,
};
use agora_contract::{
    frame::Point,
    ids::{DeviceId, Digest, EntryNumber, LogId, Number, RequestId},
    policy::{Class, InForce, Rejected},
    relay::{Audience, Chain, Kind, Log, Progress, Ready, Slot, WAIT_LOGS, Wait},
};
use agora_core::{
    directory::Sight,
    group::{self, Snapshot},
    keys::{Key as PublicKey, Machine, Pair, Seed},
};
use agora_transport::{Https, Invalid, Token};
use agora_vault::{Key, Vault};
use openmls_traits::random::OpenMlsRand;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{self, DirBuilder, File},
    io,
    os::unix::fs::DirBuilderExt,
    panic::{AssertUnwindSafe, catch_unwind},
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
/// and the token that the relay knows it by.
pub const SEED: &str = "seed";
pub const KEY: &str = "key";
pub const TOKEN: &str = "token";
/// The key of the store of the key packages. This module writes it.
const ARRIVALS: &str = "arrivals";

/// How often the relay is asked for its logs, and how far each one goes. That is also about how
/// late an entry is read when no wait tells of it.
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
/// The members have this device in their group, and it cannot read there.
const REFUSED: Two = (
    "a member let this device in by a welcome that does not serve: it has to be removed there, and \
     invited again",
    "un membre a fait entrer cet appareil par une bienvenue qui ne sert pas : il faut l'y retirer, \
     puis le réinviter",
);
const AHEAD: Two = (
    ": it cites a line that the directory does not have",
    " : elle cite une ligne que l'annuaire n'a pas",
);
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

/// Why nothing started, why all of it stopped, or what keeps this machine out for now.
#[derive(Debug)]
pub enum Down {
    Vault(agora_vault::Error),
    /// The vault lacks this entry, or holds something else there.
    Entry(&'static str),
    Relay(Invalid),
    Directory(follow::Error),
    /// The relay shows less of it than this device has read. The owner decides.
    Less(Box<Ends>),
    /// The directory revoked this device.
    Revoked,
    /// What this device keeps in front of the channels where it is not.
    Arrivals(Error),
    /// What could not be done, and why.
    Client(Two, Error),
    Io(io::Error),
}
impl Down {
    pub fn words(&self) -> Words {
        match self {
            Self::Vault(why) => of_vault(why),
            Self::Entry(name) => Words::new(
                format!("the vault does not hold a good `{name}`"),
                format!("le coffre ne contient pas de bon `{name}`"),
            ),
            Self::Relay(why) => Words::new(
                format!("the relay cannot be used: {why}"),
                format!("le relais ne peut pas servir : {why}"),
            ),
            Self::Directory(why) => why.words(),
            Self::Less(ends) => {
                let ends = ends.words();
                follow::Error::Less.words().and(". ", ". ").and(&ends.en, &ends.fr)
            }
            Self::Revoked => Words::new(
                "this device was revoked: enrol the machine again",
                "cet appareil a été révoqué : inscris la machine à nouveau",
            ),
            Self::Arrivals(Error::Authentication | Error::StorageFormat) => Words::new(
                "the key in the vault does not open the folder `arrivals`: this device comes in \
                 no new channel",
                "la clé du coffre n'ouvre pas le dossier `arrivals` : cet appareil n'entre dans \
                 aucun nouveau canal",
            ),
            Self::Arrivals(why) => {
                let (en, fr) = words(why);
                Words::new(
                    format!("the folder `arrivals`: {en}"),
                    format!("le dossier `arrivals` : {fr}"),
                )
            }
            Self::Client(what, why) => {
                let (en, fr) = words(why);
                Words::new(format!("{}: {en}", what.0), format!("{} : {fr}", what.1))
            }
            Self::Io(why) => Words::new(
                format!("a folder or a thread that the daemon needs: {why}"),
                format!("un dossier ou un fil dont le démon a besoin : {why}"),
            ),
        }
    }
}
/// In English, for a terminal.
impl fmt::Display for Down {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.words().en)
    }
}
/// The vault has its own words in English.
fn of_vault(why: &agora_vault::Error) -> Words {
    use agora_vault::Error;
    let fr = match why {
        Error::Io(why) => format!("le coffre ne peut pas être lu ou écrit : {why}"),
        Error::OtherWay(way) => format!("ce coffre s'ouvre autrement : {way:?}"),
        Error::KeyringRefused(why) => format!("le trousseau du système a refusé : {why}"),
        Error::OpenToOthers => "d'autres comptes ont accès au coffre".to_owned(),
        Error::Busy => "un autre programme tient le coffre".to_owned(),
        Error::Exists => "il y a déjà un coffre ici".to_owned(),
        Error::Missing => "il n'y a pas de coffre ici".to_owned(),
        Error::Format => "ce n'est pas un coffre que cette version sait lire".to_owned(),
        Error::Authentication => {
            "la clé, la phrase ou le nom est faux, ou le coffre a été modifié : \
                                  rien ne peut dire lequel"
                .to_owned()
        }
        Error::EmptyPassphrase => "la phrase est vide".to_owned(),
        Error::Key => "une clé est trop longue, ou vient deux fois".to_owned(),
        Error::Damaged => "le fichier est altéré avant sa fin".to_owned(),
        Error::TooLarge => "le coffre serait trop grand".to_owned(),
        Error::Random => "le générateur aléatoire du système a échoué".to_owned(),
        Error::Encryption => "le chiffrement a échoué".to_owned(),
        Error::Replaced => "un autre dossier a pris la place du coffre".to_owned(),
        Error::Reopen => {
            "le dernier changement n'est peut-être pas durable : rouvre le coffre".to_owned()
        }
        Error::KeyringAbsent => {
            "aucun trousseau du système ne répond dans cette session".to_owned()
        }
        Error::KeyringLocked => "le trousseau du système est verrouillé".to_owned(),
        Error::KeyringAsks => "le trousseau du système pose une question avant un changement, et \
                               rien ici ne peut la montrer"
            .to_owned(),
        Error::KeyringWithoutKey => {
            "le trousseau du système n'a pas de clé pour ce coffre".to_owned()
        }
        Error::OldKeyKept => {
            "le coffre a changé de clé, et le trousseau du système a gardé l'ancienne".to_owned()
        }
    };
    Words::new(why.to_string(), fr)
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
fn of_welcome(why: Error) -> Down {
    Down::Client(("no welcome can be read there", "aucune bienvenue ne peut y être lue"), why)
}
impl From<io::Error> for Down {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<Down> for Undone {
    fn from(why: Down) -> Self {
        Self::Stopped(why.words())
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
    /// The relay says that a log goes further.
    moved: bool,
    stop: bool,
    asked: Vec<(LogId, Asked)>,
    /// For the door alone, as what follows.
    makes: Vec<Make>,
    chosen: Vec<Chosen>,
}
type Chosen = (Point, Sender<Result<(), follow::Error>>);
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
            let is_asked =
                !(rung.asked.is_empty() && rung.makes.is_empty() && rung.chosen.is_empty());
            !rung.news && !rung.moved && !rung.stop && !is_asked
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
    troubles: BTreeMap<Option<LogId>, Words>,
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
    /// The door answers no more: whoever asked it something hears that nobody is there.
    fn hang_up(&self) {
        drop(self.door.wait(Duration::ZERO));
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
    /// The owner has decided. The answer comes once it is done. When the daemon stops first, the
    /// other end hangs up, and nobody knows: ask again at the next start.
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
        let shared = lock(&self.shared);
        if !shared.stopped {
            self.door.ring(|rung| rung.makes.push(make));
        }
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
    /// The owner says that the directory that goes by this point is the right one, whatever this
    /// machine went by. It is said once, for all the channels: each of them then goes on, or is
    /// over when a false one decided something there. An error changes nothing.
    pub fn approve(&self, point: Point) -> Receiver<Result<(), follow::Error>> {
        let (answer, answered) = channel();
        let shared = lock(&self.shared);
        if !shared.stopped {
            self.door.ring(|rung| rung.chosen.push((point, answer)));
        }
        answered
    }
    /// To the keeper of this channel, or to the door when there is none.
    fn give(&self, log: &LogId, asked: Asked) {
        let shared = lock(&self.shared);
        // Nobody takes it once all is stopping: whoever asked hears that at once.
        if !shared.stopped {
            let bell = shared.keepers.get(log).map_or(&self.door, Arc::as_ref);
            bell.ring(|rung| rung.asked.push((log.clone(), asked)));
        }
    }
    /// What keeps this machine from coming in a channel, or in any when none is named.
    pub fn troubles(&self) -> BTreeMap<Option<LogId>, Words> {
        let shared = lock(&self.shared);
        let mut troubles = shared.troubles.clone();
        if shared.is_deaf(Instant::now()) {
            let slow = (
                "the relay does not say what is new: it is asked once a minute",
                "le relais ne dit pas ce qui est nouveau : il est interrogé une fois par minute",
            );
            troubles.entry(None).or_insert_with(|| slow.into());
        }
        troubles
    }
    fn trouble(&self, log: Option<&LogId>, why: Option<Words>) {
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
    /// This channel has no keeper any more. What it was told and asked is for the door.
    fn leave(&self, log: &LogId) {
        let bell = lock(&self.shared).keepers.remove(log);
        let left = bell.map(|bell| std::mem::take(&mut *lock(&bell.rung))).unwrap_or_default();
        if left.news {
            self.door.ring(|rung| rung.news = true);
        }
        left.asked.into_iter().for_each(|(log, asked)| self.give(&log, asked));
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
    /// The logs that the relay lists. It is asked every minute, so none stays unheard for long,
    /// whatever becomes of the waits. The door looks by itself at those without a keeper. What
    /// keeps the one of an `owed` channel from starting stays, even when the list lacks it.
    fn listed(&self, logs: &[Log], owed: &BTreeMap<LogId, bool>) {
        let mut shared = lock(&self.shared);
        let shared = &mut *shared;
        let has = |one: &Log| shared.keepers.contains_key(&one.log);
        let logs: Vec<_> = logs.iter().filter(|one| !one.closed || has(one)).collect();
        let there: BTreeSet<_> = logs.iter().map(|one| &one.log).collect();
        shared.logs.retain(|log, _| there.contains(log));
        let stays = |log: &LogId| there.contains(log) || owed.contains_key(log);
        shared.troubles.retain(|log, _| log.as_ref().is_none_or(stays));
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
    /// How long a keeper that asks for `wait` leaves its log alone, once it has read as far as
    /// `last`. `late` counts how many times in a row the relay did not show all that it spoke of,
    /// and has where that was: one that goes on is asked again soon.
    fn rest(
        &self,
        log: &LogId,
        wait: Duration,
        last: Option<Number>,
        late: &mut (Number, u32),
    ) -> Duration {
        // Something stops it, and it chose how long to leave that alone.
        let Some(last) = last else { return wait };
        let shared = lock(&self.shared);
        // No wait names it, and the list does not either.
        let Some(known) = shared.logs.get(log) else { return wait.min(UNHEARD) };
        known.goes.hear(last);
        let before = if late.0 == last { late.1 } else { 0 };
        let times = if known.goes.last() > last { before.saturating_add(1) } else { 0 };
        *late = (last, times);
        wait.min(match times {
            0 if shared.heard.contains(log) => REREAD,
            0 => UNHEARD,
            times => again(times),
        })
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
    // Whatever keeps it from starting, whoever asks something hears that nobody is there.
    let _ends = Stops(control);
    // Its caller chose where it is. What it holds is closed to others.
    DirBuilder::new().recursive(true).mode(0o700).create(state)?;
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
    let directories = state.join("directory");
    folder(&directories)?;
    let follow = Follow::open(&directories, *organisation, directory.clone())?;

    let stores = Stores { state, name: vault_name(device), key, vault: Some(vault) };
    let way = Way { relay: &*relay, control };
    thread::scope(|scope| {
        // Whatever ends this thread, a panic too, ends the others: the scope waits for them.
        let _stops = Stops(control);
        let (relay, shared) = (relay.clone(), control.clone());
        // It holds nothing but the way to the relay, and a wait cannot be cut: nobody waits for
        // this one.
        thread::Builder::new().spawn(move || listen(&*relay, &shared))?;
        let ways = Ways { relay: &way, machine: &machine, follow: &follow, desk, control };
        let (running, owed, next) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let (arrivals, done, late) = (None, None, Late::default());
        Door { scope, ways, stores, arrivals, running, owed, next, done, late }.run()
    })
}

struct Stops<'a>(&'a Control);
impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.stop();
        self.0.hang_up();
    }
}

fn listen(relay: &impl Relay, control: &Control) {
    // Until the door knows what to name.
    control.listener.wait(ROUND);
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
    fn key(&mut self, entry: &str) -> Result<Zeroizing<[u8; 32]>, agora_vault::Error> {
        let mut vault = match self.vault.take() {
            Some(vault) => vault,
            None => Vault::open(&self.state.join("vault"), &self.name, self.key)?,
        };
        let key = match vault.get(entry) {
            Ok(Some(key)) => {
                key[..].try_into().map(Zeroizing::new).map_err(|_| agora_vault::Error::Format)
            }
            Ok(None) => {
                let key: [u8; 32] = AwsLc.random_array().map_err(|_| agora_vault::Error::Random)?;
                let key = Zeroizing::new(key);
                vault.put(entry, &key[..]).map(|()| key)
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
        match Arrivals::create(&root, *key, device.clone()) {
            Err(Error::Exists) => Arrivals::open(&root, *key, device.clone()),
            made => made,
        }
        .map_err(Down::Arrivals)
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
        folder(&self.channel(log))?;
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

/// The way to the relay, closed once all is stopping: a turn ends at its next request, however
/// much the relay still has to show.
struct Way<'e, T> {
    relay: &'e T,
    control: &'e Control,
}
impl<T: Transport> Transport for Way<'_, T> {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Error> {
        if self.control.stopped() {
            return Err(Error::Transport);
        }
        self.relay.request(method, path, body)
    }
}

/// What every keeper is given.
struct Ways<'e, T> {
    relay: &'e Way<'e, T>,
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
    /// Nothing before it is needed, and once it has to be opened again. The keepers do without.
    arrivals: Option<Arrivals>,
    running: BTreeMap<LogId, ScopedJoinHandle<'s, ()>>,
    /// The channels whose keeper has to start, and whether it failed before.
    owed: BTreeMap<LogId, bool>,
    /// Which store of a channel the next arrival makes.
    next: BTreeMap<LogId, u64>,
    /// When the work of the day was done, in seconds since 1970: a clock that goes on while the
    /// machine sleeps.
    done: Option<u64>,
    late: Late,
}
/// The logs that the last round left before their end, and where: something stopped it there, or a
/// server lags behind the one that gave the list.
#[derive(Default)]
struct Late {
    logs: BTreeMap<LogId, Number>,
    /// How many rounds in a row left the same ones at the same places.
    times: u32,
}
impl<'s, T: Relay> Door<'s, '_, T> {
    /// What is known already.
    fn begin(&mut self) -> Result<(), Down> {
        self.ways.control.directory(self.ways.follow, false);
        for (log, nth) in self.stores.known()? {
            self.next.insert(log.clone(), nth + 1);
            self.owed.insert(log, false);
        }
        self.start_owed();
        self.ways.control.listener.ring(|rung| rung.news = true);
        Ok(())
    }
    /// One that cannot start keeps nobody else from it.
    fn start_owed(&mut self) {
        for (log, failed) in self.owed.clone() {
            let why = self.start(&log, failed).err();
            self.ways.control.trouble(Some(&log), why);
        }
    }
    fn run(mut self) -> Result<(), Down> {
        self.begin()?;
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
                control.trouble(None, done.err().map(|why| why.words()));
                last = Instant::now();
                next = last + if self.late.times == 0 { ROUND } else { again(self.late.times) };
            }
            let rung = control.door.wait(TICK.min(next.saturating_duration_since(Instant::now())));
            if rung.moved {
                next = next.min(last + CALM);
            }
            if rung.news || !rung.asked.is_empty() || !rung.chosen.is_empty() {
                next = Instant::now();
            }
            // Whoever asked may be gone.
            for (point, answer) in rung.chosen {
                let Ways { relay, follow, .. } = self.ways;
                let done = follow.change(relay, point).map(|_| control.directory(follow, true));
                _ = answer.send(done);
            }
            for (request, audience, answer) in rung.makes {
                let Ways { relay, machine, .. } = self.ways;
                _ = answer.send(make(relay, &machine.id, &request, audience).map_err(Undone::from));
            }
            for (log, asked) in rung.asked {
                self.answer(&log, asked);
            }
        }
        // First: a keeper may wait for whoever asked.
        control.hang_up();
        for (_, keeper) in std::mem::take(&mut self.running) {
            // A panic that comes with the stop takes nothing from the others.
            _ = keeper.join();
        }
        self.keep()
    }
    /// The next start looks from there.
    fn keep(&mut self) -> Result<(), Down> {
        let kept = self.arrivals.as_mut().map_or(Ok(()), Arrivals::keep);
        self.settle(kept).map_err(Down::Arrivals)
    }

    fn arrivals(&mut self) -> Result<&mut Arrivals, Down> {
        if self.arrivals.is_none() {
            self.arrivals = Some(self.stores.arrivals(&self.ways.machine.id)?);
        }
        self.arrivals.as_mut().ok_or(Down::Arrivals(Error::Reopen))
    }
    /// Its last change may not be durable: only another opening tells.
    fn settle<R>(&mut self, done: Result<R, Error>) -> Result<R, Error> {
        if let Err(Error::Reopen) = done {
            self.arrivals = None;
        }
        done
    }

    /// For a channel without a keeper: only a welcome can be waiting there.
    fn decide(&mut self, log: &LogId, decision: Decision) -> Result<(), Error> {
        let Decision::Skip(number) = decision else { return Err(Error::NotWaiting) };
        self.pass(log, number).map_err(|why| match why {
            Down::Client(_, why) | Down::Arrivals(why) => why,
            Down::Directory(why) => of_follow(why),
            Down::Io(why) => why.into(),
            // The vault of a door that runs does not open.
            _ => Error::Reopen,
        })
    }
    /// Judge this welcome once more, then go past it.
    fn pass(&mut self, log: &LogId, number: EntryNumber) -> Result<(), Down> {
        let Ways { relay, machine, follow, .. } = self.ways;
        let mut why = self.unjudged(log, number)?;
        if let Some(group::Error::Directory(Sight::Ahead)) = why {
            // Its author may have the line that it cites ready, and post it once this device is
            // past.
            let line = self.arrivals()?.blank(log, number, &follow.ledger());
            let line = self.settle(line).map_err(Down::Arrivals)?;
            post_blank(relay, follow, &machine.id, &line).map_err(of_welcome)?;
            why = self.unjudged(log, number)?;
        }
        if let Some(why) = why.filter(|why| *why != group::Error::Directory(Sight::Ahead)) {
            // As in a keeper: that may be another question for the owner.
            let had = self.arrivals()?.drop_blank(log);
            if self.settle(had).map_err(Down::Arrivals)? {
                return Err(of_welcome(Error::Stopped(why)));
            }
        }
        if self.arrivals()?.looked(log) >= number.into() {
            return Ok(());
        }
        let done = self.arrivals()?.skip(log, number);
        self.settle(done).map_err(Down::Arrivals)
    }
    /// What keeps this device from judging the welcome of this entry. Nothing when it is judged:
    /// this device may be in, or past it.
    fn unjudged(&mut self, log: &LogId, number: EntryNumber) -> Result<Option<group::Error>, Down> {
        match self.peek(log)? {
            Look::Nothing(_) => return Ok(None),
            Look::Welcome => (),
        }
        match self.come_in(log)? {
            None | Some(Arrival::In { .. }) => {
                // When it cannot start, the next round says why.
                _ = self.start(log, false);
                Ok(None)
            }
            Some(Arrival::Unjudged { number: at, why, .. }) if at == number => Ok(Some(why)),
            Some(_) => Err(Down::Arrivals(Error::NotWaiting)),
        }
    }
    /// What comes next in this log. A crash may have left the store of an arrival there: it goes
    /// on first.
    fn peek(&mut self, log: &LogId) -> Result<Look, Down> {
        if self.stores.waits(log, self.nth(log)) {
            return Ok(Look::Welcome);
        }
        let Ways { relay, follow, .. } = self.ways;
        let found = self.arrivals()?.look(relay, &follow.ledger(), log);
        self.settle(found).map_err(of_welcome)
    }

    /// What came for a channel that had no keeper.
    fn answer(&mut self, log: &LogId, asked: Asked) {
        let control = self.ways.control;
        if control.has(log) {
            // It has one since.
            return control.give(log, asked);
        }
        // Whoever asked may be gone.
        match asked {
            Asked::Decide(decision, answer) => _ = answer.send(self.decide(log, decision)),
            Asked::Rules(answer) => match self.restart(log) {
                Ok(()) => control.give(log, Asked::Rules(answer)),
                Err(why) => _ = answer.send(Err(why)),
            },
            Asked::Grant(wish, answer) => match (self.restart(log), &wish) {
                (Ok(()), _) => control.give(log, Asked::Grant(wish, answer)),
                (Err(Undone::Outside), Wish::Open(policy)) => {
                    _ = answer.send(self.open(log, policy));
                }
                (Err(why), _) => _ = answer.send(Err(why)),
            },
        }
    }
    /// The keeper of a channel where this device has a store. One that had failed goes on. One
    /// that had ended says why again.
    fn restart(&mut self, log: &LogId) -> Result<(), Undone> {
        let known = self.stores.known().map_err(Down::from)?;
        let nth = known.get(log).ok_or(Undone::Outside)?;
        let fell = self.running.remove(log).is_some_and(|keeper| keeper.join().is_err());
        let failed = fell || self.owed.get(log) == Some(&true);
        self.next.insert(log.clone(), nth + 1);
        self.start(log, failed).map_err(Undone::Stopped)
    }
    /// Make the group of this device alone, in a log that has none.
    fn open(&mut self, log: &LogId, policy: &[u8]) -> Result<(), Undone> {
        let Ways { relay, machine, follow, .. } = self.ways;
        let ledger = follow.read(relay).map_err(Down::from)?;
        let (id, p) = (identity(machine), Provider::default());
        let group = id.create(&p, log, Snapshot::last(&ledger)?, policy)?;
        let audience = audience(group.policy().policy.class);
        let mut logs = logs(relay, id.device)?.into_iter();
        if !logs.any(|one| one.log == *log && one.audience == audience) {
            return Err(group::Error::Rejected(Rejected::Class).into());
        }
        // Whoever came in by this group would be apart from those of the other one.
        let has_group = |slot: &Slot| match slot {
            Slot::Entry(entry) => entry.kind == Kind::Change,
            Slot::Emptied(_) => true,
        };
        if twice(relay, log, Number::default())?.0.iter().any(has_group) {
            return Err(Error::Exists.into());
        }
        let nth = self.nth(log);
        let place = self.stores.place(log, nth, self.stores.channel(log).join(nth.to_string()))?;
        let start = Chain::start(log).position();
        let made = Client::create(&place.root, *place.key, machine.id.clone(), start, p, group);
        drop(made.map_err(|why| why.error)?);
        self.next.insert(log.clone(), nth + 1);
        // From here on the store is there: the next round tries again when no keeper starts.
        self.start(log, false).map_err(Undone::Stopped)
    }

    fn round(&mut self) -> Result<(), Down> {
        let Ways { relay, machine, follow, control, .. } = self.ways;
        let ended = self.running.keys().filter(|log| !control.has(log));
        let ended: Vec<_> = ended.cloned().collect();
        for log in ended {
            if let Some(Err(_)) = self.running.remove(&log).map(ScopedJoinHandle::join) {
                self.owed.insert(log, true);
            }
        }
        self.start_owed();
        // What one part of the work meets does not hold the others.
        let directory = follow.read(relay);
        if let Ok(ledger) = &directory {
            control.directory(follow, false);
            if ledger.revoked(&machine.id).is_some() {
                return Err(Down::Revoked);
            }
        }
        let (last, daily) = (self.done, self.daily());
        let logs = logs(relay, &machine.id);
        let logs = logs.map_err(|why| {
            Down::Client(
                (
                    "the relay does not list its channels",
                    "le relais ne donne pas la liste de ses canaux",
                ),
                why,
            )
        });
        let mut looked = logs.and_then(|logs| self.look(logs));
        if self.done != last {
            // A crash leaves the next start one day to look at again, at most.
            looked = looked.and_then(|()| self.keep());
        }
        directory.map_err(|why| match why {
            follow::Error::Less => Down::Less(follow.ends().into()),
            why => why.into(),
        })?;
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
        let refused = |why| {
            let what = (
                "others cannot take a key package of this device",
                "les autres ne peuvent pas prendre une clé d'accueil de cet appareil",
            );
            Down::Client(what, why)
        };
        self.settle(done).map_err(refused)?;
        self.done = Some(now);
        Ok(())
    }

    /// Look for a welcome in each of these logs where no keeper is.
    fn look(&mut self, logs: Vec<Log>) -> Result<(), Down> {
        let Ways { follow, control, .. } = self.ways;
        control.listed(&logs, &self.owed);
        let mut late = BTreeMap::new();
        if follow.goes_on() {
            // No list has the directory.
            let ledger = follow.ledger();
            late.insert(ledger.log().clone(), ledger.position().number);
        }
        for one in logs {
            let has = self.running.contains_key(&one.log) || self.owed.contains_key(&one.log);
            // Nobody is let in one that is closed.
            if has || one.closed || control.stopped() {
                continue;
            }
            let (waits, mut why) = (self.stores.waits(&one.log, self.nth(&one.log)), None);
            if waits || self.arrivals()?.looked(&one.log) < one.last {
                let found = self.knock(&one.log);
                why = found.unwrap_or_else(|why| Some(why.words()));
            }
            // The relay may have dropped the welcome of an arrival that a crash cut.
            let waits = self.stores.waits(&one.log, self.nth(&one.log));
            let arrivals = self.arrivals()?;
            if waits || arrivals.refused(&one.log) {
                why.get_or_insert_with(|| REFUSED.into());
            }
            let looked = arrivals.looked(&one.log);
            control.trouble(Some(&one.log), why);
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
    fn knock(&mut self, log: &LogId) -> Result<Option<Words>, Down> {
        let control = self.ways.control;
        while !control.stopped() {
            let before = self.arrivals()?.looked(log);
            let progress = match self.peek(log)? {
                Look::Nothing(progress) => progress,
                Look::Welcome => match self.come_in(log)? {
                    // It has its keeper, or hears why not yet.
                    None | Some(Arrival::In { .. }) => {
                        return Ok(self.start(log, false).err());
                    }
                    Some(Arrival::Waits(progress)) => progress,
                    Some(Arrival::Refused { .. }) => continue,
                    Some(Arrival::Unjudged { number, why, .. }) => {
                        let n = number.get();
                        let words = Words::new(
                            format!("this device cannot judge the welcome of the entry {n}"),
                            format!("cet appareil ne peut pas juger la bienvenue de l'entrée {n}"),
                        );
                        return Ok(Some(match why {
                            group::Error::Directory(Sight::Ahead) => {
                                words.and(AHEAD.0, AHEAD.1).and(LATER.0, LATER.1)
                            }
                            _ => words,
                        }));
                    }
                },
            };
            // The next round goes on when the relay shows less than its list, or never the same
            // thing twice.
            if progress != Progress::More || self.arrivals()?.looked(log) == before {
                break;
            }
        }
        Ok(None)
    }

    /// Come in by the welcome that is next in this log. Nothing once it is done: a keeper has to
    /// start there.
    fn come_in(&mut self, log: &LogId) -> Result<Option<Arrival>, Down> {
        let Ways { relay, machine, follow, .. } = self.ways;
        // Read now, since the author of the welcome may have been revoked before it. Nobody comes
        // in by a directory that cannot be read.
        let ledger = follow.read(relay)?;
        loop {
            let nth = self.nth(log);
            let place = self.stores.place(log, nth, self.stores.waiting(log, nth))?;
            let (id, arrivals) = (identity(machine), self.arrivals()?);
            let found = arrivals.enter(relay, &id, &ledger, log, &place.root, *place.key);
            match found {
                // The one that waits there does not open, or another welcome made it: it is left.
                Err(Error::Exists | Error::Authentication | Error::StorageFormat)
                    if self.stores.waits(log, nth) =>
                {
                    self.next.insert(log.clone(), nth + 1);
                }
                Ok(Arrival::In { client, .. }) => {
                    drop(client);
                    fs::rename(place.root, self.stores.channel(log).join(nth.to_string()))?;
                    self.next.insert(log.clone(), nth + 1);
                    return Ok(None);
                }
                found => return self.settle(found).map(Some).map_err(of_welcome),
            }
        }
    }

    /// Start the keeper of this channel, with its last store. When that fails, it says why, and
    /// the next round tries again. The one before `failed`: this one rests, or wakes with news.
    fn start(&mut self, log: &LogId, failed: bool) -> Result<(), Words> {
        self.owed.insert(log.clone(), failed);
        // First: from here on, what is new is for this one.
        let bell = self.ways.control.keeper(log);
        match self.spawn(log, failed, bell) {
            Ok(keeper) => {
                self.running.insert(log.clone(), keeper);
                self.owed.remove(log);
                Ok(())
            }
            Err(why) => {
                self.ways.control.leave(log);
                Err(why)
            }
        }
    }
    fn spawn(
        &mut self,
        log: &LogId,
        failed: bool,
        bell: Arc<Bell>,
    ) -> Result<ScopedJoinHandle<'s, ()>, Words> {
        let ways = self.ways;
        if failed {
            // First, so that the last word is the one of the new keeper. What the last
            // transaction left in the store is whole.
            let why = Words::new(
                "the keeper of this channel failed, and starts again",
                "le gardien de ce canal a échoué, et redémarre",
            );
            let told = ways.desk.stands(log, Standing::Paused(why));
            told.map_err(|why| {
                Words::new(
                    format!("its owner cannot be told that its keeper failed: {why}"),
                    format!(
                        "on ne peut pas dire à son propriétaire que son gardien a échoué : {why}"
                    ),
                )
            })?;
        }
        let place = self.last_place(log).map_err(|why| {
            let why = why.words();
            Words::new("no keeper starts there: ", "aucun gardien n'y démarre : ")
                .and(&why.en, &why.fr)
        })?;
        let rest = if failed { ROUND } else { Duration::ZERO };
        let keeper = Keeper::new(ways.machine, ways.follow, place);
        let run = move || keep(ways, &bell, keeper, rest);
        let spawned = thread::Builder::new().spawn_scoped(self.scope, run);
        spawned.map_err(|why| {
            Words::new(
                format!("the system gives no thread to its keeper: {why}"),
                format!("le système ne donne pas de fil à son gardien : {why}"),
            )
        })
    }
    fn last_place(&mut self, log: &LogId) -> Result<Place, Down> {
        let (nth, channel) = (self.nth(log) - 1, self.stores.channel(log));
        // Its name may come from a rename that was never made durable.
        File::open(&channel)?.sync_all()?;
        self.stores.place(log, nth, channel.join(nth.to_string()))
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
        self.0.leave(&self.1);
        self.0.door.ring(|rung| rung.news = true);
    }
}

fn keep<T: Relay>(ways: Ways<'_, T>, bell: &Bell, mut keeper: Keeper<'_>, rest: Duration) {
    let _leaves = Leaves(ways.control, keeper.log().clone());
    let (mut next, mut late) = (Instant::now() + rest, (Number::default(), 0));
    loop {
        let left = next.saturating_duration_since(Instant::now());
        let rung = bell.wait(left.min(ASK));
        if rung.stop {
            return;
        }
        let beyond = |last| ways.control.goes_beyond(keeper.log(), last);
        let moved = rung.moved && keeper.followed().is_none_or(beyond);
        let is_due = moved || rung.news || !rung.asked.is_empty() || Instant::now() >= next;
        for (_, asked) in rung.asked {
            // Whoever asked may be gone.
            match asked {
                Asked::Decide(decision, answer) => {
                    let done = keeper.decide(ways.relay, ways.desk, decision);
                    if let Decision::Forget = decision {
                        ways.control.forget(keeper.log());
                    }
                    _ = answer.send(done);
                }
                Asked::Grant(wish, answer) => keeper.ask(wish, answer),
                Asked::Rules(answer) => _ = answer.send(keeper.rules()),
            }
        }
        // The turn finds the same error again, and tells it.
        if !is_due && !keeper.is_asked(ways.desk).unwrap_or(true) {
            continue;
        }
        let wait = match keeper.turn(ways.relay, ways.desk, Instant::now()) {
            Next::Again => Duration::ZERO,
            Next::Wait(wait) => ways.control.rest(keeper.log(), wait, keeper.followed(), &mut late),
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
    use std::sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc::TryRecvError,
    };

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
        let list: Vec<_> = public.chain(invited).chain(followed).collect();
        control.listed(&list, &BTreeMap::new());
        let names = control.names();
        let count =
            |range: std::ops::Range<usize>| range.filter(|n| names.contains_key(&log(*n))).count();
        assert_eq!([999..1000, 300..500, 200..300, 0..200].map(count), [1, 200, 55, 0]);
        assert_eq!(names.len(), WAIT_LOGS);
    }

    #[test]
    fn a_log_that_cannot_be_read_leaves_the_waits_until_the_relay_lists_it() {
        let ((control, _), none) = (control(0), BTreeMap::new());
        let bell = control.keeper(&log(1));
        let list = [1, 2, 3].map(|n| listed(n, 4, Audience::Members));
        control.listed(&list, &none);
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
        control.listed(&list, &none);
        assert!(is_rung(&bell));
        // A server that lags takes nothing back.
        assert_eq!(control.names(), at(&[(0, 0), (1, 4), (2, 5), (3, 4)]));
        control.heard(ready(&[(1, 3), (2, 4)]));
        assert!(!is_rung(&bell) && !is_rung(&control.door));
        assert_eq!(control.names(), at(&[(0, 0), (1, 4), (2, 5), (3, 4)]));
        // One that is closed, or no longer there, keeps nobody out, but for a channel that this
        // device is in.
        let trouble = |n| control.trouble(Some(&log(n)), Some(REFUSED.into()));
        (1..=4).for_each(trouble);
        let list = [list[0].clone(), Log { closed: true, ..list[1].clone() }];
        control.listed(&list, &BTreeMap::from([(log(4), true)]));
        let troubles: Vec<_> = control.troubles().into_keys().collect();
        assert_eq!(troubles, [Some(log(1)), Some(log(4))]);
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
        let ((control, _), mut late) = (control(0), (Number::default(), 0));
        control.keeper(&log(1));
        let mut rest = |last: u8| control.rest(&log(1), REREAD, Some(last.into()), &mut late);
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
        // One that goes on does not wait longer each time.
        control.heard(ready(&[(1, 6)]));
        assert_eq!([3, 4, 4, 5].map(|last| rest(last).as_secs()), [5, 5, 10, 5]);
        assert_eq!(rest(6), REREAD);
        // What stops a keeper is left alone longer each time, whatever names its log.
        for wait in [1, 2, 4, 300].map(Duration::from_secs) {
            assert_eq!(control.rest(&log(9), wait, None, &mut late), wait);
        }
        assert_eq!(control.rest(&log(9), REREAD, Some(1u8.into()), &mut late), UNHEARD);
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
        assert_eq!([deaf(DEAF / 2), deaf(DEAF * 2)], [false, true]);
    }

    #[test]
    fn whoever_asks_always_hears_something() {
        let (control, _) = control(0);
        let _bell = control.keeper(&log(1));
        control.news(&log(1));
        let left = control.decide(&log(1), Decision::Forget);
        // Its keeper ends before it took that: the door does.
        control.leave(&log(1));
        let taken = control.door.wait(Duration::ZERO);
        assert!(taken.news);
        let [(one, Asked::Decide(Decision::Forget, _))] = &taken.asked[..] else {
            panic!("another question")
        };
        assert_eq!(*one, log(1));
        assert_eq!(left.try_recv().err(), Some(TryRecvError::Empty));
        // Nobody is left to answer.
        let never = control.decide(&log(1), Decision::Forget);
        drop(Stops(&control));
        for asked in [never, control.decide(&log(1), Decision::Forget)] {
            assert_eq!(asked.try_recv().err(), Some(TryRecvError::Disconnected));
        }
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
