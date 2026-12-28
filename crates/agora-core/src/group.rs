//! MLS transport for a single log. The caller owns the provider and commits
//! its storage transaction only after accepting the result of an operation.
use crate::{
    directory::{Ledger, Sight},
    frame,
    keys::Pair,
};
use agora_contract::{
    directory::Owner,
    frame::{Envelope, Point},
    ids::{DeviceId, LogId, Payload},
    policy::{InForce, Invited, Rejected},
    relay::{Append, Entry, Kind},
};
use openmls::prelude::*;
use openmls_traits::{
    OpenMlsProvider,
    crypto::OpenMlsCrypto,
    signatures::{Signer, SignerError},
    types::{Ciphersuite, SignatureScheme},
};

pub const SUITE: Ciphersuite = Ciphersuite::MLS_256_MLKEM1024_AES256GCM_SHA384_MLDSA87;
const POLICY: u16 = 0xfa60;

#[derive(Debug, PartialEq)]
pub enum Error {
    Identity,
    Directory(Sight),
    Policy,
    Rejected(Rejected),
    Invitation,
    Frame(frame::Error),
    Encoding,
    Mls(&'static str),
    WrongGroup,
    NotNote,
    Revoked,
    Removed,
    Pending,
    NotChange,
    OlderDirectory,
}

pub struct Identity<'a> {
    pub device: &'a DeviceId,
    pub pair: &'a Pair,
}
struct Signing<'a, C>(&'a C, &'a Pair);
impl<C: OpenMlsCrypto> Signer for Signing<'_, C> {
    fn sign(&self, data: &[u8]) -> Result<Vec<u8>, SignerError> {
        self.1.seed.sign(self.0, data).map_err(|_| SignerError::SigningError)
    }
    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::MLDSA87
    }
}
fn capabilities() -> Capabilities {
    Capabilities::builder()
        .ciphersuites(vec![SUITE])
        .extensions(vec![ExtensionType::Unknown(POLICY)])
        .credentials(vec![CredentialType::Basic])
        .build()
}
fn extensions(policy: &[u8]) -> Result<Extensions<GroupContext>, Error> {
    Extensions::from_vec(vec![
        Extension::Unknown(POLICY, UnknownExtension(policy.to_vec())),
        Extension::RequiredCapabilities(RequiredCapabilitiesExtension::new(
            &[ExtensionType::Unknown(POLICY)],
            &[],
            &[CredentialType::Basic],
        )),
    ])
    .map_err(|_| Error::Policy)
}

/// The directory snapshot cited by the entry, not the latest known tip.
#[derive(Clone, Copy)]
pub struct Snapshot<'a> {
    ledger: &'a Ledger,
    point: Point,
}
impl<'a> Snapshot<'a> {
    pub fn new(ledger: &'a Ledger, point: Point) -> Result<Self, Error> {
        match ledger.sight(point) {
            Sight::There if ledger.settled() => Ok(Self { ledger, point }),
            other => Err(Error::Directory(other)),
        }
    }
    fn owner(self, id: &DeviceId, key: &[u8]) -> Result<&'a Owner, Error> {
        self.ledger
            .device(id, self.point.number)
            .filter(|d| d.key == key)
            .map(|d| &d.owner)
            .ok_or(Error::Identity)
    }
    fn policy(
        self,
        p: &impl OpenMlsCrypto,
        log: &LogId,
        policy: &[u8],
        author: &Owner,
        newcomer: &Owner,
    ) -> Result<InForce, Error> {
        InForce::open(
            policy,
            log,
            Invited { author, newcomer },
            |id| {
                let d = self.ledger.enrolled(id, self.point.number)?;
                let Owner::Person(person) = &d.owner else { return None };
                Some((person.clone(), d.authority.clone()?))
            },
            |key, data, sig| crate::holds(p, key, data, sig),
        )
        .map_err(Error::Rejected)
    }
}
impl Identity<'_> {
    fn credential(&self) -> CredentialWithKey {
        CredentialWithKey {
            credential: BasicCredential::new(self.device.as_str().as_bytes().to_vec()).into(),
            signature_key: self.pair.key.as_bytes().to_vec().into(),
        }
    }
    pub fn package(&self, p: &impl OpenMlsProvider) -> Result<Vec<u8>, Error> {
        let kp = KeyPackage::builder()
            .leaf_node_capabilities(capabilities())
            .build(SUITE, p, &Signing(p.crypto(), self.pair), self.credential())
            .map_err(|_| Error::Mls("create key package"))?;
        MlsMessageOut::from(kp.into_key_package()).to_bytes().map_err(|_| Error::Encoding)
    }
    pub fn create(
        &self,
        p: &impl OpenMlsProvider,
        log: &LogId,
        snapshot: Snapshot<'_>,
        policy: &[u8],
    ) -> Result<Group, Error> {
        let owner = snapshot.owner(self.device, self.pair.key.as_bytes())?;
        let rules = snapshot.policy(p.crypto(), log, policy, owner, owner)?;
        if rules.policy.by != *self.device {
            return Err(Error::Rejected(Rejected::Signer));
        }
        let config = MlsGroupCreateConfig::builder()
            .ciphersuite(SUITE)
            .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .use_ratchet_tree_extension(true)
            .capabilities(capabilities())
            .with_group_context_extensions(extensions(policy)?)
            .build();
        let inner = MlsGroup::new_with_group_id(
            p,
            &Signing(p.crypto(), self.pair),
            &config,
            GroupId::from_slice(log.as_str().as_bytes()),
            self.credential(),
        )
        .map_err(|_| Error::Mls("create group"))?;
        Ok(Group { inner, rules, membership: membership::State::new(snapshot.point) })
    }
}

