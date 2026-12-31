//! The directory of the organisation, followed on disk. Every keeper reads it before it
//! writes, and they share what one of them read. See `docs/daemon.md`.

use crate::{keeper::Two, room::Words};
use agora_awslc::AwsLc;
use agora_client::{Transport, twice};
use agora_contract::{
    frame::Point,
    ids::{Digest, EntryNumber, LogId, Number, Payload},
    relay::{Code, Entry, Position, Progress, Slot},
};
use agora_core::directory::{self, Ledger, Sight};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
};

/// What was written before its name was given. Nothing reads it.
const NEXT: &str = "next";
/// How many times in a row the relay may say two different things.
const UNSTEADY: usize = 3;

#[derive(Debug)]
pub enum Error {
    /// The relay, or the way to it.
    Relay(agora_client::Error),
    /// The relay shows less than this device has read, here or in the directory of before a
    /// restore, never twice the same, or an entry without its content. The owner compares.
    Less,
    Store(io::Error),
    /// The folder does not hold a directory from its first line on.
    Damaged,
}
impl From<agora_client::Error> for Error {
    fn from(e: agora_client::Error) -> Self {
        Self::Relay(e)
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Store(e)
    }
}
impl Error {
    pub fn words(&self) -> Words {
        match self {
            Self::Relay(why) => {
                let (en, fr) = words(why);
                Words::new(
                    format!("the relay does not give the directory: {en}"),
                    format!("le relais ne donne pas l'annuaire : {fr}"),
                )
            }
            Self::Less => Words::new(
                "the relay shows less of the directory than before",
                "le relais montre moins de l'annuaire qu'avant",
            ),
            Self::Store(why) => Words::new(
                format!("the directory cannot be kept: {why}"),
                format!("l'annuaire ne peut pas être gardé : {why}"),
            ),
            Self::Damaged => Words::new(
                "the folder of the directory is damaged",
                "le dossier de l'annuaire est abîmé",
            ),
        }
    }
}
/// In English, for a terminal.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.words().en)
    }
}
impl std::error::Error for Error {}
/// Never what the relay writes: a person reads these ones before they decide.
fn words(why: &agora_client::Error) -> Two {
    use agora_client::Error;
    match why {
        Error::Transport => ("it does not answer", "il ne répond pas"),
        Error::Refused(refusal) => match refusal.error_code {
            Code::UnknownLog => ("it has none for this account", "il n'en a pas pour ce compte"),
            Code::TokenRefused | Code::UnknownDevice => {
                ("it does not know this device", "il ne connaît pas cet appareil")
            }
            Code::Draining | Code::RateExceeded => {
                ("it asks to come back later", "il demande de revenir plus tard")
            }
            _ => ("it refuses", "il refuse"),
        },
        _ => ("its answer makes no sense", "sa réponse n'a pas de sens"),
    }
}

/// A folder closed to other accounts. One that is not may hold what someone else put there.
pub(crate) fn folder(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    if fs::metadata(path)?.mode() & 0o077 == 0 {
        return Ok(());
    }
    Err(io::Error::new(ErrorKind::PermissionDenied, "a folder is open to other accounts"))
}

/// The highest number that the relay gave for a log, in a page, in a wait or in its list. One that
/// comes from a server that lags is lower, and changes nothing.
#[derive(Debug, Default)]
pub struct Told(Mutex<Number>);
impl Told {
    fn number(&self) -> MutexGuard<'_, Number> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn last(&self) -> Number {
        *self.number()
    }
    /// Whether that is news.
    pub fn hear(&self, last: Number) -> bool {
        let mut told = self.number();
        let is_news = last > *told;
        *told = last.max(*told);
        is_news
    }
    /// Whatever it was, as when the owner decides that the log ends there.
    pub fn set(&self, last: Number) {
        *self.number() = last;
    }
}

