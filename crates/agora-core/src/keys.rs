//! The keys of Agora: who holds which, and what each one signs.
//!
//! Every format of `/0` names ML-DSA-87 (FIPS 204), with an empty context. So
//! no key says which algorithm it is for, and no reader has to ask: another
//! one would be another version of the formats.

use std::fmt;

use agora_contract::{
    directory::{self, Level, Own},
    ids::{DeviceId, Digest},
};
use openmls_traits::{
    crypto::OpenMlsCrypto,
    types::{CryptoError, SignatureScheme},
};
use zeroize::Zeroizing;

use crate::seal::Authority;

/// The length of a public key, which the directory names by its fingerprint.
pub use agora_contract::directory::KEY_BYTES;
/// The length of a signature.
pub use agora_contract::frame::SIGNATURE_BYTES;

/// The length of a private key: the seed ML-DSA-87 derives a key pair from.
pub const SEED_BYTES: usize = 32;

/// The signature of every format of `/0`.
pub(crate) const SIGNATURE: SignatureScheme = SignatureScheme::MLDSA87;

/// A private key: the seed that ML-DSA-87 derives a key pair from. It is erased
/// when it is dropped, and nothing prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct Seed(Zeroizing<[u8; SEED_BYTES]>);

impl fmt::Debug for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Seed(..)")
    }
}

impl Seed {
    /// As a vault kept it.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CryptoError> {
        let seed = <[u8; SEED_BYTES]>::try_from(bytes).map_err(|_| CryptoError::InvalidLength)?;
        Ok(Self(Zeroizing::new(seed)))
    }

    /// For a vault to keep. Nothing else reads it.
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_slice()
    }

    pub fn sign<P: OpenMlsCrypto>(&self, p: &P, message: &[u8]) -> Result<Vec<u8>, CryptoError> {
        p.sign(SIGNATURE, message, self.as_bytes())
    }
}

/// A public key: 2592 bytes, which the directory names by their SHA-384.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Key(Box<[u8]>);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({})", self.fingerprint())
    }
}

impl Key {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CryptoError> {
        if bytes.len() != KEY_BYTES {
            return Err(CryptoError::InvalidLength);
        }
        Ok(Self(bytes.into()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// How the directory names it.
    pub fn fingerprint(&self) -> Digest {
        directory::fingerprint(self.as_bytes())
    }
}

/// Whether `signature` holds: `key` signed `signed`.
pub fn holds<P: OpenMlsCrypto>(p: &P, key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
    signature.len() == SIGNATURE_BYTES
        && key.len() == KEY_BYTES
        && p.verify_signature(SIGNATURE, signed, key, signature).is_ok()
}

/// A key pair: a seed, and the key it derives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    pub seed: Seed,
    pub key: Key,
}

/// The public key is not the one the seed derives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mismatch;

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the public key is not the one this seed derives")
    }
}

impl std::error::Error for Mismatch {}

impl Pair {
    /// Draws a new pair.
    pub fn generate<P: OpenMlsCrypto>(p: &P) -> Result<Self, CryptoError> {
        let (seed, key) = p.signature_key_gen(SIGNATURE)?;
        let short = |_| CryptoError::InvalidLength;
        Ok(Self {
            seed: Seed::from_bytes(&seed).map_err(short)?,
            key: Key::from_bytes(&key).map_err(short)?,
        })
    }

    /// A pair as a vault kept it. The seed signs once, and the key is asked
    /// whether it holds: a key of another pair never does.
    pub fn restore<P: OpenMlsCrypto>(p: &P, seed: Seed, key: Key) -> Result<Self, Mismatch> {
        const ONCE: &[u8] = b"agora key pair";
        let signature = seed.sign(p, ONCE).map_err(|_| Mismatch)?;
        if holds(p, key.as_bytes(), ONCE, &signature) {
            Ok(Self { seed, key })
        } else {
            Err(Mismatch)
        }
    }
}

/// A person's device and its two keys.
///
/// `key` signs all day, in its owner's name: the entries, and in the groups.
/// `authority` signs lines of the directory, and only what its owner has just
/// confirmed. `level` says whether an agent runs under the same account of the
/// same machine; those who let the device in fix it here, and nowhere else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonDevice {
    pub id: DeviceId,
    pub level: Level,
    pub key: Pair,
    pub authority: Pair,
}

impl PersonDevice {
    /// What a line of the directory says of it.
    pub fn own(&self) -> Own {
        Own {
            device: self.id.clone(),
            level: self.level,
            key: self.key.key.fingerprint(),
            authority: self.authority.key.fingerprint(),
        }
    }

    /// With the key that signs only what its owner confirms.
    pub fn authority(&self) -> Authority<'_> {
        Authority(&self.authority.seed)
    }
}

/// A machine where an agent runs. It has one key: an agent signs no line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub id: DeviceId,
    pub key: Pair,
}

/// The key of an organisation. Its holder signs the first line, people in, and
/// the checkpoints. The key never goes to a server: a holder keeps it away from
/// every network, and any device posts what it signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Organisation(pub Pair);

/// A recovery code: a key a person wrote down. It serves once: the line it
/// signs names the next one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code(pub Pair);
