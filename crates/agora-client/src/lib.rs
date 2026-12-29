//! Experimental local client. One encrypted transaction per device and channel.
#![cfg(unix)]
use agora_awslc::AwsLc;
use agora_contract::{
    frame::Envelope,
    ids::{DeviceId, EntryNumber, LogId, Number, RequestId},
    relay::{
        Append, Appended, BadPage, Chain, Code, Cursor, Entry, FORMAT, Kind, Page, Position,
        Progress, Refusal, Relay, Slot, Versions,
    },
};
use agora_core::{
    group::{Group, Identity, SavedGroup, Snapshot},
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
    Reopen,
    Exists,
    Group(agora_core::group::Error),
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
    /// Another request is ahead of this one, or it no longer waits.
    NotOldest,
    Pending,
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<agora_core::group::Error> for Error {
    fn from(e: agora_core::group::Error) -> Self {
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
        let refusal: Refusal = agora_contract::relay::read(&bytes).map_err(|_| Error::Protocol)?;
        if refusal.error_code.status() != status {
            return Err(Error::Protocol);
        }
        return Err(Error::Refused(Box::new(refusal)));
    }
    agora_contract::relay::read(&bytes).map_err(|_| Error::Protocol)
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
    outbox: VecDeque<Append>,
    inbox: VecDeque<Entry>,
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
    /// The oldest request, once the relay has refused it for good. Not stored:
    /// after a restart, sending it again gives the same answer.
    refused: Option<RequestId>,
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
            Ok(store) => Ok(Self { store, device, log, refused: None }),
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
        Ok(Self { store, device, log, refused: None })
    }
    pub fn position(&self) -> Result<Position, Error> {
        Ok(self.store.read()?.read)
    }
    /// Encrypt a note and keep it until the relay takes it. While a note written
    /// before the last change waits, `Pending` keeps newer ones from overtaking it.
    pub fn queue(
        &mut self,
        id: &Identity<'_>,
        snapshot: Snapshot<'_>,
        plaintext: &[u8],
    ) -> Result<RequestId, Error> {
        if id.device != &self.device {
            return Err(Error::WrongDevice);
        }
        let mut state = self.store.read()?;
        let stale = state.outbox.iter().any(|note| note.cites.number < state.changed);
        if stale || !state.inbox.is_empty() || state.read.number < state.seen {
            return Err(Error::Pending);
        }
        let (p, mut group) = state.load(&self.log)?;
        let request = ids::request(&AwsLc).map_err(|_| Error::Random)?;
        let env =
            Envelope { log: &self.log, device: &self.device, request: &request, cites: state.read };
        let append = group.write(&p, id, snapshot, env, plaintext)?;
        state.outbox.push_back(append);
        state.capture(&p, &group)?;
        self.store.commit(&state)?;
        Ok(request)
    }
    /// The requests still in the outbox, the oldest first. A host that lost the
    /// answer of `queue` or of `withdraw` finds here what the store kept.
    pub fn waiting(&self) -> Result<Vec<RequestId>, Error> {
        Ok(self.store.read()?.outbox.into_iter().map(|note| note.request).collect())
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
    /// Send only the oldest request. A missing reply or a refusal leaves it queued.
    /// Nothing leaves while the group holds a revoked device, which could open it.
    pub fn flush_one(&mut self, t: &impl Transport) -> Result<Option<Appended>, Error> {
        // A refusal speaks for the last attempt only.
        self.refused = None;
        let mut state = self.store.read()?;
        let Some(next) = state.outbox.front() else { return Ok(None) };
        state.load(&self.log)?.1.check_members()?;
        self.connect(t)?;
        let body = serde_json::to_vec(next).map_err(|_| Error::StorageFormat)?;
        let path = format!("/v0/logs/{}/entries", self.log);
        let ack: Appended = match call(t, &path, Some(&body)) {
            Err(Error::Refused(refusal)) => {
                let request = next.request.clone();
                let cited = next.cites.number;
                match refusal.error_code {
                    Code::StaleNote => {
                        let change = refusal.last_change.map(Number::from);
                        let change = change.filter(|n| *n > cited).ok_or(Error::Protocol)?;
                        // Read that change before writing anything else.
                        state.seen = state.seen.max(change);
                        self.store.commit(&state)?;
                        self.refused = Some(request);
                    }
                    Code::LogClosed | Code::EntryTooLarge => self.refused = Some(request),
                    _ => (),
                }
                return Err(Error::Refused(refusal));
            }
            answer => answer?,
        };
        if Number::from(ack.number) <= next.cites.number {
            return Err(Error::Protocol);
        }
        state.seen = state.seen.max(ack.number.into());
        state.outbox.pop_front();
        self.store.commit(&state)?;
        Ok(Some(ack))
    }
    /// Give up the oldest request after `flush_one` saw it refused for good. The
    /// note is not kept: the caller queues its text again if it still matters.
    pub fn withdraw(&mut self, request: &RequestId) -> Result<(), Error> {
        if self.refused.as_ref() != Some(request) {
            return Err(Error::NotRefused);
        }
        self.abandon(request)
    }
    /// Give up the oldest request whatever the relay said of it. It may be in the
    /// log already, so the host reads the log to its end first.
    pub fn abandon(&mut self, request: &RequestId) -> Result<(), Error> {
        let mut state = self.store.read()?;
        if state.outbox.front().map(|note| &note.request) != Some(request) {
            return Err(Error::NotOldest);
        }
        state.outbox.pop_front();
        self.store.commit(&state)?;
        self.refused = None;
        Ok(())
    }
    /// Forget what the relay said after the last entry that `consume` settled, and
    /// read it again. The outbox stays.
    pub fn refetch(&mut self) -> Result<(), Error> {
        let mut state = self.store.read()?;
        state.inbox.clear();
        state.read = state.settled;
        state.seen = state.settled.number;
        self.store.commit(&state)
    }
    /// Persist the complete page and cursor together before delivering entries.
    pub fn pull(&mut self, t: &impl Transport) -> Result<Progress, Error> {
        let mut state = self.store.read()?;
        self.connect(t)?;
        let mut cursor = Cursor::new(state.read.number);
        cursor.saw(state.seen);
        let page: Page = call(
            t,
            &format!("/v0/logs/{}/entries?after={}", self.log, cursor.after().get()),
            None,
        )?;
        let progress = cursor.page(&page).map_err(Error::BadPage)?;
        let mut chain = Chain::resume(state.read);
        for slot in page.entries {
            match slot {
                Slot::Emptied(n) => return Err(Error::Emptied(n)),
                Slot::Entry(entry) => {
                    chain.read(&entry).map_err(|_| Error::BadPage(BadPage::Hole))?;
                    state.inbox.push_back(entry);
                }
            }
        }
        state.read = chain.position();
        state.seen = state.seen.max(page.last);
        self.store.commit(&state)?;
        Ok(progress)
    }
    /// A failed application check rolls back both the MLS ratchet and delivery.
    pub fn consume<T>(
        &mut self,
        handle: impl FnOnce(&Provider, &mut Group, &Entry) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        let mut state = self.store.read()?;
        let (p, mut group) = state.load(&self.log)?;
        let Some(entry) = state.inbox.pop_front() else { return Ok(None) };
        let value = handle(&p, &mut group, &entry)?;
        let mut chain = Chain::resume(state.settled);
        state.settled = chain.read(&entry).map_err(|_| Error::StorageFormat)?;
        if entry.kind == Kind::Change {
            state.changed = state.settled.number;
        }
        state.capture(&p, &group)?;
        self.store.commit(&state)?;
        Ok(Some(value))
    }
}