/// Where this device and the relay are when the relay shows `Less`. The owner compares both with
/// the holder of the key of the organisation, and says which one is right.
#[derive(Debug)]
pub struct Ends {
    held: Position,
    /// The last line in the pages of the relay, and the log up to there as this device read it.
    shown: (Number, Option<Digest>),
    /// The last line that the relay spoke of.
    told: Number,
}
impl Ends {
    pub fn words(&self) -> Words {
        let (Position { number, digest }, (shown, there)) = (self.held, self.shown);
        let n = number.get();
        let why = Words::new(
            format!("This device read line {n}, {digest}. The relay "),
            format!("Cet appareil a lu la ligne {n}, {digest}. Le relais "),
        );
        match there {
            _ if self.told > number && shown >= number => {
                let n = self.told.get();
                why.and(
                    &format!("spoke of line {n}, and does not show it"),
                    &format!("a parlé de la ligne {n}, et ne la montre pas"),
                )
            }
            Some(digest) if shown < number => {
                let n = shown.get();
                why.and(
                    &format!("ends at line {n}, {digest}"),
                    &format!("s'arrête à la ligne {n}, {digest}"),
                )
            }
            None => why.and("shows none", "n'en montre aucune"),
            _ => why.and(
                "was restored, and lacks a line that counted before",
                "a été restauré, et il lui manque une ligne qui comptait avant",
            ),
        }
    }
}

/// One reading that brought something, in a file named by its series and its first number. A
/// directory that the owner put in the place of another one starts a new series: the last one
/// serves.
#[derive(Serialize, Deserialize)]
struct Kept {
    /// Where the owner said that this series is the right one. Its first file has it.
    approved: Option<Point>,
    entries: Vec<Entry>,
    /// The log up to there. A byte that a disk changed would only make a line count for nothing.
    at: Position,
}

