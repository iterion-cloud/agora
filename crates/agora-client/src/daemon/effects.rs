//! Local guard for an operation performed by another system.
//! The destination must atomically deduplicate the business ID and reject
//! stale fences. Without that contract, reconcile by hand before any retry.
use super::{Decision, Scheduler, Verified};
use crate::{Error, Store};
use agora_contract::{
    Fields,
    ids::{Digest, LogId, RequestId},
    message::Reference,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

/// Rebuild for every checkpoint, for this claim and each delegated ancestor.
pub struct Work<'a> {
    pub log: &'a LogId,
    pub request: &'a RequestId,
    pub prefix: &'a [Verified<'a>],
    pub local_allowed: bool,
}

impl Work<'_> {
    fn check(&self, scheduler: &Scheduler) -> Result<(Reference, u32), Error> {
        if scheduler.decision(self.log, self.request, self.prefix, self.local_allowed)?
            != Decision::Confirmed
        {
            return Err(Error::Pending);
        }
        scheduler.target(self.log, self.request)
    }
}

/// A business ID survives claim renewal, job reassignment and lost answers.
/// The attempt and generation fences may change. The intent never does.
#[derive(Clone, Copy)]
pub struct Delivery<'a> {
    pub id: &'a str,
    pub intent: &'a [u8],
    pub attempt: u64,
    pub generations: &'a [u32],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Receipt {
    /// Committed exactly once for this business ID and intent.
    Applied,
    /// Never committed, and the old attempt cannot commit later.
    /// A missing record from a read replica is not sufficient.
    FencedOut,
    /// Includes a timeout, partition or any unverifiable answer.
    Unknown,
}

