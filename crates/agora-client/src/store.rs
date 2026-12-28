//! Single writer in a dedicated private directory on a local Unix filesystem.
use super::*;
use agora_contract::Fields;
use openmls_traits::{crypto::OpenMlsCrypto, random::OpenMlsRand, types::AeadType};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};
use zeroize::Zeroizing;

const FORMAT: &[u8] = b"agora.local/0 AES-256-GCM\0";
pub struct Store {
    root: PathBuf,
    lock: File,
    key: Zeroizing<[u8; 32]>,
    aad: Vec<u8>,
    uncertain: bool,
}
impl Store {
    pub fn lock(root: &Path, key: [u8; 32], device: &DeviceId, log: &LogId) -> Result<Self, Error> {
        let root = root.canonicalize()?;
        let lock = File::open(&root)?;
        lock.try_lock().map_err(|e| Error::Io(e.into()))?;
        let aad = Fields::new("agora.local/0 AES-256-GCM")
            .bytes(device.as_str().as_bytes())
            .bytes(log.as_str().as_bytes())
            .done();
        Ok(Self { root, lock, key: Zeroizing::new(key), aad, uncertain: false })
    }
    pub fn exists(&self) -> Result<bool, Error> {
        Ok(self.root.join("state").try_exists()?)
    }
    pub fn read(&self) -> Result<State, Error> {
        if self.uncertain {
            return Err(Error::Reopen);
        }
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
        if self.uncertain {
            return Err(Error::Reopen);
        }
        let data = Zeroizing::new(serde_json::to_vec(state).map_err(|_| Error::StorageFormat)?);
        let nonce: [u8; 12] = AwsLc.random_array().map_err(|_| Error::Random)?;
        let ct = AwsLc
            .aead_encrypt(AeadType::Aes256Gcm, &self.key[..], &data, &nonce, &self.aad)
            .map_err(|_| Error::Encryption)?;
        let tmp = self.root.join(ids::request(&AwsLc).map_err(|_| Error::Random)?.as_str());
        let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&tmp)?;
        file.write_all(FORMAT)?;
        file.write_all(&nonce)?;
        file.write_all(&ct)?;
        file.sync_all()?;
        fs::rename(tmp, self.root.join("state"))?;
        self.uncertain = true;
        self.lock.sync_all()?;
        self.uncertain = false;
        Ok(())
    }
}
