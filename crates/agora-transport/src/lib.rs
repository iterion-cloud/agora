//! Carries the requests of `agora-client` to a relay over HTTPS, and gets the token of
//! a device. See `docs/transport.md`.
#![cfg(unix)]

mod link;
mod shared;
mod sign_in;
mod tls;
mod token;
mod wait;

pub use link::Failure;
pub use rustls::{NamedGroup, pki_types};
pub use shared::SharedHttps;
pub use sign_in::{Approval, Code, Device, Door, Granted, NoToken, SignIn};
pub use token::Token;

use agora_client::{Error, Transport};
use link::Link;
use pki_types::CertificateDer;
use std::{
    fmt,
    sync::{Mutex, PoisonError},
    time::Duration,
};

/// What the host may set. The default is right for a relay on the internet.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Private authorities, trusted beside the public ones.
    pub authorities: Vec<CertificateDer<'static>>,
    /// Also accept a server without a hybrid group, by P-384 alone. What is said then can be
    /// read by whoever records it today and has a quantum computer later.
    pub accept_classical_key_exchange: bool,
    /// Also accept signatures of P-256 in certificates and handshakes. Whoever breaks that
    /// curve can pass for the relay and take the token.
    pub accept_p256_certificates: bool,
    /// To find the address of the server, then to reach it and agree on keys.
    pub connect: Duration,
    /// Until the answer starts.
    pub answer: Duration,
    /// The same for a wait. Longer than the `wait_seconds` of the relay.
    pub wait: Duration,
    /// To send a whole body, and to receive one.
    pub transfer: Duration,
    /// The largest answer.
    pub answer_bytes: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            authorities: vec![],
            accept_classical_key_exchange: false,
            accept_p256_certificates: false,
            connect: Duration::from_secs(10),
            answer: Duration::from_secs(30),
            wait: Duration::from_secs(75),
            transfer: Duration::from_secs(120),
            // A full page is about 11 MiB.
            answer_bytes: 16 * 1024 * 1024,
        }
    }
}

/// What the host gave cannot be used, for this reason. It repeats nothing of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid(pub(crate) &'static str);

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Invalid {}

/// A relay at its address, for one device. Several threads may use it at once.
pub struct Https {
    link: Link,
    last: Mutex<Option<Failure>>,
}

impl Https {
    /// `address` is what every path of `docs/relay.md` follows.
    pub fn new(address: &str, token: &Token, settings: &Settings) -> Result<Self, Invalid> {
        let link = Link::new(address, Some(token), settings, settings.answer_bytes)?;
        Ok(Self { link, last: Mutex::default() })
    }

    /// The key exchange of the connection that carried the last request, as its handshake
    /// says it.
    pub fn key_exchange(&self) -> Option<NamedGroup> {
        self.link.key_exchange()
    }

    /// Why the last request had no answer to give. `agora-client` only says `Transport` or
    /// `Protocol`.
    pub fn last_failure(&self) -> Option<Failure> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Failure> {
        let result = self.link.send(method, path, body);
        let last = result.as_ref().err().cloned();
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = last;
        result.map(|(status, mut body)| (status, std::mem::take(&mut *body)))
    }
}

impl fmt::Debug for Https {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Https").field("address", &self.link.address()).finish_non_exhaustive()
    }
}

impl Transport for Https {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Error> {
        Ok(self.send(method, path, body)?)
    }
}