/// Host adapter to an authorised destination. The live check covers every
/// peer of every named shared log and the worker's current admission.
pub trait Destination {
    fn live(&mut self, shared: &[LogId]) -> bool;
    fn apply(&mut self, delivery: Delivery<'_>) -> Receipt;
    /// Look up the old attempt by business ID. Never start another effect.
    fn reconcile(&mut self, delivery: Delivery<'_>) -> Receipt;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Status {
    Ready,
    Uncertain,
    Complete,
}

#[derive(Serialize, Deserialize)]
struct Record {
    profile: Digest,
    organisation: String,
    log: LogId,
    shared: bool,
    target: Reference,
    parent: Option<String>,
    intent: Vec<u8>,
    attempt: u64,
    generations: Vec<u32>,
    status: Status,
}

type Records = BTreeMap<String, Record>;

/// Use one durable authority per business namespace across all workers.
/// Keep it when replacing a device. Losing this journal needs an external
/// reconciliation. Never bootstrap an empty store to recover an old one.
pub struct Effects(Store<Records>);

impl Effects {
    fn lock(root: &Path, key: [u8; 32], namespace: Digest) -> Result<Self, Error> {
        let aad = Fields::new("agora.effects/1 AES-256-GCM").bytes(namespace.as_bytes()).done();
        Ok(Self(Store::lock(root, key, aad)?))
    }

    pub fn create(root: &Path, key: [u8; 32], namespace: Digest) -> Result<Self, Error> {
        let mut book = Self::lock(root, key, namespace)?;
        if book.0.exists()? {
            return Err(Error::Exists);
        }
        book.save(&Records::new())?;
        Ok(book)
    }

    pub fn open(root: &Path, key: [u8; 32], namespace: Digest) -> Result<Self, Error> {
        let book = Self::lock(root, key, namespace)?;
        book.0.read()?;
        Ok(book)
    }

    fn save(&mut self, records: &Records) -> Result<(), Error> {
        self.0.commit(records)?;
        self.0.check()
    }

    /// The local owner selects the ID and exact destination and arguments.
    /// A delegated operation keeps its parent's dependency transitively.
    pub fn prepare(
        &mut self,
        scheduler: &Scheduler,
        id: &str,
        intent: &[u8],
        work: &Work<'_>,
        parent: Option<&str>,
    ) -> Result<Status, Error> {
        if id.is_empty()
            || id.len() > 128
            || !id.bytes().all(|c| c.is_ascii_graphic())
            || intent.is_empty()
            || intent.len() > 65536
        {
            return Err(Error::Protocol);
        }
        let mut records = self.0.read()?;
        let (target, _) = work.check(scheduler)?;
        let scope = &scheduler.scope;
        let local = |r: &Record| r.profile == scope.profile && r.organisation == scope.organisation;
        if parent.is_some_and(|p| !records.get(p).is_some_and(local)) {
            return Err(Error::NotWaiting);
        }
        if let Some(record) = records.get(id) {
            if !local(record)
                || record.intent != intent
                || record.target != target
                || record.log != *work.log
                || record.parent.as_deref() != parent
            {
                return Err(Error::Protocol);
            }
            return Ok(record.status);
        }
        records.insert(
            id.to_owned(),
            Record {
                profile: scope.profile,
                organisation: scope.organisation.clone(),
                log: work.log.clone(),
                shared: scheduler.state.logs[work.log].shared,
                target,
                parent: parent.map(str::to_owned),
                intent: intent.to_owned(),
                generations: vec![],
                attempt: 0,
                status: Status::Ready,
            },
        );
        self.save(&records)?;
        Ok(Status::Ready)
    }

    pub fn status(&self, id: &str) -> Result<Status, Error> {
        Ok(self.0.read()?.get(id).ok_or(Error::NotWaiting)?.status)
    }

    /// Verify this task, its parent and all ancestors, in that order.
    /// The host must supply the complete chain, even after a restart.
    fn check(
        records: &Records,
        id: &str,
        scheduler: &Scheduler,
        work: &[Work<'_>],
    ) -> Result<(Vec<u32>, Vec<LogId>), Error> {
        let mut key = Some(id);
        let mut generations = vec![];
        let mut shared = vec![];
        for proof in work {
            let name = key.ok_or(Error::Protocol)?;
            let record = records.get(name).ok_or(Error::NotWaiting)?;
            let (target, generation) = proof.check(scheduler)?;
            let depends = scheduler.state.logs[proof.log].shared;
            if record.profile != scheduler.scope.profile
                || record.organisation != scheduler.scope.organisation
                || record.log != *proof.log
                || record.target != target
                || (record.shared && !depends)
                || record.generations.first().is_some_and(|prior| generation < *prior)
                || (name != id && record.status == Status::Uncertain)
            {
                return Err(Error::Pending);
            }
            if depends && !shared.contains(proof.log) {
                shared.push(proof.log.clone());
            }
            generations.push(generation);
            key = record.parent.as_deref();
        }
        if key.is_some()
            || generations.iter().zip(&records[id].generations).any(|(new, old)| new < old)
        {
            return Err(Error::Pending);
        }
        Ok((generations, shared))
    }

    /// Use at each safe checkpoint. Only Ready permits processing to continue.
    pub fn checkpoint(
        &self,
        scheduler: &Scheduler,
        id: &str,
        work: &[Work<'_>],
    ) -> Result<Status, Error> {
        let records = self.0.read()?;
        Self::check(&records, id, scheduler, work)?;
        Ok(records[id].status)
    }

    /// Uncertain and completed operations cannot be applied again here.
    pub fn apply(
        &mut self,
        scheduler: &mut Scheduler,
        id: &str,
        work: &[Work<'_>],
        destination: &mut impl Destination,
    ) -> Result<Status, Error> {
        self.drive(scheduler, id, work, destination, Status::Ready)
    }

    /// Reconcile the original attempt, even if a new generation took over.
    /// Only a separate, newly authorised apply may retry a fenced refusal.
    pub fn reconcile(
        &mut self,
        scheduler: &mut Scheduler,
        id: &str,
        work: &[Work<'_>],
        destination: &mut impl Destination,
    ) -> Result<Status, Error> {
        self.drive(scheduler, id, work, destination, Status::Uncertain)
    }

    fn drive(
        &mut self,
        scheduler: &mut Scheduler,
        id: &str,
        work: &[Work<'_>],
        destination: &mut impl Destination,
        required: Status,
    ) -> Result<Status, Error> {
        let mut records = self.0.read()?;
        let (generations, shared) = Self::check(&records, id, scheduler, work)?;
        let record = records.get_mut(id).ok_or(Error::NotWaiting)?;
        if record.status != required {
            return Ok(record.status);
        }
        if required == Status::Ready {
            record.attempt = record.attempt.checked_add(1).ok_or(Error::Protocol)?;
            record.generations = generations;
            record.status = Status::Uncertain;
            self.save(&records)?;
        }
        // The network may fail even one instruction after this live check.
        // Only a known pre-dispatch failure permits undoing the reservation.
        let live = destination.live(&shared);
        if !live {
            for log in &shared {
                scheduler.invalidate(log);
            }
        }
        if !live || work.iter().any(|proof| !scheduler.current(proof.log)) {
            if required == Status::Ready {
                records.get_mut(id).ok_or(Error::NotWaiting)?.status = Status::Ready;
                self.save(&records)?;
            }
            return Err(Error::Pending);
        }
        scheduler.check()?;
        let record = records.get_mut(id).ok_or(Error::NotWaiting)?;
        let delivery = Delivery {
            id,
            intent: &record.intent,
            attempt: record.attempt,
            generations: &record.generations,
        };
        let outcome = match required {
            Status::Ready => destination.apply(delivery),
            Status::Uncertain => destination.reconcile(delivery),
            Status::Complete => return Err(Error::Protocol),
        };
        let status = match outcome {
            Receipt::Applied => Status::Complete,
            Receipt::FencedOut => Status::Ready,
            Receipt::Unknown => {
                for proof in work {
                    scheduler.invalidate(proof.log);
                }
                return Ok(Status::Uncertain);
            }
        };
        record.status = status;
        self.save(&records)?;
        Ok(status)
    }
}
