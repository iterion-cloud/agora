//! Experimental local client. One encrypted transaction per device and channel.
#![cfg(unix)]
use agora_awslc::AwsLc;
use agora_contract::{
    Fields,
    frame::{Detail, Envelope, Frame, Header, Point},
    ids::{DeviceId, EntryNumber, LogId, Number, RequestId},
    relay::{
        Append, Appended, BadPage, Chain, Code, Cursor, Entry, FORMAT, Kind, Page, Position,
        Progress, Ready, Refusal, Relay, Slot, Versions,
    },
};
use agora_core::{
    directory::Ledger,
    frame::Author,
    group::{self, Group, Identity, SavedGroup, Snapshot, Verdict},
    ids,
};
use invite::Invitations;
use openmls_memory_storage::MemoryStorage;
use openmls_traits::{OpenMlsProvider, crypto::OpenMlsCrypto, types::HashType};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use std::{collections::VecDeque, path::Path};
pub use store::Store;
mod arrivals;
pub mod daemon;
mod dispatch;
pub use dispatch::Dispatch;
mod enter;
mod invite;
#[cfg(feature = "profiling")]
pub mod profile;
mod store;
pub use arrivals::Arrivals;
pub use enter::Arrival;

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
    /// With `OlderDirectory` or `Directory(Another)`, no entry is to blame: the directory given
    /// is not the one that this channel goes by.
    Group(group::Error),
    /// This device cannot go on past the oldest entry.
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
    /// No such request waits, or this entry is not the one that `consume` judges next.
    NotWaiting,
    /// A change left this note behind. It does not leave: `withdraw` it.
    Stale(RequestId),
    /// The relay said twice that it will never take this request: `withdraw` it.
    Declined(RequestId, Code),
    /// The relay gave this request twice the same number, which this device has already
    /// passed.
    Misplaced(RequestId),
    /// A device that this change or this welcome lets in was revoked, or removed, since. It
    /// leaves for none of them: `withdraw` it. After a welcome, remove those who are still
    /// members. Then invite again the ones that may come in.
    Unwelcome(RequestId),
    Pending,
    /// `take` a key package of this device first.
    NotTaken(DeviceId),
    /// The change or its welcome is larger than the relay takes: invite fewer devices.
    TooLarge,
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

