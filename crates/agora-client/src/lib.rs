//! Experimental local client. One encrypted transaction per device and channel.
#![cfg(unix)]
use agora_awslc::AwsLc;
use agora_contract::{
    frame::{Detail, Envelope, Header},
    ids::{DeviceId, EntryNumber, LogId, Number, RequestId},
    relay::{
        Append, Appended, BadPage, Chain, Code, Cursor, Entry, FORMAT, Kind, Page, Position,
        Progress, Refusal, Relay, Slot, Versions,
    },
};
use agora_core::{
    directory::Ledger,
    frame::Author,
    group::{self, Group, Identity, SavedGroup, Snapshot, Verdict},
    ids,
};
use openmls_memory_storage::MemoryStorage;
use openmls_traits::OpenMlsProvider;
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, path::Path};
mod store;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Authentication,
    StorageFormat,
    Random,
    Encryption,
    /// The last write may not be durable. Drop the client and open the store again.
    Reopen,
    /// Another directory took the place of the locked one.
    Replaced,
    Exists,
    Group(group::Error),
    /// The oldest entry was refused, and the relay may have altered it: `refetch`.
    Doubtful(group::Error),
    /// The relay gave this entry twice. This device cannot go on past it.
    Stopped(group::Error),
    BadPage(BadPage),
    Emptied(EntryNumber),
    Protocol,
    Transport,
    Refused(Box<Refusal>),
    WrongDevice,
    /// No version in common. These are the ones the relay speaks.
    Version(Vec<String>),
    /// The last answer to this request was not a final refusal.
    NotRefused,
    /// No such request waits, or this entry is not the oldest one fetched, or the
    /// relay gave it once only.
    NotWaiting,
    /// A change left this note behind. It does not leave: `withdraw` it.
    Stale(RequestId),
    /// The relay will never take this request: `withdraw` it.
    Declined(RequestId, Code),
    Pending,
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<group::Error> for Error {
    fn from(e: group::Error) -> Self {
        Self::Group(e)
    }
}

#[derive(Default)]
pub struct Provider(MemoryStorage);
impl OpenMlsProvider for Provider {
    type CryptoProvider = AwsLc;
    type RandProvider = AwsLc;
    type StorageProvider = MemoryStorage;
    fn crypto(&self) -> &AwsLc {
        &AwsLc
    }
    fn rand(&self) -> &AwsLc {
        &AwsLc
    }
    fn storage(&self) -> &MemoryStorage {
        &self.0
    }
}

/// The host supplies authenticated transport and owns the credential.
pub trait Transport {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Error>;
}
fn call<T: serde::de::DeserializeOwned + Serialize>(
    t: &impl Transport,
    path: &str,
    body: Option<&[u8]>,
) -> Result<T, Error> {
    let (status, bytes) = t.request(if body.is_some() { "POST" } else { "GET" }, path, body)?;
    if status != 200 {
        // A server on the way answers for a relay that is down.
        let unread = if status >= 500 { Error::Transport } else { Error::Protocol };
        let refusal: Refusal = agora_contract::relay::read(&bytes).map_err(|_| unread)?;
        if refusal.error_code.status() != status {
            return Err(Error::Protocol);
        }
        return Err(Error::Refused(Box::new(refusal)));
    }
    agora_contract::relay::read(&bytes).map_err(|_| Error::Protocol)
}

/// What `consume` gives to the host with an entry.
#[derive(Debug, PartialEq)]
pub enum Read {
    /// The text of a note from another device.
    Note(Vec<u8>),
    /// A note of this device is in the log: its text need not be kept to send it.
    Sent,
    /// A signed entry that counts: see its kind.
    Control,
    /// It counts for nothing, for this reason.
    Worthless(group::Error),
}

