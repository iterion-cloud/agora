//! The pieces of a book, in one file that grows by one block at each change.
//!
//! The file is a header with a random salt, then blocks: the length of what is sealed, the number
//! of the block, a random nonce, and the sealed changes. Block 0 holds every piece. Each block
//! authenticates the 16 bytes before it, which are the seal of the previous one.
use crate::{
    Error, Secret, cut,
    dir::Dir,
    random,
    seal::{derive, number, take},
    secret,
};
use agora_awslc::AwsLc;
use openmls_traits::{crypto::OpenMlsCrypto, types::AeadType};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::File,
    os::unix::fs::FileExt,
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
};
use zeroize::Zeroizing;

const FILE: &str = "pieces";
const FORMAT: &[u8] = b"agora.pieces/0 AES-256-GCM HKDF-SHA-384\0";
const START: usize = FORMAT.len() + 32;
/// The length, the number and the nonce of a block.
const HEAD: usize = 4 + 8 + 12;
const SEAL: usize = 16;
/// The longest key of a piece.
const KEY: usize = 128;
/// What a file may hold for nothing, beside as much as its pieces take.
const SPARE: u64 = 1 << 20;

type Map = BTreeMap<String, Vec<u8>>;
/// A key with its new piece, or with nothing to erase it.
type Change = (String, Option<Vec<u8>>);

/// The pieces of one book, in a private directory of their own.
pub struct Pieces {
    torn: bool,
    state: Mutex<State>,
}
struct State {
    dir: Dir,
    name: String,
    secret: Secret,
    log: Log,
    /// What each piece takes in a block.
    sizes: BTreeMap<String, u64>,
}
/// The end of the file in place.
struct Log {
    file: File,
    key: Secret,
    end: u64,
    /// The number of the next block.
    next: u64,
    last: [u8; SEAL],
}
/// What a file says.
struct Found {
    pieces: Map,
    last: [u8; SEAL],
    /// Its end is not a whole block.
    torn: bool,
}

impl fmt::Debug for Pieces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pieces")
    }
}

