//! Stand-ins for the cryptography and the identifiers, for the tests that walk
//! whole histories.

use agora_contract::directory::fingerprint;
use std::fmt::Debug;

/// Not a key: a policy does not look at its size.
pub fn key(name: &str) -> Vec<u8> {
    name.into()
}

/// Not a signature either: a digest of the key and of what is signed, repeated.
pub fn sign(key: &[u8], signed: &[u8]) -> Vec<u8> {
    let digest = fingerprint(&[key, signed].concat());
    let mut signature = digest.as_bytes().repeat(4627 / digest.as_bytes().len() + 1);
    signature.truncate(4627);
    signature
}

pub fn holds(key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
    signature == sign(key, signed)
}

pub fn id<T: TryFrom<String, Error: Debug>>(name: &str) -> T {
    let hex: String = name.bytes().map(|b| format!("{b:02x}")).collect();
    T::try_from(format!("{hex:0<32}")).unwrap()
}
