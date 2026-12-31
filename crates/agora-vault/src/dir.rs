//! One file in a private directory on a local Unix filesystem, with a single writer.
use crate::{Error, cut, step};
use std::{
    fs::{self, File, Metadata, OpenOptions, TryLockError},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub struct Dir {
    root: PathBuf,
    /// The only file that is ever read.
    name: &'static str,
    pub lock: File,
    /// The device and inode of the locked directory.
    place: (u64, u64),
    /// No file is there yet. One that someone puts back meanwhile keeps its place.
    pub empty: bool,
    /// Set while a change may be half done, or not durable.
    pub uncertain: bool,
}
impl Dir {
    pub fn lock(root: &Path, name: &'static str) -> Result<Self, Error> {
        let root = root.canonicalize()?;
        let lock = File::open(&root)?;
        let meta = lock.metadata()?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::Busy,
            TryLockError::Error(e) => e.into(),
        })?;
        // The file may come from a rename that was never made durable.
        durable("held", &lock, false)?;
        let place = (meta.dev(), meta.ino());
        let dir = Self { root, name, lock, place, empty: false, uncertain: false };
        dir.discard()?;
        Ok(dir)
    }
    pub fn exists(&self) -> Result<bool, Error> {
        // A link counts even when its target is missing: something was stored there.
        match self.root.join(self.name).symlink_metadata() {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    pub fn read(&self, format: &[u8], most: u64) -> Result<Vec<u8>, Error> {
        self.check()?;
        read(&self.root, self.name, format, most)
    }
    /// Refuse to go on when this open file, which ends there, is not the one in place any more.
    pub fn holds(&self, file: &File, end: u64) -> Result<(), Error> {
        let ours = file.metadata()?;
        let there = self.root.join(self.name).symlink_metadata().map_err(missing)?;
        let same = (there.dev(), there.ino(), there.len()) == (ours.dev(), ours.ino(), end);
        if same { Ok(()) } else { Err(Error::Damaged) }
    }
    /// Refuse a directory that was put in the place of the locked one, or opened to others
    /// since.
    pub fn check(&self) -> Result<(), Error> {
        let found = fs::metadata(&self.root)?;
        if (found.dev(), found.ino()) != self.place {
            return Err(Error::Replaced);
        }
        private(&found)?;
        if self.uncertain { Err(Error::Reopen) } else { Ok(()) }
    }
    fn next(&self) -> PathBuf {
        self.root.join(format!("{}.next", self.name))
    }
    /// Remove what an interrupted write left. Nothing ever reads it.
    pub fn discard(&self) -> Result<(), Error> {
        match fs::remove_file(self.next()) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
    pub fn write_next(&self, bytes: &[u8]) -> Result<File, Error> {
        self.check()?;
        self.discard()?;
        let mut file =
            OpenOptions::new().create_new(true).write(true).mode(0o600).open(self.next())?;
        cut("created");
        let written = step("written", || file.write_all(bytes))
            .and_then(|()| durable("synced", &file, false));
        if let Err(e) = written {
            // Its room goes back to the disk. The first error is the one to tell.
            _ = self.discard();
            return Err(e.into());
        }
        Ok(file)
    }
    /// Whether the new file still waits. A rename can be done, and answer an error.
    pub fn waits(&self) -> bool {
        self.next().symlink_metadata().is_ok()
    }
    /// Put the waiting file in place.
    pub fn swap(&mut self) -> Result<(), Error> {
        // The keyring may have taken its time since the file was written.
        self.check()?;
        if self.empty && self.exists()? {
            return Err(Error::Exists);
        }
        let renamed = step("renamed", || fs::rename(self.next(), self.root.join(self.name)));
        if let Err(e) = renamed {
            self.uncertain = !self.waits();
            return Err(if self.uncertain { Error::Reopen } else { e.into() });
        }
        self.empty = false;
        self.uncertain = durable("placed", &self.lock, false).is_err();
        if self.uncertain { Err(Error::Reopen) } else { Ok(()) }
    }
}
/// A process that the host is starting holds a copy of the descriptor for a moment.
/// Closing ours would leave the lock there.
impl Drop for Dir {
    fn drop(&mut self) {
        // Nobody is left to tell. A lock that stays shows at the next opening.
        _ = self.lock.unlock();
    }
}
/// Nothing else makes something durable: a change inside a file, or all there is to it.
pub fn durable(name: &str, file: &File, change: bool) -> std::io::Result<()> {
    step(name, || if change { file.sync_data() } else { file.sync_all() })
}
fn private(meta: &Metadata) -> Result<(), Error> {
    if meta.mode() & 0o077 == 0 { Ok(()) } else { Err(Error::OpenToOthers) }
}
fn missing(e: std::io::Error) -> Error {
    if e.kind() == ErrorKind::NotFound { Error::Missing } else { e.into() }
}
/// This file of a directory, which starts with `format`, of no more than `most` bytes.
pub fn read(root: &Path, name: &str, format: &[u8], most: u64) -> Result<Vec<u8>, Error> {
    private(&fs::metadata(root)?)?;
    let path = root.join(name);
    let meta = path.symlink_metadata().map_err(missing)?;
    // Neither a link, which leaves the directory, nor a pipe, which waits for ever.
    if !meta.is_file() {
        return Err(Error::Format);
    }
    private(&meta)?;
    let mut bytes = Vec::new();
    let mut file = File::open(path)?.take(format.len() as u64);
    file.read_to_end(&mut bytes)?;
    // Another file takes no memory.
    if bytes != format {
        return Err(Error::Format);
    }
    file.set_limit(most + 1 - format.len() as u64);
    file.read_to_end(&mut bytes)?;
    if bytes.len() as u64 > most { Err(Error::Format) } else { Ok(bytes) }
}
