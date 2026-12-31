//! MLS transport for a single log. The caller owns the provider and commits
//! its storage transaction only after accepting the result of an operation.
use crate::{
    directory::{Ledger, Sight},
    frame,
    keys::Pair,
};
use agora_contract::{
    directory::{Device, Owner},
    frame::{Envelope, Frame, Point},
    ids::{DeviceId, EntryNumber, LogId, Payload},
    policy::{InForce, Invited, Rejected},
    relay::{Append, Entry, Kind, Position},
};
use openmls::prelude::{
    tls_codec::{DeserializeBytes as _, Serialize, VLBytes},
    *,
};
use openmls_traits::{
    OpenMlsProvider,
    crypto::OpenMlsCrypto,
    signatures::{Signer, SignerError},
    types::{Ciphersuite, SignatureScheme},
};
use std::cmp::Ordering;

pub const SUITE: Ciphersuite = Ciphersuite::MLS_256_MLKEM1024_AES256GCM_SHA384_MLDSA87;
const POLICY: u16 = 0xfa60;
/// The fingerprint of the organisation's key that the group was made under.
const ORGANISATION: u16 = 0xfa61;
const EXTENSIONS: [ExtensionType; 2] =
    [ExtensionType::Unknown(POLICY), ExtensionType::Unknown(ORGANISATION)];
/// How many notes of one sender may be missing in an epoch, and how late one may come.
/// A note leaves again after newer ones when the relay did not take it as it said.
const MISSING: u32 = 1_000;
/// How long a key package can let its device in, in seconds: 84 days.
pub const LIFE: u64 = 84 * 24 * 3600;
/// The clocks of two devices may differ by that much.
const SKEW: u64 = 3600;
fn ratchet() -> SenderRatchetConfiguration {
    SenderRatchetConfiguration::new(MISSING, MISSING)
}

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
    /// Written before the last change that counted.
    PastEpoch,
    /// Written after a change that this group does not have.
    LaterEpoch,
    NotNote,
    Revoked,
    Removed,
    Pending,
    /// An entry of this device that it has no memory of.
    NotRemembered,
    NotChange,
    OlderDirectory,
    /// The key of a newcomer was not valid at the time of the entry.
    Lifetime,
}

