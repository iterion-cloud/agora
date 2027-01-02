//! Canonical request bodies for the private shared channel endpoint.
//! Obtain the nonce on the same pinned service. Never follow a redirect.
use crate::{Action, Challenge, Error, PROFILE, Peer, Role, Scope, Status, event};
use agora_contract::{
    ids::{Digest, LogId, Number, RequestId},
    relay::{Append, Kind, PAGE_BYTES},
};
use agora_core::keys::Seed;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

const DOMAIN: &[u8] = b"agora.federation/request/1-experimental\0";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub origin: String,
    pub principal: String,
    pub device: String,
    pub membership: String,
}

pub enum Command {
    Read(Number),
    Wait(Number),
    Append(Append),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    profile: String,
    log: LogId,
    head: Digest,
    action: String,
    caller: Identity,
    invite: String,
    epoch: u64,
    after: Number,
    note: Option<Append>,
    challenge: String,
}

#[derive(Serialize)]
struct Request {
    operation: Operation,
    signature: String,
}

impl Operation {
    /// Build this from the original work item and the current service challenge.
    /// The caller of prepare supplies the authenticated local identity.
    pub fn prepare(
        peer: &Peer,
        scope: &Scope,
        caller: Identity,
        command: Command,
        challenge: [u8; 32],
    ) -> Result<Self, Error> {
        let active = peer.active()?;
        if *scope != Scope::from(active) {
            return Err(Error::Scope);
        }
        let (action, after, note) = match command {
            Command::Read(n) => ("read", n, None),
            Command::Wait(n) => ("wait", n, None),
            Command::Append(n) => ("append", 0.into(), Some(n)),
        };
        let op = Self {
            profile: PROFILE.to_owned(),
            log: scope.log.clone(),
            head: active.digest(),
            action: action.to_owned(),
            caller,
            invite: scope.invite.clone(),
            epoch: scope.epoch,
            after,
            note,
            challenge: STANDARD.encode(challenge),
        };
        op.check(peer)?;
        Ok(op)
    }

    fn check(&self, peer: &Peer) -> Result<Role, Error> {
        let e = peer.active()?;
        let i = &self.caller;
        if self.profile != PROFILE
            || self.head != e.digest()
            || self.log != e.log
            || self.invite != e.invite
            || self.epoch != e.epoch
            || [&i.principal, &i.device, &i.membership].iter().any(|id| !event::identifier(id))
            || !STANDARD.decode(&self.challenge).is_ok_and(|v| v.len() == 32)
        {
            return Err(Error::Scope);
        }
        match (self.action.as_str(), &self.note) {
            ("append", Some(n))
                if self.after.get() == 0
                    && n.kind == Kind::Note
                    && n.payload.as_bytes().len() <= PAGE_BYTES => {}
            ("read" | "wait", None) => {}
            _ => return Err(Error::Scope),
        }
        if i.origin == e.host {
            Ok(Role::Host)
        } else if i.origin == e.peer
            && i.principal == e.principal
            && i.device == e.device
            && i.membership == e.membership
        {
            Ok(Role::Peer)
        } else {
            Err(Error::Denied)
        }
    }

    fn signing_bytes(&self) -> Result<Vec<u8>, Error> {
        let mut bytes = DOMAIN.to_vec();
        serde_json::to_writer(&mut bytes, self).map_err(|_| Error::Scope)?;
        Ok(bytes)
    }

    /// Recheck both authorities immediately before signing. Keep the original
    /// request ID and ciphertext for a retry, but prepare a new challenge.
    pub fn encode(
        self,
        peer: &mut Peer,
        device: &Seed,
        now: u64,
        live: impl FnOnce(&Challenge) -> Option<Status>,
    ) -> Result<Vec<u8>, Error> {
        let role = self.check(peer)?;
        let scope = Scope::from(peer.active()?);
        let (action, request) = if let Some(n) = &self.note {
            (Action::Append, n.request.clone())
        } else {
            let id: RequestId =
                agora_core::ids::request(&agora_awslc::AwsLc).map_err(|_| Error::Proof)?;
            (Action::Read, id)
        };
        peer.authorize(&scope, role, action, &request, now, live)?;
        let signature = event::sign(device, &self.signing_bytes()?)?;
        serde_json::to_vec(&Request { operation: self, signature }).map_err(|_| Error::Scope)
    }
}

/// Check the exact bytes at an interop boundary without granting access.
pub fn canonical_input(data: &[u8]) -> bool {
    let Some(body) = data.strip_prefix(DOMAIN) else { return false };
    serde_json::from_slice::<Operation>(body)
        .is_ok_and(|op| op.signing_bytes().is_ok_and(|v| v == data))
}
