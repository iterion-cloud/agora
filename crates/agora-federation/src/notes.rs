//! Two independent OpenMLS endpoints for one particular admission. A new
//! acceptance starts a fresh group and never releases the old group secrets.
use crate::{
    Action, Challenge, Error, Event, Op, Peer, Right, Role, Scope, Status,
    event::{check_signature, digest, sign},
};
use agora_awslc::AwsLc;
use agora_client::Provider;
use agora_contract::relay::{PAGE_BYTES, Position};
use agora_contract::{
    Fields,
    ids::{Digest, RequestId},
};
use agora_core::{
    group::SUITE,
    keys::{Key, Pair, Seed, holds},
};
use openmls::prelude::{tls_codec::DeserializeBytes as _, *};
use openmls_traits::{
    OpenMlsProvider,
    signatures::{Signer, SignerError},
    types::SignatureScheme,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

struct Signing<'a>(&'a Seed);
impl Signer for Signing<'_> {
    fn sign(&self, data: &[u8]) -> Result<Vec<u8>, SignerError> {
        self.0.sign(&AwsLc, data).map_err(|_| SignerError::SigningError)
    }

    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::MLDSA87
    }
}

fn capabilities() -> Capabilities {
    Capabilities::builder()
        .ciphersuites(vec![SUITE])
        .credentials(vec![CredentialType::Basic])
        .build()
}

fn binding(peer: &Peer) -> Result<Digest, Error> {
    Ok(digest(
        &Fields::new("agora.federation/group/1-experimental")
            .bytes(&peer.pairing.binding())
            .bytes(peer.active()?.digest().as_bytes())
            .done(),
    ))
}

fn attestation(group: &Digest, role: Role, key: &[u8]) -> Vec<u8> {
    Fields::new("agora.federation/device/1-experimental")
        .bytes(group.as_bytes())
        .bytes(role.bytes())
        .bytes(key)
        .done()
}

fn verify_device(
    peer: &Peer,
    group: &Digest,
    role: Role,
    key: &[u8],
    credential: &Credential,
) -> Result<(), Error> {
    if credential.credential_type() != CredentialType::Basic
        || key == peer.pairing.host_key.as_bytes()
        || key == peer.pairing.peer_key.as_bytes()
        || !holds(
            &AwsLc,
            peer.pairing.key(role).as_bytes(),
            &attestation(group, role, key),
            credential.serialized_content(),
        )
    {
        return Err(Error::Proof);
    }
    Ok(())
}

/// One device. Each endpoint owns its OpenMLS provider and key material.
pub struct Endpoint {
    provider: Provider,
    role: Role,
    pair: Pair,
    credential: CredentialWithKey,
    group: Digest,
}

impl Endpoint {
    /// The local operator attests the device key for this exact admission.
    /// The attestation callback must independently check the device's identity.
    pub fn new(
        peer: &Peer,
        role: Role,
        pair: Pair,
        attest: impl FnOnce(&[u8]) -> Result<Vec<u8>, Error>,
    ) -> Result<Self, Error> {
        let group = binding(peer)?;
        let pair = Pair::restore(&AwsLc, pair.seed, pair.key).map_err(|_| Error::Proof)?;
        let key = pair.key.as_bytes();
        let signature = attest(&attestation(&group, role, key))?;
        let credential = CredentialWithKey {
            credential: BasicCredential::new(signature).into(),
            signature_key: key.to_vec().into(),
        };
        verify_device(peer, &group, role, key, &credential.credential)?;
        Ok(Self { provider: Provider::default(), role, pair, credential, group })
    }

    fn check(&self, peer: &Peer) -> Result<(), Error> {
        if binding(peer)? != self.group {
            return Err(Error::Scope);
        }
        Ok(())
    }

    /// Reopen the guest's pending key package under the original device key.
    /// No new attestation or second package is issued on retry.
    pub fn resume(peer: &Peer, pair: Pair) -> Result<Self, Error> {
        let group = binding(peer)?;
        let saved = peer
            .history
            .handshake
            .as_ref()
            .filter(|h| h.group == group && h.guest.is_some())
            .ok_or(Error::Group)?;
        let pair = Pair::restore(&AwsLc, pair.seed, pair.key).map_err(|_| Error::Proof)?;
        let package = Self::open_package(peer, &group, &saved.package)?;
        let leaf = package.leaf_node();
        if leaf.signature_key().as_slice() != pair.key.as_bytes() {
            return Err(Error::Proof);
        }
        let credential = CredentialWithKey {
            credential: leaf.credential().clone(),
            signature_key: leaf.signature_key().clone(),
        };
        Ok(Self { provider: Provider::default(), role: Role::Peer, pair, credential, group })
    }