pub struct Follow {
    root: PathBuf,
    /// Held for as long as this value lives, and synced after each new name.
    lock: File,
    /// The lines that counted in the directories of before a restore. The next one has them all,
    /// unless its owner chose it.
    before: Vec<Vec<Payload>>,
    /// What every keeper goes by. It is replaced whole.
    held: Mutex<Held>,
    /// It is read to its end once it went as far as that.
    told: Arc<Told>,
    /// One at a time asks the relay, for all those who wait meanwhile.
    reading: Mutex<Reading>,
    /// How many readings have begun.
    begun: AtomicU64,
    /// Where the log ended in the last page.
    shown: Told,
}
struct Held {
    ledger: Arc<Ledger>,
    /// Up to there, its owner said that this is the right one.
    approved: Option<Point>,
}
#[derive(Default)]
struct Reading {
    series: u64,
    /// The last one that ended, by its place among those that have begun.
    last: u64,
    ended: Ended,
}
/// How a reading ended, for those who waited for it.
#[derive(Clone, Copy, Default)]
enum Ended {
    #[default]
    Well,
    Away,
    Less,
    /// Each of them finds it again.
    Otherwise,
}
impl Follow {
    /// Both come from the owner: the fingerprint of the key of the organisation, and the log
    /// of its directory. Another log starts from nothing, in a folder of its own.
    pub fn open(folders: &Path, organisation: Digest, log: LogId) -> Result<Self, Error> {
        let root = folders.join(log.as_str());
        folder(&root)?;
        let lock = File::open(&root)?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => io::Error::from(ErrorKind::WouldBlock),
            TryLockError::Error(e) => e,
        })?;
        // A name may come from a rename that was never made durable.
        lock.sync_all()?;
        let (series, held) = load(&root, organisation, &log)?;
        let mut before = vec![];
        for other in fs::read_dir(folders)? {
            let name = other?.file_name().into_string().ok();
            let other = name.and_then(|name| LogId::try_from(name).ok());
            if let Some(other) = other.filter(|other| series == 0 && *other != log) {
                let (_, held) = load(&folders.join(other.as_str()), organisation, &other)?;
                before.push(held.ledger.earlier().to_vec());
            }
        }
        let (told, shown) = (Arc::new(Told::default()), Told::default());
        told.set(held.ledger.position().number);
        let reading = Mutex::new(Reading { series, ..Reading::default() });
        let (held, begun) = (Mutex::new(held), AtomicU64::default());
        Ok(Self { root, lock, before, held, told, reading, begun, shown })
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// As far as it was read.
    pub fn ledger(&self) -> Arc<Ledger> {
        self.held().ledger.clone()
    }

    /// Whether the directory that the owner approved has something else at this point. Whatever
    /// went by it went by a false one, for good.
    pub fn denies(&self, point: Point) -> bool {
        let held = self.held();
        held.approved.is_some_and(|approved| point.number <= approved.number)
            && matches!(held.ledger.sight(point), Sight::Another { .. })
    }

    /// What the relay says of its end. Whoever hears of it elsewhere says it here, and only
    /// here: the next reading goes that far, or fails.
    pub fn told(&self) -> Arc<Told> {
        self.told.clone()
    }

    /// Whether the relay spoke of a line that nobody has read yet.
    pub fn goes_on(&self) -> bool {
        self.told.last() > self.ledger().position().number
    }

    /// Where both are, once a reading ended with `Less`.
    pub fn ends(&self) -> Ends {
        let (ledger, shown) = (self.ledger(), self.shown.last());
        let held = ledger.position();
        let there = EntryNumber::try_from(shown.get()).ok().and_then(|number| {
            match ledger.sight(Point { number, digest: held.digest }) {
                Sight::There => Some(held.digest),
                Sight::Another { mine } => Some(mine),
                Sight::Ahead => None,
            }
        });
        Ends { held, shown: (shown, there), told: self.told.last() }
    }

    /// Whether the directory that the owner approved lacks this point, where the one before was
    /// when its owner let an entry pass. What is read since goes on from the approved one.
    pub fn disowns(&self, point: Point) -> bool {
        let held = self.held();
        held.approved.is_some() && held.ledger.sight(point) != Sight::There
    }

    /// Read it to its end. What the relay gives counts once it gave it twice alike, and once
    /// it is on the disk. One reading serves for all those who asked before it began.
    pub fn read(&self, t: &impl Transport) -> Result<Arc<Ledger>, Error> {
        self.read_since(t, self.begun.load(SeqCst))
    }
    /// The same for someone who asked when that many readings had begun.
    fn read_since(&self, t: &impl Transport, asked: u64) -> Result<Arc<Ledger>, Error> {
        let mut reading = self.reading();
        if reading.last > asked {
            match reading.ended {
                Ended::Well => return Ok(self.ledger()),
                Ended::Away => return Err(agora_client::Error::Transport.into()),
                Ended::Less => return Err(Error::Less),
                Ended::Otherwise => (),
            }
        }
        self.go_on(t, &mut reading)
    }
    fn reading(&self) -> MutexGuard<'_, Reading> {
        self.reading.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn go_on(&self, t: &impl Transport, reading: &mut Reading) -> Result<Arc<Ledger>, Error> {
        reading.last = self.begun.fetch_add(1, SeqCst) + 1;
        // Until it is over.
        reading.ended = Ended::Otherwise;
        let mut read = self.read_on(t, self.ledger(), &self.told, |ledger, entries| {
            self.keep(reading.series, None, entries.to_vec(), ledger.position())?;
            self.held().ledger = ledger.clone();
            Ok(())
        });
        let has_all =
            |ledger: &Ledger| self.before.iter().all(|before| ledger.earlier().starts_with(before));
        if reading.series == 0 && read.as_ref().is_ok_and(|ledger| !has_all(ledger)) {
            read = Err(Error::Less);
        }
        reading.ended = match &read {
            Ok(_) => Ended::Well,
            Err(Error::Relay(agora_client::Error::Transport)) => Ended::Away,
            Err(Error::Less) => Ended::Less,
            Err(_) => Ended::Otherwise,
        };
        read
    }

    /// The owner approved this point. Read the directory again from its first line, and hold the
    /// one that goes by it. An error changes nothing.
    pub fn change(&self, t: &impl Transport, to: Point) -> Result<Arc<Ledger>, Error> {
        let mut reading = self.reading();
        reading.last = self.begun.fetch_add(1, SeqCst) + 1;
        // Until it is over.
        reading.ended = Ended::Otherwise;
        let held = self.ledger();
        let new = Arc::new(Ledger::new(*held.organisation(), held.log().clone()));
        // What was said of the other one does not count here.
        let (told, mut all) = (Told::default(), vec![]);
        let new = self.read_on(t, new, &told, |_, entries| {
            all.extend_from_slice(entries);
            Ok(())
        })?;
        if new.sight(to) != Sight::There {
            return Err(Error::Less);
        }
        self.keep(reading.series + 1, Some(to), all, new.position())?;
        reading.series += 1;
        reading.ended = Ended::Well;
        self.told.set(told.last());
        *self.held() = Held { ledger: new.clone(), approved: Some(to) };
        Ok(new)
    }

    /// Go on from this ledger, to the end of all that the relay ever spoke of. `kept` is given
    /// each page once it was taken, and the ledger after it.
    fn read_on(
        &self,
        t: &impl Transport,
        mut ledger: Arc<Ledger>,
        told: &Told,
        mut kept: impl FnMut(&Arc<Ledger>, &[Entry]) -> Result<(), Error>,
    ) -> Result<Arc<Ledger>, Error> {
        let mut misses = 0;
        loop {
            let (slots, progress, last) = twice(t, ledger.log(), ledger.position().number)?;
            told.hear(last);
            self.shown.set(last);
            let entries = slots.into_iter().map(|slot| match slot {
                Slot::Entry(entry) => Ok(entry),
                Slot::Emptied(_) => Err(Error::Less),
            });
            let entries: Vec<_> = entries.collect::<Result<_, _>>()?;
            if entries.is_empty() {
                misses += 1;
            } else {
                misses = 0;
                take(Arc::make_mut(&mut ledger), &entries)?;
                kept(&ledger, &entries)?;
            }
            if progress == Progress::CaughtUp && ledger.position().number >= told.last() {
                return Ok(ledger);
            }
            // It shows less than it did, or not twice the same.
            if misses == UNSTEADY {
                return Err(Error::Less);
            }
        }
    }

    /// An error changes nothing, for the next start either.
    fn keep(
        &self,
        series: u64,
        approved: Option<Point>,
        entries: Vec<Entry>,
        at: Position,
    ) -> io::Result<()> {
        let (here, locked) = (fs::metadata(&self.root)?, self.lock.metadata()?);
        if (here.dev(), here.ino()) != (locked.dev(), locked.ino()) {
            // The lock holds nobody back from this one.
            return Err(io::Error::other("another folder took the place of this one"));
        }
        let (next, first) = (self.root.join(NEXT), at.number.get() + 1 - entries.len() as u64);
        let mut file =
            OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&next)?;
        file.write_all(&serde_json::to_vec(&Kept { approved, entries, at })?)?;
        file.sync_all()?;
        let name = self.root.join(format!("{series}-{first}"));
        fs::rename(next, &name)?;
        self.lock.sync_all().or_else(|why| fs::remove_file(name).and(Err(why)))
    }
}
/// A program that this one is starting holds a copy of the descriptor for a moment.
impl Drop for Follow {
    fn drop(&mut self) {
        // Nobody is left to tell. A lock that stays shows at the next opening.
        _ = self.lock.unlock();
    }
}

