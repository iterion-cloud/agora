//! Single writer in a dedicated private directory on a local Unix filesystem.
#[cfg(feature = "profiling")]
use crate::profile::{self, Stage};
use crate::{Error, SavedGroup, State, Storage};
use agora_awslc::AwsLc;
use agora_contract::Fields;
use openmls_traits::{crypto::OpenMlsCrypto, random::OpenMlsRand, types::AeadType};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Write},
    marker::PhantomData,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

mod compact;

// A normal build expands to the original operation, including its error path.
macro_rules! measured {
    ($stage:ident, $operation:expr) => {{
        #[cfg(feature = "profiling")]
        let _span = profile::start(Stage::$stage);
        $operation
    }};
    ($stage:ident, $operation:expr, |$value:ident| $size:expr $(,)?) => {{
        #[cfg(feature = "profiling")]
        {
            let span = profile::start(Stage::$stage);
            let $value = $operation;
            span.bytes($size);
            $value
        }
        #[cfg(not(feature = "profiling"))]
        {
            $operation
        }
    }};
}

/// Names OpenMLS too: another version may store the same group in another way,
/// and its storage panics on what it cannot read.
const FORMAT: &[u8] = b"agora.local/0 openmls 0.10.0 AES-256-GCM\0";
const JSON_GROUP_FORMAT: &[u8] = b"agora.local/group/1 openmls 0.10.0 AES-256-GCM\0";

const GROUP_FORMAT: &[u8] = b"agora.local/group/2 openmls 0.10.0 AES-256-GCM\0";

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
enum Encoding {
    #[default]
    Json,
    Compact,
}

impl Encoding {
    fn is_json(&self) -> bool {
        *self == Self::Json
    }
    fn header(self) -> &'static [u8] {
        match self {
            Self::Json => JSON_GROUP_FORMAT,
            Self::Compact => GROUP_FORMAT,
        }
    }
}

fn json<T: DeserializeOwned>(data: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(data).map_err(|_| Error::StorageFormat)
}

fn encode_json<T: Serialize>(value: &T) -> Result<Zeroizing<Vec<u8>>, Error> {
    serde_json::to_vec(value).map(Zeroizing::new).map_err(|_| Error::StorageFormat)
}

/// Only the authenticated state record selects a file. A fresh generation
/// distinguishes successive occupants of the same slot, including on retry.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Reference {
    slot: bool,
    generation: [u8; 32],
    // A reference without an encoding selects exactly the old JSON record.
    #[serde(default, skip_serializing_if = "Encoding::is_json")]
    encoding: Encoding,
}

fn group_name(slot: bool) -> &'static str {
    if slot { "group.1" } else { "group.0" }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Image {
    pub group: SavedGroup,
    pub storage: Storage,
}

