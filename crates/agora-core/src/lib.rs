//! What takes a key in Agora. `agora-contract` says what the bytes mean and
//! refuses the ones that mean nothing; this crate signs them, checks their
//! signatures, and keeps what a client must remember to do so.
//!
//! Nothing here is read, written or drawn by chance on its own. The caller gives
//! a provider, the interface OpenMLS asks of one, and the core answers with what
//! is to be sent or kept. A private key never stays in it: every call names the
//! key it signs with.

pub mod directory;
pub mod frame;
pub mod group;
pub mod ids;
pub mod keys;
pub mod outgoing;
pub mod seal;
pub mod secrets;

pub use keys::{Code, Machine, Organisation, PersonDevice};

use openmls_traits::{crypto::OpenMlsCrypto, random::OpenMlsRand};

/// What the core is given to act: the primitives of OpenMLS, and a generator.
pub trait Source: OpenMlsCrypto + OpenMlsRand {}
impl<T: OpenMlsCrypto + OpenMlsRand> Source for T {}

/// The check every reader of the formats asks for: the key, what is signed, and
/// the signature.
pub fn holds<P: OpenMlsCrypto>(p: &P, key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
    keys::holds(p, key, signed, signature)
}
