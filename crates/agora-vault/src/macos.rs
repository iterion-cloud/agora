//! The login keychain of macOS. The system may ask the person at the screen.
use super::Keyring;
use crate::Error;
use security_framework::{
    base,
    passwords::{PasswordOptions, delete_generic_password, generic_password, set_generic_password},
};
use std::time::Duration;
use zeroize::Zeroizing;

const SERVICE: &str = "agora-vault";
// From `SecBase.h`.
const NOT_FOUND: i32 = -25300;
const NOT_AVAILABLE: i32 = -25291;
const NO_DEFAULT_KEYCHAIN: i32 = -25307;
const INTERACTION_NOT_ALLOWED: i32 = -25308;

pub struct System;
impl Keyring for System {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        match generic_password(PasswordOptions::new_generic_password(SERVICE, entry)) {
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            found => found.map(|key| Some(Zeroizing::new(key))).map_err(refusal),
        }
    }
    fn set(&self, entry: &str, key: &[u8; 32]) -> Result<(), Error> {
        set_generic_password(SERVICE, entry, key).map_err(refusal)
    }
    fn remove(&self, entry: &str) -> Result<(), Error> {
        match delete_generic_password(SERVICE, entry) {
            Err(e) if e.code() != NOT_FOUND => Err(refusal(e)),
            _ => Ok(()),
        }
    }
    fn settles(&self) -> Duration {
        Duration::ZERO
    }
}
fn refusal(e: base::Error) -> Error {
    match e.code() {
        NOT_AVAILABLE | NO_DEFAULT_KEYCHAIN => Error::KeyringAbsent,
        INTERACTION_NOT_ALLOWED => Error::KeyringLocked,
        code => Error::KeyringRefused(format!("OSStatus {code}")),
    }
}
