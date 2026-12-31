//! Where a machine keeps a few small secrets between two runs, and the pieces of a book: each
//! in one encrypted file of a private directory. See `docs/vault.md`.
#![cfg(unix)]
use agora_awslc::AwsLc;
use openmls_traits::random::OpenMlsRand;
use std::{fmt, path::Path};
use zeroize::Zeroizing;
mod dir;
mod keyring;
mod pieces;
mod seal;
#[cfg(test)]
mod tests;
use dir::Dir;
use keyring::{Keyring, System};
pub use pieces::Pieces;
use seal::{Entries, FORMAT, Header, Lid, MAX};

const FILE: &str = "vault";

/// How a vault opens. It is written in its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Way {
    Keyring = 1,
    Passphrase = 2,
    Given = 3,
}

/// What opens a vault.
#[derive(Clone, Copy)]
pub enum Key<'a> {
    /// The keyring of the system keeps a random key.
    Keyring,
    Passphrase(&'a [u8]),
    /// 32 random bytes that the caller keeps elsewhere.
    Given(&'a [u8; 32]),
}
impl Key<'_> {
    pub fn way(&self) -> Way {
        match self {
            Self::Keyring => Way::Keyring,
            Self::Passphrase(_) => Way::Passphrase,
            Self::Given(_) => Way::Given,
        }
    }
}
/// Names the way, never the key.
impl fmt::Debug for Key<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({:?})", self.way())
    }
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// Other accounts can enter the directory, or read the file.
    OpenToOthers,
    /// Another writer holds the directory.
    Busy,
    Exists,
    Missing,
    /// Not a file that this version reads.
    Format,
    /// A wrong key, passphrase or name, or an altered file: nothing can tell which.
    Authentication,
    /// The header asks for this way.
    OtherWay(Way),
    EmptyPassphrase,
    TooLarge,
    /// A change of pieces has a key that is too long, or that comes twice.
    Key,
    /// Pieces: something is altered, and later changes follow it.
    Damaged,
    Random,
    Encryption,
    /// Another directory took the place of the locked one.
    Replaced,
    /// The last change may be in place, and may not be durable. Drop the value and open again.
    Reopen,
    /// No keyring answers in this session.
    KeyringAbsent,
    KeyringLocked,
    /// The keyring puts a question to the person before each change. The crate shows none,
    /// so another way is needed.
    KeyringAsks,
    /// What the keyring answered: the name or the number of an error, never its text.
    KeyringRefused(String),
    /// The keyring answers, and has no key for this vault.
    KeyringWithoutKey,
    /// The vault has changed its way and works. The keyring still has the key of before.
    OldKeyKept,
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io(e) => return write!(f, "the file cannot be read or written: {e}"),
            Self::OtherWay(way) => return write!(f, "this vault opens another way: {way:?}"),
            Self::KeyringRefused(why) => return write!(f, "the system keyring refused: {why}"),
            Self::OpenToOthers => "other accounts have access to this directory or to its file",
            Self::Busy => "another program holds this directory",
            Self::Exists => "this directory has its file already",
            Self::Missing => "this directory does not have its file",
            Self::Format => "this is not a file that this version reads",
            Self::Authentication => {
                "wrong key, passphrase or name, or altered file: nothing can tell which"
            }
            Self::EmptyPassphrase => "the passphrase is empty",
            Self::TooLarge => "the file would be too large",
            Self::Key => "a key is too long, or comes twice",
            Self::Damaged => "the file is altered before its end",
            Self::Random => "the random generator of the system failed",
            Self::Encryption => "encryption failed",
            Self::Replaced => "another directory took the place of this one",
            Self::Reopen => "the last change may not be durable: open the file again",
            Self::KeyringAbsent => "no system keyring answers in this session",
            Self::KeyringLocked => "the system keyring is locked",
            Self::KeyringAsks => {
                "the system keyring asks a question before a change, and nothing here can show it"
            }
            Self::KeyringWithoutKey => "the system keyring has no key for this vault",
            Self::OldKeyKept => {
                "the vault changed its key, and the system keyring kept the old one"
            }
        })
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Io(e) = self { Some(e) } else { None }
    }
}