/// The last series of a folder.
fn load(root: &Path, organisation: Digest, log: &LogId) -> Result<(u64, Held), Error> {
    let mut names = vec![];
    for file in fs::read_dir(root)? {
        // Whatever else is there is none of its business.
        let name = file?.file_name().into_string().ok();
        let number = |text: &str| text.parse::<u64>().ok();
        let numbers = name.as_deref().and_then(|name| name.split_once('-'));
        let numbers = numbers.and_then(|(series, first)| Some((number(series)?, number(first)?)));
        names.extend(numbers.zip(name));
    }
    names.sort();
    let series = names.last().map_or(0, |((series, _), _)| *series);
    let (mut ledger, mut approved) = (Ledger::new(organisation, log.clone()), None);
    for (_, name) in names.iter().filter(|((one, _), _)| *one == series) {
        let kept: Result<Kept, _> = serde_json::from_slice(&fs::read(root.join(name))?);
        let Kept { approved: point, entries, at } = kept.map_err(|_| Error::Damaged)?;
        take(&mut ledger, &entries)?;
        if ledger.position() != at || point.is_some_and(|one| ledger.sight(one) != Sight::There) {
            return Err(Error::Damaged);
        }
        approved = approved.or(point);
    }
    Ok((series, Held { ledger: Arc::new(ledger), approved }))
}