impl Pieces {
    /// Begin a book without any piece. `name` says which book this is: another one does not open
    /// in its place.
    pub fn create(dir: &Path, name: &str, key: &[u8; 32]) -> Result<Self, Error> {
        let mut dir = Dir::lock(dir, FILE)?;
        // Taking its place answers `Exists` when there is a book.
        dir.empty = true;
        Self::begin(dir, name, secret(key), &Map::new(), false)
    }
    /// Writes the file again, so what was erased leaves it.
    pub fn open(dir: &Path, name: &str, key: &[u8; 32]) -> Result<Self, Error> {
        let dir = Dir::lock(dir, FILE)?;
        let secret = secret(key);
        let Found { pieces, torn, .. } = read(&dir.read(usize::MAX)?, name, &secret)?;
        Self::begin(dir, name, secret, &pieces, torn)
    }
    fn begin(
        mut dir: Dir,
        name: &str,
        secret: Secret,
        pieces: &Map,
        torn: bool,
    ) -> Result<Self, Error> {
        let log = Log::begin(&mut dir, name, &secret, pieces)?;
        let sizes = pieces.iter().map(|(key, piece)| (key.clone(), size(key, piece))).collect();
        let state = State { dir, name: name.into(), secret, log, sizes };
        Ok(Self { torn, state: Mutex::new(state) })
    }
    /// Whether the file that was opened ended with something unreadable, which is gone: a change
    /// that the end of the program or of the machine cut before `store` answered, or one that was
    /// altered since.
    pub fn torn(&self) -> bool {
        self.torn
    }
    /// Every piece, in the order of the keys.
    pub fn load(&self) -> Result<Vec<(String, Vec<u8>)>, Error> {
        Ok(self.state().read()?.into_iter().collect())
    }
    /// Make all these changes at once. They are durable when it answers. Erasing a piece that is
    /// not there is no error. After `Reopen`, nothing works until the pieces are opened again,
    /// and the changes may be there. After any other error, nothing changed.
    pub fn store(&self, changes: &[Change]) -> Result<(), Error> {
        let mut keys = BTreeSet::new();
        if !changes.iter().all(|(key, _)| key.len() <= KEY && keys.insert(key)) {
            return Err(Error::Key);
        }
        self.state().store(changes)
    }
    // A call that panics half way leaves `uncertain` set.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn read(&self) -> Result<Map, Error> {
        let found = read(&self.dir.read(usize::MAX)?, &self.name, &self.secret)?;
        // The file has to end where this program left it.
        if found.torn || found.last != self.log.last {
            return Err(Error::Damaged);
        }
        Ok(found.pieces)
    }
    fn store(&mut self, changes: &[Change]) -> Result<(), Error> {
        self.dir.check()?;
        let mut sizes = self.sizes.clone();
        for (key, piece) in changes {
            match piece {
                Some(piece) => sizes.insert(key.clone(), size(key, piece)),
                None => sizes.remove(key),
            };
        }
        let block = self.log.block(changes)?;
        if self.log.end + block.len() as u64 > 2 * sizes.values().sum::<u64>() + SPARE {
            let mut pieces = self.read()?;
            apply(&mut pieces, changes.iter().cloned());
            self.log = Log::begin(&mut self.dir, &self.name, &self.secret, &pieces)?;
        } else {
            self.append(&block)?;
        }
        self.sizes = sizes;
        Ok(())
    }
    fn append(&mut self, block: &[u8]) -> Result<(), Error> {
        self.dir.uncertain = true;
        if let Err(e) = self.log.file.write_all_at(block, self.log.end) {
            // The next block takes this place. Without this, a longer rest would follow it.
            self.log.file.set_len(self.log.end).map_err(|_| Error::Reopen)?;
            self.dir.uncertain = false;
            return Err(e.into());
        }
        cut("appended");
        // After a refusal, the system may keep in memory what the disk does not have, and a
        // second try would answer that all is well.
        self.log.file.sync_data().map_err(|_| Error::Reopen)?;
        self.log.end += block.len() as u64;
        self.log.next += 1;
        self.log.last = last(block);
        self.dir.uncertain = false;
        Ok(())
    }
}

impl Log {
    /// Put a new file in place, with a key of its own and every piece in its first block.
    fn begin(dir: &mut Dir, name: &str, secret: &Secret, pieces: &Map) -> Result<Self, Error> {
        let salt: [u8; 32] = random()?;
        let key = file_key(secret, &salt, name)?;
        let mut bytes = [FORMAT, &salt].concat();
        let all = pieces.iter().map(|(key, piece)| (key.as_str(), Some(piece.as_slice())));
        seal(&mut bytes, &key, 0, &encode(all)?)?;
        let file = dir.write_next(&bytes)?;
        dir.swap()?;
        Ok(Self { file, key, end: bytes.len() as u64, next: 1, last: last(&bytes) })
    }
    fn block(&self, changes: &[Change]) -> Result<Vec<u8>, Error> {
        let mut bytes = self.last.to_vec();
        let body = encode(changes.iter().map(|(key, piece)| (key.as_str(), piece.as_deref())))?;
        seal(&mut bytes, &self.key, self.next, &body)?;
        Ok(bytes.split_off(SEAL))
    }
}

fn file_key(secret: &Secret, salt: &[u8], name: &str) -> Result<Secret, Error> {
    derive(secret, salt, &[b"agora.pieces/0 ", name.as_bytes()].concat())
}
fn last(bytes: &[u8]) -> [u8; SEAL] {
    *bytes.last_chunk().expect("a block ends with its seal")
}

/// Add a block to these bytes, which end with what comes before it in the file.
fn seal(bytes: &mut Vec<u8>, key: &Secret, number: u64, body: &[u8]) -> Result<(), Error> {
    let before = bytes.len() - SEAL;
    let len = u32::try_from(body.len() + SEAL).map_err(|_| Error::TooLarge)?;
    bytes.extend(len.to_be_bytes());
    bytes.extend(number.to_be_bytes());
    let nonce: [u8; 12] = random()?;
    let sealed = AwsLc
        .aead_encrypt(AeadType::Aes256Gcm, &key[..], body, &nonce, &bytes[before..])
        .map_err(|_| Error::Encryption)?;
    bytes.extend(nonce);
    bytes.extend(sealed);
    Ok(())
}