    /// The peer prepares a single-use OpenMLS key package. Record both halves
    /// before releasing the public package. Another call returns identical bytes.
    pub fn package(&self, peer: &mut Peer) -> Result<Vec<u8>, Error> {
        self.check(peer)?;
        if self.role != Role::Peer || peer.history.groups.iter().any(|g| g.role == self.role) {
            return Err(Error::Denied);
        }
        if let Some(saved) = &peer.history.handshake {
            let kp = Self::open_package(peer, &self.group, &saved.package)?;
            if saved.group != self.group
                || saved.guest.is_none()
                || kp.leaf_node().signature_key().as_slice() != self.pair.key.as_bytes()
                || kp.leaf_node().credential() != &self.credential.credential
            {
                return Err(Error::Conflict);
            }
            return Ok(saved.package.clone());
        }
        let package = KeyPackage::builder()
            .leaf_node_capabilities(capabilities())
            .build(SUITE, &self.provider, &Signing(&self.pair.seed), self.credential.clone())
            .map_err(|_| Error::Group)?;
        let bytes =
            MlsMessageOut::from(package.into_key_package()).to_bytes().map_err(|_| Error::Group)?;
        let guest = Stored::capture(self.role, &self.provider)?;
        peer.history.handshake = Some(Handshake {
            group: self.group,
            package: bytes.clone(),
            guest: Some(guest),
            welcome: None,
        });
        peer.commit()?;
        Ok(bytes)
    }

    fn open_package(peer: &Peer, group: &Digest, bytes: &[u8]) -> Result<KeyPackage, Error> {
        if bytes.len() > PAGE_BYTES {
            return Err(Error::Scope);
        }
        let MlsMessageBodyIn::KeyPackage(input) =
            MlsMessageIn::tls_deserialize_exact_bytes(bytes).map_err(|_| Error::Group)?.extract()
        else {
            return Err(Error::Group);
        };
        let package = input.validate(&AwsLc, ProtocolVersion::Mls10).map_err(|_| Error::Group)?;
        if package.ciphersuite() != SUITE || package.last_resort() {
            return Err(Error::Group);
        }
        let leaf = package.leaf_node();
        verify_device(peer, group, Role::Peer, leaf.signature_key().as_slice(), leaf.credential())?;
        Ok(package)
    }

    /// The host checks B's device credential and returns the MLS Welcome.
    pub fn invite(self, peer: &mut Peer, bytes: &[u8]) -> Result<(Channel, Vec<u8>), Error> {
        self.check(peer)?;
        if self.role != Role::Host {
            return Err(Error::Denied);
        }
        let package = Self::open_package(peer, &self.group, bytes)?;
        if package.leaf_node().signature_key().as_slice() == self.pair.key.as_bytes() {
            return Err(Error::Group);
        }
        let config = MlsGroupCreateConfig::builder()
            .ciphersuite(SUITE)
            .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .use_ratchet_tree_extension(true)
            .capabilities(capabilities())
            .build();
        let signer = Signing(&self.pair.seed);
        let mut inner = MlsGroup::new_with_group_id(
            &self.provider,
            &signer,
            &config,
            GroupId::from_slice(self.group.as_bytes()),
            self.credential.clone(),
        )
        .map_err(|_| Error::Group)?;
        let (_, welcome, _) =
            inner.add_members(&self.provider, &signer, &[package]).map_err(|_| Error::Group)?;
        inner.merge_pending_commit(&self.provider).map_err(|_| Error::Group)?;
        let welcome = welcome.to_bytes().map_err(|_| Error::Group)?;
        Ok((self.install(peer, inner, Some((bytes, &welcome)))?, welcome))
    }