/// A key that stays where it was written: moving it moves a pointer, and leaves no copy.
type Secret = Box<Zeroizing<[u8; 32]>>;
fn secret(bytes: &[u8; 32]) -> Secret {
    let mut out = Secret::default();
    out.copy_from_slice(bytes);
    out
}

pub struct Vault {
    dir: Dir,
    name: String,
    lid: Lid,
    keyring: &'static dyn Keyring,
}
/// Names the way, nothing of what the vault keeps.
impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Vault({:?})", self.way())
    }
}
impl Vault {
    /// The way of the vault in this directory, so that the caller knows what to ask for.
    /// Nothing proves it before the vault opens: remember the way you chose, and refuse
    /// another one.
    pub fn way_of(dir: &Path) -> Result<Way, Error> {
        Ok(Header::parse(&dir::read(dir, FILE, FORMAT, MAX)?)?.0.way)
    }
    /// Make an empty vault in a private directory of its own. `name` says which vault this
    /// is: another one does not open in its place.
    pub fn create(dir: &Path, name: &str, key: Key) -> Result<Self, Error> {
        Self::create_with(dir, name, key, &System)
    }
    pub fn open(dir: &Path, name: &str, key: Key) -> Result<Self, Error> {
        Self::open_with(dir, name, key, &System)
    }
    fn create_with(
        dir: &Path,
        name: &str,
        key: Key,
        keyring: &'static dyn Keyring,
    ) -> Result<Self, Error> {
        let mut dir = Dir::lock(dir, FILE)?;
        if dir.exists()? {
            return Err(Error::Exists);
        }
        dir.empty = true;
        let lid = install(&mut dir, name, key, &Entries::new(), keyring)?;
        Ok(Self { dir, name: name.into(), lid, keyring })
    }
    fn open_with(
        dir: &Path,
        name: &str,
        key: Key,
        keyring: &'static dyn Keyring,
    ) -> Result<Self, Error> {
        let dir = Dir::lock(dir, FILE)?;
        let (header, _) = Header::parse(&dir.read(FORMAT, MAX)?)?;
        let secret = match key {
            _ if key.way() != header.way => return Err(Error::OtherWay(header.way)),
            Key::Keyring => kept(keyring, &header)?.ok_or(Error::KeyringWithoutKey)?,
            Key::Passphrase(phrase) => header.stretch(phrase)?,
            Key::Given(key) => secret(key),
        };
        let vault = Self { dir, name: name.into(), lid: Lid::new(header, &secret)?, keyring };
        vault.read()?;
        Ok(vault)
    }
    /// After a `rekey` that answers `Reopen`, this is still the way of before, and the file may
    /// have the new one.
    pub fn way(&self) -> Way {
        self.lid.header.way
    }
    pub fn names(&self) -> Result<Vec<String>, Error> {
        Ok(self.read()?.into_keys().collect())
    }
    pub fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        Ok(self.read()?.remove(entry))
    }
    /// Add this entry, or replace it.
    pub fn put(&mut self, entry: &str, secret: &[u8]) -> Result<(), Error> {
        let mut entries = self.read()?;
        entries.insert(entry.into(), Zeroizing::new(secret.to_vec()));
        self.write(&entries)
    }
    /// Answers whether the entry was there.
    pub fn remove(&mut self, entry: &str) -> Result<bool, Error> {
        let mut entries = self.read()?;
        let found = entries.remove(entry).is_some();
        if found {
            self.write(&entries)?;
        }
        Ok(found)
    }
    /// Open with this key from now on, and no longer with the one of before. The way may
    /// stay the same. After `OldKeyKept`, the new key opens it. After `Reopen`, it is the new key
    /// or the old one. Both times, the old one stays in the keyring. After any other error, the
    /// vault keeps the key it had. Keep both keys until it has opened again.
    pub fn rekey(&mut self, key: Key) -> Result<(), Error> {
        let entries = self.read()?;
        let lid = install(&mut self.dir, &self.name, key, &entries, self.keyring)?;
        let old = std::mem::replace(&mut self.lid, lid);
        cut("durable");
        // Only now: until the new file is durable, the old one can come back.
        if old.header.way == Way::Keyring {
            self.keyring.remove(&old.header.entry()).map_err(|_| Error::OldKeyKept)?;
        }
        Ok(())
    }
    fn read(&self) -> Result<Entries, Error> {
        self.lid.open(&self.name, &self.dir.read(FORMAT, MAX)?)
    }
    fn write(&mut self, entries: &Entries) -> Result<(), Error> {
        self.dir.write_next(&self.lid.seal(&self.name, entries)?)?;
        self.dir.swap()
    }
}
/// Put these entries in place under a new key. The keyring hears of it once the new file
/// waits on the disk, so a full disk leaves nothing there. A keyring that refuses leaves a
/// file that nothing opens, and that the next write or opening removes. The new key leaves
/// the keyring again when its file does not take its place.
fn install(
    dir: &mut Dir,
    name: &str,
    key: Key,
    entries: &Entries,
    keyring: &dyn Keyring,
) -> Result<Lid, Error> {
    let header = Header::new(key.way())?;
    let secret = match key {
        Key::Keyring => {
            let mut key = Secret::default();
            // On the heap at once: an array would come back by the stack.
            key.copy_from_slice(&Zeroizing::new(AwsLc.random_vec(32).map_err(|_| Error::Random)?));
            key
        }
        Key::Passphrase([]) => return Err(Error::EmptyPassphrase),
        Key::Passphrase(phrase) => header.stretch(phrase)?,
        Key::Given(key) => self::secret(key),
    };
    let lid = Lid::new(header, &secret)?;
    dir.write_next(&lid.seal(name, entries)?)?;
    if key.way() != Way::Keyring {
        dir.swap()?;
        return Ok(lid);
    }
    let placed = entrust(keyring, &lid.header, &secret).and_then(|()| dir.swap());
    // Once the new file is in place, only this key opens it, whatever the answer was.
    if placed.is_err() && dir.waits() {
        // The first error is the one to tell. A key that stays opens nothing.
        _ = keyring.remove(&lid.header.entry());
    }
    placed.map(|()| lid)
}
/// Give this key to the keyring, and see it come back. The old key is about to go: a keyring
/// that only says yes is not enough, nor is one that has the key in memory only.
fn entrust(keyring: &dyn Keyring, header: &Header, secret: &Secret) -> Result<(), Error> {
    let comes_back = || match kept(keyring, header)? {
        Some(found) if found == *secret => Ok(()),
        _ => Err(Error::KeyringRefused("the key does not come back".into())),
    };
    keyring.set(&header.entry(), secret)?;
    comes_back()?;
    cut("kept");
    let settles = keyring.settles();
    if !settles.is_zero() {
        std::thread::sleep(settles);
        comes_back()?;
    }
    Ok(())
}
fn kept(keyring: &dyn Keyring, header: &Header) -> Result<Option<Secret>, Error> {
    let Some(found) = keyring.get(&header.entry())? else { return Ok(None) };
    let key = <&[u8; 32]>::try_from(&found[..]).map_err(|_| Error::Authentication)?;
    Ok(Some(secret(key)))
}
fn random<const N: usize>() -> Result<[u8; N], Error> {
    AwsLc.random_array().map_err(|_| Error::Random)
}
/// Where a test stops the program.
#[cfg(not(test))]
fn cut(_: &str) {}
/// What reaches the disk goes by here: a test sees the order, and can make it answer an error.
#[cfg(not(test))]
fn step(_: &str, run: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<()> {
    run()
}
#[cfg(test)]
use tests::{cut, step};