/// The length and the number that a block would have here.
fn head(file: &[u8], at: usize) -> Option<(usize, u64)> {
    let head = file.get(at..at + HEAD)?;
    let len = u32::from_be_bytes(*head.first_chunk()?) as usize;
    let number = u64::from_be_bytes(*head[4..].first_chunk()?);
    (len >= SEAL && len <= file.len() - at - HEAD).then_some((len, number))
}

fn read(file: &[u8], name: &str, secret: &Secret) -> Result<Found, Error> {
    let salt = file.strip_prefix(FORMAT).and_then(|rest| rest.get(..32)).ok_or(Error::Format)?;
    let key = file_key(secret, salt, name)?;
    let mut found = Found { pieces: Map::new(), last: [0; SEAL], torn: false };
    let (mut at, mut next) = (START, 0);
    while at < file.len() || next == 0 {
        let body = head(file, at).filter(|(_, number)| *number == next).and_then(|(len, _)| {
            let (nonce, sealed) = file[at + 12..at + HEAD + len].split_at(12);
            let before = &file[at - SEAL..at + 12];
            let open = AwsLc.aead_decrypt(AeadType::Aes256Gcm, &key[..], sealed, nonce, before);
            Some((len, Zeroizing::new(open.ok()?)))
        });
        let Some((len, body)) = body else {
            // The first block was whole before the file took its place.
            if next == 0 {
                return Err(Error::Authentication);
            }
            // Each block is durable before the next one: only the last can be cut.
            let most = next + ((file.len() - at) / (HEAD + SEAL)) as u64;
            let later = |at| head(file, at).is_some_and(|(_, n)| (next + 1..=most).contains(&n));
            if (at..file.len()).any(later) {
                return Err(Error::Damaged);
            }
            found.torn = true;
            break;
        };
        apply(&mut found.pieces, decode(&body)?.into_iter());
        at += HEAD + len;
        next += 1;
        found.last = last(&file[..at]);
    }
    Ok(found)
}

fn apply(pieces: &mut Map, changes: impl Iterator<Item = Change>) {
    for (key, piece) in changes {
        match piece {
            Some(piece) => pieces.insert(key, piece),
            None => pieces.remove(&key),
        };
    }
}

/// What a piece takes in a block.
fn size(key: &str, piece: &[u8]) -> u64 {
    (2 + key.len() + 4 + piece.len()) as u64
}
/// For each change: 1 or 0 for a piece or none, the length of the key and the key, then the
/// length of the piece and the piece.
fn encode<'a>(
    changes: impl Iterator<Item = (&'a str, Option<&'a [u8]>)> + Clone,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let room =
        changes.clone().map(|(key, piece)| size(key, piece.unwrap_or_default())).sum::<u64>();
    let mut out = Zeroizing::new(Vec::with_capacity(room as usize));
    for (key, piece) in changes {
        out.push(piece.is_some().into());
        out.push(u8::try_from(key.len()).map_err(|_| Error::Key)?);
        out.extend(key.as_bytes());
        if let Some(piece) = piece {
            let len = u32::try_from(piece.len()).map_err(|_| Error::TooLarge)?;
            out.extend(len.to_be_bytes());
            out.extend(piece);
        }
    }
    Ok(out)
}
fn decode(mut data: &[u8]) -> Result<Vec<Change>, Error> {
    let mut changes = Vec::new();
    while !data.is_empty() {
        let &[there, len] = take(&mut data, 2)? else { return Err(Error::Format) };
        let key = std::str::from_utf8(take(&mut data, len.into())?).map_err(|_| Error::Format)?;
        let piece = match there {
            0 => None,
            1 => {
                let len = number(&mut data)? as usize;
                Some(take(&mut data, len)?.to_vec())
            }
            _ => return Err(Error::Format),
        };
        changes.push((key.into(), piece));
    }
    Ok(changes)
}

#[cfg(test)]
#[path = "pieces_tests.rs"]
mod tests;