/// What a refused entry asks of its reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It counts for nothing, for every reader. The next one can be read.
    Worthless,
    /// Not judged yet: it cites a line of the directory that was not read.
    ReadDirectory,
    /// Going on without it could split the group.
    Stop,
}
impl Error {
    /// What `Group::settle` refused, for an entry of this kind.
    pub fn verdict(&self, kind: Kind) -> Verdict {
        match self {
            Self::Directory(Sight::Ahead | Sight::There) => Verdict::ReadDirectory,
            Self::Directory(Sight::Another { .. })
            | Self::Rejected(Rejected::Format | Rejected::Unknown)
            | Self::Removed
            | Self::Pending
            | Self::NotRemembered => Verdict::Stop,
            // A member made it for this epoch, and this device cannot open it.
            Self::Mls(_) if kind == Kind::Change => Verdict::Stop,
            Self::Mls(_)
            | Self::Identity
            | Self::Policy
            | Self::Rejected(_)
            | Self::Invitation
            | Self::Frame(_)
            | Self::Encoding
            | Self::WrongGroup
            | Self::PastEpoch
            | Self::LaterEpoch
            | Self::NotNote
            | Self::Revoked
            | Self::NotChange
            | Self::OlderDirectory
            | Self::Lifetime => Verdict::Worthless,
        }
    }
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
fn capabilities(more: &[ExtensionType]) -> Capabilities {
    Capabilities::builder()
        .ciphersuites(vec![SUITE])
        .extensions([&EXTENSIONS, more].concat())
        .credentials(vec![CredentialType::Basic])
        .build()
}
fn extensions(policy: &[u8], ledger: &Ledger) -> Result<Extensions<GroupContext>, Error> {
    let organisation = ledger.organisation().as_bytes().to_vec();
    Extensions::from_vec(vec![
        Extension::Unknown(POLICY, UnknownExtension(policy.to_vec())),
        Extension::Unknown(ORGANISATION, UnknownExtension(organisation)),
        Extension::RequiredCapabilities(RequiredCapabilitiesExtension::new(
            &EXTENSIONS,
            &[],
            &[CredentialType::Basic],
        )),
    ])
    .map_err(|_| Error::Policy)
}
/// The directories of two keys can share a log, and its digests with it. Members who
/// judge with different ones would split the group in silence.
fn check_directory(made: &Extensions<GroupContext>, ledger: &Ledger) -> Result<(), Error> {
    let same = |key: &UnknownExtension| key.0 == ledger.organisation().as_bytes();
    if made.unknown(ORGANISATION).is_some_and(same) {
        Ok(())
    } else {
        Err(Error::Directory(Sight::Another { mine: ledger.position().digest }))
    }
}

/// The directory up to one point: the one that an entry cites, to judge that entry, or the
/// last one that this device has read, to write or to send.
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
    /// As far as this device has read it.
    pub fn last(ledger: &'a Ledger) -> Result<Self, Error> {
        let Position { number, digest } = ledger.position();
        // Nothing is read yet.
        let number = number.get().try_into().map_err(|_| Error::Directory(Sight::Ahead))?;
        Self::new(ledger, Point { number, digest })
    }
    pub fn point(&self) -> Point {
        self.point
    }
    /// Refuse a view from before this point, which would not know who was revoked since,
    /// and another directory.
    pub fn follows(self, before: Point) -> Result<(), Error> {
        if self.point.number < before.number {
            return Err(Error::OlderDirectory);
        }
        Self::new(self.ledger, before).map(|_| ())
    }
    /// The line that revoked this device, up to the point.
    pub fn revoked(self, id: &DeviceId) -> Option<EntryNumber> {
        self.ledger.revoked(id).filter(|line| *line <= self.point.number)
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
    /// A key package that lets this device in for `LIFE` from `now`, in seconds since 1970.
    /// Its private key goes in the storage of `p`, and leaves it when the package has
    /// served. The one of `last_resort` can serve several times, so its key stays.
    pub fn package(
        &self,
        p: &impl OpenMlsProvider,
        now: u64,
        last_resort: bool,
    ) -> Result<Vec<u8>, Error> {
        let mut builder = KeyPackage::builder()
            .key_package_lifetime(Lifetime::init(now.saturating_sub(SKEW), now + LIFE));
        let mut able = capabilities(&[]);
        if last_resort {
            able = capabilities(&[ExtensionType::LastResort]);
            builder = builder.mark_as_last_resort();
        }
        let kp = builder
            .leaf_node_capabilities(able)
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
            .sender_ratchet_configuration(ratchet())
            .capabilities(capabilities(&[]))
            .with_group_context_extensions(extensions(policy, snapshot.ledger)?)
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

    fn local(&self, id: &Identity<'_>, ledger: &Ledger) -> Result<(), Error> {
        self.active()?;
        check_directory(self.inner.extensions(), ledger)?;
        self.allowed(id.device)?;
        let leaf = self.inner.own_leaf_node().ok_or(Error::Identity)?;
        if leaf.credential().serialized_content() != id.device.as_str().as_bytes()
            || leaf.signature_key().as_slice() != id.pair.key.as_bytes()
        {
            return Err(Error::Identity);
        }
        Ok(())
    }
    fn check_epoch(&self, msg: &ProtocolMessage) -> Result<(), Error> {
        if msg.group_id() != self.inner.group_id() {
            return Err(Error::WrongGroup);
        }
        match msg.epoch().as_u64().cmp(&self.inner.epoch().as_u64()) {
            Ordering::Less => Err(Error::PastEpoch),
            Ordering::Equal => Ok(()),
            Ordering::Greater => Err(Error::LaterEpoch),
        }
    }
    /// Judge the next entry of the log and apply it. Answers the text of a note.
    /// A refusal may have moved the state: the caller drops it, then follows
    /// `Error::verdict`. When a worthless entry is the change that this device has
    /// `prepared`, the caller also calls `drop_change`. MLS cannot open a note of this
    /// device: the caller calls `check_note`, then compares it with what it sent.
    pub fn settle(
        &mut self,
        p: &impl OpenMlsProvider,
        ledger: &Ledger,
        entry: &Entry,
    ) -> Result<Option<Vec<u8>>, Error> {
        // First: the entry is not to blame for a directory that is not the one of the group.
        Snapshot::new(ledger, self.directory())?;
        match entry.kind {
            Kind::Note => self.read(p, ledger, entry).map(Some),
            Kind::Change => self.apply_change(p, ledger, entry).map(|()| None),
            Kind::Revocation => self.revoke(p, ledger, entry).map(|()| None),
            Kind::Join => {
                self.signed(p, ledger, entry)?;
                // It asks for what it has.
                if self.has(&entry.device) { Err(Error::Invitation) } else { Ok(None) }
            }
            Kind::Welcome | Kind::Checkpoint | Kind::Statement => {
                self.signed(p, ledger, entry).map(|_| None)
            }
        }
    }
    /// How far its author had read the directory, as an entry says it in the clear. Nothing here is
    /// proved: it is for a person to compare.
    pub fn cited(&self, entry: &Entry) -> Option<Point> {
        let log = &self.rules.policy.channel;
        if entry.kind != Kind::Note {
            return Some(Frame::read(log, entry).ok()?.header.directory);
        }
        let msg = MlsMessageIn::tls_deserialize_exact_bytes(entry.payload.as_bytes()).ok()?;
        let MlsMessageBodyIn::PrivateMessage(msg) = msg.extract() else { return None };
        Some(frame::bound(log, entry, msg.aad()).ok()?.directory)
    }
    /// Refuse a note that nobody can open, for a reason that its envelope tells.
    pub fn check_note(&self, entry: &Entry) -> Result<(), Error> {
        self.note(entry).map(|_| ())
    }
    fn note(&self, entry: &Entry) -> Result<ProtocolMessage, Error> {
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
        self.check_epoch(&msg)?;
        if msg.content_type() != ContentType::Application {
            return Err(Error::NotNote);
        }
        Ok(msg)
    }
    pub fn write(
        &mut self,
        p: &impl OpenMlsProvider,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        envelope: Envelope<'_>,
        plaintext: &[u8],
    ) -> Result<Append, Error> {
        self.local(id, snapshot.ledger)?;
        self.ready_to_send(snapshot)?;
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
        check_directory(self.inner.extensions(), ledger)?;
        let msg = self.note(entry)?;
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
    /// Whether this device may let that one in now. To know before a key package is
    /// spent, since the relay hands each one out once.
    pub fn may_invite(
        &self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        to: &DeviceId,
    ) -> Result<(), Error> {
        self.newcomer(id, snapshot, to).map(|_| ())
    }
    fn newcomer<'a>(
        &self,
        id: &Identity<'_>,
        snapshot: Snapshot<'a>,
        to: &DeviceId,
    ) -> Result<&'a Device, Error> {
        self.local(id, snapshot.ledger)?;
        let author = snapshot.owner(id.device, id.pair.key.as_bytes())?;
        self.ready_to_send(snapshot)?;
        self.check_position(snapshot)?;
        self.check_newcomers(snapshot)?;
        self.allowed(to)?;
        if self.has(to) {
            return Err(Error::Invitation);
        }
        let newcomer = snapshot.ledger.device(to, snapshot.point.number).ok_or(Error::Identity)?;
        if self.rules.policy.lets_in(author, &newcomer.owner) {
            Ok(newcomer)
        } else {
            Err(Error::Rejected(Rejected::Adds))
        }
    }
    /// Whether the welcome of these devices can still leave: each one is a member, and the
    /// directory does not revoke it. One that came in again since gets a welcome that no longer
    /// serves, and passes it.
    pub fn may_welcome(&self, snapshot: Snapshot<'_>, to: &[DeviceId]) -> Result<(), Error> {
        let is_in = |device: &DeviceId| self.has(device) && snapshot.revoked(device).is_none();
        if to.iter().all(is_in) { Ok(()) } else { Err(Error::Revoked) }
    }
    /// Whether `invite` can use this key package for that device now. The relay hands it
    /// out, and is not trusted for it.
    pub fn check_package(
        &self,
        p: &impl OpenMlsProvider,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        to: &DeviceId,
        package: &[u8],
    ) -> Result<(), Error> {
        self.open_package(p, id, snapshot, to, package).map(|_| ())
    }
    fn open_package(
        &self,
        p: &impl OpenMlsProvider,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        to: &DeviceId,
        package: &[u8],
    ) -> Result<KeyPackage, Error> {
        let newcomer = self.newcomer(id, snapshot, to)?;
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
            || leaf.signature_key().as_slice() != newcomer.key
        {
            return Err(Error::Identity);
        }
        // What `invite` would refuse for the whole list, and what would shut the door behind it:
        // a key that is not one, and one that is in the tree.
        let there = keys(&self.inner);
        for key in [first(package.hpke_init_key()), first(leaf.encryption_key())] {
            if !takes(p, &key) || there.contains(&key) {
                return Err(Error::Mls("validate package"));
            }
        }
        let group = self.inner.public_group();
        group.validate_key_package_for_add(&package).map_err(|_| Error::Mls("validate package"))?;
        Ok(package)
    }
    /// Stage one change that lets all these devices in, each with a key package of its
    /// own. Answers the change and the welcome, one for all. Only merge it once the log
    /// accepts the change.
    pub fn invite(
        &mut self,
        p: &impl OpenMlsProvider,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        to: &[(&DeviceId, &[u8])],
    ) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let mut once = std::collections::BTreeSet::new();
        if to.is_empty() || !to.iter().all(|(device, _)| once.insert(device)) {
            return Err(Error::Invitation);
        }
        let open = |(device, package): &(&DeviceId, &[u8])| {
            self.open_package(p, id, snapshot, device, package)
        };
        let packages = to.iter().map(open).collect::<Result<Vec<_>, _>>()?;
        let (commit, welcome, _) = self
            .inner
            .add_members(p, &Signing(p.crypto(), id.pair), &packages)
            .map_err(|_| Error::Mls("stage invitation"))?;
        let welcome = welcome.to_bytes().map_err(|_| Error::Encoding)?;
        let commit = self.remember(commit, snapshot.point)?;
        Ok((commit, welcome))
    }
}
/// Whether something can be encrypted to this key.
fn takes(p: &impl OpenMlsProvider, key: &[u8]) -> bool {
    p.crypto().hpke_seal(SUITE.hpke_config(), key, &[], &[], &[]).is_ok()
}
/// The key by which a node of the tree starts, or a key alone.
fn first(node: &impl Serialize) -> Vec<u8> {
    let bytes = node.tls_serialize_detached().unwrap_or_default();
    VLBytes::tls_deserialize_bytes(&bytes).map(|(key, _)| key.into()).unwrap_or_default()
}
/// Every key of the tree: those of the leaves, and those that each author puts above its own.
fn keys(group: &MlsGroup) -> Vec<Vec<u8>> {
    let tree = group.export_ratchet_tree();
    let leaves = tree.leaves().map(|leaf| first(leaf.encryption_key()));
    leaves.chain(tree.parents().map(first)).collect()
}
/// Whether something can be encrypted to every key of the tree, and none is there twice. The next
/// changes need them all, and a newcomer refuses a tree that repeats one. OpenMLS looks at those
/// above the leaves only in the members that find them again.
fn can_go_on(p: &impl OpenMlsProvider, group: &MlsGroup) -> bool {
    let mut seen = std::collections::HashSet::new();
    keys(group).into_iter().all(|key| takes(p, &key) && seen.insert(key))
}
impl Identity<'_> {
    /// `position` is the log digest computed through `change` by the caller.
    pub fn join(
        &self,
        p: &impl OpenMlsProvider,
        log: &LogId,
        ledger: &Ledger,
        change: &Entry,
        position: Position,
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
        // The members may have shut it out before this change, and refused it.
        if ledger.revoked(from).is_some() {
            return Err(Error::Revoked);
        }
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
            .sender_ratchet_configuration(ratchet())
            .build();
        // The key of each member was judged when it came in. A member that changed
        // nothing since still has that one, however old.
        let staged = StagedWelcome::build_from_welcome(p, &cfg, w)
            .and_then(|join| join.skip_lifetime_validation().build())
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
        // The members passed such a change.
        if !can_go_on(p, &inner) {
            return Err(Error::Identity);
        }
        let group = Group { inner, rules, membership: membership::State::new(snapshot.point) };
        group.local(self, ledger)?;
        Ok(group)
    }
}

mod membership;
