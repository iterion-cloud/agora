//! The keyring of the system, which keeps one key per vault.
use crate::Error;
use zeroize::Zeroizing;

pub trait Keyring: Sync {
    fn get(&self, entry: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error>;
    fn set(&self, entry: &str, key: &[u8; 32]) -> Result<(), Error>;
    /// An entry that is not there is removed already.
    fn remove(&self, entry: &str) -> Result<(), Error>;
}

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("agora-vault knows the keyrings of Linux and macOS only");
pub use system::System;
