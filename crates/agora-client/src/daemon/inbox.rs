//! Local projection across the two commits of Client::consume.
use super::Scope;
use crate::{Client, Error, Read, Store};
use agora_contract::{
    ids::LogId,
    relay::{Chain, Entry, Position},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::Path;

#[derive(Serialize, Deserialize)]
struct Record<S> {
    settled: Position,
    pending: Option<(Position, Input)>,
    view: S,
}

#[derive(PartialEq, Serialize, Deserialize)]
enum Input {
    Note(Vec<u8>),
    Sent,
    Control,
    Worthless,
}

impl From<&Read> for Input {
    fn from(read: &Read) -> Self {
        match read {
            Read::Note(text) => Self::Note(text.clone()),
            Read::Sent => Self::Sent,
            Read::Control => Self::Control,
            Read::Worthless(_) => Self::Worthless,
        }
    }
}

/// Keep a bounded projection (inbox, claim state and watch cursor) per
/// channel. Never expose a staged projection before client settlement.
pub struct Inbox<S> {
    store: Store<Record<S>>,
    pub(super) scope: Scope,
    log: LogId,
}

impl<S: Serialize + DeserializeOwned> Inbox<S> {
    /// Start with the host's verified projection of this exact position.
    pub fn create(
        root: &Path,
        key: [u8; 32],
        scope: &Scope,
        client: &Client,
        view: S,
    ) -> Result<Self, Error> {
        let mut inbox = Self::lock(root, key, scope, client)?;
        if inbox.store.exists()? {
            return Err(Error::Exists);
        }
        inbox.save(&Record { settled: client.position()?, pending: None, view })?;
        Ok(inbox)
    }

    /// Recover a commit that beat its promotion. If the callback alone ran,
    /// read stays blocked until consume sees the exact input again.
    pub fn open(root: &Path, key: [u8; 32], scope: &Scope, client: &Client) -> Result<Self, Error> {
        let mut inbox = Self::lock(root, key, scope, client)?;
        inbox.reconcile(client)?;
        Ok(inbox)
    }

    fn lock(root: &Path, key: [u8; 32], scope: &Scope, client: &Client) -> Result<Self, Error> {
        if scope.device != client.device {
            return Err(Error::WrongDevice);
        }
        Ok(Self {
            store: scope.lock(root, key, Some(&client.log))?,
            scope: scope.clone(),
            log: client.log.clone(),
        })
    }

    fn save(&mut self, record: &Record<S>) -> Result<(), Error> {
        self.store.commit(record)?;
        self.store.check()
    }

    fn reconcile(&mut self, client: &Client) -> Result<Record<S>, Error> {
        if self.scope.device != client.device || self.log != client.log {
            return Err(Error::WrongDevice);
        }
        let position = client.position()?;
        let mut record = self.store.read()?;
        if record.settled == position {
            return Ok(record);
        }
        if record.pending.as_ref().is_none_or(|(next, _)| *next != position) {
            return Err(Error::Protocol);
        }
        record.settled = position;
        record.pending = None;
        self.save(&record)?;
        Ok(record)
    }

    /// Use after consume and before giving a message or event to anyone.
    pub fn read(&mut self, client: &Client) -> Result<S, Error> {
        let record = self.reconcile(client)?;
        if record.pending.is_some() {
            return Err(Error::Pending);
        }
        Ok(record.view)
    }

    /// Call inside Client::consume only. The projection must be local and
    /// deterministic. Do not send, notify or execute from this callback.
    /// Always call read before advancing the client to a following entry.
    pub fn stage(
        &mut self,
        entry: &Entry,
        read: &Read,
        project: impl FnOnce(&mut S) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut record = self.store.read()?;
        let after = Chain::resume(record.settled).read(entry).map_err(|_| Error::Protocol)?;
        let input = (after, Input::from(read));
        if let Some(prior) = record.pending {
            return if prior == input { Ok(()) } else { Err(Error::Protocol) };
        }
        project(&mut record.view)?;
        record.pending = Some(input);
        self.save(&record)
    }
}
