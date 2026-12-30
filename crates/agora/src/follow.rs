//! The directory of the organisation, followed on disk. Every keeper reads it before it
//! writes, and they share what one of them read. See `docs/daemon.md`.

use agora_awslc::AwsLc;
use agora_client::{Transport, twice};
use agora_contract::{
    ids::{Digest, LogId},
    relay::{Entry, Progress, Slot},
};
use agora_core::directory::{self, Ledger};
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

/// One file for each reading that brought something, named by its first number.
pub struct Follow {
    root: PathBuf,
    /// Held for as long as this value lives, and synced after each new name.
    lock: File,
    ledger: Mutex<Arc<Ledger>>,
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
                names.push(name);
            }
        }
        names.sort();
        let mut ledger = Ledger::new(organisation, log);
        for name in names {
            let bytes = fs::read(root.join(name))?;
            let entries: Vec<Entry> = serde_json::from_slice(&bytes).map_err(|_| Error::Damaged)?;
            take(&mut ledger, &entries)?;
        }
        Ok(Self { root, lock, ledger: Mutex::new(Arc::new(ledger)) })
    }

    fn held(&self) -> MutexGuard<'_, Arc<Ledger>> {
        // It is replaced whole, or not at all.
        self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// As far as it was read.
    pub fn ledger(&self) -> Arc<Ledger> {
        self.held().clone()
    }

    /// Read it to its end. What the relay gives counts once it gave it twice alike, and once
    /// it is on the disk.
    pub fn read(&self, t: &impl Transport) -> Result<Arc<Ledger>, Error> {
        let mut unsteady = 0;
        while unsteady < UNSTEADY {
            let from = self.ledger();
            let (slots, progress) = twice(t, from.log(), from.position().number)?;
            if slots.is_empty() {
                if progress == Progress::CaughtUp {
                    return Ok(from);
                }
                // It shows less than before, or not twice the same.
                unsteady += 1;
                continue;
            }
            let entries = slots.into_iter().map(|slot| match slot {
                Slot::Entry(entry) => Ok(entry),
                Slot::Emptied(_) => Err(Error::Less),
            });
            let ledger = self.add(&from, &entries.collect::<Result<Vec<_>, _>>()?)?;
            unsteady = 0;
            if progress == Progress::CaughtUp {
                return Ok(ledger);
            }
        }
        Err(Error::Less)
    }

    /// Another keeper may have read further meanwhile: then its reading holds.
    fn add(&self, from: &Arc<Ledger>, entries: &[Entry]) -> Result<Arc<Ledger>, Error> {
        let mut held = self.held();
        if held.position() == from.position() {
            let mut ledger = Ledger::clone(from);
            take(&mut ledger, entries)?;
            self.keep(from.position().number.get() + 1, entries)?;
            *held = Arc::new(ledger);
        }
        Ok(held.clone())
    }

    fn keep(&self, first: u64, entries: &[Entry]) -> io::Result<()> {
        let next = self.root.join(NEXT);
        let mut file =
            OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&next)?;
        file.write_all(&serde_json::to_vec(entries)?)?;
        file.sync_all()?;
        fs::rename(next, self.root.join(format!("{first:016}")))?;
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