#[derive(Serialize, Deserialize, PartialEq)]
enum Fate {
    Waiting,
    /// The relay says that it is in the log under this number.
    Taken(EntryNumber),
    /// Never sent again. It may still come back.
    GivenUp,
}
/// Stays until the log shows it: an acknowledgement is only the word of the relay.
#[derive(Serialize, Deserialize)]
struct Outgoing {
    append: Append,
    fate: Fate,
}
impl Outgoing {
    fn is_change(&self) -> bool {
        self.append.kind == Kind::Change
    }
}
#[derive(Serialize, Deserialize)]
struct Fetched {
    entry: Entry,
    /// The relay gave it twice alike.
    twice: bool,
}
#[derive(Serialize, Deserialize)]
struct State {
    group: SavedGroup,
    storage: Vec<(Vec<u8>, Vec<u8>)>,
    read: Position,
    /// The last entry that `consume` settled.
    settled: Position,
    seen: Number,
    /// The last change settled. The relay refuses a note that cites less.
    changed: Number,
    outbox: VecDeque<Outgoing>,
    inbox: VecDeque<Fetched>,
}
impl State {
    fn capture(&mut self, p: &Provider, g: &Group) -> Result<(), Error> {
        self.storage =
            p.0.values
                .read()
                .map_err(|_| Error::StorageFormat)?
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
        self.group = g.save();
        Ok(())
    }
    fn load(&self, log: &LogId) -> Result<(Provider, Group), Error> {
        let mut p = Provider::default();
        p.0.values.get_mut().map_err(|_| Error::StorageFormat)?.extend(self.storage.clone());
        let group = Group::restore(&p, log, self.group.clone())?;
        Ok((p, group))
    }
    fn find(&self, request: &RequestId) -> Result<usize, Error> {
        let mut outbox = self.outbox.iter();
        let at = outbox.position(|o| o.append.request == *request && o.fate != Fate::GivenUp);
        at.ok_or(Error::NotWaiting)
    }
    fn is_stale(&self, out: &Outgoing) -> bool {
        !out.is_change() && out.append.cites.number < self.changed
    }
    /// Let go of the request that this entry of this device carries, byte for byte.
    fn came_back(&mut self, entry: &Entry) -> bool {
        let Entry { request, kind, cites, payload, .. } = entry.clone();
        let same = Append { request, kind, cites, payload };
        let at = self.outbox.iter().position(|out| out.append == same);
        at.and_then(|i| self.outbox.remove(i)).is_some()
    }
    fn advance(&mut self, entry: &Entry) -> Result<(), Error> {
        let mut chain = Chain::resume(self.settled);
        self.settled = chain.read(entry).map_err(|_| Error::StorageFormat)?;
        let here = self.settled.number;
        if entry.kind == Kind::Change {
            // The relay takes no older note from here on.
            self.changed = here;
            self.outbox.retain(|out| out.fate != Fate::GivenUp);
        }
        // What the relay said it took is not where it said.
        self.outbox
            .iter_mut()
            .filter(|out| matches!(out.fate, Fate::Taken(at) if Number::from(at) <= here))
            .for_each(|out| out.fate = Fate::Waiting);
        Ok(())
    }
}

/// What `create` could not store. The group is whole: mend the cause and try again.
pub struct NotCreated {
    pub error: Error,
    pub provider: Provider,
    pub group: Group,
}
impl std::fmt::Debug for NotCreated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

