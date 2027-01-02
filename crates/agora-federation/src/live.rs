//! Require fresh approval for the specific operation, under *both* pins.
use crate::{
    Error, Event, Peer, Right, Role,
    event::{check_signature, sign},
};
use agora_awslc::AwsLc;
use agora_contract::{
    Fields,
    ids::{Digest, LogId, RequestId},
};
use agora_core::{ids, keys::Seed};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Taken from the caller's own records. A queued operation keeps its original
/// scope even after a later invitation of the same principal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub log: LogId,
    pub invite: String,
    pub principal: String,
    pub device: String,
    pub membership: String,
    pub epoch: u64,
}

impl From<&Event> for Scope {
    fn from(e: &Event) -> Self {
        Self {
            log: e.log.clone(),
            invite: e.invite.clone(),
            principal: e.principal.clone(),
            device: e.device.clone(),
            membership: e.membership.clone(),
            epoch: e.epoch,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Read,
    Append,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Challenge {
    pub head: Digest,
    pub caller: Role,
    pub action: Action,
    pub request: RequestId,
    pub now: u64,
    pub nonce: RequestId,
}

impl Challenge {
    /// Each operator must compare head with its own latest authorised record,
    /// check the admission, local policy and the device before signing.
    pub fn to_sign(&self, role: Role) -> Vec<u8> {
        Fields::new("agora.federation/status/1-experimental")
            .bytes(role.bytes())
            .bytes(self.head.as_bytes())
            .bytes(self.caller.bytes())
            .bytes(match self.action {
                Action::Read => b"read",
                Action::Append => b"append",
            })
            .bytes(self.request.as_str().as_bytes())
            .number(self.now)
            .bytes(self.nonce.as_str().as_bytes())
            .done()
    }

    pub fn sign(&self, role: Role, key: &Seed) -> Result<String, Error> {
        sign(key, &self.to_sign(role))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub host_signature: String,
    pub peer_signature: String,
}

impl Peer {
    /// Call the two live authorities only after checking the locally known
    /// scope. A host failure, peer failure or unusable proof suspends work.
    /// No reusable permit is returned.
    pub fn authorize(
        &mut self,
        scope: &Scope,
        caller: Role,
        action: Action,
        request: &RequestId,
        now: u64,
        live: impl FnOnce(&Challenge) -> Option<Status>,
    ) -> Result<(), Error> {
        self.check_time(now)?;
        let admission = self.active()?;
        if Scope::from(admission) != *scope
            || (caller == Role::Peer && action == Action::Append && admission.right != Right::Write)
        {
            return Err(Error::Denied);
        }
        let remaining = admission.expires.min(self.pairing.expires) - now;
        let started = Instant::now();
        let challenge = Challenge {
            head: admission.digest(),
            caller,
            action,
            request: request.clone(),
            now,
            nonce: ids::request(&AwsLc).map_err(|_| Error::Suspended)?,
        };
        let status = live(&challenge).ok_or(Error::Suspended)?;
        for (role, signature) in
            [(Role::Host, status.host_signature), (Role::Peer, status.peer_signature)]
        {
            check_signature(self.pairing.key(role), &challenge.to_sign(role), &signature)
                .map_err(|_| Error::Suspended)?;
        }
        if started.elapsed() >= Duration::from_secs(remaining.min(2)) {
            return Err(Error::Suspended);
        }
        self.check()
    }
}
