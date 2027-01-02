//! Experimental, opt-in federation admission for one shared channel.
//! A frozen or incomplete view permits no new application traffic.
#![cfg(unix)]
use agora_client::Store;
use agora_contract::ids::Digest;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

mod event;
mod live;
mod notes;
pub mod request;

pub use event::{Event, Op, Pairing, Right, Role, SignedEvent};
pub use live::{Action, Challenge, Scope, Status};
pub use notes::{Channel, Endpoint, Envelope};

pub const PROFILE: &str = "agora.federation/1-experimental";

#[derive(Debug)]
pub enum Error {
    Store(agora_client::Error),
    Scope,
    Proof,
    Behind,
    Conflict,
    Denied,
    Suspended,
    Group,
    QueueFull,
}

impl From<agora_client::Error> for Error {
    fn from(error: agora_client::Error) -> Self {
        Self::Store(error)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    log: Vec<SignedEvent>,
    gaps: BTreeMap<u64, SignedEvent>,
    conflict: Option<SignedEvent>,
    // Once locally observed, expiry cannot be undone by clock rollback.
    expired: Option<u64>,
    pairing_expired: bool,
    closed: bool,
    groups: Vec<notes::Stored>,
    handshake: Option<notes::Handshake>,
    retirement: Option<notes::Retirement>,
}

impl History {
    fn last(&self) -> Option<&Event> {
        self.log.last().map(|r| &r.event)
    }

    fn extends(prefix: &[SignedEvent], e: &Event) -> bool {
        let last = prefix.last().map(|r| &r.event);
        let epoch = last.map_or(0, |p| p.epoch);
        let cutoff = last.map_or(0, |p| p.cutoff);
        if e.seq != prefix.len() as u64 + 1
            || e.previous != last.map_or(Digest::from([0; 48]), Event::digest)
            || last.is_some_and(|p| p.time > e.time)
            || (e.op != Op::Withdraw && e.cutoff != cutoff)
        {
            return false;
        }
        if e.op == Op::Invite {
            return e.expires > e.time
                && e.epoch == epoch
                && last.is_none_or(|p| {
                    matches!(p.op, Op::Resume | Op::Cancel)
                        || (p.op == Op::Invite && p.expires <= e.time)
                })
                && !prefix.iter().any(|r| r.event.invite == e.invite || r.event.local == e.local);
        }
        let Some(p) = last else { return false };
        if (p.invite != e.invite)
            || p.principal != e.principal
            || p.device != e.device
            || p.membership != e.membership
            || p.expires != e.expires
            || p.right != e.right
            || p.local != e.local
        {
            return false;
        }
        match e.op {
            Op::Accept => p.op == Op::Invite && e.time < e.expires && e.epoch == epoch + 1,
            Op::Cancel => p.op == Op::Invite && e.epoch == epoch,
            Op::Withdraw => p.op == Op::Accept && e.epoch == epoch && e.cutoff >= cutoff,
            Op::Resume => p.op == Op::Withdraw && e.epoch == epoch + 1 && e.time < p.time + 900,
            Op::Invite => false,
        }
    }

    fn replay(&self, pair: &Pairing) -> Result<(), Error> {
        for (i, proof) in self.log.iter().enumerate() {
            proof.verify(pair)?;
            if !Self::extends(&self.log[..i], &proof.event) {
                return Err(Error::Conflict);
            }
        }
        for (&seq, proof) in &self.gaps {
            proof.verify(pair)?;
            if seq != proof.event.seq || seq <= self.log.len() as u64 {
                return Err(Error::Conflict);
            }
        }
        if let Some(proof) = &self.conflict {
            proof.verify(pair)?;
        }
        Ok(())
    }

    fn ready(&self) -> Result<(), Error> {
        if self.conflict.is_some() {
            return Err(Error::Conflict);
        }
        if !self.gaps.is_empty() {
            return Err(Error::Behind);
        }
        Ok(())
    }
}

/// A dedicated encrypted store in a private directory. The caller retains its key.
/// No operation in this module contacts a network, launches an agent or issues a home token.
pub struct Peer {
    pairing: Pairing,
    store: Store<History>,
    history: History,
    uncertain: bool,
}

impl Peer {
    pub fn create(root: &Path, key: [u8; 32], pairing: Pairing) -> Result<Self, Error> {
        pairing.check()?;
        let mut store = Store::lock(root, key, pairing.binding())?;
        if store.exists()? {
            return Err(Error::Store(agora_client::Error::Exists));
        }
        let history = History::default();
        store.commit(&history)?;
        store.check()?;
        Ok(Self { pairing, store, history, uncertain: false })
    }

    pub fn open(root: &Path, key: [u8; 32], pairing: Pairing) -> Result<Self, Error> {
        pairing.check()?;
        let store = Store::lock(root, key, pairing.binding())?;
        let history: History = store.read()?;
        history.replay(&pairing)?;
        Ok(Self { pairing, store, history, uncertain: false })
    }

