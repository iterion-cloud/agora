//! An operator signs the typed Fields encoding, independent of JSON field order.

use crate::{Error, PROFILE};
use agora_awslc::AwsLc;
use agora_contract::{
    Fields,
    ids::{DeviceId, Digest, LogId},
};
use agora_core::keys::{Key, SIGNATURE_BYTES, Seed, holds};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha384};

pub(crate) const MAX: u64 = (1 << 53) - 1;

pub(crate) fn identifier(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn digest(data: &[u8]) -> Digest {
    Digest::from(<[u8; 48]>::from(Sha384::digest(data)))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Invite,
    Accept,
    Withdraw,
    Cancel,
    Resume,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Right {
    Read,
    Write,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Host,
    Peer,
}
impl Role {
    pub(crate) fn bytes(self) -> &'static [u8] {
        match self {
            Self::Host => b"host",
            Self::Peer => b"peer",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Host => Self::Peer,
            Self::Peer => Self::Host,
        }
    }
}

/// Configured locally. Never take either verification key from a presented event.
#[derive(Clone)]
pub struct Pairing {
    pub host: String,
    pub peer: String,
    pub log: LogId,
    pub host_key: Key,
    pub peer_key: Key,
    pub expires: u64,
}

impl Pairing {
    pub(crate) fn check(&self) -> Result<(), Error> {
        if self.host == self.peer
            || self.host_key == self.peer_key
            || !identifier(&self.host)
            || !identifier(&self.peer)
            || !(1..=MAX).contains(&self.expires)
        {
            return Err(Error::Scope);
        }
        Ok(())
    }

    pub(crate) fn key(&self, role: Role) -> &Key {
        match role {
            Role::Host => &self.host_key,
            Role::Peer => &self.peer_key,
        }
    }

    pub(crate) fn binding(&self) -> Vec<u8> {
        Fields::new("agora.federation/store/1-experimental")
            .bytes(PROFILE.as_bytes())
            .bytes(self.host.as_bytes())
            .bytes(self.peer.as_bytes())
            .bytes(self.log.as_str().as_bytes())
            .bytes(self.host_key.fingerprint().as_bytes())
            .bytes(self.peer_key.fingerprint().as_bytes())
            .number(self.expires)
            .done()
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub profile: String,
    pub host: String,
    pub peer: String,
    pub log: LogId,
    pub seq: u64,
    pub previous: Digest,
    pub op: Op,
    pub invite: String,
    pub principal: String,
    pub device: String,
    pub membership: String,
    pub expires: u64,
    pub right: Right,
    pub epoch: u64,
    pub local: DeviceId,
    pub cutoff: u64,
    pub time: u64,
}

impl Event {
    pub(crate) fn check(&self) -> Result<(), Error> {
        if self.profile != PROFILE
            || self.host == self.peer
            || self.local.as_str() == self.device
            || self.seq == 0
            || self.expires == 0
            || [self.seq, self.expires, self.epoch, self.cutoff, self.time].iter().any(|&v| v > MAX)
            || [
                &self.host,
                &self.peer,
                &self.invite,
                &self.principal,
                &self.device,
                &self.membership,
            ]
            .iter()
            .any(|id| !identifier(id))
        {
            return Err(Error::Scope);
        }
        Ok(())
    }

    pub(crate) fn check_scope(&self, pair: &Pairing) -> Result<(), Error> {
        self.check()?;
        if self.host != pair.host
            || self.peer != pair.peer
            || self.log != pair.log
            || self.expires > pair.expires
            || (self.time >= pair.expires && !matches!(self.op, Op::Withdraw | Op::Cancel))
        {
            return Err(Error::Scope);
        }
        Ok(())
    }

    fn encoded(&self) -> Vec<u8> {
        let op: &[u8] = match self.op {
            Op::Invite => b"invite",
            Op::Accept => b"accept",
            Op::Withdraw => b"withdraw",
            Op::Cancel => b"cancel",
            Op::Resume => b"resume",
        };
        Fields::new("agora.federation/event/1-experimental")
            .bytes(self.profile.as_bytes())
            .bytes(self.host.as_bytes())
            .bytes(self.peer.as_bytes())
            .bytes(self.log.as_str().as_bytes())
            .number(self.seq)
            .bytes(self.previous.to_string().as_bytes())
            .bytes(op)
            .bytes(self.invite.as_bytes())
            .bytes(self.principal.as_bytes())
            .bytes(self.device.as_bytes())
            .bytes(self.membership.as_bytes())
            .number(self.expires)
            .bytes(match self.right {
                Right::Read => b"read",
                Right::Write => b"write",
            })
            .number(self.epoch)
            .bytes(self.local.as_str().as_bytes())
            .number(self.cutoff)
            .number(self.time)
            .done()
    }

    pub fn to_sign(&self, role: Role) -> Vec<u8> {
        Fields::new("agora.federation/signature/1-experimental")
            .bytes(role.bytes())
            .bytes(&self.encoded())
            .done()
    }

    pub fn digest(&self) -> Digest {
        digest(&self.encoded())
    }
}

pub(crate) fn sign(key: &Seed, data: &[u8]) -> Result<String, Error> {
    Ok(STANDARD.encode(key.sign(&AwsLc, data).map_err(|_| Error::Proof)?))
}

pub(crate) fn check_signature(key: &Key, data: &[u8], signature: &str) -> Result<(), Error> {
    if signature.len() != SIGNATURE_BYTES.div_ceil(3) * 4 {
        return Err(Error::Proof);
    }
    let bytes = STANDARD.decode(signature).map_err(|_| Error::Proof)?;
    if !holds(&AwsLc, key.as_bytes(), data, &bytes) {
        return Err(Error::Proof);
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedEvent {
    pub event: Event,
    pub host_signature: String,
    pub peer_signature: String,
}

impl SignedEvent {
    /// Convenience for a local lab. Independent signers each sign only their role's input.
    pub fn sign(event: &Event, host: &Seed, peer: Option<&Seed>) -> Result<Self, Error> {
        event.check()?;
        if peer.is_some() != (event.op == Op::Accept) {
            return Err(Error::Proof);
        }
        Ok(Self {
            event: event.clone(),
            host_signature: sign(host, &event.to_sign(Role::Host))?,
            peer_signature: peer
                .map(|s| sign(s, &event.to_sign(Role::Peer)))
                .transpose()?
                .unwrap_or_default(),
        })
    }

    /// Check both operator pins and the signatures. Only Peer::observe decides ordering.
    pub fn verify(&self, pairing: &Pairing) -> Result<(), Error> {
        pairing.check()?;
        let e = &self.event;
        e.check_scope(pairing)?;
        check_signature(&pairing.host_key, &e.to_sign(Role::Host), &self.host_signature)?;
        if e.op == Op::Accept {
            check_signature(&pairing.peer_key, &e.to_sign(Role::Peer), &self.peer_signature)?;
        } else if !self.peer_signature.is_empty() {
            return Err(Error::Proof);
        }
        Ok(())
    }
}