/// An encrypted record in an exclusively locked directory. Use a separate,
/// private directory for each store and bind the profile, owner, purpose and
/// version in the associated data. Reopen after an uncertain commit.
pub struct Store<S> {
    root: PathBuf,
    lock: File,
    /// The device and inode of the locked directory.
    place: (u64, u64),
    key: Zeroizing<[u8; 32]>,
    aad: Vec<u8>,
    uncertain: bool,
    holds: PhantomData<S>,
}
impl<S: Serialize + DeserializeOwned> Store<S> {
    /// `aad` tells what the store holds and whose it is.
    pub fn lock(root: &Path, key: [u8; 32], aad: Vec<u8>) -> Result<Self, Error> {
        let root = root.canonicalize()?;
        let lock = File::open(&root)?;
        lock.try_lock().map_err(|e| Error::Io(e.into()))?;
        // The state may come from a rename that was never made durable.
        measured!(DirectorySync, lock.sync_all()?);
        let place = lock.metadata()?;
        let place = (place.dev(), place.ino());
        let key = Zeroizing::new(key);
        let store = Self { root, lock, place, key, aad, uncertain: false, holds: PhantomData };
        store.discard()?;
        Ok(store)
    }
    pub fn exists(&self) -> Result<bool, Error> {
        // A link counts even when its target is missing: something was stored there.
        present(self.root.join("state").symlink_metadata())
    }
    pub fn read(&self) -> Result<S, Error> {
        self.read_record("state", FORMAT, &self.aad, json)
    }
    fn read_record<T>(
        &self,
        name: &str,
        format: &[u8],
        aad: &[u8],
        decode: impl FnOnce(&[u8]) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.check()?;
        let bytes = measured!(FileRead, fs::read(self.root.join(name))?, |v| v.len());
        let (nonce, ct) = bytes
            .strip_prefix(format)
            .and_then(|b| b.split_at_checked(12))
            .ok_or(Error::StorageFormat)?;
        let data = measured!(
            Decrypt,
            Zeroizing::new(
                AwsLc
                    .aead_decrypt(AeadType::Aes256Gcm, &self.key[..], ct, nonce, aad)
                    .map_err(|_| Error::Authentication)?,
            ),
            |v| v.len(),
        );
        measured!(Decode, decode(&data), |_v| data.len())
    }
    pub fn commit(&mut self, state: &S) -> Result<(), Error> {
        #[cfg(feature = "profiling")]
        let _commit = profile::start(Stage::Commit);
        let (nonce, ct) = self.seal(|| encode_json(state), &self.aad)?;
        self.replace(&nonce, &ct)
    }
    fn seal(
        &self,
        encode: impl FnOnce() -> Result<Zeroizing<Vec<u8>>, Error>,
        aad: &[u8],
    ) -> Result<([u8; 12], Vec<u8>), Error> {
        let data = measured!(Encode, encode()?, |v| v.len());
        let nonce: [u8; 12] = AwsLc.random_array().map_err(|_| Error::Random)?;
        let ct = measured!(
            Encrypt,
            AwsLc
                .aead_encrypt(AeadType::Aes256Gcm, &self.key[..], &data, &nonce, aad)
                .map_err(|_| Error::Encryption)?,
            |_v| data.len(),
        );
        Ok((nonce, ct))
    }
    /// Refuse a directory that was put in the place of the locked one: another
    /// client may hold it.
    pub fn check(&self) -> Result<(), Error> {
        let found = fs::metadata(&self.root)?;
        if (found.dev(), found.ino()) != self.place {
            return Err(Error::Replaced);
        }
        if self.uncertain { Err(Error::Reopen) } else { Ok(()) }
    }
    fn next(&self) -> PathBuf {
        self.root.join("state.next")
    }
    /// Remove what an interrupted write left. Nothing ever reads it.
    fn discard(&self) -> Result<(), Error> {
        present(fs::remove_file(self.next())).map(|_| ())
    }
    fn write_file(&self, path: &Path, format: &[u8], nonce: &[u8], ct: &[u8]) -> Result<(), Error> {
        let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(path)?;
        {
            #[cfg(feature = "profiling")]
            let span = profile::start(Stage::FileWrite);
            file.write_all(format)?;
            file.write_all(nonce)?;
            file.write_all(ct)?;
            #[cfg(feature = "profiling")]
            span.bytes(format.len() + nonce.len() + ct.len());
        }
        measured!(FileSync, file.sync_all()?);
        Ok(())
    }
    fn replace(&mut self, nonce: &[u8], ct: &[u8]) -> Result<(), Error> {
        self.check()?;
        self.discard()?;
        let next = self.next();
        self.write_file(&next, FORMAT, nonce, ct)?;
        #[cfg(test)]
        checkpoint_tests::stop("prepared");
        measured!(Rename, fs::rename(next, self.root.join("state"))?);
        #[cfg(test)]
        checkpoint_tests::after_rename(&mut self.lock);
        // The new state is in place, so the operation has happened. When it is not
        // known to be durable, the next one answers `Reopen`, and opening syncs again.
        self.uncertain = measured!(DirectorySync, self.lock.sync_all().is_err());
        Ok(())
    }
}
impl Store<State> {
    fn group_aad(&self, reference: Reference) -> Vec<u8> {
        Fields::new(match reference.encoding {
            Encoding::Json => "agora.local/group/1 AES-256-GCM",
            Encoding::Compact => "agora.local/group/2 AES-256-GCM",
        })
        .bytes(&self.aad)
        .bytes(group_name(reference.slot).as_bytes())
        .bytes(&reference.generation)
        .done()
    }

    pub(super) fn image(&self, reference: Reference) -> Result<Image, Error> {
        #[cfg(feature = "profiling")]
        let _span = profile::start(Stage::GroupRead);
        // The channel exists. A missing part must not be interpreted by
        // admission as an unused store.
        match self.read_record(
            group_name(reference.slot),
            reference.encoding.header(),
            &self.group_aad(reference),
            |bytes| match reference.encoding {
                Encoding::Json => json(bytes),
                Encoding::Compact => compact::decode(bytes),
            },
        ) {
            Err(Error::Io(e)) if e.kind() == ErrorKind::NotFound => Err(Error::StorageFormat),
            other => other,
        }
    }

    fn remove_group(&self, slot: bool) -> Result<(), Error> {
        self.check()?;
        present(fs::remove_file(self.root.join(group_name(slot)))).map(|_| ())
    }

    // Only after opening and authenticating the selected image, or after
    // publishing and syncing state. Never choose a slot by age or existence.
    pub(super) fn cleanup(&self, current: Option<Reference>) -> Result<(), Error> {
        if let Some(active) = current {
            self.remove_group(!active.slot)
        } else {
            // Inline record from a previous client, possibly mid-migration.
            self.remove_group(false)
        }
    }

    fn stage(&self, previous: Option<Reference>, image: &Image) -> Result<Reference, Error> {
        #[cfg(feature = "profiling")]
        let _span = profile::start(Stage::GroupWrite);
        let reference = Reference {
            slot: previous.is_some_and(|r| !r.slot),
            generation: AwsLc.random_array().map_err(|_| Error::Random)?,
            encoding: Encoding::Compact,
        };
        let (nonce, ct) = self.seal(|| compact::encode(image), &self.group_aad(reference))?;
        // Until the manifest changes this slot is unreachable. Use a new
        // inode even if an interrupted attempt left a partial file here.
        self.remove_group(reference.slot)?;
        let path = self.root.join(group_name(reference.slot));
        let publish = self
            .write_file(&path, GROUP_FORMAT, &nonce, &ct)
            .and_then(|()| measured!(DirectorySync, self.lock.sync_all()).map_err(Error::Io));
        if let Err(error) = publish {
            _ = self.remove_group(reference.slot);
            return Err(error);
        }
        #[cfg(test)]
        checkpoint_tests::stop("staged");
        Ok(reference)
    }