    /// The guest checks A's device credential, the exact group and its two members.
    pub fn join(mut self, peer: &mut Peer, welcome: &[u8]) -> Result<Channel, Error> {
        self.check(peer)?;
        if self.role != Role::Peer {
            return Err(Error::Denied);
        }
        if welcome.len() > PAGE_BYTES {
            return Err(Error::Scope);
        }
        let saved = peer
            .history
            .handshake
            .as_ref()
            .filter(|h| h.group == self.group)
            .ok_or(Error::Group)?;
        self.provider = saved.guest.as_ref().ok_or(Error::Group)?.restore()?;
        let MlsMessageBodyIn::Welcome(input) =
            MlsMessageIn::tls_deserialize_exact_bytes(welcome).map_err(|_| Error::Group)?.extract()
        else {
            return Err(Error::Group);
        };
        let config = MlsGroupJoinConfig::builder()
            .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .use_ratchet_tree_extension(true)
            .build();
        let staged = StagedWelcome::build_from_welcome(&self.provider, &config, input)
            .and_then(|join| join.build())
            .map_err(|_| Error::Group)?;
        let ctx = staged.group_context();
        let sender = staged.welcome_sender().map_err(|_| Error::Group)?;
        let key = sender.signature_key().as_slice();
        if ctx.ciphersuite() != SUITE
            || ctx.group_id().as_slice() != self.group.as_bytes()
            || ctx.epoch().as_u64() != 1
            || key == self.pair.key.as_bytes()
            || staged.members().count() != 2
            || !staged.members().any(|m| {
                m.signature_key == self.pair.key.as_bytes()
                    && m.credential == self.credential.credential
            })
        {
            return Err(Error::Group);
        }
        verify_device(peer, &self.group, Role::Host, key, sender.credential())?;
        let inner = staged.into_group(&self.provider).map_err(|_| Error::Group)?;
        self.install(peer, inner, None)
    }

    fn install(
        self,
        peer: &mut Peer,
        inner: MlsGroup,
        handout: Option<(&[u8], &[u8])>,
    ) -> Result<Channel, Error> {
        if peer.history.groups.iter().any(|g| g.role == self.role) {
            return Err(Error::Conflict);
        }
        let channel = Channel { role: self.role, pair: self.pair, group: self.group };
        channel.check_group(peer, &inner)?;
        let host = inner
            .members()
            .find(|m| (m.index == inner.own_leaf_index()) == (channel.role == Role::Host))
            .ok_or(Error::Group)?;
        let host_key =
            Key::from_bytes(&host.signature_key).map_err(|_| Error::Proof)?.fingerprint();
        let accept = peer.head();
        let mut own = channel.role == Role::Host;
        if let Some(old) = peer.history.retirement.as_ref().filter(|r| r.accept == accept) {
            if old.host_key != host_key {
                return Err(Error::Conflict);
            }
            own |= old.own;
        }
        let saved = Stored::capture(channel.role, &self.provider)?;
        if let Some((package, welcome)) = handout {
            let pending = peer.history.handshake.get_or_insert_with(|| Handshake {
                group: channel.group,
                package: package.to_vec(),
                guest: None,
                welcome: None,
            });
            if pending.group != channel.group
                || pending.package != package
                || pending.welcome.is_some()
            {
                return Err(Error::Conflict);
            }
            pending.welcome = Some(welcome.to_vec());
        } else {
            let pending = peer.history.handshake.as_mut().ok_or(Error::Group)?;
            pending.guest = None;
            if pending.welcome.is_none() {
                peer.history.handshake = None;
            }
        }
        peer.history.groups.push(saved);
        peer.history.retirement = Some(Retirement { accept, host_key, own });
        peer.commit()?;
        Ok(channel)
    }
}

/// Retain the identity of the remaining member when retiring a group.
/// This public commitment cannot restore its ratchets or queued notes.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Retirement {
    accept: Digest,
    host_key: Digest,
    own: bool,
}

impl Peer {
    fn retirement_input(
        &mut self,
        resume: &Event,
        key: &Key,
        own: bool,
        now: u64,
    ) -> Result<Vec<u8>, Error> {
        if resume.op != Op::Resume {
            return Err(Error::Denied);
        }
        self.propose(resume, now)?;
        let withdrawn = self.history.last().ok_or(Error::Denied)?;
        let record = self.history.retirement.as_ref().ok_or(Error::Denied)?;
        if !self.history.groups.is_empty()
            || record.accept != withdrawn.previous
            || record.host_key != key.fingerprint()
            || (own && !record.own)
        {
            return Err(Error::Denied);
        }
        Ok(Fields::new("agora.federation/retired/1-experimental")
            .bytes(&self.pairing.binding())
            .bytes(record.accept.as_bytes())
            .bytes(record.host_key.as_bytes())
            .bytes(resume.digest().as_bytes())
            .done())
    }

