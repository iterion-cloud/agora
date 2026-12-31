//! Apply signed changes in relay order. A directory event takes effect in this
//! channel only at the entry which announces it here.
use super::*;
use crate::keys::Key;
use agora_contract::policy::{Change, Leaver};
use agora_contract::{
    frame::{Detail, Frame},
    ids::EntryNumber,
};
use std::collections::{BTreeMap, BTreeSet};

/// A device that the log shut out.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct Barred {
    /// The first revocation that says it: what it wrote before still counts.
    since: EntryNumber,
    /// The one that this revocation goes by.
    directory: Point,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct State {
    floor: Point,
    barred: BTreeMap<DeviceId, Barred>,
    pending: Option<(Point, Vec<u8>)>,
}
impl State {
    pub(super) fn new(floor: Point) -> Self {
        Self { floor, barred: BTreeMap::new(), pending: None }
    }
}
fn device(credential: &Credential) -> Result<DeviceId, Error> {
    if credential.credential_type() != CredentialType::Basic {
        return Err(Error::Identity);
    }
    DeviceId::try_from(
        std::str::from_utf8(credential.serialized_content()).map_err(|_| Error::Identity)?,
    )
    .map_err(|_| Error::Identity)
}
impl Group {
    pub(super) fn active(&self) -> Result<(), Error> {
        if self.inner.is_active() { Ok(()) } else { Err(Error::Removed) }
    }
    /// Whether no change took this very device out.
    pub fn is_in(&self) -> bool {
        self.inner.is_active()
    }
    pub(super) fn has(&self, id: &DeviceId) -> bool {
        let id = id.as_str().as_bytes();
        self.inner.members().any(|m| m.credential.serialized_content() == id)
    }
    pub(super) fn allowed(&self, id: &DeviceId) -> Result<(), Error> {
        if self.membership.barred.contains_key(id) { Err(Error::Revoked) } else { Ok(()) }
    }
    pub(super) fn allowed_at(&self, id: &DeviceId, n: EntryNumber) -> Result<(), Error> {
        if self.membership.barred.get(id).is_some_and(|barred| barred.since < n) {
            Err(Error::Revoked)
        } else {
            Ok(())
        }
    }
    /// Refuse the directory of another organisation, and one from before the point that the
    /// last change that counted cites. It only goes forward.
    pub fn check_floor(&self, snapshot: Snapshot<'_>) -> Result<(), Error> {
        check_directory(self.inner.extensions(), snapshot.ledger)?;
        snapshot.follows(self.membership.floor)
    }
    /// The same for what the revocations that counted cite.
    pub fn check_position(&self, snapshot: Snapshot<'_>) -> Result<(), Error> {
        self.check_floor(snapshot)?;
        self.barred_by().try_for_each(|point| snapshot.follows(point))
    }
    /// The others passed a revocation that cites another directory. This device would judge
    /// the next entries by it, alone and without a word.
    pub(super) fn check_revocations(&self, ledger: &Ledger) -> Result<(), Error> {
        self.barred_by().try_for_each(|point| Snapshot::new(ledger, point).map(|_| ()))
    }
    fn barred_by(&self) -> impl Iterator<Item = Point> {
        self.membership.barred.values().map(|barred| barred.directory)
    }
    /// How far the directory went, in what counted here: the last change and the revocations.
    pub fn directory(&self) -> Point {
        let floor = self.membership.floor;
        self.barred_by().fold(floor, |far, at| if at.number > far.number { at } else { far })
    }
    /// The owner says that this directory is the right one: the revocations that cite another
    /// one count for nothing, as for the others.
    pub fn change_directory(&mut self, snapshot: Snapshot<'_>) -> Result<(), Error> {
        check_directory(self.inner.extensions(), snapshot.ledger)?;
        let has = |barred: &Barred| snapshot.ledger.sight(barred.directory) == Sight::There;
        self.membership.barred.retain(|_, barred| has(barred));
        Ok(())
    }
    /// A newcomer has not read the revocations before it. It sees in the directory,
    /// where its change cites it, every device that they shut out.
    pub(super) fn check_newcomers(&self, snapshot: Snapshot<'_>) -> Result<(), Error> {
        if self.membership.barred.keys().all(|id| snapshot.revoked(id).is_some()) {
            Ok(())
        } else {
            Err(Error::OlderDirectory)
        }
    }
    pub(super) fn ready_to_send(&self, snapshot: Snapshot<'_>) -> Result<(), Error> {
        if self.membership.pending.is_some() {
            return Err(Error::Pending);
        }
        self.check_members(snapshot)
    }
    fn oldest_revoked(&self, snapshot: Snapshot<'_>) -> Option<EntryNumber> {
        let known = |id: &DeviceId| self.membership.barred.contains_key(id);
        self.members().filter(|id| !known(id)).filter_map(|id| snapshot.revoked(&id)).min()
    }
    /// The oldest line of the directory that revokes a member and that the log has not
    /// announced: the `statement` of the revocation to post.
    pub fn unannounced(
        &self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
    ) -> Result<Option<EntryNumber>, Error> {
        self.local(id, snapshot.ledger)?;
        self.check_position(snapshot)?;
        snapshot.owner(id.device, id.pair.key.as_bytes())?;
        Ok(self.oldest_revoked(snapshot))
    }
    pub fn members(&self) -> impl Iterator<Item = DeviceId> {
        self.inner.members().filter_map(|m| device(&m.credential).ok())
    }
    /// Who reads what is written here: every member, and whose device it is. One that the
    /// directory revoked still reads until it is out, so it is there too.
    pub fn roster(&self, ledger: &Ledger) -> Result<Vec<(DeviceId, Owner)>, Error> {
        check_directory(self.inner.extensions(), ledger)?;
        let owned = |member: Member| {
            let id = device(&member.credential)?;
            let known = ledger.enrolled(&id, self.membership.floor.number);
            let owner = known.ok_or(Error::Identity)?.owner.clone();
            Ok((id, owner))
        };
        self.inner.members().map(owned).collect()
    }
    /// The same without the devices.
    pub fn owners(&self, ledger: &Ledger) -> Result<Vec<Owner>, Error> {
        Ok(self.roster(ledger)?.into_iter().map(|(_, owner)| owner).collect())
    }
    /// The members that the log shut out. Nothing leaves until each is removed.
    pub fn shut_out(&self) -> impl Iterator<Item = DeviceId> {
        self.members().filter(|id| self.membership.barred.contains_key(id))
    }
    /// Refuse to send while the group holds a device that the log shut out, or that the
    /// directory revokes: its reader knows better than the log who must not read this.
    pub fn check_members(&self, snapshot: Snapshot<'_>) -> Result<(), Error> {
        self.check_position(snapshot)?;
        if self.shut_out().next().is_some() || self.oldest_revoked(snapshot).is_some() {
            return Err(Error::Revoked);
        }
        Ok(())
    }
    /// Whether this entry carries the change that this device prepared.
    pub fn prepared(&self, entry: &Entry) -> bool {
        let frame = Frame::read(&self.rules.policy.channel, entry);
        let pending = self.membership.pending.as_ref();
        frame.is_ok_and(|frame| {
            pending.is_some_and(|(at, bytes)| {
                *at == frame.header.directory && bytes.as_slice() == frame.content
            })
        })
    }
    /// Let go of the prepared change, once the log showed that it counts for nothing
    /// or can no longer take it.
    pub fn drop_change(&mut self, p: &impl OpenMlsProvider) -> Result<(), Error> {
        self.inner.clear_pending_commit(p.storage()).map_err(|_| Error::Mls("drop change"))?;
        self.membership.pending = None;
        Ok(())
    }
    pub(super) fn remember(
        &mut self,
        commit: MlsMessageOut,
        point: Point,
    ) -> Result<Vec<u8>, Error> {
        let bytes = commit.to_bytes().map_err(|_| Error::Encoding)?;
        self.membership.pending = Some((point, bytes.clone()));
        Ok(bytes)
    }
    pub(super) fn signed<'a>(
        &self,
        p: &impl OpenMlsProvider,
        ledger: &Ledger,
        entry: &'a Entry,
    ) -> Result<Frame<'a>, Error> {
        self.active()?;
        check_directory(self.inner.extensions(), ledger)?;
        // First, whatever the entry cites: a device shut out makes nobody wait.
        self.allowed_at(&entry.device, entry.number)?;
        // A newcomer knows those shut out before it by the last change that counted.
        if Snapshot::new(ledger, self.membership.floor)?.revoked(&entry.device).is_some() {
            return Err(Error::Revoked);
        }
        verified(p, &self.rules.policy.channel, ledger, entry)
    }
    /// Keep the first announcement even if another member repeats it.
    pub fn revoke(
        &mut self,
        p: &impl OpenMlsProvider,
        ledger: &Ledger,
        entry: &Entry,
    ) -> Result<(), Error> {
        let frame = self.signed(p, ledger, entry)?;
        let Detail::Revocation { statement } = frame.header.detail else {
            return Err(Error::NotChange);
        };
        let mut ids = ledger.revoked_by(statement).peekable();
        if ids.peek().is_none() {
            return Err(Error::Identity);
        }
        for id in ids {
            let barred = Barred { since: entry.number, directory: frame.header.directory };
            self.membership.barred.entry(id.clone()).or_insert(barred);
        }
        Ok(())
    }
    fn may_remove(
        &self,
        snapshot: Snapshot<'_>,
        author: &Owner,
        member: &Member,
    ) -> Result<(), Error> {
        let id = device(&member.credential)?;
        if self.membership.barred.contains_key(&id) {
            return Ok(());
        }
        let former = snapshot.ledger.enrolled(&id, snapshot.point.number).ok_or(Error::Identity)?;
        if self.rules.policy.lets_out(author, &former.owner) {
            Ok(())
        } else {
            Err(Error::Rejected(Rejected::Removes))
        }
    }
    /// Prepare a removal. The signed log entry, not preparation, changes the epoch.
    pub fn remove(
        &mut self,
        p: &impl OpenMlsProvider,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        target: &DeviceId,
    ) -> Result<Vec<u8>, Error> {
        self.local(id, snapshot.ledger)?;
        self.check_position(snapshot)?;
        if self.membership.pending.is_some() {
            return Err(Error::Pending);
        }
        let author = snapshot.owner(id.device, id.pair.key.as_bytes())?;
        let member = self
            .inner
            .members()
            .find(|m| m.credential.serialized_content() == target.as_str().as_bytes())
            .ok_or(Error::Identity)?;
        self.may_remove(snapshot, author, &member)?;
        let (commit, _, _) = self
            .inner
            .remove_members(p, &Signing(p.crypto(), id.pair), &[member.index])
            .map_err(|_| Error::Mls("stage removal"))?;
        self.remember(commit, snapshot.point)
    }
    pub fn policy(&self) -> &InForce {
        &self.rules
    }

    pub fn change_policy(
        &mut self,
        p: &impl OpenMlsProvider,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        policy: &[u8],
    ) -> Result<Vec<u8>, Error> {
        self.local(id, snapshot.ledger)?;
        self.ready_to_send(snapshot)?;
        self.check_position(snapshot)?;
        snapshot.owner(id.device, id.pair.key.as_bytes())?;
        self.judge(p, snapshot, id.device, None, Some(policy))?;
        let mut updated = self.inner.extensions().clone();
        updated
            .add_or_replace(Extension::Unknown(POLICY, UnknownExtension(policy.to_vec())))
            .map_err(|_| Error::Policy)?;
        let (commit, _, _) = self
            .inner
            .update_group_context_extensions(p, updated, &Signing(p.crypto(), id.pair))
            .map_err(|_| Error::Mls("stage policy"))?;
        self.remember(commit, snapshot.point)
    }
    fn judge(
        &self,
        p: &impl OpenMlsProvider,
        snapshot: Snapshot<'_>,
        author: &DeviceId,
        commit: Option<(&StagedCommit, u64)>,
        policy: Option<&[u8]>,
    ) -> Result<Option<InForce>, Error> {
        let device_record =
            snapshot.ledger.device(author, snapshot.point.number).ok_or(Error::Identity)?;
        let mut removed = BTreeSet::new();
        let mut removes = Vec::new();
        let mut adds = Vec::new();
        let mut staying = Vec::new();
        let mut remaining = BTreeSet::new();
        let mut proposed = None;
        if let Some((commit, _)) = commit {
            for proposal in commit.queued_proposals() {
                if !matches!(proposal.proposal_or_ref_type(), ProposalOrRefType::Proposal) {
                    return Err(Error::Policy);
                }
                match proposal.proposal() {
                    Proposal::Remove(r) => {
                        removed.insert(r.removed());
                    }
                    Proposal::Add(_) => (),
                    Proposal::GroupContextExtensions(ext) if proposed.is_none() => {
                        let other =
                            |e: &&Extension| e.extension_type() != ExtensionType::Unknown(POLICY);
                        if !self
                            .inner
                            .extensions()
                            .iter()
                            .filter(other)
                            .eq(ext.extensions().iter().filter(other))
                        {
                            return Err(Error::Policy);
                        }
                        proposed = Some(
                            ext.extensions()
                                .unknown(POLICY)
                                .ok_or(Error::Rejected(Rejected::Framing))?
                                .0
                                .as_slice(),
                        );
                    }
                    _ => return Err(Error::Policy),
                }
            }
        }
        for member in self.inner.members() {
            let id = device(&member.credential)?;
            let owner =
                &snapshot.ledger.enrolled(&id, snapshot.point.number).ok_or(Error::Identity)?.owner;
            if removed.contains(&member.index) {
                removes.push(Leaver { owner, revoked: self.membership.barred.contains_key(&id) });
            } else {
                remaining.insert(id);
                staying.push(owner);
            }
        }
        if let Some((commit, time)) = commit {
            for add in commit.add_proposals() {
                if remaining.iter().any(|id| self.membership.barred.contains_key(id)) {
                    return Err(Error::Revoked);
                }
                self.check_newcomers(snapshot)?;
                let package = add.add_proposal().key_package();
                let life = package.life_time();
                if time < life.not_before() || life.not_after() <= time {
                    return Err(Error::Lifetime);
                }
                let leaf = package.leaf_node();
                let id = device(leaf.credential())?;
                self.allowed(&id)?;
                let owner = snapshot.owner(&id, leaf.signature_key().as_slice())?;
                if !remaining.insert(id) {
                    return Err(Error::Identity);
                }
                adds.push(owner);
                staying.push(owner);
            }
        }
        self.rules
            .judge(
                &Change {
                    author,
                    device: device_record,
                    adds,
                    removes,
                    staying,
                    policy: proposed.or(policy),
                },
                |key, data, sig| crate::holds(p.crypto(), key, data, sig),
            )
            .map_err(Error::Rejected)
    }
    /// The caller checks the log chain and supplies entries in order. A competing
    /// accepted change supersedes the local draft for the same epoch.
    pub fn apply_change(
        &mut self,
        p: &impl OpenMlsProvider,
        ledger: &Ledger,
        entry: &Entry,
    ) -> Result<(), Error> {
        let frame = self.signed(p, ledger, entry)?;
        if !matches!(frame.header.detail, Detail::Change) {
            return Err(Error::NotChange);
        }
        let point = frame.header.directory;
        let snapshot = Snapshot::new(ledger, point)?;
        self.check_floor(snapshot)?;
        let msg = MlsMessageIn::tls_deserialize_exact_bytes(frame.content)
            .map_err(|_| Error::Encoding)?
            .try_into_protocol_message()
            .map_err(|_| Error::NotChange)?;
        self.check_epoch(&msg)?;
        if msg.content_type() != ContentType::Commit {
            return Err(Error::NotChange);
        }
        let member = self
            .inner
            .members()
            .find(|m| m.credential.serialized_content() == entry.device.as_str().as_bytes())
            .ok_or(Error::Identity)?;
        snapshot.owner(&entry.device, &member.signature_key)?;
        let time = entry.time.get();
        let next;
        if member.index == self.inner.own_leaf_index() {
            if !self.prepared(entry) {
                return Err(Error::NotRemembered);
            }
            let commit = self.inner.pending_commit().ok_or(Error::NotRemembered)?;
            next = self.judge(p, snapshot, &entry.device, Some((commit, time)), None)?;
            self.inner.merge_pending_commit(p).map_err(|_| Error::Mls("merge own change"))?;
        } else {
            // `judge` looks at the lifetime, for the author of the change too.
            let done = self
                .inner
                .process_message_with_lifetime_policy(p, msg, LeafNodeLifetimePolicy::Skip)
                .map_err(|_| Error::Mls("authenticate change"))?;
            if done.sender() != &Sender::Member(member.index) {
                return Err(Error::Identity);
            }
            let ProcessedMessageContent::StagedCommitMessage(commit) = done.into_content() else {
                return Err(Error::NotChange);
            };
            if let Some(leaf) = commit.update_path_leaf_node()
                && (device(leaf.credential())? != entry.device
                    || leaf.signature_key().as_slice() != member.signature_key)
            {
                return Err(Error::Identity);
            }
            next = self.judge(p, snapshot, &entry.device, Some((&commit, time)), None)?;
            self.inner.merge_staged_commit(p, *commit).map_err(|_| Error::Mls("merge change"))?;
        }
        if !can_go_on(p, &self.inner) {
            return Err(Error::Identity);
        }
        if let Some(rules) = next {
            self.rules = rules;
        }
        self.membership.pending = None;
        self.membership.floor = point;
        Ok(())
    }
}

pub(super) fn verified<'a>(
    p: &impl OpenMlsProvider,
    log: &LogId,
    ledger: &Ledger,
    entry: &'a Entry,
) -> Result<Frame<'a>, Error> {
    let point =
        Frame::read(log, entry).map_err(|e| Error::Frame(frame::Error::Frame(e)))?.header.directory;
    Snapshot::new(ledger, point)?;
    let key = Key::from_bytes(ledger.key(&entry.device, point.number).ok_or(Error::Identity)?)
        .map_err(|_| Error::Identity)?;
    frame::open(p.crypto(), log, entry, &key).map_err(Error::Frame)
}
