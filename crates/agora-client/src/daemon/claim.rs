//! Acknowledgement is only a hint. Only a settled claim can win.
use super::{Origin, Scheduler};
use crate::{Client, Error, Fate, Read, Transport};
use agora_contract::{
    claims::{Claims, Effect, Holder},
    ids::{AgentId, DeviceId, EntryNumber, LogId, Number, RequestId, Session},
    message::{Content, Identity, Message, Reference},
    relay::{Appended, Chain, Entry, Kind, Position},
};
use agora_core::group::{self, Identity as Device, Snapshot};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(super) struct Attempt {
    log: LogId,
    request: RequestId,
    author: AgentId,
    session: Session,
    target: Reference,
    bytes: String,
    dispatched: bool,
    /// The client's settled prefix immediately before the first send.
    /// Hosts with their own outbox and older attempts have no such proof.
    #[serde(default)]
    sent_from: Option<Position>,
}

/// A position of this device's verified, committed history. Include one row
/// for every slot. Control and rejected entries have no message. For Sent,
/// recover the original message by request only after the client verified it.
pub struct Verified<'a> {
    pub number: EntryNumber,
    pub time: Number,
    pub origin: Origin,
    pub device: &'a DeviceId,
    pub request: &'a RequestId,
    pub message: Option<(&'a Identity, &'a Message)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Interrupt the caller on timeout and keep reconciling.
    Suspended,
    /// The matching claim was ignored, released, expired or superseded.
    Lost,
    /// This session holds its generation now. Check again before effects.
    Confirmed,
}

impl Scheduler {
    /// Queue the exact local claim. Before saving the client's outbox,
    /// bind the assigned request to its session and target on disk.
    pub fn queue_claim(
        &mut self,
        client: &mut Client,
        id: &Device<'_>,
        snapshot: Snapshot<'_>,
        author: &AgentId,
        message: &Message,
    ) -> Result<RequestId, Error> {
        self.inform(client)?;
        let log = client.log.clone();
        let bytes = message.write(&Identity::Agent(author.clone())).map_err(|_| Error::Protocol)?;
        client
            .queue_with(id, snapshot, &bytes, usize::MAX, |request| {
                self.prepare_claim(&log, request, author, message)
            })?
            .ok_or(Error::Pending)
    }

    /// For hosts with their own outbox. Call before making the request
    /// available to a writer. Use queue_claim with the built-in Client.
    pub fn prepare_claim(
        &mut self,
        log: &LogId,
        request: &RequestId,
        author: &AgentId,
        message: &Message,
    ) -> Result<(), Error> {
        let (Content::Claim(claim), Some(session)) = (&message.content, &message.session) else {
            return Err(Error::Protocol);
        };
        if !self.can_work(log)?
            || self.state.attempts.iter().any(|a| {
                a.log == *log
                    && (a.request == *request || (a.session == *session && a.target == claim.of))
            })
        {
            return Err(Error::Pending);
        }
        let bytes = message.write(&Identity::Agent(author.clone())).map_err(|_| Error::Protocol)?;
        self.state.attempts.push(Attempt {
            log: log.clone(),
            request: request.clone(),
            author: author.clone(),
            session: session.clone(),
            target: claim.of.clone(),
            bytes: String::from_utf8(bytes).map_err(|_| Error::Protocol)?,
            dispatched: false,
            sent_from: None,
        });
        self.save()
    }