    /// The remaining device signs only after committing withdrawal and
    /// discarding the complete old group. The next grant needs a new group.
    pub fn ready(&mut self, resume: &Event, device: &Pair, now: u64) -> Result<String, Error> {
        let data = self.retirement_input(resume, &device.key, true, now)?;
        let signature = sign(&device.seed, &data)?;
        check_signature(&device.key, &data, &signature)?;
        Ok(signature)
    }

    /// Verify the device that actually belonged to the old group. This
    /// authorises neither resumption by itself nor any application traffic.
    pub fn verify_ready(
        &mut self,
        resume: &Event,
        key: &Key,
        signature: &str,
        now: u64,
    ) -> Result<(), Error> {
        let data = self.retirement_input(resume, key, false, now)?;
        check_signature(key, &data, signature)
    }
}

/// Persist the entire OpenMLS storage together with the verified prefix.
/// The signing seed belongs to the device and is not part of this snapshot.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stored {
    role: Role,
    values: Vec<(Vec<u8>, Vec<u8>)>,
    pending: Vec<Pending>,
}

#[cfg(test)]
// Leave recorded groups that cannot be loaded, to tell them from none.
pub(crate) fn damage(peer: &mut Peer) -> Result<(), Error> {
    for saved in &mut peer.history.groups {
        saved.values.clear();
    }
    peer.commit()
}

const MAX_PENDING: usize = 64;

/// The caller verifies the cited position against its local log view. MLS
/// authenticates this exact position in the same context as the request ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub request: RequestId,
    pub cites: Position,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    action: Action,
    envelope: Envelope,
    data: Vec<u8>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.data.zeroize();
    }
}

impl Drop for Stored {
    fn drop(&mut self) {
        for (k, v) in &mut self.values {
            k.zeroize();
            v.zeroize();
        }
    }
}

impl Stored {
    fn capture(role: Role, provider: &Provider) -> Result<Self, Error> {
        let values = provider.storage().values.write().map_err(|_| Error::Group)?.drain().collect();
        Ok(Self { role, values, pending: Vec::new() })
    }

    fn restore(&self) -> Result<Provider, Error> {
        let provider = Provider::default();
        provider
            .storage()
            .values
            .write()
            .map_err(|_| Error::Group)?
            .extend(self.values.iter().cloned());
        Ok(provider)
    }
}

/// A device handle, never a copy of the active ratchet. Always continue from
/// the last committed state, even with multiple handles or after reopening.
pub struct Channel {
    role: Role,
    pair: Pair,
    group: Digest,
}

impl Channel {
    /// Open a handle for the group this device recorded under the active
    /// admission. `Denied` when it built none yet, `Group` when the recorded
    /// one cannot be loaded.
    pub fn open(peer: &Peer, role: Role, pair: Pair) -> Result<Self, Error> {
        let group = binding(peer)?;
        let pair = Pair::restore(&AwsLc, pair.seed, pair.key).map_err(|_| Error::Proof)?;
        let channel = Self { role, pair, group };
        channel.load(peer)?;
        Ok(channel)
    }

    /// Check that the handle still names the persisted group of the active
    /// admission, as every note operation does first. A retired group, an
    /// incomplete or contested history and a withdrawn grant all fail.
    /// Nothing is written and no note is read.
    pub fn check(&self, peer: &Peer) -> Result<(), Error> {
        self.load(peer).map(|_| ())
    }

    fn check_group(&self, peer: &Peer, inner: &MlsGroup) -> Result<(), Error> {
        if !inner.is_active()
            || inner.ciphersuite() != SUITE
            || inner.group_id().as_slice() != self.group.as_bytes()
            || inner.epoch().as_u64() != 1
            || inner.members().count() != 2
            || inner
                .own_leaf_node()
                .is_none_or(|leaf| leaf.signature_key().as_slice() != self.pair.key.as_bytes())
        {
            return Err(Error::Group);
        }
        for member in inner.members() {
            let own = member.index == inner.own_leaf_index();
            if own != (member.signature_key == self.pair.key.as_bytes()) {
                return Err(Error::Proof);
            }
            let role = if own { self.role } else { self.role.other() };
            verify_device(peer, &self.group, role, &member.signature_key, &member.credential)?;
        }
        Ok(())
    }

