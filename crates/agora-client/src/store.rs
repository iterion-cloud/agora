//! Single writer in a dedicated private directory on a local Unix filesystem.
use super::*;
use agora_contract::Fields;
use openmls_traits::{crypto::OpenMlsCrypto, random::OpenMlsRand, types::AeadType};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
};
use zeroize::Zeroizing;

/// Names OpenMLS too: another version may store the same group in another way,
/// and its storage panics on what it cannot read.
const FORMAT: &[u8] = b"agora.local/0 openmls 0.10.0 AES-256-GCM\0";
pub struct Store {
    root: PathBuf,
    lock: File,
    /// The device and inode of the locked directory.
    place: (u64, u64),
    key: Zeroizing<[u8; 32]>,
    aad: Vec<u8>,
    uncertain: bool,
}
impl Store {
    pub fn lock(root: &Path, key: [u8; 32], device: &DeviceId, log: &LogId) -> Result<Self, Error> {
        let root = root.canonicalize()?;
        let lock = File::open(&root)?;
        lock.try_lock().map_err(|e| Error::Io(e.into()))?;
        // The state may come from a rename that was never made durable.
        lock.sync_all()?;
        let place = lock.metadata()?;
        let aad = Fields::new("agora.local/0 AES-256-GCM")
            .bytes(device.as_str().as_bytes())
            .bytes(log.as_str().as_bytes())
            .done();
        let place = (place.dev(), place.ino());
        let store = Self { root, lock, place, key: Zeroizing::new(key), aad, uncertain: false };
        store.discard()?;
        Ok(store)
    }
    pub fn exists(&self) -> Result<bool, Error> {
        // A link counts even when its target is missing: something was stored there.
        present(self.root.join("state").symlink_metadata())
    }
    pub fn read(&self) -> Result<State, Error> {
        self.check()?;
        let bytes = fs::read(self.root.join("state"))?;
        let (nonce, ct) = bytes
            .strip_prefix(FORMAT)
            .and_then(|b| b.split_at_checked(12))
            .ok_or(Error::StorageFormat)?;
        let data = Zeroizing::new(
            AwsLc
                .aead_decrypt(AeadType::Aes256Gcm, &self.key[..], ct, nonce, &self.aad)
                .map_err(|_| Error::Authentication)?,
        );
        serde_json::from_slice(&data).map_err(|_| Error::StorageFormat)
    }
    pub fn commit(&mut self, state: &State) -> Result<(), Error> {
        let data = Zeroizing::new(serde_json::to_vec(state).map_err(|_| Error::StorageFormat)?);
        let nonce: [u8; 12] = AwsLc.random_array().map_err(|_| Error::Random)?;
        let ct = AwsLc
            .aead_encrypt(AeadType::Aes256Gcm, &self.key[..], &data, &nonce, &self.aad)
            .map_err(|_| Error::Encryption)?;
        self.replace(&nonce, &ct)
    }
    /// Refuse a directory that was put in the place of the locked one: another
    /// client may hold it.
    fn check(&self) -> Result<(), Error> {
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
    fn replace(&mut self, nonce: &[u8], ct: &[u8]) -> Result<(), Error> {
        self.check()?;
        self.discard()?;
        let next = self.next();
        let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&next)?;
        file.write_all(FORMAT)?;
        file.write_all(nonce)?;
        file.write_all(ct)?;
        file.sync_all()?;
        fs::rename(next, self.root.join("state"))?;
        // The new state is in place, so the operation has happened. When it is not
        // known to be durable, the next one answers `Reopen`, and opening syncs again.
        self.uncertain = self.lock.sync_all().is_err();
        Ok(())
    }
}
/// A process that the host is starting holds a copy of the descriptor for a moment.
/// Closing ours would leave the lock there.
impl Drop for Store {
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
mod tests {
    use super::*;

    fn ours() -> (PathBuf, DeviceId, LogId) {
        let name = ids::request(&AwsLc).unwrap();
        let root = std::env::current_exe().unwrap().with_file_name(name.as_str());
        fs::create_dir(&root).unwrap();
        (root, ids::device(&AwsLc).unwrap(), ids::log(&AwsLc).unwrap())
    }

    #[test]
    fn a_copy_of_the_descriptor_does_not_keep_the_lock() {
        let (root, device, log) = ours();
        let store = Store::lock(&root, [7; 32], &device, &log).unwrap();
        let copy = store.lock.try_clone().unwrap();
        drop(store);
        let again = Store::lock(&root, [7; 32], &device, &log);
        assert!(again.is_ok());
        drop(copy);
    }

    /// `/dev/null` cannot be synced, as a directory on a failing disk.
    #[test]
    fn what_may_not_be_durable_is_reopened_first() {
        let (root, device, log) = ours();
        let mut store = Store::lock(&root, [7; 32], &device, &log).unwrap();
        let directory = std::mem::replace(&mut store.lock, File::open("/dev/null").unwrap());
        store.replace(b"", b"new").unwrap();
        assert!(fs::read(root.join("state")).unwrap().ends_with(b"new"));
        let read = store.read();
        assert!(matches!(read, Err(Error::Reopen)));
        assert!(matches!(store.replace(b"", b"newer"), Err(Error::Reopen)));
        drop((store, directory));
        assert!(Store::lock(&root, [7; 32], &device, &log).unwrap().exists().unwrap());
    }

    #[test]
    fn the_format_names_the_version_of_openmls() {
        let locked = include_str!("../../../Cargo.lock");
        let version = locked.split_once("name = \"openmls\"\nversion = \"").unwrap().1;
        let version = version.split_once('"').unwrap().0;
        let format = std::str::from_utf8(FORMAT).unwrap();
        assert!(format.contains(&format!("openmls {version} ")));
    }
}
