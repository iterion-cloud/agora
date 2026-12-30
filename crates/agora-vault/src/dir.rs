//! One file in a private directory on a local Unix filesystem, with a single writer.
use crate::{Error, cut, seal::MAX};
use std::{
    fs::{self, File, Metadata, OpenOptions, TryLockError},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub struct Dir {
    root: PathBuf,
    pub lock: File,
    /// The device and inode of the locked directory.
    place: (u64, u64),
    /// No vault is there yet. One that someone puts back meanwhile keeps its place.
    pub empty: bool,
    uncertain: bool,
}
impl Dir {
    pub fn lock(root: &Path) -> Result<Self, Error> {
        let root = root.canonicalize()?;
        let lock = File::open(&root)?;
        let meta = lock.metadata()?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::Busy,
            TryLockError::Error(e) => e.into(),
        })?;
        // The file may come from a rename that was never made durable.
        lock.sync_all()?;
        let place = (meta.dev(), meta.ino());
        let dir = Self { root, lock, place, empty: false, uncertain: false };
        dir.discard()?;
        Ok(dir)
    }
    pub fn exists(&self) -> Result<bool, Error> {
        // A link counts even when its target is missing: something was stored there.
        match self.root.join("vault").symlink_metadata() {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    pub fn read(&self) -> Result<Vec<u8>, Error> {
        self.check()?;
        read(&self.root)
    }
    /// Refuse a directory that was put in the place of the locked one, or opened to others
    /// since.
    fn check(&self) -> Result<(), Error> {
        let found = fs::metadata(&self.root)?;
        if (found.dev(), found.ino()) != self.place {
            return Err(Error::Replaced);
        }
        private(&found)?;
        if self.uncertain { Err(Error::Reopen) } else { Ok(()) }
    }
    fn next(&self) -> PathBuf {
        self.root.join("vault.next")
    }
    /// Remove what an interrupted write left. Nothing ever reads it.
    fn discard(&self) -> Result<(), Error> {
        match fs::remove_file(self.next()) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
    pub fn write_next(&self, bytes: &[u8]) -> Result<(), Error> {
        self.check()?;
        self.discard()?;
        let mut file =
            OpenOptions::new().create_new(true).write(true).mode(0o600).open(self.next())?;
        cut("created");
        file.write_all(bytes)?;
        cut("written");
        file.sync_all()?;
        cut("synced");
        Ok(())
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
        fs::rename(self.next(), self.root.join("vault"))?;
        self.empty = false;
        cut("renamed");
        self.uncertain = self.lock.sync_all().is_err();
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
fn private(meta: &Metadata) -> Result<(), Error> {
    if meta.mode() & 0o077 == 0 { Ok(()) } else { Err(Error::OpenToOthers) }
}
/// The vault in this directory, no more than the largest one.
pub fn read(root: &Path) -> Result<Vec<u8>, Error> {
    private(&fs::metadata(root)?)?;
    let path = root.join("vault");
    let missing = |e: std::io::Error| match e.kind() {
        ErrorKind::NotFound => Error::Missing,
        _ => e.into(),
    };
    let meta = path.symlink_metadata().map_err(missing)?;
    // Neither a link, which leaves the directory, nor a pipe, which waits for ever.
    if !meta.is_file() {
        return Err(Error::Format);
    }
    private(&meta)?;
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX { Err(Error::Format) } else { Ok(bytes) }
}