    /// (Request, original message, may have left). A missing request in
    /// the client outbox proves nothing after dispatch.
    pub fn attempts<'a>(
        &'a self,
        log: &'a LogId,
    ) -> Result<impl Iterator<Item = (&'a RequestId, &'a [u8], bool)>, Error> {
        self.check()?;
        Ok(self
            .state
            .attempts
            .iter()
            .filter(move |a| a.log == *log)
            .map(|a| (&a.request, a.bytes.as_bytes(), a.dispatched)))
    }

    fn attempt(&self, log: &LogId, request: &RequestId) -> Result<usize, Error> {
        self.check()?;
        self.state
            .attempts
            .iter()
            .position(|a| a.log == *log && a.request == *request)
            .ok_or(Error::NotWaiting)
    }

    /// Cancel only an undispatched attempt absent from the client outbox.
    /// This covers both an interrupted queue that never committed and a
    /// queued request withdrawn locally before dispatch. Reopen both stores
    /// after an uncertain write. For dispatched claims use verified readback
    /// or, after an accepted change, [Self::retire_stale_claim].
    pub fn cancel_unqueued(&mut self, client: &Client, request: &RequestId) -> Result<(), Error> {
        if client.device != self.scope.device {
            return Err(Error::WrongDevice);
        }
        let i = self.attempt(&client.log, request)?;
        if self.state.attempts[i].dispatched || client.waiting()?.contains(request) {
            return Err(Error::Pending);
        }
        self.state.attempts.remove(i);
        self.save()
    }

    /// After local authorisation and before the first send. Retries reuse
    /// the client's stored request, after reconciliation and fresh checks.
    pub fn dispatch_claim(&mut self, log: &LogId, request: &RequestId) -> Result<(), Error> {
        self.dispatch_from(log, request, None)
    }

    fn dispatch_from(
        &mut self,
        log: &LogId,
        request: &RequestId,
        from: Option<Position>,
    ) -> Result<(), Error> {
        let i = self.attempt(log, request)?;
        if !self.can_work(log)? || self.state.attempts[i].dispatched {
            return Err(Error::Pending);
        }
        self.state.attempts[i].dispatched = true;
        self.state.attempts[i].sent_from = from;
        self.checked.remove(log);
        self.save()
    }

    /// After rechecking the audience, admission and local limits, dispatch
    /// exactly the prepared request. A retry needs a fresh verified page.
    /// This path never drains an unrelated pending operation.
    pub fn flush_claim(
        &mut self,
        client: &mut Client,
        request: &RequestId,
        snapshot: Snapshot<'_>,
        transport: &impl Transport,
    ) -> Result<Appended, Error> {
        self.inform(client)?;
        let log = &client.log;
        let i = self.attempt(log, request)?;
        let state = client.store.read()?;
        let first = state.outbox.iter().find(|o| o.fate == Fate::Waiting).ok_or(Error::Pending)?;
        if !self.can_work(log)?
            || state.settled.number != self.state.logs[log].settled
            || state.seen != state.settled.number
            || !client.may_send(&state)
            || !first.is(Kind::Note)
            || first.append.request != *request
        {
            return Err(Error::Pending);
        }
        if state.is_stale(first) {
            return Err(Error::Stale(request.clone()));
        }
        // When a member is revoked, flush_one skips notes and may send
        // a later control. Authorisation for a claim never extends to it.
        state.load(&client.store, log)?.1.check_members(snapshot)?;
        if self.state.attempts[i].dispatched {
            self.checked.remove(log);
        } else {
            self.dispatch_from(log, request, Some(state.settled))?;
        }
        let ack = client.flush_one(snapshot, transport)?.ok_or(Error::Pending)?;
        self.observe_append(&client.log, ack.number)?;
        Ok(ack)
    }

    /// Release a dispatched claim only after an accepted change invalidated
    /// its encryption. Supply the committed (entry, verdict) pairs from
    /// Client::consume covering every position since the first flush_claim.
    /// A refusal, withdrawal, skipped position or rejected change is not proof.
    /// Recheck authority before re-encrypting the same logical message.
    pub fn retire_stale_claim<'a>(
        &mut self,
        client: &Client,
        request: &RequestId,
        history: impl IntoIterator<Item = &'a (Entry, Read)>,
    ) -> Result<(), Error> {
        if client.device != self.scope.device {
            return Err(Error::WrongDevice);
        }
        let log = &client.log;
        let i = self.attempt(log, request)?;
        let from = self.state.attempts[i].sent_from.ok_or(Error::Pending)?;
        let state = client.store.read()?;
        if !self.can_work(log)?
            || state.settled.number != self.state.logs[log].settled
            || state.seen != state.settled.number
            || state.outbox.iter().any(|out| out.append.request == *request)
        {
            return Err(Error::Pending);
        }
        let mut chain = Chain::resume(from);
        let mut changed = false;
        for (entry, read) in
            history.into_iter().skip_while(|(e, _)| Number::from(e.number) <= from.number)
        {
            chain.read(entry).map_err(|_| Error::Pending)?;
            if entry.device == self.scope.device
                && entry.request == *request
                && !(changed
                    && entry.kind == Kind::Note
                    && matches!(read, Read::Worthless(group::Error::PastEpoch)))
            {
                return Err(Error::Pending);
            }
            // State::changed also includes refused changes. Only one that
            // counted makes a future valid delivery impossible.
            changed |= entry.kind == Kind::Change && *read == Read::Control;
        }
        if !changed || chain.position() != state.settled {
            return Err(Error::Pending);
        }
        self.state.attempts.remove(i);
        self.save()
    }

    /// Read every settled slot after the verified admission cutoff, keeping
    /// absolute entry numbers. Never use an expired decision across an
    /// observed advance, disconnection or restart.
    pub fn decision(
        &self,
        log: &LogId,
        request: &RequestId,
        prefix: &[Verified<'_>],
        local_allowed: bool,
    ) -> Result<Decision, Error> {
        let attempt = &self.state.attempts[self.attempt(log, request)?];
        if !local_allowed || !attempt.dispatched || !self.can_work(log)? {
            return Ok(Decision::Suspended);
        }
        let history = &self.state.logs[log];
        let cutoff = history.cutoff.get();
        if history.settled.get().checked_sub(cutoff) != Some(prefix.len() as u64) {
            return Ok(Decision::Suspended);
        }
        let by = Identity::Agent(attempt.author.clone());
        let expected =
            Message::read(attempt.bytes.as_bytes(), &by).map_err(|_| Error::StorageFormat)?;
        let mut claims = Claims::default();
        let mut found = None;
        for (index, row) in prefix.iter().enumerate() {
            if row.number.get() != cutoff + index as u64 + 1 {
                return Ok(Decision::Suspended);
            }
            if row.origin == Origin::External
                && row.message.is_some_and(|(author, message)| {
                    *author == attempt.target.author && message.id == attempt.target.id
                })
            {
                return Ok(Decision::Suspended);
            }
            let effect =
                row.message.map(|(author, message)| claims.read(author, row.time, message));
            if row.device == &self.scope.device && row.request == request {
                if row.origin == Origin::External
                    || found.is_some()
                    || row.message != Some((&by, &expected))
                {
                    return Ok(Decision::Suspended);
                }
                found = effect;
            }
        }
        let (Some(effect), Some(last)) = (found, prefix.last()) else {
            return Ok(Decision::Suspended);
        };
        let Content::Claim(claim) = expected.content else { return Err(Error::StorageFormat) };
        let holder = Holder { author: by, session: expected.session };
        if effect == Effect::Claimed
            && claims.holder(&claim.of, last.time) == (Some(&holder), claim.generation)
        {
            Ok(Decision::Confirmed)
        } else {
            Ok(Decision::Lost)
        }
    }

    pub(super) fn target(
        &self,
        log: &LogId,
        request: &RequestId,
    ) -> Result<(Reference, u32), Error> {
        let a = &self.state.attempts[self.attempt(log, request)?];
        let msg = Message::read(a.bytes.as_bytes(), &Identity::Agent(a.author.clone()))
            .map_err(|_| Error::StorageFormat)?;
        let Content::Claim(c) = msg.content else { return Err(Error::StorageFormat) };
        Ok((c.of, c.generation))
    }

    /// Release the session/target after reconciliation and after the worker
    /// no longer needs the decision. A new call may then be a renewal.
    pub fn finish_claim(
        &mut self,
        log: &LogId,
        request: &RequestId,
        prefix: &[Verified<'_>],
    ) -> Result<(), Error> {
        if self.decision(log, request, prefix, true)? == Decision::Suspended {
            return Err(Error::Pending);
        }
        let i = self.attempt(log, request)?;
        self.state.attempts.remove(i);
        self.save()
    }
}
