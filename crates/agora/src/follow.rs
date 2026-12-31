//! The directory of the organisation, followed on disk. Every keeper reads it before it
//! writes, and they share what one of them read. See `docs/daemon.md`.

use agora_awslc::AwsLc;
use agora_client::{Transport, twice};
use agora_contract::{
    frame::Point,
    ids::{Digest, LogId, Number},
    relay::{Entry, Progress, Slot},
};
use agora_core::directory::{self, Ledger, Sight};
use std::{
    fmt,
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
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
    /// The relay shows less than this device has read, never twice the same, or an entry
    /// without its content. Nothing of that is taken.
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
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Relay(why) => write!(f, "the relay does not give the directory: {why:?}"),
            Self::Less => f.write_str("the relay shows less of the directory than before"),
            Self::Store(why) => write!(f, "the directory cannot be kept: {why}"),
            Self::Damaged => f.write_str("the folder of the directory is damaged"),
        }
    }
}
impl std::error::Error for Error {}

/// A folder closed to other accounts.
pub(crate) fn folder(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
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
    /// The owner has decided that the log ends there.
    pub fn set(&self, last: Number) {
        *self.number() = last;
    }
}

/// One file for each reading that brought something, named by its first number. A directory that
/// the owner put in the place of another one starts a new series: the last one serves.
pub struct Follow {
    root: PathBuf,
    /// Held for as long as this value lives, and synced after each new name.
    lock: File,
    /// What every keeper goes by. It is replaced whole.
    held: Mutex<Arc<Ledger>>,
    /// It is read to its end once it went as far as that.
    told: Arc<Told>,
    /// One at a time asks the relay, for all those who wait meanwhile.
    reading: Mutex<Reading>,
    /// How many readings have begun.
    begun: AtomicU64,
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
    pub fn open(root: &Path, organisation: Digest, log: LogId) -> Result<Self, Error> {
        let root = root.join(log.as_str());
        folder(&root)?;
        let lock = File::open(&root)?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => io::Error::from(ErrorKind::WouldBlock),
            TryLockError::Error(e) => e,
        })?;
        // A name may come from a rename that was never made durable.
        lock.sync_all()?;
        let mut names = vec![];
        for file in fs::read_dir(&root)? {
            let name = file?.file_name().into_string().map_err(|_| Error::Damaged)?;
            if name != NEXT {
                let (series, first) = name.split_once('-').ok_or(Error::Damaged)?;
                let number = |text: &str| text.parse::<u64>().map_err(|_| Error::Damaged);
                names.push((number(series)?, number(first)?, name));
            }
        }
        names.sort();
        let series = names.last().map_or(0, |(series, ..)| *series);
        let mut ledger = Ledger::new(organisation, log);
        for (_, _, name) in names.iter().filter(|(one, ..)| *one == series) {
            let bytes = fs::read(root.join(name))?;
            let entries: Vec<Entry> = serde_json::from_slice(&bytes).map_err(|_| Error::Damaged)?;
            take(&mut ledger, &entries)?;
        }
        let told = Arc::new(Told::default());
        told.hear(ledger.position().number);
        let reading = Mutex::new(Reading { series, ..Reading::default() });
        let (held, begun) = (Mutex::new(Arc::new(ledger)), AtomicU64::default());
        Ok(Self { root, lock, held, told, reading, begun })
    }

    fn held(&self) -> MutexGuard<'_, Arc<Ledger>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// As far as it was read.
    pub fn ledger(&self) -> Arc<Ledger> {
        self.held().clone()
    }

    /// What the relay says of its end. Whoever hears of it elsewhere says it here, and only
    /// here: the next reading goes that far, or fails.
    pub fn told(&self) -> Arc<Told> {
        self.told.clone()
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
        let read = read_on(t, self.ledger(), &self.told, |ledger, entries| {
            let last = ledger.position().number.get();
            self.keep(reading.series, last + 1 - entries.len() as u64, entries)?;
            *self.held() = ledger.clone();
            Ok(())
        });
        reading.ended = match &read {
            Ok(_) => Ended::Well,
            Err(Error::Relay(agora_client::Error::Transport)) => Ended::Away,
            Err(Error::Less) => Ended::Less,
            Err(_) => Ended::Otherwise,
        };
        read
    }

    /// The owner approved this point. When the directory held here does not go by it, or when
    /// the relay shows less than that, read it again from its first line, and hold the one that
    /// goes by it. An error changes nothing.
    pub fn change(&self, t: &impl Transport, to: Point) -> Result<Arc<Ledger>, Error> {
        let mut reading = self.reading();
        match self.go_on(t, &mut reading) {
            Ok(held) if held.sight(to) == Sight::There => return Ok(held),
            Ok(_) | Err(Error::Less) => (),
            Err(why) => return Err(why),
        }
        let held = self.ledger();
        let new = Arc::new(Ledger::new(*held.organisation(), held.log().clone()));
        // What was said of the other one does not count here.
        let (told, mut all) = (Told::default(), vec![]);
        let new = read_on(t, new, &told, |_, entries| {
            all.extend_from_slice(entries);
            Ok(())
        })?;
        if new.sight(to) != Sight::There {
            return Err(Error::Less);
        }
        self.keep(reading.series + 1, 1, &all)?;
        reading.series += 1;
        reading.ended = Ended::Well;
        self.told.set(told.last());
        *self.held() = new.clone();
        Ok(new)
    }

    fn keep(&self, series: u64, first: u64, entries: &[Entry]) -> io::Result<()> {
        let next = self.root.join(NEXT);
        let mut file =
            OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&next)?;
        file.write_all(&serde_json::to_vec(entries)?)?;
        file.sync_all()?;
        fs::rename(next, self.root.join(format!("{series}-{first}")))?;
        self.lock.sync_all()
    }
}
/// A program that this one is starting holds a copy of the descriptor for a moment.
impl Drop for Follow {
    fn drop(&mut self) {
        // Nobody is left to tell. A lock that stays shows at the next opening.
        _ = self.lock.unlock();
    }
}

/// Go on from this ledger, to the end of all that the relay ever spoke of. `kept` is given each
/// page once it was taken, and the ledger after it.
fn read_on(
    t: &impl Transport,
    mut ledger: Arc<Ledger>,
    told: &Told,
    mut kept: impl FnMut(&Arc<Ledger>, &[Entry]) -> Result<(), Error>,
) -> Result<Arc<Ledger>, Error> {
    let mut misses = 0;
    loop {
        let (slots, progress, last) = twice(t, ledger.log(), ledger.position().number)?;
        told.hear(last);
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

    /// Every keeper asks when the directory has a new line.
    #[test]
    fn one_reading_serves_for_all_who_asked_before_it() {
        let (dir, t) = (tempfile::tempdir().unwrap(), Empty::default());
        let log = LogId::try_from("0".repeat(32)).unwrap();
        let follow = Follow::open(dir.path(), [0; 48].into(), log).unwrap();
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
