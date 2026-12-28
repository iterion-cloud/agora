//! What an owner confirms, sealed with the key that signs nothing else.
//!
//! The directory gives a person's device a second key, `authority`, which signs
//! only what its owner has just confirmed. A policy, the configuration of an
//! agent and the approval of a draft are signed with it here. The key that signs
//! entries all day is never enough: a reader refuses it.

use agora_contract::{
    config::Active,
    ids::{AgentId, Payload},
    message::{Approval, Scope},
    policy::Policy,
};
use openmls_traits::{crypto::OpenMlsCrypto, types::CryptoError};

use crate::keys::Seed;

/// The key that signs only what its owner has just confirmed.
#[derive(Clone, Copy, Debug)]
pub struct Authority<'a>(pub &'a Seed);

impl Authority<'_> {
    /// The content of the group's extension: a policy and its signature.
    pub fn policy<P: OpenMlsCrypto>(&self, p: &P, policy: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let signature = self.0.sign(p, &Policy::to_sign(policy))?;
        Ok(Policy::seal(policy, &signature))
    }

    /// What the home of an agent carries: a configuration and its signature.
    pub fn configuration<P: OpenMlsCrypto>(
        &self,
        p: &P,
        active: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let signature = self.0.sign(p, &Active::to_sign(active))?;
        Ok(Active::seal(active, &signature))
    }

    /// What lets one draft of one agent go, and how far.
    pub fn approval<P: OpenMlsCrypto>(
        &self,
        p: &P,
        agent: &AgentId,
        scope: Scope,
        draft: &[u8],
    ) -> Result<Payload, CryptoError> {
        let signature = self.0.sign(p, &Approval::to_sign(agent, scope, draft))?;
        Payload::try_from(signature).map_err(|_| CryptoError::InvalidLength)
    }
}
