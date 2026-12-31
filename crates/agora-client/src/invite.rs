//! Letting others in: a key package for each device, one change for all of them, then
//! the welcome that opens the group to them.
use crate::{Client, Error, Transport, call, connect, exchange};
use agora_contract::{
    frame::{Detail, Point},
    ids::{AccountId, DeviceId, EntryNumber, Number, Payload, RequestId},
    policy::Class,
    relay::{Access, Entry, Grant, Kind, Position, Role, Take, Taken},
};
use agora_core::{
    directory::Ledger,
    group::{self, Group, Identity, Snapshot},
    ids,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The numbers in the header of a welcome are not known before the change is in the log.
const DIGITS: usize = 64;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Invitations {
    taken: Vec<Taking>,
    staged: Option<Staged>,
    asking: BTreeSet<DeviceId>,
    /// The members that this device let in, and whose welcome it gave up.
    unwelcomed: BTreeSet<DeviceId>,
    /// Those that a change of this device let in, and that no change took out since.
    owed: BTreeSet<DeviceId>,
    /// The largest payload that the relay takes, as it said last.
    pub entry_bytes: u64,
}
#[derive(Serialize, Deserialize)]
struct Taking {
    device: DeviceId,
    /// Stored before it is sent: the same request gives the same package again.
    request: RequestId,
    /// Stored once the device can read the log.
    package: Option<Payload>,
}
/// The welcome exists nowhere else, and nobody can make it again.
#[derive(Serialize, Deserialize)]
struct Staged {
    /// The change that lets these devices in.
    request: RequestId,
    to: Vec<DeviceId>,
    welcome: Vec<u8>,
    /// Where the log has that change. From then on, the welcome is owed.
    change: Option<Point>,
}
impl Invitations {
    pub fn owes(&self, device: &DeviceId) -> bool {
        self.owed.contains(device)
    }
    pub fn unwelcome(&mut self, devices: Vec<DeviceId>) {
        self.unwelcomed.extend(devices);
    }
    /// The devices that the change under this request lets in.
    pub fn lets_in(&self, request: &RequestId) -> &[DeviceId] {
        let staged = self.staged.as_ref().filter(|staged| staged.request == *request);
        staged.map_or(&[], |staged| &staged.to)
    }
    /// The change of this device, or none, counts for nothing. Nobody saw its welcome, so
    /// its packages can serve again.
    pub fn lost(&mut self, request: &RequestId, why: Option<&group::Error>) {
        let Some(lost) = self.staged.take_if(|staged| staged.request == *request) else { return };
        if why == Some(&group::Error::Lifetime) {
            // One of them was out of time for the relay, and would be again.
            self.taken.retain(|taking| !lost.to.contains(&taking.device));
        }
    }
    /// This entry counts, and the log was settled up to `here`.
    pub fn follow(
        &mut self,
        entry: &Entry,
        own: bool,
        here: Position,
        ledger: &Ledger,
        group: &Group,
    ) {
        match entry.kind {
            Kind::Join => _ = self.asking.insert(entry.device.clone()),
            Kind::Revocation => self.asking.retain(|device| ledger.revoked(device).is_none()),
            Kind::Change => {
                match &mut self.staged {
                    Some(staged) if own && staged.request == entry.request => {
                        staged.change = Some(Point { number: entry.number, digest: here.digest });
                        self.owed.extend(staged.to.iter().cloned());
                    }
                    // Another change won the epoch.
                    Some(staged) if staged.change.is_none() => self.staged = None,
                    _ => (),
                }
                let members: BTreeSet<_> = group.members().collect();
                self.asking.retain(|device| !members.contains(device));
                self.unwelcomed.retain(|device| members.contains(device));
                self.owed.retain(|device| members.contains(device));
                self.taken.retain(|taking| !members.contains(&taking.device));
            }
            _ => (),
        }
    }
}

impl Client {
    /// Sign the first entry of a log that has none, and keep it until the log shows it. Whoever
    /// can read a log can write in it, and its first entry says to all what the log is. Nothing
    /// when the log has one. The same is given again.
    pub fn begin(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
    ) -> Result<Option<RequestId>, Error> {
        let (state, p, group) = self.ready(id, snapshot)?;
        if state.settled.number != Number::default() {
            return Ok(None);
        }
        if let Some(out) = state.outbox.iter().find(|out| out.is(Kind::Checkpoint)) {
            return Ok(Some(out.append.request.clone()));
        }
        let append = self.sign(id, snapshot, state.settled, Detail::Checkpoint, vec![])?;
        self.keep(state, snapshot, append, &p, &group).map(Some)
    }
    /// Take a key package of a device to let in, keep it, and let its account read the
    /// log. Called again after a failure, it goes on with the same package. `Pending` as long as
    /// the log is empty: `begin` comes first.
    pub fn take(
        &mut self,
        t: &impl Transport,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        to: &DeviceId,
    ) -> Result<(), Error> {
        let (mut state, p, group) = self.ready(id, snapshot)?;
        // Before a package is spent.
        group.may_invite(id, snapshot, to)?;
        if state.settled.number == Number::default() {
            return Err(Error::Pending);
        }
        let check =
            |package: &Payload| group.check_package(&p, id, snapshot, to, package.as_bytes());
        let taken = &mut state.invitations.taken;
        let mut found = taken.iter().position(|taking| taking.device == *to);
        if let Some(i) = found
            && let Some(package) = &taken[i].package
        {
            if check(package).is_ok() {
                return Ok(());
            }
            // It grew old here.
            taken.remove(i);
            found = None;
        }
        let i = match found {
            Some(i) => i,
            None => {
                let request = ids::request(&agora_awslc::AwsLc).map_err(|_| Error::Random)?;
                taken.push(Taking { device: to.clone(), request, package: None });
                let last = taken.len() - 1;
                self.store.commit(&state)?;
                last
            }
        };
        let relay = connect(t, &self.device)?;
        let request = state.invitations.taken[i].request.clone();
        let take = serde_json::to_vec(&Take { request, device: to.clone() });
        let take = take.map_err(|_| Error::StorageFormat)?;
        let given: Taken = call(t, "/v0/key-packages/take", Some(&take))?;
        if let Err(why) = check(&given.package) {
            // The next call asks for another one.
            state.invitations.taken.remove(i);
            self.store.commit(&state)?;
            return Err(why.into());
        }
        if group.policy().policy.class != Class::Public {
            self.let_read(t, &given.account)?;
        }
        state.invitations.taken[i].package = Some(given.package);
        state.invitations.entry_bytes = relay.limits.entry_bytes.get();
        self.store.commit(&state)
    }
    /// Put an account on the access list of the log. The list protects no content.
    fn let_read(&self, t: &impl Transport, account: &AccountId) -> Result<(), Error> {
        let path = format!("/v0/logs/{}/access", self.log);
        let access: Access = call(t, &path, None)?;
        // An administrator who is named a member loses that role.
        if access.accounts.iter().any(|place| place.account == *account) {
            return Ok(());
        }
        let grant = serde_json::to_vec(&Grant { role: Role::Member });
        let grant = grant.map_err(|_| Error::StorageFormat)?;
        exchange(t, "PUT", &format!("{path}/{account}"), Some(&grant), 204).map(|_| ())
    }
    /// Prepare and sign one change that lets all these devices in, each by the package
    /// that `take` kept, and keep it until the log shows it.
    pub fn invite(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        to: &[DeviceId],
    ) -> Result<RequestId, Error> {
        let (mut state, p, mut group) = self.ready(id, snapshot)?;
        if state.invitations.staged.is_some() {
            return Err(Error::Pending);
        }
        let mut packages = vec![];
        for device in to {
            let taken = state.invitations.taken.iter().find(|taking| taking.device == *device);
            let package = taken.and_then(|taking| taking.package.as_ref());
            let package = package.ok_or_else(|| Error::NotTaken(device.clone()))?;
            packages.push((device, package.as_bytes()));
        }
        let (change, welcome) = group.invite(&p, id, snapshot, &packages)?;
        let append = self.sign(id, snapshot, state.settled, Detail::Change, change)?;
        // Once the change counts, a welcome that is too large would leave its devices in the
        // group and out of the channel.
        let number = EntryNumber::try_from(1).map_err(|_| Error::Protocol)?;
        let change = Point { number, digest: state.settled.digest };
        let detail = Detail::Welcome { to: to.to_vec(), change };
        // It cites that change: the log may still be empty.
        let cites = Position { number: number.into(), digest: change.digest };
        let sample = self.sign(id, snapshot, cites, detail, welcome.clone())?;
        let largest = append.payload.as_bytes().len().max(sample.payload.as_bytes().len() + DIGITS);
        if u64::try_from(largest).map_or(true, |size| size > state.invitations.entry_bytes) {
            return Err(Error::TooLarge);
        }
        let request = append.request.clone();
        state.invitations.staged = Some(Staged { request, to: to.to_vec(), welcome, change: None });
        self.keep(state, snapshot, append, &p, &group)
    }
    /// Sign the welcome of the last invitation, once `consume` settled its change, and keep
    /// it until the log shows it. Nothing when none is owed. The same one is given again.
    pub fn welcome(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
    ) -> Result<Option<RequestId>, Error> {
        let (mut state, p, group) = self.ready(id, snapshot)?;
        if let Some(out) = state.outbox.iter().find(|out| out.is(Kind::Welcome)) {
            return Ok(Some(out.append.request.clone()));
        }
        let staged = state.invitations.staged.take();
        // Without its change in the log, nothing is owed, and nothing is stored here.
        let Some(Staged { to, welcome, change: Some(change), .. }) = staged else {
            return Ok(None);
        };
        let detail = Detail::Welcome { to, change };
        let append = self.sign(id, snapshot, state.settled, detail, welcome)?;
        self.keep(state, snapshot, append, &p, &group).map(Some)
    }
    /// Whether a welcome of this device is still to be seen in the log. Until then, those whom it
    /// let in cannot read.
    pub fn owes_welcome(&self) -> Result<bool, Error> {
        let state = self.store.read()?;
        let staged = state.invitations.staged.is_some();
        Ok(staged || state.outbox.iter().any(|out| out.is(Kind::Welcome)))
    }
    /// The devices that asked to come in, that are not in, and that this directory does not
    /// revoke. A request that came before this device did is not among them.
    pub fn asking(&self, ledger: &Ledger) -> Result<Vec<DeviceId>, Error> {
        let asking = self.store.read()?.invitations.asking.into_iter();
        Ok(asking.filter(|device| ledger.revoked(device).is_none()).collect())
    }
    /// The members that this device let in and whose welcome it gave up, by `withdraw` or
    /// `abandon`. They read nothing: `remove` each, then invite again those still wanted.
    pub fn unwelcomed(&self) -> Result<Vec<DeviceId>, Error> {
        Ok(self.store.read()?.invitations.unwelcomed.into_iter().collect())
    }
    /// Who reads what is written here: the devices of the group.
    pub fn members(&self) -> Result<Vec<DeviceId>, Error> {
        Ok(self.store.read()?.load(&self.log)?.1.members().collect())
    }
}
