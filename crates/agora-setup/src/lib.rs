//! What brings a person and their devices in: the codes they write on paper, the settings of
//! a device, and what goes through the relay and by hand. See `docs/setup.md`.
#![cfg(unix)]
pub mod deposit;
pub mod enrol;
pub mod lines;
pub mod notebook;
pub mod paper;
pub mod relay;
pub mod settings;
mod signs;

use agora_core::keys::{Key, Pair, Seed};
use openmls_traits::types::CryptoError;

/// The pair of this seed: its public key is found again, so the seed alone is enough to keep.
pub fn pair(seed: Seed) -> Result<Pair, CryptoError> {
    let key = Key::from_bytes(&agora_awslc::public_key(seed.as_bytes())?)?;
    Ok(Pair { seed, key })
}