    fn load(&self, peer: &Peer) -> Result<(Provider, MlsGroup), Error> {
        if self.group != binding(peer)? {
            return Err(Error::Scope);
        }
        // No recorded group is an admission that built none yet. A recorded
        // group that cannot be loaded is a damaged one.
        let saved =
            peer.history.groups.iter().find(|g| g.role == self.role).ok_or(Error::Denied)?;
        let provider = saved.restore()?;
        let inner = MlsGroup::load(provider.storage(), &GroupId::from_slice(self.group.as_bytes()))
            .map_err(|_| Error::Group)?
            .ok_or(Error::Group)?;
        self.check_group(peer, &inner)?;
        Ok((provider, inner))
    }

    fn stored<'a>(&self, peer: &'a Peer) -> Result<&'a Stored, Error> {
        peer.history.groups.iter().find(|g| g.role == self.role).ok_or(Error::Group)
    }

    fn save(
        &self,
        peer: &mut Peer,
        provider: Provider,
        action: Action,
        envelope: &Envelope,
        data: &[u8],
    ) -> Result<(), Error> {
        let saved =
            peer.history.groups.iter_mut().find(|g| g.role == self.role).ok_or(Error::Group)?;
        let mut count = 0;
        let mut bytes = data.len();
        for entry in saved.pending.iter().filter(|e| e.action == action) {
            if entry.envelope.request == envelope.request {
                return Err(Error::Conflict);
            }
            count += 1;
            bytes += entry.data.len();
        }
        if count >= MAX_PENDING || bytes > PAGE_BYTES {
            return Err(Error::QueueFull);
        }
        let mut next = Stored::capture(self.role, &provider)?;
        next.pending = std::mem::take(&mut saved.pending);
        next.pending.push(Pending { action, envelope: envelope.clone(), data: data.to_vec() });
        *saved = next;
        peer.commit()
    }

    /// Recover the existing Welcome after loss. Use the original package as
    /// a receipt. Sending a different package requires a new admission.
    pub fn recover_welcome(
        &self,
        peer: &mut Peer,
        scope: &Scope,
        package: &[u8],
        now: u64,
        live: impl FnOnce(&Challenge) -> Option<Status>,
    ) -> Result<Vec<u8>, Error> {
        self.load(peer)?;
        if self.role != Role::Host {
            return Err(Error::Denied);
        }
        let request = agora_core::ids::request(&AwsLc).map_err(|_| Error::Suspended)?;
        peer.authorize(scope, self.role, Action::Read, &request, now, live)?;
        peer.history
            .handshake
            .as_ref()
            .filter(|h| h.group == self.group && h.package == package)
            .and_then(|h| h.welcome.clone())
            .ok_or(Error::Denied)
    }

    /// Call only after authenticating the guest's confirmation of a durable join.
    pub fn acknowledge_welcome(&self, peer: &mut Peer, package: &[u8]) -> Result<(), Error> {
        self.load(peer)?;
        if self.role != Role::Host {
            return Err(Error::Denied);
        }
        if let Some(h) = peer.history.handshake.as_mut() {
            if h.group != self.group || h.package != package || h.guest.is_some() {
                return Err(Error::Conflict);
            }
            peer.history.handshake = None;
            peer.commit()?;
        }
        Ok(())
    }

    /// Outstanding work in commit order, scoped to this device and admission.
    pub fn pending(
        &self,
        peer: &mut Peer,
        scope: &Scope,
        action: Action,
        now: u64,
        live: impl FnOnce(&Challenge) -> Option<Status>,
    ) -> Result<Vec<Envelope>, Error> {
        self.load(peer)?;
        let request = agora_core::ids::request(&AwsLc).map_err(|_| Error::Suspended)?;
        peer.authorize(scope, self.role, action, &request, now, live)?;
        Ok(self
            .stored(peer)?
            .pending
            .iter()
            .filter(|e| e.action == action)
            .map(|e| e.envelope.clone())
            .collect())
    }

    /// Recover the exact ciphertext to retry (Append) or the still unacknowledged
    /// plaintext for an idempotent inbox (Read). This never advances a ratchet.
    pub fn recover(
        &self,
        peer: &mut Peer,
        scope: &Scope,
        action: Action,
        envelope: &Envelope,
        now: u64,
        live: impl FnOnce(&Challenge) -> Option<Status>,
    ) -> Result<Vec<u8>, Error> {
        self.load(peer)?;
        peer.authorize(scope, self.role, action, &envelope.request, now, live)?;
        let entry = self
            .stored(peer)?
            .pending
            .iter()
            .find(|e| e.action == action && &e.envelope == envelope)
            .ok_or(Error::Denied)?;
        Ok(entry.data.clone())
    }

    /// Local deletion after a confirmed append or a durable inbox handoff.
    /// A duplicate acknowledgement is harmless.
    pub fn acknowledge(
        &self,
        peer: &mut Peer,
        scope: &Scope,
        action: Action,
        envelope: &Envelope,
    ) -> Result<(), Error> {
        self.load(peer)?;
        if *scope != Scope::from(peer.active()?) {
            return Err(Error::Scope);
        }
        let saved =
            peer.history.groups.iter_mut().find(|g| g.role == self.role).ok_or(Error::Group)?;
        if let Some(i) =
            saved.pending.iter().position(|e| e.action == action && &e.envelope == envelope)
        {
            saved.pending.remove(i);
            peer.commit()?;
        }
        Ok(())
    }

    fn header(&self, role: Role, envelope: &Envelope) -> Vec<u8> {
        Fields::new("agora.federation/note/1-experimental")
            .bytes(self.group.as_bytes())
            .bytes(role.bytes())
            .bytes(envelope.request.as_str().as_bytes())
            .number(envelope.cites.number.get())
            .bytes(envelope.cites.digest.as_bytes())
            .done()
    }

    /// The caller can only send a payload after committing the sender ratchet.
    pub fn encrypt(
        &self,
        peer: &mut Peer,
        scope: &Scope,
        envelope: &Envelope,
        now: u64,
        plaintext: &[u8],
        live: impl FnOnce(&Challenge) -> Option<Status>,
    ) -> Result<Vec<u8>, Error> {
        let (provider, mut inner) = self.load(peer)?;
        peer.authorize(scope, self.role, Action::Append, &envelope.request, now, live)?;
        if plaintext.len() > PAGE_BYTES {
            return Err(Error::QueueFull);
        }
        inner.set_aad(self.header(self.role, envelope));
        let payload = inner
            .create_message(&provider, &Signing(&self.pair.seed), plaintext)
            .map_err(|_| Error::Group)?
            .to_bytes()
            .map_err(|_| Error::Group)?;
        self.save(peer, provider, Action::Append, envelope, &payload)?;
        Ok(payload)
    }

    /// Open a note from the *other* device. Verify the request before advancing
    /// the receiver ratchet. The application cannot import a membership change.
    /// No bytes reach the caller before a successful durable commit.
    pub fn decrypt(
        &self,
        peer: &mut Peer,
        scope: &Scope,
        envelope: &Envelope,
        now: u64,
        payload: &[u8],
        live: impl FnOnce(&Challenge) -> Option<Status>,
    ) -> Result<Vec<u8>, Error> {
        let (provider, mut inner) = self.load(peer)?;
        peer.authorize(scope, self.role, Action::Read, &envelope.request, now, live)?;
        if self.role == Role::Host && peer.active()?.right != Right::Write {
            return Err(Error::Denied);
        }
        if payload.len() > PAGE_BYTES {
            return Err(Error::Scope);
        }
        let header = self.header(self.role.other(), envelope);
        let message = MlsMessageIn::tls_deserialize_exact_bytes(payload)
            .map_err(|_| Error::Group)?
            .try_into_protocol_message()
            .map_err(|_| Error::Group)?;
        if message.content_type() != ContentType::Application
            || message.group_id() != inner.group_id()
            || message.epoch() != inner.epoch()
            || !matches!(&message, ProtocolMessage::PrivateMessage(m) if m.aad() == header)
        {
            return Err(Error::Scope);
        }
        let done = inner.process_message(&provider, message).map_err(|_| Error::Group)?;
        if !matches!(done.sender(), Sender::Member(index) if *index != inner.own_leaf_index())
            || done.aad() != header
        {
            return Err(Error::Proof);
        }
        let ProcessedMessageContent::ApplicationMessage(message) = done.into_content() else {
            return Err(Error::Group);
        };
        let mut bytes = zeroize::Zeroizing::new(message.into_bytes());
        self.save(peer, provider, Action::Read, envelope, &bytes)?;
        Ok(std::mem::take(&mut *bytes))
    }
}

/// Guest package and host Welcome are persisted only in their respective
/// stores. Each side can reopen independently before delivery completes.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Handshake {
    group: Digest,
    package: Vec<u8>,
    guest: Option<Stored>,
    welcome: Option<Vec<u8>>,
}