pub struct Client {
    store: store::Store,
    device: DeviceId,
    log: LogId,
    /// The last request sent, once the relay has refused it for good or put it where
    /// it counts for nobody. Not stored: after a restart, sending it again gives the
    /// same answer.
    refused: Option<RequestId>,
    /// The log was read to its end since the store was opened, and since the relay
    /// refused a change for good. It then shows what this device wrote after an old
    /// copy, before that copy writes over it, and whether it has that change.
    current: bool,
}
impl Client {
    /// Transfer an established group and its dedicated provider into the store.
    /// They come back when nothing was stored.
    pub fn create(
        root: &Path,
        key: [u8; 32],
        device: DeviceId,
        position: Position,
        provider: Provider,
        group: Group,
    ) -> Result<Self, Box<NotCreated>> {
        let log = group.policy().policy.channel.clone();
        match Self::first(root, key, &device, &log, position, &provider, &group) {
            Ok(store) => Ok(Self { store, device, log, refused: None, current: true }),
            Err(error) => Err(Box::new(NotCreated { error, provider, group })),
        }
    }
    fn first(
        root: &Path,
        key: [u8; 32],
        device: &DeviceId,
        log: &LogId,
        position: Position,
        p: &Provider,
        group: &Group,
    ) -> Result<store::Store, Error> {
        let mut store = store::Store::lock(root, key, device, log)?;
        if store.exists()? {
            return Err(Error::Exists);
        }
        group.check_device(device)?;
        Group::restore(p, log, group.save())?.check_device(device)?;
        let mut state = State {
            group: group.save(),
            storage: vec![],
            read: position,
            settled: position,
            seen: position.number,
            changed: Number::default(),
            outbox: VecDeque::new(),
            inbox: VecDeque::new(),
        };
        state.capture(p, group)?;
        store.commit(&state)?;
        Ok(store)
    }
    pub fn open(root: &Path, key: [u8; 32], device: DeviceId, log: LogId) -> Result<Self, Error> {
        let store = store::Store::lock(root, key, &device, &log)?;
        store.read()?.load(&log)?;
        Ok(Self { store, device, log, refused: None, current: false })
    }
    pub fn position(&self) -> Result<Position, Error> {
        Ok(self.store.read()?.read)
    }
    fn at_the_end(&self, state: &State) -> Result<(), Error> {
        if !self.current || !state.inbox.is_empty() || state.read.number < state.seen {
            return Err(Error::Pending);
        }
        Ok(())
    }
    /// The log must be read to its end before this device writes.
    fn ready(&self, id: &Identity<'_>) -> Result<State, Error> {
        if id.device != &self.device {
            return Err(Error::WrongDevice);
        }
        let state = self.store.read()?;
        self.at_the_end(&state)?;
        Ok(state)
    }
    fn keep(
        &mut self,
        mut state: State,
        append: Append,
        p: &Provider,
        group: &Group,
    ) -> Result<RequestId, Error> {
        let request = append.request.clone();
        state.outbox.push_back(Outgoing { append, fate: Fate::Waiting });
        state.capture(p, group)?;
        self.store.commit(&state)?;
        Ok(request)
    }
    /// Encrypt a note and keep it until the log shows it. While a note written
    /// before the last change waits, `Pending` keeps newer ones from overtaking it.
    pub fn queue(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        plaintext: &[u8],
    ) -> Result<RequestId, Error> {
        let state = self.ready(id)?;
        if state.outbox.iter().any(|out| state.is_stale(out)) {
            return Err(Error::Pending);
        }
        let (p, mut group) = state.load(&self.log)?;
        let request = ids::request(&AwsLc).map_err(|_| Error::Random)?;
        let env =
            Envelope { log: &self.log, device: &self.device, request: &request, cites: state.read };
        let append = group.write(&p, id, snapshot, env, plaintext)?;
        self.keep(state, append, &p, &group)
    }
    /// The members to `remove`, one after the other: the log shut them out.
    pub fn shut_out(&self) -> Result<Vec<DeviceId>, Error> {
        Ok(self.store.read()?.load(&self.log)?.1.shut_out().collect())
    }
    /// Prepare and sign the removal of a member, and keep it until the log shows it.
    pub fn remove(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        target: &DeviceId,
    ) -> Result<RequestId, Error> {
        self.change(id, snapshot, |p, group| group.remove(p, id, snapshot, target))
    }
    /// The same for a policy that is already signed.
    pub fn change_policy(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        policy: &[u8],
    ) -> Result<RequestId, Error> {
        self.change(id, snapshot, |p, group| group.change_policy(p, id, snapshot, policy))
    }
    fn change(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        prepare: impl FnOnce(&Provider, &mut Group) -> Result<Vec<u8>, group::Error>,
    ) -> Result<RequestId, Error> {
        let state = self.ready(id)?;
        let (p, mut group) = state.load(&self.log)?;
        let content = prepare(&p, &mut group)?;
        let request = ids::request(&AwsLc).map_err(|_| Error::Random)?;
        let env =
            Envelope { log: &self.log, device: &self.device, request: &request, cites: state.read };
        let header = Header { directory: snapshot.point(), detail: Detail::Change };
        let author = Author { device: id.device, key: &id.pair.seed };
        let append = author.sign(&AwsLc, env, &header, content).map_err(group::Error::Frame)?;
        self.keep(state, append, &p, &group)
    }
    /// The notes that the log may still show, the oldest first, those given up left
    /// out. A host that lost the answer of `queue` finds here what the store kept.
    pub fn waiting(&self) -> Result<Vec<RequestId>, Error> {
        let outbox = self.store.read()?.outbox.into_iter();
        let notes = outbox.filter(|out| !out.is_change() && out.fate != Fate::GivenUp);
        Ok(notes.map(|out| out.append.request).collect())
    }
    /// The change that the log may still show. There is one at most.
    pub fn waiting_change(&self) -> Result<Option<RequestId>, Error> {
        let mut outbox = self.store.read()?.outbox.into_iter();
        Ok(outbox.find(Outgoing::is_change).map(|out| out.append.request))
    }
    fn connect(&self, t: &impl Transport) -> Result<(), Error> {
        let versions: Versions = call(t, "/versions", None)?;
        if !versions.relay.iter().any(|v| v == FORMAT) {
            return Err(Error::Version(versions.relay));
        }
        let relay: Relay = call(t, "/v0/relay", None)?;
        if relay.device != self.device {
            return Err(Error::WrongDevice);
        }
        Ok(())
    }
    /// Send the oldest request that the relay has not taken. A missing reply or a
    /// refusal leaves it queued. While the group holds a device that the log shut
    /// out, only a change leaves: that device could open a note.
    pub fn flush_one(&mut self, t: &impl Transport) -> Result<Option<Appended>, Error> {
        // A refusal speaks for the last attempt only.
        self.refused = None;
        let mut state = self.store.read()?;
        if state.outbox.iter().all(|out| out.fate != Fate::Waiting) {
            return Ok(None);
        }
        // An entry that is not settled may shut a device out.
        if !state.inbox.is_empty() {
            return Err(Error::Pending);
        }
        let members = state.load(&self.log)?.1.check_members();
        let next = state
            .outbox
            .iter()
            .position(|out| out.fate == Fate::Waiting && (members.is_ok() || out.is_change()));
        let Some(next) = next else { return Ok(members.map(|()| None)?) };
        let request = state.outbox[next].append.request.clone();
        if state.is_stale(&state.outbox[next]) {
            return Err(Error::Stale(request));
        }
        self.connect(t)?;
        let body =
            serde_json::to_vec(&state.outbox[next].append).map_err(|_| Error::StorageFormat)?;
        let path = format!("/v0/logs/{}/entries", self.log);
        let ack: Appended = match call(t, &path, Some(&body)) {
            Err(Error::Refused(refusal)) => {
                match refusal.error_code {
                    Code::StaleNote => {
                        // Every change up to the settled position is known here.
                        let change = refusal.last_change.map(Number::from);
                        let change = change.filter(|n| *n > state.settled.number);
                        state.seen = state.seen.max(change.ok_or(Error::Protocol)?);
                        self.store.commit(&state)?;
                    }
                    code @ (Code::LogClosed | Code::EntryTooLarge) => {
                        self.let_go(&state.outbox[next]);
                        return Err(Error::Declined(request, code));
                    }
                    _ => (),
                }
                return Err(Error::Refused(refusal));
            }
            answer => answer?,
        };
        let here = Number::from(ack.number);
        if here <= state.settled.number {
            if here <= state.outbox[next].append.cites.number {
                // An entry that is not after what it cites counts for nobody.
                self.let_go(&state.outbox[next]);
            }
            return Err(Error::Protocol);
        }
        state.seen = state.seen.max(ack.number.into());
        state.outbox[next].fate = Fate::Taken(ack.number);
        self.store.commit(&state)?;
        Ok(Some(ack))
    }
    /// The relay leaves this request no way to count: it may be withdrawn.
    fn let_go(&mut self, out: &Outgoing) {
        self.current &= !out.is_change();
        self.refused = Some(out.append.request.clone());
    }
    /// Let go of a note that a change left behind, or of a request that `flush_one`
    /// saw refused for good, or answered with `Protocol` for its number. The text is
    /// not kept: the caller queues it again if it still matters. A change is let go once the log, read to its end since the
    /// refusal, does not have it: its author would be cut off if it counted.
    pub fn withdraw(&mut self, request: &RequestId) -> Result<(), Error> {
        let mut state = self.store.read()?;
        let at = state.find(request)?;
        if !state.is_stale(&state.outbox[at]) && self.refused.as_ref() != Some(request) {
            return Err(Error::NotRefused);
        }
        if state.outbox[at].is_change() {
            self.at_the_end(&state)?;
            let (p, mut group) = state.load(&self.log)?;
            group.drop_change(&p)?;
            state.outbox.remove(at);
            state.capture(&p, &group)?;
            return self.store.commit(&state);
        }
        self.abandon(request)
    }
    /// Never send this note again, whatever the relay said of it. It may be in the
    /// log already. A change is not given up: its author would be cut off.
    pub fn abandon(&mut self, request: &RequestId) -> Result<(), Error> {
        let mut state = self.store.read()?;
        let at = state.find(request)?;
        if state.outbox[at].is_change() {
            return Err(Error::NotRefused);
        }
        if state.is_stale(&state.outbox[at]) {
            // Every place where it could be was read, and the relay takes it no more.
            state.outbox.remove(at);
        } else {
            state.outbox[at].fate = Fate::GivenUp;
        }
        self.store.commit(&state)
    }
    fn page(
        &self,
        t: &impl Transport,
        after: Number,
        seen: Number,
    ) -> Result<(Page, Progress), Error> {
        self.connect(t)?;
        let mut cursor = Cursor::new(after);
        cursor.saw(seen);
        let path = format!("/v0/logs/{}/entries?after={}", self.log, after.get());
        let page = call(t, &path, None)?;
        let progress = cursor.page(&page).map_err(Error::BadPage)?;
        Ok((page, progress))
    }
    /// Persist the complete page and cursor together before delivering entries.
    pub fn pull(&mut self, t: &impl Transport) -> Result<Progress, Error> {
        let mut state = self.store.read()?;
        let (page, progress) = self.page(t, state.read.number, state.seen)?;
        for slot in page.entries {
            match slot {
                Slot::Emptied(n) => return Err(Error::Emptied(n)),
                Slot::Entry(entry) => state.inbox.push_back(Fetched { entry, twice: false }),
            }
        }
        state.seen = state.seen.max(page.last);
        self.settle_position(state)?;
        self.current |= progress != Progress::Behind;
        Ok(progress)
    }
    /// Ask the relay again for the entries fetched and not settled. What it gives
    /// alike is confirmed; what differs takes the place of what was held. Nothing
    /// that was fetched is lost. `Behind` when it shows less than what is held.
    pub fn refetch(&mut self, t: &impl Transport) -> Result<Progress, Error> {
        let mut state = self.store.read()?;
        let (page, progress) = self.page(t, state.settled.number, state.seen)?;
        for (i, slot) in page.entries.into_iter().enumerate() {
            match (slot, state.inbox.get_mut(i)) {
                (Slot::Entry(entry), Some(held)) => {
                    held.twice = held.entry == entry;
                    held.entry = entry;
                }
                (Slot::Entry(entry), None) => {
                    state.inbox.push_back(Fetched { entry, twice: false });
                }
                // The relay has no other version to give.
                (Slot::Emptied(_), Some(held)) => held.twice = true,
                (Slot::Emptied(_), None) => break,
            }
        }
        state.seen = state.seen.max(page.last);
        self.settle_position(state)?;
        Ok(progress)
    }
    /// The position read follows from what is held after the one settled.
    fn settle_position(&mut self, mut state: State) -> Result<(), Error> {
        let mut chain = Chain::resume(state.settled);
        for held in &state.inbox {
            chain.read(&held.entry).map_err(|_| Error::BadPage(BadPage::Hole))?;
        }
        state.read = chain.position();
        self.store.commit(&state)
    }
    /// Forget what the relay announced or showed past the last entry settled, and
    /// believe it again. For the owner to decide, when the relay keeps showing less.
    pub fn forget(&mut self) -> Result<(), Error> {
        self.current = false;
        let mut state = self.store.read()?;
        state.inbox.clear();
        state.read = state.settled;
        state.seen = state.settled.number;
        for out in &mut state.outbox {
            if matches!(out.fate, Fate::Taken(_)) {
                out.fate = Fate::Waiting;
            }
        }
        self.store.commit(&state)
    }
    /// Judge the oldest entry fetched, apply it to the group, and give it to the host.
    /// An error of the host leaves everything as it was. Nothing is refused for good
    /// before the relay gave it twice.
    pub fn consume<T>(
        &mut self,
        ledger: &Ledger,
        handle: impl FnOnce(&Entry, Read) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        let mut state = self.store.read()?;
        let Some(Fetched { entry, twice }) = state.inbox.pop_front() else { return Ok(None) };
        let (mut p, mut group) = state.load(&self.log)?;
        let own = entry.device == self.device;
        let known = own && state.came_back(&entry);
        let judged = if own && entry.kind == Kind::Note {
            let sent = known.then_some(Read::Sent).ok_or(group::Error::NotRemembered);
            group.check_note(&entry).and(sent)
        } else {
            group.settle(&p, ledger, &entry).map(|text| text.map_or(Read::Control, Read::Note))
        };
        let read = match judged {
            Ok(read) => read,
            Err(why) => match why.verdict(entry.kind) {
                Verdict::ReadDirectory => return Err(Error::Group(why)),
                _ if !twice => return Err(Error::Doubtful(why)),
                Verdict::Stop => return Err(Error::Stopped(why)),
                Verdict::Worthless => {
                    // The refusal may have moved the ratchet.
                    (p, group) = state.load(&self.log)?;
                    if own && group.prepared(&entry) {
                        group.drop_change(&p)?;
                    }
                    Read::Worthless(why)
                }
            },
        };
        if entry.kind == Kind::Change && read == Read::Control {
            // The first change that counts settles the epoch for every other one.
            state.outbox.retain(|out| !out.is_change());
        }
        let value = handle(&entry, read)?;
        state.advance(&entry)?;
        state.capture(&p, &group)?;
        self.store.commit(&state)?;
        Ok(Some(value))
    }
    /// The entry that `consume` judges next. It names the device whose entry stops
    /// this one.
    pub fn oldest(&self) -> Result<Option<Entry>, Error> {
        Ok(self.store.read()?.inbox.pop_front().map(|held| held.entry))
    }
    /// Go past the oldest entry fetched without judging it. For the owner to decide:
    /// it is final, and a change that others apply cuts this device off. The relay
    /// must have given that entry twice.
    pub fn skip(&mut self, number: EntryNumber) -> Result<(), Error> {
        let mut state = self.store.read()?;
        let head = state.inbox.pop_front();
        let head = head.filter(|held| held.twice && held.entry.number == number);
        let entry = head.ok_or(Error::NotWaiting)?.entry;
        if entry.device == self.device {
            state.came_back(&entry);
        }
        state.advance(&entry)?;
        self.store.commit(&state)
    }
}
