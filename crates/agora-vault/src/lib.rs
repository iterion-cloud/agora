//! Where a machine keeps a few small secrets between two runs: one encrypted file in a
//! private directory. See `docs/vault.md`.
#![cfg(unix)]
use agora_awslc::AwsLc;
use openmls_traits::random::OpenMlsRand;
use std::{fmt, path::Path};
use zeroize::Zeroizing;
mod dir;
mod keyring;
mod seal;
#[cfg(test)]
mod tests;
use dir::Dir;
use keyring::{Keyring, System};
use seal::{Entries, Header, Lid};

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
    /// Not a vault that this version reads.
    Format,
    /// A wrong key, passphrase or name, or an altered file: nothing can tell which.
    Authentication,
    /// The header asks for this way.
    OtherWay(Way),
    EmptyPassphrase,
    TooLarge,
    Random,
    Encryption,
    /// Another directory took the place of the locked one.
    Replaced,
    /// The last change is in place but may not be durable. Drop the vault and open it again.
    Reopen,
    /// No keyring answers in this session.
    KeyringAbsent,
    KeyringLocked,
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
            Self::Io(e) => return write!(f, "the vault cannot be read or written: {e}"),
            Self::OtherWay(way) => return write!(f, "this vault opens another way: {way:?}"),
            Self::KeyringRefused(why) => return write!(f, "the system keyring refused: {why}"),
            Self::OpenToOthers => "other accounts have access to the vault",
            Self::Busy => "another program holds the vault",
            Self::Exists => "there is a vault here already",
            Self::Missing => "there is no vault here",
            Self::Format => "this is not a vault that this version reads",
            Self::Authentication => {
                "wrong key, passphrase or name, or altered vault: nothing can tell which"
            }
            Self::EmptyPassphrase => "the passphrase is empty",
            Self::TooLarge => "the vault would be too large",
            Self::Random => "the random generator of the system failed",
            Self::Encryption => "encryption failed",
            Self::Replaced => "another directory took the place of the vault",
            Self::Reopen => "the last change may not be durable: open the vault again",
            Self::KeyringAbsent => "no system keyring answers in this session",
            Self::KeyringLocked => "the system keyring is locked",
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

type Secret = Zeroizing<[u8; 32]>;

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
    /// Nothing proves it before the vault opens.
    pub fn way_of(dir: &Path) -> Result<Way, Error> {
        Ok(Header::parse(&dir::read(dir)?)?.0.way)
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
        let mut dir = Dir::lock(dir)?;
        if dir.exists()? {
            return Err(Error::Exists);
        }
        let lid = install(&mut dir, name, key, &Entries::new(), keyring)?;
        Ok(Self { dir, name: name.into(), lid, keyring })
    }
    fn open_with(
        dir: &Path,
        name: &str,
        key: Key,
        keyring: &'static dyn Keyring,
    ) -> Result<Self, Error> {
        let dir = Dir::lock(dir)?;
        let (header, _) = Header::parse(&dir.read()?)?;
        let secret = match key {
            _ if key.way() != header.way => return Err(Error::OtherWay(header.way)),
            Key::Keyring => kept(keyring, &header)?.ok_or(Error::KeyringWithoutKey)?,
            Key::Passphrase(phrase) => header.stretch(phrase)?,
            Key::Given(key) => Zeroizing::new(*key),
        };
        let vault = Self { dir, name: name.into(), lid: Lid::new(header, &secret)?, keyring };
        vault.read()?;
        Ok(vault)
    }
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
    /// stay the same. After any error but `OldKeyKept` and `Reopen`, the vault keeps the
    /// key it had.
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
        self.lid.open(&self.name, &self.dir.read()?)
    }
    fn write(&mut self, entries: &Entries) -> Result<(), Error> {
        self.dir.write_next(&self.lid.seal(&self.name, entries)?)?;
        self.dir.swap()
    }
}
/// Put these entries in place under a new key. The keyring hears of it once the new file
/// waits on the disk, so a full disk leaves nothing there. A keyring that refuses leaves a
/// file that nothing opens, and that the next write or opening removes.
fn install(
    dir: &mut Dir,
    name: &str,
    key: Key,
    entries: &Entries,
    keyring: &dyn Keyring,
) -> Result<Lid, Error> {
    let header = Header::new(key.way())?;
    let secret = match key {
        Key::Keyring => Zeroizing::new(random()?),
        Key::Passphrase([]) => return Err(Error::EmptyPassphrase),
        Key::Passphrase(phrase) => header.stretch(phrase)?,
        Key::Given(key) => Zeroizing::new(*key),
    };
    let lid = Lid::new(header, &secret)?;
    dir.write_next(&lid.seal(name, entries)?)?;
    if key.way() == Way::Keyring {
        keyring.set(&lid.header.entry(), &secret)?;
        // The old key is about to go: a keyring that only says yes is not enough.
        if kept(keyring, &lid.header)?.as_ref() != Some(&secret) {
            return Err(Error::KeyringRefused("the key does not come back".into()));
        }
        cut("kept");
    }
    dir.swap()?;
    Ok(lid)
}
fn kept(keyring: &dyn Keyring, header: &Header) -> Result<Option<Secret>, Error> {
    let Some(found) = keyring.get(&header.entry())? else { return Ok(None) };
    let key = <[u8; 32]>::try_from(&found[..]).map_err(|_| Error::Authentication)?;
    Ok(Some(Zeroizing::new(key)))
}
fn random<const N: usize>() -> Result<[u8; N], Error> {
    AwsLc.random_array().map_err(|_| Error::Random)
}
/// Where a test stops the program.
#[cfg(not(test))]
fn cut(_: &str) {}
#[cfg(test)]
use tests::cut;