    /// The manifest rename is the only commit point. Reuse an existing
    /// checkpoint for tracking-only changes. Keep both versions if the
    /// final sync is uncertain. Reopening syncs before discarding either.
    pub(super) fn save(&mut self, state: &mut State) -> Result<(), Error> {
        let previous = state.reference;
        match (state.group.take(), state.storage.take()) {
            (None, None) if previous.is_some() => return self.commit(state),
            (Some(group), Some(storage)) => {
                let image = Image { group, storage };
                state.reference = Some(self.stage(previous, &image)?);
            }
            _ => return Err(Error::StorageFormat),
        }
        if let Err(error) = self.commit(state) {
            // Nothing was renamed. The caller drops this working copy.
            _ = self.cleanup(previous);
            return Err(error);
        }
        #[cfg(test)]
        checkpoint_tests::stop("published");
        if previous.is_some() && !self.uncertain && self.cleanup(state.reference).is_err() {
            // The new state is committed. Never report a failed transaction
            // if only reclaiming the previous image failed.
            self.uncertain = true;
        }
        Ok(())
    }
}
/// A process that the host is starting holds a copy of the descriptor for a moment.
/// Closing ours would leave the lock there.
impl<S> Drop for Store<S> {
    fn drop(&mut self) {
        // Nobody is left to tell. A lock that stays shows at the next opening.
        _ = self.lock.unlock();
    }
}
fn present<T>(found: io::Result<T>) -> Result<bool, Error> {
    match found {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
#[path = "checkpoint_tests.rs"]
mod checkpoint_tests;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn root() -> PathBuf {
        let name = agora_core::ids::request(&AwsLc).unwrap();
        let root = std::env::current_exe().unwrap().with_file_name(name.as_str());
        fs::create_dir(&root).unwrap();
        root
    }
    fn lock(root: &Path) -> Result<Store<()>, Error> {
        Store::lock(root, [7; 32], b"ours".to_vec())
    }

    #[test]
    fn a_copy_of_the_descriptor_does_not_keep_the_lock() {
        let root = root();
        let store = lock(&root).unwrap();
        let copy = store.lock.try_clone().unwrap();
        drop(store);
        let again = lock(&root);
        assert!(again.is_ok());
        drop(copy);
    }

    /// `/dev/null` cannot be synced, as a directory on a failing disk.
    #[test]
    fn what_may_not_be_durable_is_reopened_first() {
        let root = root();
        let mut store = lock(&root).unwrap();
        let directory = std::mem::replace(&mut store.lock, File::open("/dev/null").unwrap());
        store.replace(b"", b"new").unwrap();
        assert!(fs::read(root.join("state")).unwrap().ends_with(b"new"));
        let read = store.read();
        assert!(matches!(read, Err(Error::Reopen)));
        assert!(matches!(store.replace(b"", b"newer"), Err(Error::Reopen)));
        drop((store, directory));
        assert!(lock(&root).unwrap().exists().unwrap());
    }

    #[cfg(feature = "profiling")]
    #[test]
    fn profiling_counts_the_envelope_once_and_separates_syncs() {
        let path = root();
        let mut store = lock(&path).unwrap();
        let _ = profile::take();
        store.commit(&()).unwrap();
        store.read().unwrap();
        let counters = profile::take();
        let bytes = fs::metadata(path.join("state")).unwrap().len();
        for stage in [Stage::FileWrite, Stage::FileRead] {
            assert_eq!(counters[&stage].calls, 1);
            assert_eq!(counters[&stage].bytes, bytes);
        }
        for stage in [Stage::Encode, Stage::Encrypt, Stage::Decrypt, Stage::Decode] {
            assert_eq!(counters[&stage].bytes, b"null".len() as u64);
        }
        for stage in [Stage::Commit, Stage::FileSync, Stage::Rename, Stage::DirectorySync] {
            assert_eq!(counters[&stage].calls, 1);
            assert_eq!(counters[&stage].bytes, 0);
        }
        drop(store);
        let _reopened = lock(&path).unwrap();
        let counters = profile::take();
        assert_eq!(counters.len(), 1);
        assert_eq!(counters[&Stage::DirectorySync].calls, 1);
    }

    #[test]
    fn the_format_names_the_version_of_openmls() {
        let locked = include_str!("../../../Cargo.lock");
        let version = locked.split_once("name = \"openmls\"\nversion = \"").unwrap().1;
        let version = version.split_once('"').unwrap().0;
        for header in [FORMAT, JSON_GROUP_FORMAT, GROUP_FORMAT] {
            let format = std::str::from_utf8(header).unwrap();
            assert!(format.contains(&format!("openmls {version} ")));
        }
    }
}