    fn check(&self) -> Result<(), Error> {
        if self.uncertain {
            return Err(Error::Store(agora_client::Error::Reopen));
        }
        Ok(self.store.check()?)
    }

    fn commit(&mut self) -> Result<(), Error> {
        // An unsuccessful write must never leave a usable speculative view.
        self.uncertain = true;
        self.store.commit(&self.history)?;
        self.store.check()?;
        self.uncertain = false;
        self.history.ready()
    }

    pub fn head(&self) -> Digest {
        self.history.last().map_or(Digest::from([0; 48]), Event::digest)
    }

    pub fn epoch(&self) -> u64 {
        self.history.last().map_or(0, |e| e.epoch)
    }

    /// Historical evidence only. Neither this accessor nor validate permits a read.
    pub fn latest(&self) -> Option<&SignedEvent> {
        self.history.log.last()
    }

    /// Check an unsigned proposal before consenting to it. Only an observed,
    /// signed event advances the prefix. Supply the trusted local clock
    /// independently of the unconfirmed timestamp in the proposed event.
    pub fn propose(&mut self, event: &Event, now: u64) -> Result<(), Error> {
        self.check()?;
        self.history.ready()?;
        event.check_scope(&self.pairing)?;
        if !matches!(event.op, Op::Withdraw | Op::Cancel) {
            self.check_time(now)?;
            if event.time > now
                || (matches!(event.op, Op::Invite | Op::Accept) && event.expires <= now)
            {
                return Err(Error::Denied);
            }
            if self.history.pairing_expired
                || self.history.closed
                || (event.op == Op::Accept && self.history.expired == Some(event.seq - 1))
            {
                return Err(Error::Denied);
            }
        }
        if !History::extends(&self.history.log, event) {
            return Err(Error::Denied);
        }
        Ok(())
    }

    /// Record the local observation of an expired pending or active grant.
    /// No later clock regression, or delayed signature, revives it.
    pub fn check_time(&mut self, now: u64) -> Result<(), Error> {
        self.check()?;
        if now > event::MAX || self.history.last().is_some_and(|e| now < e.time) {
            return Err(Error::Suspended);
        }
        let expired = self
            .history
            .last()
            .filter(|e| matches!(e.op, Op::Invite | Op::Accept) && e.expires <= now)
            .map(|e| e.seq);
        let pairing_expired = now >= self.pairing.expires;
        let closed =
            self.history.last().is_some_and(|e| e.op == Op::Withdraw && now >= e.time + 900);
        if (closed && !self.history.closed)
            || (expired.is_some() && self.history.expired != expired)
            || (pairing_expired && !self.history.pairing_expired)
        {
            self.history.expired = expired.or(self.history.expired);
            self.history.closed |= closed;
            self.history.pairing_expired |= pairing_expired;
            self.history.groups.clear();
            self.history.handshake = None;
            self.commit()?;
        }
        Ok(())
    }

    /// Check that the signed event forms part of the observed prefix. Historical
    /// evidence does not grant access to any current or past application entry.
    pub fn validate(&self, proof: &SignedEvent) -> Result<(), Error> {
        self.check()?;
        proof.verify(&self.pairing)?;
        let index = usize::try_from(proof.event.seq - 1).map_err(|_| Error::Behind)?;
        match self.history.log.get(index) {
            Some(original) if original.event == proof.event => Ok(()),
            Some(_) => Err(Error::Conflict),
            None => Err(Error::Behind),
        }
    }

    /// Store the exact proof before advancing. Preserve signed disagreements
    /// and observed future positions across restarts. A gap suspends access
    /// until all its missing positions have been verified.
    pub fn observe(&mut self, proof: &SignedEvent) -> Result<(), Error> {
        self.check()?;
        proof.verify(&self.pairing)?;
        let history = &mut self.history;
        if history.conflict.is_some() {
            return Err(Error::Conflict);
        }
        let seq = proof.event.seq;
        let old = usize::try_from(seq - 1)
            .ok()
            .and_then(|i| history.log.get(i))
            .or_else(|| history.gaps.get(&seq));
        if let Some(old) = old {
            if old.event == proof.event {
                return history.ready();
            }
            history.conflict = Some(proof.clone());
        } else {
            history.gaps.insert(seq, proof.clone());
            while let Some(next) = history.gaps.remove(&(history.log.len() as u64 + 1)) {
                if !History::extends(&history.log, &next.event) {
                    history.conflict = Some(next);
                    break;
                }
                history.log.push(next);
            }
        }
        // A new signed transition or any signed disagreement retires
        // the old group in the very same encrypted transaction.
        history.groups.clear();
        history.handshake = None;
        self.commit()
    }

    fn active(&self) -> Result<&Event, Error> {
        self.check()?;
        self.history.ready()?;
        self.history
            .last()
            .filter(|e| {
                e.op == Op::Accept
                    && self.history.expired.is_none_or(|seq| seq < e.seq - 1)
                    && !self.history.pairing_expired
                    && !self.history.closed
                    && e.time < self.pairing.expires
            })
            .ok_or(Error::Denied)
    }
}

#[cfg(test)]
mod tests;