/// Local metadata only. Authenticate and persist together with the provider state.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct SavedGroup {
    rules: InForce,
    membership: membership::State,
}

pub struct Group {
    inner: MlsGroup,
    rules: InForce,
    membership: membership::State,
}
impl Group {
    pub fn save(&self) -> SavedGroup {
        SavedGroup { rules: self.rules.clone(), membership: self.membership.clone() }
    }

    /// Load from the same authenticated transaction as the MLS storage.
    pub fn restore(
        p: &impl OpenMlsProvider,
        log: &LogId,
        saved: SavedGroup,
    ) -> Result<Self, Error> {
        if saved.rules.policy.channel != *log {
            return Err(Error::WrongGroup);
        }
        let inner = MlsGroup::load(p.storage(), &GroupId::from_slice(log.as_str().as_bytes()))
            .map_err(|_| Error::Mls("load group"))?
            .ok_or(Error::Mls("missing group"))?;
        Ok(Self { inner, rules: saved.rules, membership: saved.membership })
    }

    /// Match an active local group to the device that owns the store.
    pub fn check_device(&self, device: &DeviceId) -> Result<(), Error> {
        if self.inner.is_active()
            && !self.inner.own_leaf_node().is_some_and(|leaf| {
                leaf.credential().serialized_content() == device.as_str().as_bytes()
            })
        {
            return Err(Error::Identity);
        }
        Ok(())
    }

    fn local(&self, id: &Identity<'_>) -> Result<(), Error> {
        self.active()?;
        self.allowed(id.device)?;
        let leaf = self.inner.own_leaf_node().ok_or(Error::Identity)?;
        if leaf.credential().serialized_content() != id.device.as_str().as_bytes()
            || leaf.signature_key().as_slice() != id.pair.key.as_bytes()
        {
            return Err(Error::Identity);
        }
        Ok(())
    }
    pub fn write(
        &mut self,
        p: &impl OpenMlsProvider,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        envelope: Envelope<'_>,
        plaintext: &[u8],
    ) -> Result<Append, Error> {
        self.local(id)?;
        self.ready_to_send()?;
        if envelope.log != &self.rules.policy.channel {
            return Err(Error::WrongGroup);
        }
        let author = snapshot.owner(id.device, id.pair.key.as_bytes())?;
        if !self.rules.policy.lets_write(author) {
            return Err(Error::Policy);
        }
        let aad = frame::Author { device: id.device, key: &id.pair.seed }
            .bind(envelope, snapshot.point)
            .map_err(Error::Frame)?;
        self.inner.set_aad(aad);
        let message = self
            .inner
            .create_message(p, &Signing(p.crypto(), id.pair), plaintext)
            .map_err(|_| Error::Mls("encrypt note"))?;
        let payload = Payload::try_from(message.to_bytes().map_err(|_| Error::Encoding)?)
            .map_err(|_| Error::Encoding)?;
        Ok(Append {
            request: envelope.request.clone(),
            kind: Kind::Note,
            cites: envelope.cites,
            payload,
        })
    }
    pub fn read(
        &mut self,
        p: &impl OpenMlsProvider,
        ledger: &Ledger,
        entry: &Entry,
    ) -> Result<Vec<u8>, Error> {
        self.active()?;
        if entry.kind != Kind::Note {
            return Err(Error::NotNote);
        }
        agora_contract::frame::cites_the_past(entry)
            .map_err(|reason| Error::Frame(frame::Error::Frame(reason)))?;
        self.allowed_at(&entry.device, entry.number)?;
        let msg = MlsMessageIn::tls_deserialize_exact_bytes(entry.payload.as_bytes())
            .map_err(|_| Error::Encoding)?
            .try_into_protocol_message()
            .map_err(|_| Error::NotNote)?;
        if msg.group_id() != self.inner.group_id() || msg.epoch() != self.inner.epoch() {
            return Err(Error::WrongGroup);
        }
        if msg.content_type() != ContentType::Application {
            return Err(Error::NotNote);
        }
        let done =
            self.inner.process_message(p, msg).map_err(|_| Error::Mls("authenticate note"))?;
        let header =
            frame::bound(&self.rules.policy.channel, entry, done.aad()).map_err(Error::Frame)?;
        let snapshot = Snapshot::new(ledger, header.directory)?;
        let Sender::Member(index) = done.sender() else { return Err(Error::Identity) };
        let member = self.inner.members().find(|m| m.index == *index).ok_or(Error::Identity)?;
        if member.credential.serialized_content() != entry.device.as_str().as_bytes() {
            return Err(Error::Identity);
        }
        let owner = snapshot.owner(&entry.device, &member.signature_key)?;
        if !self.rules.policy.lets_write(owner) {
            return Err(Error::Policy);
        }
        match done.into_content() {
            ProcessedMessageContent::ApplicationMessage(m) => Ok(m.into_bytes()),
            _ => Err(Error::NotNote),
        }
    }
}

