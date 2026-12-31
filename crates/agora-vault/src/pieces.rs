//! The pieces of a book, in one file that grows by one block at each change.
//!
//! The file is a header with a random salt, then blocks: the length of what is sealed, the number
//! of the block, a random nonce, and the sealed changes. Block 0 holds every piece. Each block
//! authenticates the 16 bytes before it, which are the seal of the previous one.
use crate::{
    Error, Secret,
    dir::{Dir, durable},
    random,
    seal::{derive, number, take},
    secret, step,
};
use agora_awslc::AwsLc;
use openmls_traits::{crypto::OpenMlsCrypto, types::AeadType};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::File,
    io::{self, ErrorKind},
    mem,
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
/// What a block can hold, its seal included. The first one holds every piece.
const MOST: u64 = u32::MAX as u64;
/// Too many open files, on the machine and in the program.
const ENFILE: i32 = 23;
const EMFILE: i32 = 24;
/// How many times `MOST` a file can take: more than any that is not on a full disk.
const LONGEST: u64 = 4;

/// Wiped when it goes, as all that this module reads or writes.
type Piece = Zeroizing<Vec<u8>>;
type Map = BTreeMap<String, Piece>;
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
    /// `MOST`, or less in a test.
    most: u64,
    /// After a new file that found no room, the next one is tried beyond this length.
    patience: u64,
    /// Or as soon as the pieces take half of this, which they took then.
    short: u64,
}
/// The end of the file in place.
struct Log {
    file: File,
    key: Secret,
    end: u64,
    /// One byte follows the end, since the file that was opened had an end that nobody could
    /// read. So the next opening says it again, until a block takes this place.
    torn: bool,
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
        let Found { pieces, torn, .. } = read(&dir.read(FORMAT, LONGEST * MOST)?, name, &secret)?;
        Self::begin(dir, name, secret, &pieces, torn)
    }
    fn begin(
        mut dir: Dir,
        name: &str,
        secret: Secret,
        pieces: &Map,
        torn: bool,
    ) -> Result<Self, Error> {
        let log = Log::begin(&mut dir, name, &secret, pieces, torn)?;
        let sizes = pieces.iter().map(|(key, piece)| (key.clone(), size(key, piece))).collect();
        let name = name.into();
        let state = State { dir, name, secret, log, sizes, most: MOST, patience: 0, short: 0 };
        Ok(Self { torn, state: Mutex::new(state) })
    }
    /// Whether the file that was opened ended with something unreadable, which is gone. It is a
    /// change that was cut before `store` answered, or one or more that were altered since: nothing
    /// tells which, so tell the owner. Each opening says it again, until a change is stored.
    pub fn torn(&self) -> bool {
        self.torn
    }
    /// Every piece, in the order of the keys.
    pub fn load(&self) -> Result<Vec<(String, Vec<u8>)>, Error> {
        let pieces = self.state().read()?.into_iter();
        Ok(pieces.map(|(key, mut piece)| (key, mem::take(&mut *piece))).collect())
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
        let found = read(&self.dir.read(FORMAT, LONGEST * MOST)?, &self.name, &self.secret)?;
        // The file has to end where this program left it.
        if found.torn != self.log.torn || found.last != self.log.last {
            return Err(Error::Damaged);
        }
        Ok(found.pieces)
    }
    fn store(&mut self, changes: &[Change]) -> Result<(), Error> {
        self.dir.check()?;
        // Nothing to store: the byte that says `torn` stays.
        if changes.is_empty() {
            return Ok(());
        }
        let mut sizes = self.sizes.clone();
        for (key, piece) in changes {
            match piece {
                Some(piece) => sizes.insert(key.clone(), size(key, piece)),
                None => sizes.remove(key),
            };
        }
        let live = sizes.values().sum::<u64>();
        if live + SEAL as u64 > self.most {
            return Err(Error::TooLarge);
        }
        let block = self.log.block(changes)?;
        let end = self.log.end + block.len() as u64;
        let patient = end <= self.patience && 2 * live >= self.short;
        let large = end > 2 * live + SPARE && !patient;
        if !(large && self.renew(changes, end, live)?) {
            self.append(&block)?;
        }
        self.sizes = sizes;
        Ok(())
    }
    /// Write a new file with these changes. Answers false when the system has no room for it: the
    /// one in place can still take them, and end there.
    fn renew(&mut self, changes: &[Change], end: u64, live: u64) -> Result<bool, Error> {
        let log = self.read().and_then(|mut pieces| {
            let copies = changes.iter().cloned();
            apply(&mut pieces, copies.map(|(key, piece)| (key, piece.map(Piece::new))));
            Log::begin(&mut self.dir, &self.name, &self.secret, &pieces, false)
        });
        match log {
            Err(Error::Io(e)) if no_room(&e) && end <= LONGEST * self.most => {
                // A rename that finds no room leaves the new file there, and its room taken.
                self.dir.discard()?;
                (self.patience, self.short) = ((2 * end).min(LONGEST * self.most), live);
                Ok(false)
            }
            log => {
                self.log = log?;
                (self.patience, self.short) = (0, 0);
                Ok(true)
            }
        }
    }
    fn append(&mut self, block: &[u8]) -> Result<(), Error> {
        // Only now: a new file that found no room can have taken a while.
        self.dir.holds(&self.log.file, self.log.len())?;
        self.dir.uncertain = true;
        let Log { file, end, .. } = &self.log;
        if let Err(e) = step("appended", || file.write_all_at(block, *end)) {
            // The next block takes this place. Without this, a longer rest would follow it.
            file.set_len(self.log.len()).map_err(|_| Error::Reopen)?;
            self.dir.uncertain = false;
            return Err(e.into());
        }
        // After a refusal, the system may keep in memory what the disk does not have, and a
        // second try would answer that all is well.
        durable("stored", file, true).map_err(|_| Error::Reopen)?;
        self.log.end += block.len() as u64;
        self.log.next += 1;
        self.log.last = last(block);
        self.log.torn = false;
        self.dir.uncertain = false;
        Ok(())
    }
}