/// A line that counts for nothing takes its number all the same, and changes nothing.
fn take(ledger: &mut Ledger, entries: &[Entry]) -> Result<(), Error> {
    for entry in entries {
        match ledger.read(entry, &AwsLc) {
            Ok(_) | Err(directory::Error::Line(_) | directory::Error::Position) => (),
            Err(
                directory::Error::Hole
                | directory::Error::Signing(_)
                | directory::Error::Signers
                | directory::Error::Drawn(_),
            ) => return Err(Error::Damaged),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A relay whose directory is empty.
    #[derive(Default)]
    struct Empty {
        away: Cell<bool>,
        asked: Cell<usize>,
    }
    impl Transport for Empty {
        fn request(
            &self,
            _: &str,
            _: &str,
            _: Option<&[u8]>,
        ) -> Result<(u16, Vec<u8>), agora_client::Error> {
            self.asked.set(self.asked.get() + 1);
            if self.away.get() {
                return Err(agora_client::Error::Transport);
            }
            Ok((200, br#"{"entries":[],"last":0}"#.to_vec()))
        }
    }

    fn open(dir: &tempfile::TempDir) -> Follow {
        let log = LogId::try_from("0".repeat(32)).unwrap();
        Follow::open(dir.path(), [0; 48].into(), log).unwrap()
    }

    /// A descriptor that only names the folder cannot sync it, as on a disk that fails.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_may_not_be_durable_is_taken_back() {
        const PATH: i32 = 0o10_000_000;
        let dir = tempfile::tempdir().unwrap();
        let mut follow = open(&dir);
        let at = follow.ledger().position();
        follow.lock = OpenOptions::new().read(true).custom_flags(PATH).open(&follow.root).unwrap();
        assert!(follow.keep(1, None, vec![], at).is_err());
        assert_eq!(fs::read_dir(&follow.root).unwrap().count(), 0);
    }

    /// Every keeper asks when the directory has a new line.
    #[test]
    fn one_reading_serves_for_all_who_asked_before_it() {
        let (dir, t) = (tempfile::tempdir().unwrap(), Empty::default());
        let follow = open(&dir);
        // A page is asked for twice. One that finds nobody there asks again.
        for (away, requests) in [(false, 2), (false, 4), (true, 5), (false, 7)] {
            t.away.set(away);
            let asked = follow.begun.load(SeqCst);
            for _ in 0..3 {
                let read = follow.read_since(&t, asked);
                let is_away = matches!(read, Err(Error::Relay(agora_client::Error::Transport)));
                assert_eq!((is_away, t.asked.get()), (away, requests));
            }
        }
        // So does one that shows less than was announced.
        follow.told().hear(1u8.into());
        let asked = follow.begun.load(SeqCst);
        for _ in 0..3 {
            assert!(matches!(follow.read_since(&t, asked), Err(Error::Less)));
            assert_eq!(t.asked.get(), 7 + 2 * UNSTEADY);
        }
    }
}
