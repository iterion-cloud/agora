//! Experimental local client. One encrypted transaction per device and channel.
#![cfg(unix)]
use agora_awslc::AwsLc;
use agora_contract::{
    Fields,
    frame::{Detail, Envelope, Frame, Header, Point},
    ids::{DeviceId, EntryNumber, LogId, Number, RequestId},
    relay::{
        Append, Appended, Audience, BadPage, Chain, Code, CreateLog, Cursor, Entry, FORMAT, Kind,
        Log, Logs, Page, Position, Progress, Refusal, Relay, Slot, Versions,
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
use std::{
    collections::{BTreeSet, VecDeque},
    path::Path,
};
use store::Store;
mod arrivals;
mod enter;
mod invite;
mod store;
pub use arrivals::Arrivals;
pub use enter::{Arrival, Look, twice};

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
    /// The directory given does not have the lines that this request cites, since
    /// `change_directory`. It does not leave: the others would stop at it, or wait for
    /// those lines. Read the directory further, or `withdraw` it.
    OtherDirectory(RequestId),
    /// A device that this change or this welcome lets in was revoked, or removed, since. It
    /// leaves for none of them: `withdraw` it. After a welcome, remove those who are still
    /// members. Then invite again the ones that may come in.
    Unwelcome(RequestId),
    Pending,
    /// `take` a key package of this device first.
    NotTaken(DeviceId),
    /// The change or its welcome is larger than the relay takes: invite fewer devices.
    TooLarge,
    /// The host held this one back at the last moment. Nothing was sent.
    Held,
    /// Too many notes were given up in a row: the others could read no more of them. Nothing is
    /// encrypted before the group changes.
    Spent,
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

/// How many notes in a row may be given up in one epoch. A reader opens none that comes after
/// 1,000 missing ones, and nothing tells the sender.
const GAPS: usize = 500;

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

/// The logs that this account can read, the one of the directory left out.
pub fn logs(t: &impl Transport, device: &DeviceId) -> Result<Vec<Log>, Error> {
    connect(t, device)?;
    Ok(call::<Logs>(t, "/v0/logs", None)?.logs)
}

/// Make a log for a new channel, that only this account can read so far. **Write the request down
/// first**: the relay gives the same log for it, however often it is asked.
pub fn make(
    t: &impl Transport,
    device: &DeviceId,
    request: &RequestId,
    audience: Audience,
) -> Result<LogId, Error> {
    connect(t, device)?;
    let new = serde_json::to_vec(&CreateLog { request: request.clone(), audience });
    let made: Log = call(t, "/v0/logs", Some(&new.map_err(|_| Error::StorageFormat)?))?;
    if made.audience == audience { Ok(made.log) } else { Err(Error::Protocol) }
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
    /// How far the directory went when it was signed: it cites that line.
    directory: Point,
    /// Which note of this epoch it is, from 1. 0 for what is older, or no note.
    nth: u32,
    /// The relay put it where this device had already read: the others may read it there.
    misplaced: bool,
    fate: Fate,
}
impl Outgoing {
    fn is(&self, kind: Kind) -> bool {
        self.append.kind == kind
    }
}
/// Why a note was let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dropped {
    /// The host wanted it.
    Recalled,
    /// It could not leave as it was, or the log has it where it counts for nobody. Its text can be
    /// queued again.
    Behind,
    /// The relay will never take it, for its size.
    Refused,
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
    group: SavedGroup,
    storage: Storage,
    /// The last entry that `consume` settled.
    settled: Position,
    seen: Number,
    /// The last change settled. The relay refuses a note that cites less.
    changed: Number,
    /// How far the host had read the directory. It only goes forward.
    directory: Option<Point>,
    outbox: VecDeque<Outgoing>,
    /// The digests of the notes given up since the last change that counts. They are not
    /// sent again, and may still come back.
    given_up: Vec<Vec<u8>>,
    /// How many notes this device encrypted in this epoch.
    written: u32,
    /// Which of them it gave up, after the last one that the log showed.
    gaps: Vec<u32>,
    /// The notes let go, until the host says that it knows.
    dropped: Vec<(RequestId, Dropped)>,
    /// Who wrote after a change that this device does not have, since the last one that it has.
    ahead: BTreeSet<DeviceId>,
    /// The host said that nothing more is to be done here.
    ended: bool,
    /// Who let this device in, itself when it made the group, until the host says that it knows.
    let_in: Option<DeviceId>,
    inbox: VecDeque<Fetched>,
    invitations: Invitations,
}
impl State {
    fn capture(&mut self, p: &Provider, g: &Group) -> Result<(), Error> {
        self.storage = p.save()?;
        self.group = g.save();
        Ok(())
    }
    fn load(&self, log: &LogId) -> Result<(Provider, Group), Error> {
        let p = Provider::restore(self.storage.clone())?;
        let group = Group::restore(&p, log, self.group.clone())?;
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
    fn after(&self, entry: &Entry) -> Result<Position, Error> {
        Chain::resume(self.settled).read(entry).map_err(|_| Error::StorageFormat)
    }
    fn advance(&mut self, entry: &Entry) -> Result<(), Error> {
        self.settled = self.after(entry)?;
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
    /// It cites lines that the directory given does not have.
    OtherDirectory,
    /// It would give the keys of the group to a device that is out.
    Unwelcome,
}
impl Last {
    fn error(&self, request: RequestId) -> Error {
        match self {
            Self::Declined(code) => Error::Declined(request, *code),
            Self::Misplaced(_) => Error::Misplaced(request),
            Self::OtherDirectory => Error::OtherDirectory(request),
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
        // Whoever comes in starts at a change.
        let by = (position.number == Number::default()).then(|| device.clone());
        let store = Self::first(root, key, &device, (&log, position), &provider, &group, by);
        match store {
            Ok(store) => {
                let until = Some(Number::default());
                Ok(Self { store, device, log, answer: None, refused: None, until })
            }
            Err(error) => Err(Box::new(NotCreated { error, provider, group })),
        }
    }
    fn first(
        root: &Path,
        key: [u8; 32],
        device: &DeviceId,
        (log, position): (&LogId, Position),
        p: &Provider,
        group: &Group,
        let_in: Option<DeviceId>,
    ) -> Result<Store<State>, Error> {
        let mut store = Self::lock(root, key, device, log)?;
        if store.exists()? {
            return Err(Error::Exists);
        }
        group.check_device(device)?;
        Group::restore(p, log, group.save())?.check_device(device)?;
        let mut state = State {
            group: group.save(),
            storage: vec![],
            settled: position,
            seen: position.number,
            changed: Number::default(),
            directory: None,
            outbox: VecDeque::new(),
            given_up: vec![],
            written: 0,
            gaps: vec![],
            dropped: vec![],
            ahead: BTreeSet::new(),
            ended: false,
            let_in,
            inbox: VecDeque::new(),
            invitations: Invitations::default(),
        };
        state.capture(p, group)?;
        store.commit(&state)?;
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
        store.read()?.load(&log)?;
        Ok(Self { store, device, log, answer: None, refused: None, until: None })
    }
    /// The last entry that `consume` settled.
    pub fn position(&self) -> Result<Position, Error> {
        Ok(self.store.read()?.settled)
    }
    fn at_the_end(&self, state: &State) -> Result<(), Error> {
        let settled = state.settled.number;
        let read = self.until.is_some_and(|until| until <= settled);
        let fetched = settled.get() + state.inbox.len() as u64;
        if read && state.is_calm() && state.seen.get() <= fetched {
            Ok(())
        } else {
            Err(Error::Pending)
        }
    }
    /// Whether the log is read as far as the relay announced: this device may write.
    pub fn is_at_the_end(&self) -> Result<bool, Error> {
        match self.at_the_end(&self.store.read()?) {
            Err(Error::Pending) => Ok(false),
            read => read.map(|()| true),
        }
    }
    /// After a restart, the host may give less of the directory than it had read, or the
    /// relay may show it another one. How far it went is stored before anything else, even
    /// for a call that then fails: that call may have told who must not read this any more.
    fn follow(&mut self, snapshot: Snapshot<'_>) -> Result<(State, Provider, Group), Error> {
        let mut state = self.store.read()?;
        let (p, group) = state.load(&self.log)?;
        group.check_floor(snapshot)?;
        if let Some(before) = state.directory {
            snapshot.follows(before)?;
        }
        let point = Some(snapshot.point());
        if std::mem::replace(&mut state.directory, point) != point {
            self.store.commit(&state)?;
        }
        group.check_position(snapshot)?;
        Ok((state, p, group))
    }
    /// The log must be read to its end before this device writes.
    fn ready(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
    ) -> Result<(State, Provider, Group), Error> {
        if id.device != &self.device {
            return Err(Error::WrongDevice);
        }
        let read = self.follow(snapshot)?;
        self.at_the_end(&read.0)?;
        Ok(read)
    }
    fn keep(
        &mut self,
        mut state: State,
        snapshot: Snapshot<'_>,
        append: Append,
        p: &Provider,
        group: &Group,
    ) -> Result<RequestId, Error> {
        let request = append.request.clone();
        let directory = snapshot.point();
        let nth = if append.kind == Kind::Note { state.written } else { 0 };
        let (misplaced, fate) = (false, Fate::Waiting);
        state.outbox.push_back(Outgoing { append, directory, nth, misplaced, fate });
        state.capture(p, group)?;
        self.store.commit(&state)?;
        Ok(request)
    }
    /// Encrypt a note and keep it until the log shows it. While a note waits that was written
    /// before the last change, or by another directory, `Pending` keeps newer ones from
    /// overtaking it.
    pub fn queue(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        plaintext: &[u8],
    ) -> Result<RequestId, Error> {
        let (mut state, p, mut group) = self.ready(id, snapshot)?;
        // An older text that cannot leave as it is has to be written again before this one.
        let elsewhere = |out: &Outgoing| snapshot.follows(out.directory).is_err();
        let mut notes = state.outbox.iter().filter(|out| out.is(Kind::Note));
        if notes.any(|out| state.is_stale(out) || elsewhere(out)) {
            return Err(Error::Pending);
        }
        if state.gaps.len() >= GAPS {
            return Err(Error::Spent);
        }
        let request = ids::request(&AwsLc).map_err(|_| Error::Random)?;
        let env = Envelope {
            log: &self.log,
            device: &self.device,
            request: &request,
            cites: state.settled,
        };
        let append = group.write(&p, id, snapshot, env, plaintext)?;
        state.written += 1;
        self.keep(state, snapshot, append, &p, &group)
    }
    /// Look at the group as the last entry settled left it.
    pub fn group<T>(&self, look: impl FnOnce(&Group) -> T) -> Result<T, Error> {
        Ok(look(&self.store.read()?.load(&self.log)?.1))
    }
    /// Who let this device in, for its owner to see: itself when it opened the channel, so when
    /// `create` was given the start of the log. Nobody once the host called
    /// `know_who_let_in`: one that stopped in between learns it here.
    pub fn let_in_by(&self) -> Result<Option<DeviceId>, Error> {
        Ok(self.store.read()?.let_in)
    }
    pub fn know_who_let_in(&mut self) -> Result<(), Error> {
        let mut state = self.store.read()?;
        state.let_in = None;
        self.store.commit(&state)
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
        let (state, p, mut group) = self.ready(id, snapshot)?;
        let content = prepare(&p, &mut group)?;
        let append = self.sign(id, snapshot, state.settled, Detail::Change, content)?;
        self.keep(state, snapshot, append, &p, &group)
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
        self.keep(state, snapshot, append, &p, &group).map(Some)
    }
    /// The notes that the log may still show, the oldest first, those given up left
    /// out. A host that lost the answer of `queue` finds here what the store kept.
    pub fn waiting(&self) -> Result<Vec<RequestId>, Error> {
        let outbox = self.store.read()?.outbox.into_iter();
        Ok(outbox.filter(|out| out.is(Kind::Note)).map(|out| out.append.request).collect())
    }
    /// The notes that this device let go, by `withdraw` or `abandon`, or because the log has
    /// them where they count for nobody. The oldest first, each until `know_dropped`: a host
    /// that stopped in between learns it here.
    pub fn dropped(&self) -> Result<Vec<(RequestId, Dropped)>, Error> {
        Ok(self.store.read()?.dropped)
    }
    /// The host has written down that this note was let go.
    pub fn know_dropped(&mut self, request: &RequestId) -> Result<(), Error> {
        let mut state = self.store.read()?;
        state.dropped.retain(|(one, _)| one != request);
        self.store.commit(&state)
    }
    /// Who wrote after a change that this device does not have. When they are several, it may be
    /// cut off: tell the owner. A change that counts here empties it.
    pub fn ahead(&self) -> Result<BTreeSet<DeviceId>, Error> {
        Ok(self.store.read()?.ahead)
    }
    /// Whether the relay said of this request that it is where this device had already read. When
    /// it is a change that can no longer leave as it is, its author has to come back as a new
    /// device.
    pub fn is_misplaced(&self, request: &RequestId) -> Result<bool, Error> {
        let state = self.store.read()?;
        Ok(state.find(request).is_ok_and(|at| state.outbox[at].misplaced))
    }
    /// Write down that this channel is over for the host, for good.
    pub fn end(&mut self) -> Result<(), Error> {
        let mut state = self.store.read()?;
        state.ended = true;
        self.store.commit(&state)
    }
    pub fn has_ended(&self) -> Result<bool, Error> {
        Ok(self.store.read()?.ended)
    }
    /// The change that the log may still show. There is one at most.
    pub fn waiting_change(&self) -> Result<Option<RequestId>, Error> {
        let mut outbox = self.store.read()?.outbox.into_iter();
        Ok(outbox.find(|out| out.is(Kind::Change)).map(|out| out.append.request))
    }
    /// Send the oldest request that the relay has not taken. A missing reply or a
    /// refusal leaves it queued. While the group holds a device that the log shut out, or
    /// that the directory revokes, no note leaves: that device could open it.
    pub fn flush_one(
        &mut self,
        snapshot: Snapshot<'_>,
        t: &impl Transport,
    ) -> Result<Option<Appended>, Error> {
        self.flush(snapshot, t, |_| true, |_| Ok(true))
    }
    /// The same for the requests of some kinds. The host has the last word on each, once nothing
    /// is left to ask the relay before it leaves. On a no, the answer is `Held`.
    pub fn flush(
        &mut self,
        snapshot: Snapshot<'_>,
        t: &impl Transport,
        of: impl Fn(Kind) -> bool,
        may_leave: impl FnOnce(&RequestId) -> Result<bool, Error>,
    ) -> Result<Option<Appended>, Error> {
        let (mut state, _, group) = self.follow(snapshot)?;
        let leaves = |out: &Outgoing| out.fate == Fate::Waiting && of(out.append.kind);
        if !state.outbox.iter().any(&leaves) {
            return Ok(None);
        }
        // An entry that is not settled may shut a device out.
        if !state.is_calm() {
            return Err(Error::Pending);
        }
        let members = group.check_members(snapshot);
        let next = state
            .outbox
            .iter()
            .position(|out| leaves(out) && (members.is_ok() || !out.is(Kind::Note)));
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
        let why = if snapshot.follows(out.directory).is_err() {
            Some(Last::OtherDirectory)
        } else if is_out {
            Some(Last::Unwelcome)
        } else {
            None
        };
        match (self.refused.as_ref().filter(|(refused, _)| *refused == request), why) {
            // The directory was read further since.
            (Some((_, Last::OtherDirectory)), None) => self.refused = None,
            (Some((_, last)), _) => return Err(last.error(request)),
            (None, Some(last)) => return Err(self.refuse(request, last)),
            (None, None) => (),
        }
        connect(t, &self.device)?;
        if out.is(Kind::Welcome) && !self.is_quiet(&state, t)? {
            return Err(Error::Pending);
        }
        if !may_leave(&request)? {
            return Err(Error::Held);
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
                        self.store.commit(&state)?;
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
            state.outbox[next].misplaced = true;
            self.store.commit(&state)?;
            return Err(last.error(request));
        }
        state.seen = state.seen.max(ack.number.into());
        state.outbox[next].fate = Fate::Taken(ack.number);
        self.store.commit(&state)?;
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
    /// The relay said twice that it will never take this request, and the host found out that it
    /// is not so. It leaves again as it is: written again, it would be one more gap for the
    /// readers.
    pub fn retry(&mut self, request: &RequestId) {
        if self.refused.as_ref().is_some_and(|(refused, _)| refused == request) {
            (self.refused, self.answer) = (None, None);
        }
    }
    /// Let go of a note that a change left behind, or of a request that `flush_one` saw
    /// refused for good, misplaced before what it cites, signed for another directory, or
    /// welcoming a device that is out. Such a request is let go once the log, read since the
    /// refusal, does not have it: a note would leave twice, and the author of a change that
    /// counts would be cut off. The text is not kept: the caller queues it again if it still
    /// matters.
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
            let too_large = Last::Declined(Code::EntryTooLarge);
            let refused = self.refused.as_ref().is_some_and(|(one, last)| {
                one == request && *last == too_large && !state.is_stale(&state.outbox[at])
            });
            return self.abandon(request, if refused { Dropped::Refused } else { Dropped::Behind });
        }
        if state.outbox[at].is(Kind::Change) {
            let (p, mut group) = state.load(&self.log)?;
            group.drop_change(&p)?;
            state.capture(&p, &group)?;
            state.invitations.lost(request, None);
        }
        self.let_go(&mut state, at)?;
        self.store.commit(&state)
    }
    fn let_go(&self, state: &mut State, at: usize) -> Result<(), Error> {
        if state.outbox[at].is(Kind::Welcome) {
            let mut devices = self.lets_in(&state.outbox[at].append)?;
            // One that left since may be in again by another change, that has its own welcome.
            devices.retain(|device| state.invitations.owes(device));
            state.invitations.unwelcome(devices);
        }
        state.outbox.remove(at);
        Ok(())
    }
    /// Never send this note again, whatever the relay said of it. It may be in the
    /// log already. A change is not given up: its author would be cut off. The
    /// announcement of a revocation can be: `announce` signs another one. `dropped` gives `why`
    /// again.
    pub fn abandon(&mut self, request: &RequestId, why: Dropped) -> Result<(), Error> {
        let mut state = self.store.read()?;
        let at = state.find(request)?;
        if state.outbox[at].is(Kind::Change) {
            return Err(Error::NotRefused);
        }
        if state.outbox[at].is(Kind::Note) {
            state.given_up.push(digest(&state.outbox[at].append)?);
            state.dropped.push((request.clone(), why));
            let nth = state.outbox[at].nth;
            state.gaps.extend((nth > 0).then_some(nth));
        }
        self.let_go(&mut state, at)?;
        self.store.commit(&state)
    }
    /// Fetch the entries after the last one settled, and keep them. The relay must give
    /// each one twice alike: what differs takes the place of what was held. `More` asks
    /// for another call, once `consume` has nothing left to give.
    pub fn pull(&mut self, t: &impl Transport) -> Result<Progress, Error> {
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
        self.store.commit(&state)?;
        if progress != Progress::Behind {
            self.until.get_or_insert(state.seen);
        }
        Ok(progress)
    }
    /// How far the directory went, in the calls of this device or in what counted: the last
    /// change, and the revocations. The one given must go on from there.
    pub fn directory(&self) -> Result<Point, Error> {
        let state = self.store.read()?;
        let counted = state.load(&self.log)?.1.directory();
        Ok(state.directory.filter(|given| given.number >= counted.number).unwrap_or(counted))
    }
    /// Go by this directory, in place of the one remembered. For the owner to decide, when the
    /// relay keeps showing less of it, or another one: a revocation that cites the lines that go
    /// does not count any more, and whoever was revoked there can read again.
    pub fn change_directory(&mut self, snapshot: Snapshot<'_>) -> Result<(), Error> {
        let mut state = self.store.read()?;
        let (p, mut group) = state.load(&self.log)?;
        group.change_directory(snapshot)?;
        state.directory = Some(snapshot.point());
        state.capture(&p, &group)?;
        self.store.commit(&state)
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
        self.store.commit(&state)
    }
    /// Judge the oldest entry that the relay gave twice, apply it to the group, and give
    /// it to the host. An error of the host leaves everything as it was.
    pub fn consume<T>(
        &mut self,
        ledger: &Ledger,
        handle: impl FnOnce(&Entry, Read) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        self.consume_in(ledger, |_, _, entry, read| handle(entry, read))
    }
    /// The same, with the group as this entry leaves it, and the log up to it.
    pub fn consume_in<T>(
        &mut self,
        ledger: &Ledger,
        handle: impl FnOnce(&Group, Position, &Entry, Read) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        let mut state = self.store.read()?;
        let ready = state.inbox.pop_front().filter(|held| held.twice);
        let Some(Fetched { entry, .. }) = ready else { return Ok(None) };
        let (mut p, mut group) = state.load(&self.log)?;
        let own = entry.device == self.device;
        let before = state.outbox.len();
        let nth = state.find(&entry.request).ok().map(|at| state.outbox[at].nth);
        let known = own && state.came_back(&entry)?;
        let waited = state.outbox.len() < before;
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
                Verdict::Stop => return Err(Error::Stopped(why)),
                Verdict::Worthless => {
                    // The refusal may have moved the ratchet.
                    (p, group) = state.load(&self.log)?;
                    if own && group.prepared(&entry) {
                        group.drop_change(&p)?;
                        state.invitations.lost(&entry.request, Some(&why));
                    }
                    if waited && entry.kind == Kind::Note {
                        // Nobody reads it there.
                        state.dropped.push((entry.request.clone(), Dropped::Behind));
                    }
                    Read::Worthless(why)
                }
            },
        };
        if entry.kind == Kind::Change && read == Read::Control {
            // It settles the epoch for every other change. A note given up counts for
            // nobody from here on, wherever it comes back.
            state.outbox.retain(|out| !out.is(Kind::Change));
            state.given_up.clear();
            state.ahead.clear();
            // The next epoch counts from its start.
            (state.written, state.gaps) = (0, vec![]);
            state.outbox.iter_mut().for_each(|out| out.nth = 0);
        }
        if read == Read::Worthless(group::Error::LaterEpoch) {
            state.ahead.insert(entry.device.clone());
        }
        if read == Read::Sent
            && let Some(nth) = nth
        {
            // The readers open the next ones from there.
            state.gaps.retain(|gap| *gap > nth);
        }
        if entry.kind == Kind::Revocation && read == Read::Control {
            // `announce` finds again what this one did not say.
            state.outbox.retain(|out| !out.is(Kind::Revocation));
        }
        let counts = read == Read::Control;
        let here = state.after(&entry)?;
        let value = handle(&group, here, &entry, read)?;
        state.advance(&entry)?;
        if counts {
            state.invitations.follow(&entry, own, state.settled, ledger, &group);
        }
        state.capture(&p, &group)?;
        self.store.commit(&state)?;
        Ok(Some(value))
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
        self.skip_in(number, |_, _| Ok(()))
    }
    /// The same, with a word of the host before it is stored. An entry that cannot be passed
    /// gives none.
    pub fn skip_in(
        &mut self,
        number: EntryNumber,
        handle: impl FnOnce(&Entry, Position) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut state = self.store.read()?;
        let head = state.inbox.pop_front();
        let head = head.filter(|held| held.twice && held.entry.number == number);
        let entry = head.ok_or(Error::NotWaiting)?.entry;
        if entry.device == self.device {
            state.came_back(&entry)?;
            let (p, mut group) = state.load(&self.log)?;
            if group.prepared(&entry) {
                group.drop_change(&p)?;
                state.capture(&p, &group)?;
                state.invitations.lost(&entry.request, None);
            }
        }
        handle(&entry, state.after(&entry)?)?;
        state.advance(&entry)?;
        self.store.commit(&state)
    }
}
