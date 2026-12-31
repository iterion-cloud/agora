//! The bytes of the file: a header, a nonce, and every entry under one AES-256-GCM.
use crate::{Error, Secret, Way, random};
use agora_awslc::AwsLc;
use argon2::{Algorithm, Argon2, Block, Params, Version};
use openmls_traits::{
    crypto::OpenMlsCrypto,
    types::{AeadType, HashType},
};
use std::{collections::BTreeMap, ops::RangeInclusive};
use zeroize::Zeroizing;

pub const FORMAT: &[u8] = b"agora.vault/0 AES-256-GCM HKDF-SHA-384 Argon2id\0";
/// The largest file, read or written.
pub const MAX: u64 = 1 << 20;
/// Argon2id: KiB of memory, passes and lanes. The second choice of RFC 9106.
const COST: [u32; 3] = [64 * 1024, 3, 4];
/// What a header may ask for. A hostile one takes neither all the memory nor the day.
const COSTS: [RangeInclusive<u32>; 3] = [64 * 1024..=256 * 1024, 3..=12, 4..=16];

pub type Entries = BTreeMap<String, Zeroizing<Vec<u8>>>;

#[derive(PartialEq, Eq)]
pub struct Header {
    pub way: Way,
    /// Random at each change of key. It salts Argon2id and HKDF, and names the key in the
    /// keyring.
    id: [u8; 16],
    /// Written for every way, used by the passphrase.
    cost: [u32; 3],
}
impl Header {
    pub fn new(way: Way) -> Result<Self, Error> {
        Ok(Self { way, id: random()?, cost: COST })
    }
    fn bytes(&self) -> Vec<u8> {
        let mut out = FORMAT.to_vec();
        out.push(self.way as u8);
        out.extend(self.id);
        out.extend(self.cost.iter().flat_map(|n| n.to_be_bytes()));
        out
    }
    /// The header and what follows it.
    pub fn parse(file: &[u8]) -> Result<(Self, &[u8]), Error> {
        let mut rest = file.strip_prefix(FORMAT).ok_or(Error::Format)?;
        let way = match take(&mut rest, 1)? {
            [1] => Way::Keyring,
            [2] => Way::Passphrase,
            [3] => Way::Given,
            _ => return Err(Error::Format),
        };
        let id = take(&mut rest, 16)?.try_into().map_err(|_| Error::Format)?;
        let cost = [number(&mut rest)?, number(&mut rest)?, number(&mut rest)?];
        if !COSTS.iter().zip(&cost).all(|(range, n)| range.contains(n)) {
            return Err(Error::Format);
        }
        Ok((Self { way, id, cost }, rest))
    }
    /// The name of the key in the keyring.
    pub fn entry(&self) -> String {
        self.id.iter().map(|b| format!("{b:02x}")).collect()
    }
    pub fn stretch(&self, phrase: &[u8]) -> Result<Secret, Error> {
        let [memory, passes, lanes] = self.cost;
        let params = Params::new(memory, passes, lanes, Some(32)).map_err(|_| Error::Format)?;
        let mut blocks = Zeroizing::new(Vec::new());
        let full = |_| Error::Io(std::io::ErrorKind::OutOfMemory.into());
        blocks.try_reserve_exact(params.block_count()).map_err(full)?;
        blocks.resize(params.block_count(), Block::new());
        let mut out = Secret::default();
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into_with_memory(phrase, &self.id, &mut out[..], &mut blocks[..])
            .map_err(|_| Error::Encryption)?;
        Ok(out)
    }
}

pub fn derive(secret: &Secret, salt: &[u8], what: &[u8]) -> Result<Secret, Error> {
    let mut key = Secret::default();
    let wide = AwsLc
        .hkdf_extract(HashType::Sha2_384, salt, &secret[..])
        .and_then(|prk| AwsLc.hkdf_expand(HashType::Sha2_384, prk.as_slice(), what, 32))
        .map_err(|_| Error::Encryption)?;
    key.copy_from_slice(wide.as_slice());
    Ok(key)
}

/// A header and the key of the entries under it.
pub struct Lid {
    pub header: Header,
    key: Secret,
}
impl Lid {
    pub fn new(header: Header, secret: &Secret) -> Result<Self, Error> {
        let key = derive(secret, &header.id, b"agora.vault/0 entries")?;
        Ok(Self { header, key })
    }
    /// Where the key is in memory.
    #[cfg(test)]
    pub fn place(&self) -> *const u8 {
        self.key.as_ptr()
    }
    /// The header has a fixed length, so its end and the start of the name are no question.
    fn aad(&self, name: &str) -> Vec<u8> {
        [&self.header.bytes(), name.as_bytes()].concat()
    }
    pub fn seal(&self, name: &str, entries: &Entries) -> Result<Vec<u8>, Error> {
        let data = encode(entries);
        let nonce: [u8; 12] = random()?;
        let sealed = AwsLc
            .aead_encrypt(AeadType::Aes256Gcm, &self.key[..], &data, &nonce, &self.aad(name))
            .map_err(|_| Error::Encryption)?;
        let file = [&self.header.bytes(), &nonce[..], &sealed].concat();
        if file.len() as u64 > MAX { Err(Error::TooLarge) } else { Ok(file) }
    }
    pub fn open(&self, name: &str, file: &[u8]) -> Result<Entries, Error> {
        let (header, mut sealed) = Header::parse(file)?;
        // The next opening trusts the header of the file, not the one in memory.
        if header != self.header {
            return Err(Error::Authentication);
        }
        let nonce = take(&mut sealed, 12)?;
        let data = AwsLc
            .aead_decrypt(AeadType::Aes256Gcm, &self.key[..], sealed, nonce, &self.aad(name))
            .map_err(|_| Error::Authentication)?;
        decode(&Zeroizing::new(data))
    }
}

/// Each name and each secret after its length. The room is taken at once: a buffer that
/// grows leaves copies behind.
fn encode(entries: &Entries) -> Zeroizing<Vec<u8>> {
    let size = entries.iter().map(|(name, secret)| 8 + name.len() + secret.len()).sum();
    let mut out = Zeroizing::new(Vec::with_capacity(size));
    for field in entries.iter().flat_map(|(name, secret)| [name.as_bytes(), secret]) {
        out.extend((field.len() as u32).to_be_bytes());
        out.extend(field);
    }
    out
}
fn decode(mut data: &[u8]) -> Result<Entries, Error> {
    let mut entries = Entries::new();
    while !data.is_empty() {
        let [name, secret] = [field(&mut data)?, field(&mut data)?];
        let name = std::str::from_utf8(name).map_err(|_| Error::Format)?;
        entries.insert(name.into(), Zeroizing::new(secret.to_vec()));
    }
    Ok(entries)
}
fn field<'a>(data: &mut &'a [u8]) -> Result<&'a [u8], Error> {
    let len = number(data)?;
    take(data, len as usize)
}
pub fn number(data: &mut &[u8]) -> Result<u32, Error> {
    take(data, 4)?.try_into().map(u32::from_be_bytes).map_err(|_| Error::Format)
}
pub fn take<'a>(data: &mut &'a [u8], len: usize) -> Result<&'a [u8], Error> {
    let (head, rest) = data.split_at_checked(len).ok_or(Error::Format)?;
    *data = rest;
    Ok(head)
}
