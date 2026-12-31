//! The directory of the organisation, followed on disk. Every keeper reads it before it
//! writes, and they share what one of them read. See `docs/daemon.md`.

use agora_awslc::AwsLc;
use agora_client::{Transport, twice};
use agora_contract::{
    frame::Point,
    ids::{Digest, LogId},
    relay::{Entry, Progress, Slot},
};
use agora_core::directory::{self, Ledger, Sight};
use std::{
    fmt,
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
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

/// One file for each reading that brought something, named by its first number. A directory that
/// the owner put in the place of another one starts a new series: the last one serves.
pub struct Follow {
    root: PathBuf,
    /// Held for as long as this value lives, and synced after each new name.
    lock: File,
    held: Mutex<Held>,
}
struct Held {
    ledger: Arc<Ledger>,
    series: u64,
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
        Ok(Self { root, lock, held: Mutex::new(Held { ledger: Arc::new(ledger), series }) })
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        // It is replaced whole, or not at all.
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// As far as it was read.
    pub fn ledger(&self) -> Arc<Ledger> {
        self.held().ledger.clone()
    }

    /// Read it to its end. What the relay gives counts once it gave it twice alike, and once
    /// it is on the disk.
    pub fn read(&self, t: &impl Transport) -> Result<Arc<Ledger>, Error> {
        loop {
            let from = self.ledger();
            let (entries, progress) = more(t, &from)?;
            let ledger = if entries.is_empty() { from } else { self.add(&from, &entries)? };
            if progress == Progress::CaughtUp {
                return Ok(ledger);
            }
        }
    }

    /// The owner approved this point. When the directory held here does not go by it, read it
    /// again from its first line, and hold the one that does. An error changes nothing.
    pub fn change(&self, t: &impl Transport, to: Point) -> Result<Arc<Ledger>, Error> {
        let held = self.read(t)?;
        if held.sight(to) == Sight::There {
            return Ok(held);
        }
        let mut ledger = Ledger::new(*held.organisation(), held.log().clone());
        let mut all = vec![];
        loop {
            let (entries, progress) = more(t, &ledger)?;
            take(&mut ledger, &entries)?;
            all.extend(entries);
            if progress == Progress::CaughtUp {
                break;
            }
        }
        if ledger.sight(to) != Sight::There {
            return Err(Error::Less);
        }
        let mut held = self.held();
        let series = held.series + 1;
        self.keep(series, 1, &all)?;
        *held = Held { ledger: Arc::new(ledger), series };
        Ok(held.ledger.clone())
    }

    /// Another keeper may have read further meanwhile, or the owner have changed it: then what
    /// is held holds.
    fn add(&self, from: &Arc<Ledger>, entries: &[Entry]) -> Result<Arc<Ledger>, Error> {
        let mut held = self.held();
        if held.ledger.position() == from.position() {
            let mut ledger = Ledger::clone(from);
            take(&mut ledger, entries)?;
            self.keep(held.series, from.position().number.get() + 1, entries)?;
            held.ledger = Arc::new(ledger);
        }
        Ok(held.ledger.clone())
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

/// What the relay gives twice alike after this ledger. Nothing only at the end.
fn more(t: &impl Transport, ledger: &Ledger) -> Result<(Vec<Entry>, Progress), Error> {
    for _ in 0..UNSTEADY {
        let (slots, progress) = twice(t, ledger.log(), ledger.position().number)?;
        if slots.is_empty() && progress != Progress::CaughtUp {
            // It shows less than before, or not twice the same.
            continue;
        }
        let entries = slots.into_iter().map(|slot| match slot {
            Slot::Entry(entry) => Ok(entry),
            Slot::Emptied(_) => Err(Error::Less),
        });
        return Ok((entries.collect::<Result<_, _>>()?, progress));
    }
    Err(Error::Less)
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