impl Log {
    /// Put a new file in place, with a key of its own and every piece in its first block.
    fn begin(
        dir: &mut Dir,
        name: &str,
        secret: &Secret,
        pieces: &Map,
        torn: bool,
    ) -> Result<Self, Error> {
        let salt: [u8; 32] = random()?;
        let key = file_key(secret, &salt, name)?;
        let mut bytes = [FORMAT, &salt].concat();
        let all = pieces.iter().map(|(key, piece)| (key.as_str(), Some(piece.as_slice())));
        seal(&mut bytes, &key, 0, &encode(all)?)?;
        let (end, last) = (bytes.len() as u64, last(&bytes));
        bytes.extend(torn.then_some(0));
        let file = dir.write_next(&bytes)?;
        dir.swap()?;
        Ok(Self { file, key, end, torn, next: 1, last })
    }
    /// How long the file is.
    fn len(&self) -> u64 {
        self.end + u64::from(self.torn)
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
/// The disk has no room for a new file, or the system has no descriptor for it.
fn no_room(why: &io::Error) -> bool {
    matches!(why.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded)
        || matches!(why.raw_os_error(), Some(ENFILE | EMFILE))
}
fn last(bytes: &[u8]) -> [u8; SEAL] {
    *bytes.last_chunk().expect("a block ends with its seal")
}

/// Add a block to these bytes, which end with what comes before it in the file. What it seals is
/// wiped: the type asks for it.
fn seal(bytes: &mut Vec<u8>, key: &Secret, number: u64, body: &Piece) -> Result<(), Error> {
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

/// Whether another block starts after this place, where the block `next` does not open.
fn follows(file: &[u8], at: usize, next: u64) -> bool {
    let most = next + ((file.len() - at) / (HEAD + SEAL)) as u64;
    let later = |at| head(file, at).is_some_and(|(_, n)| (next..=most).contains(&n));
    // The length and the number of a block that was cut, read a few bytes further, look like
    // those of a later one. All that comes after them is random, or was never written.
    let own = file.get(at + 4..at + 12) == Some(&next.to_be_bytes()[..]);
    let from = if own { at + 12 } else { at };
    (from..file.len()).any(later)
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
            Some((len, Piece::new(open.ok()?)))
        });
        let Some((len, body)) = body else {
            // The first block was whole before the file took its place.
            if next == 0 {
                return Err(Error::Authentication);
            }
            // Each block is durable before the next one: only the last can be cut.
            if follows(file, at, next) {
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

fn apply(pieces: &mut Map, changes: impl Iterator<Item = (String, Option<Piece>)>) {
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
) -> Result<Piece, Error> {
    let room =
        changes.clone().map(|(key, piece)| size(key, piece.unwrap_or_default())).sum::<u64>();
    let mut out = Piece::new(Vec::with_capacity(room as usize));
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
fn decode(mut data: &[u8]) -> Result<Vec<(String, Option<Piece>)>, Error> {
    let mut changes = Vec::new();
    while !data.is_empty() {
        let &[there, len] = take(&mut data, 2)? else { return Err(Error::Format) };
        let key = std::str::from_utf8(take(&mut data, len.into())?).map_err(|_| Error::Format)?;
        let piece = match there {
            0 => None,
            1 => {
                let len = number(&mut data)? as usize;
                Some(Piece::new(take(&mut data, len)?.to_vec()))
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