/// What a `Provider` holds, private keys included, as a store keeps it.
type Storage = Vec<(Vec<u8>, Vec<u8>)>;
impl Provider {
    fn save(&self) -> Result<Storage, Error> {
        let values = self.0.values.read().map_err(|_| Error::StorageFormat)?;
        Ok(values.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }
    fn restore(storage: Storage) -> Result<Self, Error> {
        let mut p = Self::default();
        p.0.values.get_mut().map_err(|_| Error::StorageFormat)?.extend(storage);
        Ok(p)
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
    let bytes = exchange(t, if body.is_some() { "POST" } else { "GET" }, path, body, 200)?;
    agora_contract::relay::read(&bytes).map_err(|_| Error::Protocol)
}
fn exchange(
    t: &impl Transport,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    done: u16,
) -> Result<Vec<u8>, Error> {
    let (status, bytes) = t.request(method, path, body)?;
    if status != done {
        // A server on the way answers for a relay that is down.
        let unread = if status >= 500 { Error::Transport } else { Error::Protocol };
        let refusal: Refusal = agora_contract::relay::read(&bytes).map_err(|_| unread)?;
        if refusal.error_code.status() != status {
            return Err(Error::Protocol);
        }
        return Err(Error::Refused(Box::new(refusal)));
    }
    Ok(bytes)
}

/// Check the relay, its version and the device it answers to, before anything else.
fn connect(t: &impl Transport, device: &DeviceId) -> Result<Relay, Error> {
    let versions: Versions = call(t, "/versions", None)?;
    if !versions.relay.iter().any(|v| v == FORMAT) {
        return Err(Error::Version(versions.relay));
    }
    let relay: Relay = call(t, "/v0/relay", None)?;
    if relay.device == *device { Ok(relay) } else { Err(Error::WrongDevice) }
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
}
/// Stays until the log shows it: an acknowledgement is only the word of the relay.
#[derive(Serialize, Deserialize)]
struct Outgoing {
    append: Append,
    fate: Fate,
}
impl Outgoing {
    fn is(&self, kind: Kind) -> bool {
        self.append.kind == kind
    }
}
/// The digest of a request, to know it again.
fn digest(append: &Append) -> Result<Vec<u8>, Error> {
    let bytes = serde_json::to_vec(append).map_err(|_| Error::StorageFormat)?;
    AwsLc.hash(HashType::Sha2_384, &bytes).map_err(|_| Error::Encryption)
}
#[derive(Serialize, Deserialize)]
struct Fetched {
    entry: Entry,
    /// The relay gave it twice alike. Before that, nothing is taken from it: neither
    /// its place nor its time is signed.
    twice: bool,
}
#[derive(Serialize, Deserialize)]
struct State {
    // Inline only in the original single-file format or while preparing
    // a new checkpoint. The manifest on disk has just the reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<SavedGroup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    storage: Option<Storage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference: Option<store::Reference>,
    /// The last entry that `consume` settled.
    settled: Position,
    /// Highest number learnt from a page, a wait or the answer to an append.
    seen: Number,
    /// The last change settled. The relay refuses a note that cites less.
    changed: Number,
    outbox: VecDeque<Outgoing>,
    /// The digests of the notes given up since the last change that counts. They are not
    /// sent again, and may still come back.
    given_up: Vec<Vec<u8>>,
    inbox: VecDeque<Fetched>,
    invitations: Invitations,
}
impl State {
    fn capture(&mut self, p: &Provider, g: &Group) -> Result<(), Error> {
        #[cfg(feature = "profiling")]
        let _span = profile::start(profile::Stage::Capture);
        self.storage = Some(p.save()?);
        self.group = Some(g.save());
        Ok(())
    }
    fn load(&self, store: &Store<State>, log: &LogId) -> Result<(Provider, Group), Error> {
        let image = match (&self.group, &self.storage, self.reference) {
            (None, None, Some(reference)) => store.image(reference)?,
            (Some(group), Some(storage), None) => {
                store::Image { group: group.clone(), storage: storage.clone() }
            }
            _ => return Err(Error::StorageFormat),
        };
        #[cfg(feature = "profiling")]
        let _span = profile::start(profile::Stage::Restore);
        let p = Provider::restore(image.storage)?;
        let group = Group::restore(&p, log, image.group)?;
        Ok((p, group))
    }
    fn find(&self, request: &RequestId) -> Result<usize, Error> {
        let at = self.outbox.iter().position(|out| out.append.request == *request);
        at.ok_or(Error::NotWaiting)
    }
    fn is_stale(&self, out: &Outgoing) -> bool {
        out.is(Kind::Note) && out.append.cites.number < self.changed
    }
    /// Nothing fetched can change the group, and nothing is ready to read. An entry of
    /// another kind may come with every page, and must not hold back what is written.
    fn is_calm(&self) -> bool {
        let moves = |kind| matches!(kind, Kind::Change | Kind::Revocation);
        self.inbox.iter().all(|held| !held.twice && !moves(held.entry.kind))
    }
    /// Let go of the request that this entry of this device carries, byte for byte.
    fn came_back(&mut self, entry: &Entry) -> Result<bool, Error> {
        let Entry { request, kind, cites, payload, .. } = entry.clone();
        let same = Append { request, kind, cites, payload };
        if let Some(at) = self.outbox.iter().position(|out| out.append == same) {
            self.outbox.remove(at);
            return Ok(true);
        }
        let digest = digest(&same)?;
        let at = self.given_up.iter().position(|one| *one == digest);
        Ok(at.map(|at| self.given_up.remove(at)).is_some())
    }
    fn advance(&mut self, entry: &Entry) -> Result<(), Error> {
        let mut chain = Chain::resume(self.settled);
        self.settled = chain.read(entry).map_err(|_| Error::StorageFormat)?;
        let here = self.settled.number;
        if entry.kind == Kind::Change {
            // The relay takes no older note from here on.
            self.changed = here;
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

/// Why a request may never count.
#[derive(Clone, PartialEq)]
enum Last {
    Declined(Code),
    /// Under a number that this device has already passed.
    Misplaced(EntryNumber),
    /// It would give the keys of the group to a device that is out.
    Unwelcome,
}
impl Last {
    fn error(&self, request: RequestId) -> Error {
        match self {
            Self::Declined(code) => Error::Declined(request, *code),
            Self::Misplaced(_) => Error::Misplaced(request),
            Self::Unwelcome => Error::Unwelcome(request),
        }
    }
}

pub struct Client {
    store: Store<State>,
    device: DeviceId,
    log: LogId,
    /// The last request sent, with such an answer. The relay must give it twice in a
    /// row. Not stored: after a restart, sending the request again gives it again.
    answer: Option<(RequestId, Last)>,
    /// The same, once it is sure and leaves the request no way to count. It is not sent
    /// again: the log, read since then, says whether it has it.
    refused: Option<(RequestId, Last)>,
    /// Where the log ended on the first page since the store was opened, and since the
    /// relay refused a request for good. Settled up to there, the log has shown what
    /// this device wrote after an old copy, before that copy writes over it, and whether
    /// it has that request.
    until: Option<Number>,
    /// Settle through the last wait even for requests already queued. A lower
    /// answer leaves no trace in the stored maximum, so opening the store also
    /// requires a fresh page. A batch's own acknowledgements only raise `seen`.
    before_send: Option<Number>,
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
            Ok(store) => {
                let until = Some(Number::default());
                let before_send = Some(position.number);
                Ok(Self { store, device, log, answer: None, refused: None, until, before_send })
            }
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
    ) -> Result<Store<State>, Error> {
        let mut store = Self::lock(root, key, device, log)?;
        if store.exists()? {
            return Err(Error::Exists);
        }
        group.check_device(device)?;
        Group::restore(p, log, group.save())?.check_device(device)?;
        let mut state = State {
            group: None,
            storage: None,
            reference: None,
            settled: position,
            seen: position.number,
            changed: Number::default(),
            outbox: VecDeque::new(),
            given_up: vec![],
            inbox: VecDeque::new(),
            invitations: Invitations::default(),
        };
        state.capture(p, group)?;
        store.save(&mut state)?;
        Ok(store)
    }
    fn lock(
        root: &Path,
        key: [u8; 32],
        device: &DeviceId,
        log: &LogId,
    ) -> Result<Store<State>, Error> {
        let aad = Fields::new("agora.local/0 AES-256-GCM")
            .bytes(device.as_str().as_bytes())
            .bytes(log.as_str().as_bytes())
            .done();
        Store::lock(root, key, aad)
    }
    pub fn open(root: &Path, key: [u8; 32], device: DeviceId, log: LogId) -> Result<Self, Error> {
        let store = Self::lock(root, key, &device, &log)?;
        let state = store.read()?;
        state.load(&store, &log)?;
        store.cleanup(state.reference)?;
        Ok(Self { store, device, log, answer: None, refused: None, until: None, before_send: None })
    }
    /// The last entry that `consume` settled.
    pub fn position(&self) -> Result<Position, Error> {
        Ok(self.store.read()?.settled)
    }
    /// Remember the head announced for this channel before deciding what may leave.
    /// Give only waits of this device and profile. The host handles unavailable logs.
    /// A wait supplies no entries and never advances the settled position.
    pub fn observe_wait(&mut self, ready: &Ready) -> Result<(), Error> {
        self.observe_for_batch(ready, 0, Duration::ZERO).map(|_| ())
    }

    /// As in [Self::observe_wait], with an optional deadline for the first pull.
    /// A previously caught-up reader may let a short burst grow up to `target`
    /// entries. The budget starts on entry, including persistence. This call
    /// never sleeps. Pull immediately on None, local work or urgent events.
    /// A second announcement cannot extend the window. After opening or
    /// forgetting, fetch a page first. A wait does not reveal entry kinds, so
    /// even a change can incur this delay. Use zero for latency-sensitive logs.
    pub fn observe_for_batch(
        &mut self,
        ready: &Ready,
        target: usize,
        max_delay: Duration,
    ) -> Result<Option<Instant>, Error> {
        let Some(&last) = ready.logs.get(&self.log) else { return Ok(None) };
        let start = Instant::now();
        let mut state = self.store.read()?;
        if last < state.seen {
            self.before_send = None;
            return Ok(None);
        }
        let can_wait = !max_delay.is_zero()
            && self.before_send.is_some()
            && state.seen == state.settled.number
            && state.inbox.is_empty()
            && state.outbox.is_empty()
            && ready.logs.len() == 1
            && ready.unavailable.is_empty()
            && last.get() - state.seen.get()
                < target.min(agora_contract::relay::PAGE_ENTRIES) as u64;
        // A wait cannot replace the first page after opening, forgetting or a regression.
        if self.before_send.is_some() {
            self.before_send = Some(last);
        }
        if last > state.seen {
            state.seen = last;
            self.store.save(&mut state)?;
            self.store.check()?;
            if can_wait {
                return Ok(start.checked_add(max_delay).filter(|end| *end > Instant::now()));
            }
        }
        Ok(None)
    }
    fn may_send(&self, state: &State) -> bool {
        self.before_send.is_some_and(|n| n <= state.settled.number) && state.is_calm()
    }
    fn at_the_end(&self, state: &State) -> Result<(), Error> {
        let settled = state.settled.number;
        let read = self.until.is_some_and(|until| until <= settled);
        let fetched = settled.get() + state.inbox.len() as u64;
        if read && self.may_send(state) && state.seen.get() <= fetched {
            Ok(())
        } else {
            Err(Error::Pending)
        }
    }
    /// Nothing goes on by a directory that is not the one of this channel, or that ends
    /// before.
    fn follow(&self, snapshot: Snapshot<'_>) -> Result<(State, Provider, Group), Error> {
        let state = self.store.read()?;
        let (p, group) = state.load(&self.store, &self.log)?;
        group.check_position(snapshot)?;
        Ok((state, p, group))
    }
    fn follow_as(
        &self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
    ) -> Result<(State, Provider, Group), Error> {
        if id.device != &self.device {
            return Err(Error::WrongDevice);
        }
        self.follow(snapshot)
    }
    /// The log must be read to its end before this device writes.
    fn ready(
        &self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
    ) -> Result<(State, Provider, Group), Error> {
        let read = self.follow_as(id, snapshot)?;
        self.at_the_end(&read.0)?;
        Ok(read)
    }
    fn keep(
        &mut self,
        mut state: State,
        snapshot: Snapshot<'_>,
        append: Append,
        p: &Provider,
        mut group: Group,
    ) -> Result<RequestId, Error> {
        let request = append.request.clone();
        // The others judge it by the line that it cites.
        group.go_by(snapshot)?;
        state.outbox.push_back(Outgoing { append, fate: Fate::Waiting });
        state.capture(p, &group)?;
        self.store.save(&mut state)?;
        Ok(request)
    }
    /// Encrypt a note and keep it until the log shows it. While a note waits that was written
    /// before the last change, `Pending` keeps newer ones from overtaking it.
    pub fn queue(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        plaintext: &[u8],
    ) -> Result<RequestId, Error> {
        self.try_queue(id, snapshot, plaintext, usize::MAX)?.ok_or(Error::Pending)
    }
    /// Like `queue`, with a limit on notes in this channel's outbox. Acknowledged
    /// notes still count until settled. At capacity (including zero), check
    /// the directory and return `None` without signing or changing the group.
    /// The host keeps the text and tries again after draining the outbox.
    pub fn try_queue(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        plaintext: &[u8],
        capacity: usize,
    ) -> Result<Option<RequestId>, Error> {
        self.queue_with(id, snapshot, plaintext, capacity, |_| Ok(()))
    }
    fn queue_with(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        plaintext: &[u8],
        capacity: usize,
        before_commit: impl FnOnce(&RequestId) -> Result<(), Error>,
    ) -> Result<Option<RequestId>, Error> {
        #[cfg(feature = "profiling")]
        let _span = profile::start(profile::Stage::Queue);
        let (state, p, mut group) = self.follow_as(id, snapshot)?;
        if state.outbox.len() >= capacity
            && state.outbox.iter().filter(|out| out.is(Kind::Note)).count() >= capacity
        {
            return Ok(None);
        }
        self.at_the_end(&state)?;
        // An older text that a change left behind has to be written again before this one.
        if state.outbox.iter().any(|out| state.is_stale(out)) {
            return Err(Error::Pending);
        }
        let request = ids::request(&AwsLc).map_err(|_| Error::Random)?;
        let env = Envelope {
            log: &self.log,
            device: &self.device,
            request: &request,
            cites: state.settled,
        };
        let append = group.write(&p, id, snapshot, env, plaintext)?;
        before_commit(&request)?;
        self.keep(state, snapshot, append, &p, group).map(Some)
    }
    /// The members to `remove`, one after the other: the log shut them out.
    pub fn shut_out(&self) -> Result<Vec<DeviceId>, Error> {
        Ok(self.store.read()?.load(&self.store, &self.log)?.1.shut_out().collect())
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
        let (state, p, mut group) = self.ready(id, snapshot)?;
        let content = prepare(&p, &mut group)?;
        let append = self.sign(id, snapshot, state.settled, Detail::Change, content)?;
        self.keep(state, snapshot, append, &p, group)
    }
    fn sign(
        &self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        cites: Position,
        detail: Detail,
        content: Vec<u8>,
    ) -> Result<Append, Error> {
        let request = ids::request(&AwsLc).map_err(|_| Error::Random)?;
        let env = Envelope { log: &self.log, device: &self.device, request: &request, cites };
        let header = Header { directory: snapshot.point(), detail };
        let author = Author { device: id.device, key: &id.pair.seed };
        Ok(author.sign(&AwsLc, env, &header, content).map_err(group::Error::Frame)?)
    }
    /// Sign the announcement of the oldest line of the directory that revokes a member
    /// and that the log does not have, and keep it until the log shows one. Nothing when
    /// there is none. One waits at a time, and the same one is given again.
    pub fn announce(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
    ) -> Result<Option<RequestId>, Error> {
        let (state, p, group) = self.ready(id, snapshot)?;
        if let Some(out) = state.outbox.iter().find(|out| out.is(Kind::Revocation)) {
            return Ok(Some(out.append.request.clone()));
        }
        let Some(statement) = group.unannounced(id, snapshot)? else { return Ok(None) };
        let detail = Detail::Revocation { statement };
        let append = self.sign(id, snapshot, state.settled, detail, vec![])?;
        self.keep(state, snapshot, append, &p, group).map(Some)
    }
    /// The notes that the log may still show, the oldest first, those given up left
    /// out. A host that lost the answer of `queue` finds here what the store kept.
    pub fn waiting(&self) -> Result<Vec<RequestId>, Error> {
        let outbox = self.store.read()?.outbox.into_iter();
        Ok(outbox.filter(|out| out.is(Kind::Note)).map(|out| out.append.request).collect())
    }
    /// The change that the log may still show. There is one at most.
    pub fn waiting_change(&self) -> Result<Option<RequestId>, Error> {
        let mut outbox = self.store.read()?.outbox.into_iter();
        Ok(outbox.find(|out| out.is(Kind::Change)).map(|out| out.append.request))
    }
    /// Send the oldest request that the relay has not taken. A missing reply or a
    /// refusal leaves it queued. After opening, forgetting or falling behind, settle
    /// through the end announced by the first non-lagging page before sending.
    /// While the group holds a device that the log shut out, or that the directory
    /// revokes, no note leaves: that device could open it.
    pub fn flush_one(
        &mut self,
        snapshot: Snapshot<'_>,
        t: &impl Transport,
    ) -> Result<Option<Appended>, Error> {
        #[cfg(feature = "profiling")]
        let _span = profile::start(profile::Stage::Flush);
        let (mut state, _, group) = self.follow(snapshot)?;
        if state.outbox.iter().all(|out| out.fate != Fate::Waiting) {
            return Ok(None);
        }
        // An entry that is not settled may shut a device out.
        if !self.may_send(&state) {
            return Err(Error::Pending);
        }
        let members = group.check_members(snapshot);
        let next = state
            .outbox
            .iter()
            .position(|out| out.fate == Fate::Waiting && (members.is_ok() || !out.is(Kind::Note)));
        let Some(next) = next else { return Ok(members.map(|()| None)?) };
        let request = state.outbox[next].append.request.clone();
        if state.is_stale(&state.outbox[next]) {
            return Err(Error::Stale(request));
        }
        let out = &state.outbox[next];
        let is_out = match out.append.kind {
            Kind::Welcome => group.may_welcome(snapshot, &self.lets_in(&out.append)?).is_err(),
            // Its welcome would stay here, and leave them all in the group for nothing.
            Kind::Change => {
                let mut to = state.invitations.lets_in(&request).iter();
                to.any(|device| snapshot.revoked(device).is_some())
            }
            _ => false,
        };
        if let Some((_, last)) = self.refused.as_ref().filter(|(refused, _)| *refused == request) {
            return Err(last.error(request));
        }
        if is_out {
            return Err(self.refuse(request, Last::Unwelcome));
        }
        connect(t, &self.device)?;
        if out.is(Kind::Welcome) && !self.is_quiet(&state, t)? {
            return Err(Error::Pending);
        }
        let before = self.answer.take();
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
                        self.store.save(&mut state)?;
                    }
                    code @ (Code::LogClosed | Code::EntryTooLarge) => {
                        let last = Last::Declined(code);
                        if self.is_sure(&request, &last, before.as_ref()) {
                            return Err(self.refuse(request, last));
                        }
                    }
                    _ => (),
                }
                return Err(Error::Refused(refusal));
            }
            answer => answer?,
        };
        let here = Number::from(ack.number);
        if here <= state.settled.number {
            let last = Last::Misplaced(ack.number);
            if !self.is_sure(&request, &last, before.as_ref()) {
                return Err(Error::Protocol);
            }
            if here <= state.outbox[next].append.cites.number {
                // An entry that is not after what it cites counts for nobody.
                return Err(self.refuse(request, last));
            }
            return Err(last.error(request));
        }
        state.seen = state.seen.max(ack.number.into());
        state.outbox[next].fate = Fate::Taken(ack.number);
        self.store.save(&mut state)?;
        Ok(Some(ack))
    }
    /// Whether no entry past those that this device settled can take a member out. A welcome
    /// opens the group to its devices for good, and may have waited here for days.
    fn is_quiet(&self, state: &State, t: &impl Transport) -> Result<bool, Error> {
        let after = state.settled.number.get();
        let page: Page = call(t, &format!("/v0/logs/{}/entries?after={after}", self.log), None)?;
        let is_quiet = |slot: &Slot| match slot {
            Slot::Entry(entry) => !matches!(entry.kind, Kind::Change | Kind::Revocation),
            Slot::Emptied(_) => false,
        };
        let shown = after + page.entries.len() as u64;
        // A server that lags does not know all that the relay told.
        let last = page.last.max(state.seen).get();
        Ok(shown >= last && page.entries.iter().all(is_quiet))
    }
    /// The devices that a welcome of this device names.
    fn lets_in(&self, append: &Append) -> Result<Vec<DeviceId>, Error> {
        let Append { request, kind, cites, payload } = append.clone();
        // Neither its place nor its time is known, and nothing here depends on them.
        let number = EntryNumber::try_from(cites.number.get() + 1).map_err(|_| Error::Protocol)?;
        let (device, time) = (self.device.clone(), Number::default());
        let entry = Entry { number, time, device, request, kind, cites, payload };
        match Frame::read(&self.log, &entry).map(|frame| frame.header.detail) {
            Ok(Detail::Welcome { to, .. }) => Ok(to),
            _ => Err(Error::StorageFormat),
        }
    }
    fn is_sure(
        &mut self,
        request: &RequestId,
        last: &Last,
        before: Option<&(RequestId, Last)>,
    ) -> bool {
        let answer = (request.clone(), last.clone());
        let twice = before == Some(&answer);
        self.answer = Some(answer);
        twice
    }
    /// This request may be withdrawn, once the log has shown that it does not have it.
    fn refuse(&mut self, request: RequestId, last: Last) -> Error {
        self.until = None;
        self.refused = Some((request.clone(), last.clone()));
        last.error(request)
    }
    /// Let go of a note that a change left behind, or of a request that `flush_one` saw
    /// refused for good, misplaced before what it cites, or welcoming a device that is out.
    /// Such a request is let go once the log, read since the refusal, does not have it: a note
    /// would leave twice, and the author of a change that counts would be cut off. The text is
    /// not kept: the caller queues it again if it still matters.
    pub fn withdraw(&mut self, request: &RequestId) -> Result<(), Error> {
        let mut state = self.store.read()?;
        let at = state.find(request)?;
        if !state.is_stale(&state.outbox[at]) {
            if self.refused.as_ref().is_none_or(|(refused, _)| refused != request) {
                return Err(Error::NotRefused);
            }
            self.at_the_end(&state)?;
        }
        if state.outbox[at].is(Kind::Note) {
            return self.abandon(request);
        }
        if state.outbox[at].is(Kind::Change) {
            let (p, mut group) = state.load(&self.store, &self.log)?;
            group.drop_change(&p)?;
            state.capture(&p, &group)?;
            state.invitations.lost(request, None);
        }
        state.outbox.remove(at);
        self.store.save(&mut state)
    }
    /// Never send this note again, whatever the relay said of it. It may be in the
    /// log already. A change is not given up: its author would be cut off. The
    /// announcement of a revocation can be: `announce` signs another one.
    pub fn abandon(&mut self, request: &RequestId) -> Result<(), Error> {
        let mut state = self.store.read()?;
        let at = state.find(request)?;
        if state.outbox[at].is(Kind::Change) {
            return Err(Error::NotRefused);
        }
        if state.outbox[at].is(Kind::Note) {
            state.given_up.push(digest(&state.outbox[at].append)?);
        }
        state.outbox.remove(at);
        self.store.save(&mut state)
    }
    /// Fetch the entries after the last one settled, and keep them. The relay must give
    /// each one twice alike: what differs takes the place of what was held. `More` asks
    /// for another call, once `consume` has nothing left to give.
    pub fn pull(&mut self, t: &impl Transport) -> Result<Progress, Error> {
        #[cfg(feature = "profiling")]
        let _span = profile::start(profile::Stage::Pull);
        let relay = connect(t, &self.device)?;
        let mut state = self.store.read()?;
        state.invitations.entry_bytes = relay.limits.entry_bytes.get();
        let after = state.settled.number;
        let mut cursor = Cursor::new(after);
        cursor.saw(state.seen);
        let page: Page =
            call(t, &format!("/v0/logs/{}/entries?after={}", self.log, after.get()), None)?;
        let mut progress = cursor.page(&page).map_err(Error::BadPage)?;
        let mut whole = true;
        for (i, slot) in page.entries.into_iter().enumerate() {
            match (slot, state.inbox.get_mut(i)) {
                (Slot::Entry(entry), Some(held)) => {
                    held.twice = held.entry == entry;
                    held.entry = entry;
                }
                (Slot::Entry(entry), None) => {
                    state.inbox.push_back(Fetched { entry, twice: false });
                }
                (Slot::Emptied(_), Some(held)) if held.twice => (),
                (Slot::Emptied(n), _) if i == 0 => return Err(Error::Emptied(n)),
                (Slot::Emptied(_), _) => {
                    whole = false;
                    break;
                }
            }
        }
        state.seen = state.seen.max(page.last);
        whole &= state.inbox.iter().all(|held| held.twice);
        if progress == Progress::CaughtUp && !whole {
            progress = Progress::More;
        }
        self.store.save(&mut state)?;
        if progress == Progress::Behind {
            self.before_send = None;
        } else {
            self.until.get_or_insert(state.seen);
            self.before_send.get_or_insert(state.seen);
        }
        Ok(progress)
    }
    /// How far the directory went in what counted in this channel, and in what this device
    /// wrote there. The channel goes by it for good: the owner compares it with the directory
    /// that a call refused.
    pub fn directory(&self) -> Result<Point, Error> {
        Ok(self.store.read()?.load(&self.store, &self.log)?.1.directory())
    }
    /// Forget what the relay announced or showed past the last entry settled, and believe
    /// it again. For the owner to decide, when the relay keeps showing less.
    pub fn forget(&mut self) -> Result<(), Error> {
        self.until = None;
        let mut state = self.store.read()?;
        state.inbox.clear();
        state.seen = state.settled.number;
        for out in &mut state.outbox {
            if matches!(out.fate, Fate::Taken(_)) {
                out.fate = Fate::Waiting;
            }
        }
        self.before_send = None;
        self.store.save(&mut state)
    }
    /// Judge the oldest entry that the relay gave twice, apply it to the group, and give
    /// it to the host. An error of the host leaves everything as it was.
    pub fn consume<T>(
        &mut self,
        ledger: &Ledger,
        handle: impl FnOnce(&Entry, Read) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        #[cfg(feature = "profiling")]
        let _span = profile::start(profile::Stage::Consume);
        self.consume_batch(ledger, 1, Duration::ZERO, |mut batch| {
            let (entry, read) = batch.pop().ok_or(Error::StorageFormat)?;
            handle(&entry, read)
        })
    }