impl Group {
    /// Stage the invitation. Only merge it once the log accepts the change.
    pub fn invite(
        &mut self,
        p: &impl OpenMlsProvider,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        to: &DeviceId,
        package: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), Error> {
        self.local(id)?;
        let author = snapshot.owner(id.device, id.pair.key.as_bytes())?;
        self.ready_to_send()?;
        self.check_position(snapshot.point)?;
        self.allowed(to)?;
        let MlsMessageBodyIn::KeyPackage(input) =
            MlsMessageIn::tls_deserialize_exact_bytes(package)
                .map_err(|_| Error::Encoding)?
                .extract()
        else {
            return Err(Error::Encoding);
        };
        let package = input
            .validate(p.crypto(), ProtocolVersion::Mls10)
            .map_err(|_| Error::Mls("validate package"))?;
        let leaf = package.leaf_node();
        if package.ciphersuite() != SUITE
            || leaf.credential().credential_type() != CredentialType::Basic
            || leaf.credential().serialized_content() != to.as_str().as_bytes()
        {
            return Err(Error::Identity);
        }
        let newcomer = snapshot.owner(to, leaf.signature_key().as_slice())?;
        if !self.rules.policy.lets_in(author, newcomer) {
            return Err(Error::Rejected(Rejected::Adds));
        }
        let (commit, welcome, _) = self
            .inner
            .add_members(p, &Signing(p.crypto(), id.pair), &[package])
            .map_err(|_| Error::Mls("stage invitation"))?;
        let welcome = welcome.to_bytes().map_err(|_| Error::Encoding)?;
        let commit = self.remember(commit, snapshot.point)?;
        Ok((commit, welcome))
    }
}
impl Identity<'_> {
    /// `position` is the log digest computed through `change` by the caller.
    pub fn join(
        &self,
        p: &impl OpenMlsProvider,
        log: &LogId,
        ledger: &Ledger,
        change: &Entry,
        position: agora_contract::relay::Position,
        welcome: &Entry,
    ) -> Result<Group, Error> {
        use agora_contract::frame::Detail;
        let accepted = membership::verified(p, log, ledger, change)?;
        let frame = membership::verified(p, log, ledger, welcome)?;
        let Detail::Welcome { to, change: reference } = frame.header.detail else {
            return Err(Error::Invitation);
        };
        if !matches!(accepted.header.detail, Detail::Change)
            || !to.contains(self.device)
            || welcome.device != change.device
            || reference.number != change.number
            || position.number.get() != change.number.get()
            || reference.digest != position.digest
        {
            return Err(Error::Invitation);
        }
        let snapshot = Snapshot::new(ledger, accepted.header.directory)?;
        let from = &change.device;
        let bytes = frame.content;
        let MlsMessageBodyIn::Welcome(w) = MlsMessageIn::tls_deserialize_exact_bytes(bytes)
            .map_err(|_| Error::Encoding)?
            .extract()
        else {
            return Err(Error::Encoding);
        };
        let cfg = MlsGroupJoinConfig::builder()
            .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .use_ratchet_tree_extension(true)
            .build();
        let staged = StagedWelcome::new_from_welcome(p, &cfg, w, None)
            .map_err(|_| Error::Mls("stage welcome"))?;
        let ctx = staged.group_context();
        if ctx.ciphersuite() != SUITE || ctx.group_id().as_slice() != log.as_str().as_bytes() {
            return Err(Error::WrongGroup);
        }
        let sender = staged.welcome_sender().map_err(|_| Error::Identity)?;
        if sender.credential().serialized_content() != from.as_str().as_bytes() {
            return Err(Error::Identity);
        }
        let author = snapshot.owner(from, sender.signature_key().as_slice())?;
        let newcomer = snapshot.owner(self.device, self.pair.key.as_bytes())?;
        let policy = &ctx.extensions().unknown(POLICY).ok_or(Error::Policy)?.0;
        let rules = snapshot.policy(p.crypto(), log, policy, author, newcomer)?;
        let mut seen = std::collections::BTreeSet::new();
        for m in staged.members() {
            let name = std::str::from_utf8(m.credential.serialized_content())
                .map_err(|_| Error::Identity)?;
            let id = DeviceId::try_from(name).map_err(|_| Error::Identity)?;
            snapshot
                .ledger
                .enrolled(&id, snapshot.point.number)
                .filter(|d| d.key == m.signature_key)
                .ok_or(Error::Identity)?;
            if m.credential.credential_type() != CredentialType::Basic || !seen.insert(id) {
                return Err(Error::Identity);
            }
        }
        let inner = staged.into_group(p).map_err(|_| Error::Mls("join group"))?;
        let group = Group { inner, rules, membership: membership::State::new(snapshot.point) };
        group.local(self)?;
        Ok(group)
    }
}

mod membership;