    /// Settle a consecutive, twice-fetched prefix in one local transaction.
    ///
    /// The callback receives the whole nonempty batch once, in log order. Its
    /// error aborts the transaction. Make external writes repeatable by log and
    /// position: the host may have saved them when the client crashes.
    ///
    /// Zero entries means no work. Otherwise always try the first ready entry,
    /// then check the time budget between notes, after loading the group. The
    /// budget does not bound I/O, a single note, or the host's own callback.
    /// Control entries and worthless entries are delivered on their own.
    pub fn consume_batch<T>(
        &mut self,
        ledger: &Ledger,
        limit: usize,
        budget: Duration,
        handle: impl FnOnce(Vec<(Entry, Read)>) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        self.consume_batch_with_status(ledger, limit, budget, handle)
            .map(|result| result.map(|(value, _)| value))
    }

    /// Like [`Self::consume_batch`], with the status of the inbox at commit.
    ///
    /// `Some((value, true))` means the next entry was already fetched twice
    /// alike. Try another batch even after a short one. The count, budget or
    /// a control entry may have ended the batch. Judging the next entry may
    /// still fail or require a newer directory.
    ///
    /// On `Some((value, false))` the inbox is empty or its first entry still
    /// needs confirmation. Skip the final empty call and follow the progress
    /// from [`Self::pull`]. The relay may have more entries. A zero limit or
    /// no confirmed entry at the start gives `None` as in `consume_batch`.
    pub fn consume_batch_with_status<T>(
        &mut self,
        ledger: &Ledger,
        limit: usize,
        budget: Duration,
        handle: impl FnOnce(Vec<(Entry, Read)>) -> Result<T, Error>,
    ) -> Result<Option<(T, bool)>, Error> {
        #[cfg(feature = "profiling")]
        let _span = profile::start(profile::Stage::Batch);
        if limit == 0 {
            return Ok(None);
        }
        let mut limit = limit.min(agora_contract::relay::PAGE_ENTRIES);
        let mut started = None;
        'prepare: loop {
            let mut state = self.store.read()?;
            if !state.inbox.front().is_some_and(|held| held.twice) {
                return Ok(None);
            }
            let (mut p, mut group) = state.load(&self.store, &self.log)?;
            // A missing or divergent directory is a host problem. Check it
            // before touching the outbox or judging any entry of this batch.
            group.check_position(Snapshot::last(ledger)?)?;
            let start = started.get_or_insert_with(Instant::now);
            let mut batch = Vec::new();
            while batch.len() < limit {
                let Some(next) = state.inbox.front() else { break };
                if !next.twice
                    || (!batch.is_empty()
                        && (next.entry.kind != Kind::Note || start.elapsed() >= budget))
                {
                    break;
                }
                let entry = state.inbox.pop_front().ok_or(Error::StorageFormat)?.entry;
                let own = entry.device == self.device;
                let known = own && state.came_back(&entry)?;
                let judged = {
                    #[cfg(feature = "profiling")]
                    let _span = profile::start(profile::Stage::Settle);
                    if own && entry.kind == Kind::Note {
                        let sent = known.then_some(Read::Sent).ok_or(group::Error::NotRemembered);
                        group.check_note(&entry).and(sent)
                    } else {
                        group
                            .settle(&p, ledger, &entry)
                            .map(|text| text.map_or(Read::Control, Read::Note))
                    }
                };
                let read = match judged {
                    Ok(read) => read,
                    Err(_) if !batch.is_empty() => {
                        // A failed attempt can change the ratchet and outbox.
                        // Rebuild just the good prefix from the untouched store.
                        // No callback has run yet. The limit strictly decreases.
                        limit = batch.len();
                        continue 'prepare;
                    }
                    Err(why) => match why.verdict(entry.kind) {
                        Verdict::ReadDirectory => return Err(Error::Group(why)),
                        Verdict::Stop => return Err(Error::Stopped(why)),
                        Verdict::Worthless => {
                            (p, group) = state.load(&self.store, &self.log)?;
                            if own && group.prepared(&entry) {
                                group.drop_change(&p)?;
                                state.invitations.lost(&entry.request, Some(&why));
                            }
                            Read::Worthless(why)
                        }
                    },
                };
                if entry.kind == Kind::Change && read == Read::Control {
                    // A change settles the epoch for all the other changes.
                    state.outbox.retain(|out| !out.is(Kind::Change));
                    state.given_up.clear();
                }
                if entry.kind == Kind::Revocation && read == Read::Control {
                    state.outbox.retain(|out| !out.is(Kind::Revocation));
                }
                state.advance(&entry)?;
                if read == Read::Control {
                    state.invitations.follow(&entry, own, state.settled, ledger, &group);
                }
                let more = matches!(read, Read::Note(_) | Read::Sent);
                batch.push((entry, read));
                if !more {
                    break;
                }
            }
            let more = state.inbox.front().is_some_and(|held| held.twice);
            let value = handle(batch)?;
            state.capture(&p, &group)?;
            self.store.save(&mut state)?;
            return Ok(Some((value, more)));
        }
    }
    /// The oldest entry fetched and not settled. It names the device whose entry stops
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
            state.came_back(&entry)?;
            let (p, mut group) = state.load(&self.store, &self.log)?;
            if group.prepared(&entry) {
                group.drop_change(&p)?;
                state.capture(&p, &group)?;
                state.invitations.lost(&entry.request, None);
            }
        }
        state.advance(&entry)?;
        self.store.save(&mut state)
    }
}
