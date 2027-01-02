//! Single-device scheduling and local execution gates for a host daemon.
//! Keep one instance for all sessions. The host supplies verified admissions,
//! settled pages, home decisions and local eligibility (see docs/daemon.md).
use crate::{Client, Error, Store};
use agora_contract::{
    Fields,
    ids::{DeviceId, Digest, EntryNumber, LogId, Number},
    relay::{Progress, Ready, WAIT_LOGS, Wait},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

mod claim;
pub mod effects;
mod inbox;
pub use claim::{Decision, Verified};
pub use inbox::Inbox;

/// Verified local binding, never derived from display names. Use a fresh
/// admission for a restored device. The directory and home have priority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub profile: Digest,
    pub organisation: String,
    pub device: DeviceId,
    pub admission: Digest,
    pub directory: LogId,
    pub home: LogId,
}

impl Scope {
    fn lock<T: Serialize + serde::de::DeserializeOwned>(
        &self,
        root: &Path,
        key: [u8; 32],
        channel: Option<&LogId>,
    ) -> Result<Store<T>, Error> {
        if self.directory == self.home || self.organisation.is_empty() {
            return Err(Error::Protocol);
        }
        let aad = Fields::new("agora.scheduler/1 AES-256-GCM")
            .bytes(self.profile.as_bytes())
            .bytes(self.organisation.as_bytes())
            .bytes(self.device.as_str().as_bytes())
            .bytes(self.admission.as_bytes())
            .bytes(self.directory.as_str().as_bytes())
            .bytes(self.home.as_str().as_bytes())
            .bytes(channel.map_or("", |id| id.as_str()).as_bytes())
            .done();
        Store::lock(root, key, aad)
    }
}

/// External inputs stay informational. A local policy may additionally
/// budget notifications for them. The sender cannot choose the origin.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Origin {
    Local,
    External,
}

#[derive(Serialize, Deserialize)]
struct Log {
    origin: Origin,
    shared: bool,
    #[serde(default)]
    cutoff: Number,
    settled: Number,
    seen: Number,
    unavailable: bool,
    behind: bool,
    notified: Number,
}

impl Log {
    fn new(origin: Origin) -> Self {
        Self {
            origin,
            shared: false,
            cutoff: 0.into(),
            seen: 0.into(),
            settled: 0.into(),
            unavailable: false,
            behind: false,
            notified: 0.into(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    logs: BTreeMap<LogId, Log>,
    waited: Option<LogId>,
    polled: Option<LogId>,
    enabled: bool,
    wakes: VecDeque<(Number, Origin)>,
    clock: Number,
    attempts: Vec<claim::Attempt>,
}

/// At most this many launches in a rolling hour across all sessions.
/// External launches count against both limits. Zero disables a budget.
#[derive(Clone, Copy, Debug, Default)]
pub struct Budget {
    pub per_hour: u32,
    pub external_per_hour: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wake {
    /// Persisted before returning. Start at most one model for this event.
    Reserved,
    /// Held for the inbox, including when a budget is exhausted.
    Inbox,
    /// This event or a later one was already considered.
    Seen,
    /// No decision yet. Recheck the controls and a fresh page first.
    Suspended,
}

/// A single outstanding wait. A late reply cannot stand in for a new
/// wait after a disconnect or a switch of profile.
pub struct Ticket {
    id: Arc<()>,
    request: Wait,
}

impl Ticket {
    pub fn request(&self) -> &Wait {
        &self.request
    }
}

/// The daemon owns the only writer. Pass the ticket to a separate network
/// thread and keep polling pages on the device worker while the wait blocks.
pub struct Scheduler {
    scope: Scope,
    store: Store<State>,
    state: State,
    waiting: Option<Arc<()>>,
    checked: BTreeMap<LogId, Instant>,
    delayed: BTreeMap<LogId, (Instant, Duration)>,
    peers: BTreeMap<LogId, Instant>,
    revalidate: BTreeMap<LogId, Instant>,
    uncertain: bool,
}

impl Scheduler {
    pub fn create(root: &Path, key: [u8; 32], scope: Scope) -> Result<Self, Error> {
        let mut store = scope.lock(root, key, None)?;
        if store.exists()? {
            return Err(Error::Exists);
        }
        let mut state = State::default();
        for log in [&scope.directory, &scope.home] {
            state.logs.insert(log.clone(), Log::new(Origin::Local));
        }
        store.commit(&state)?;
        store.check()?;
        Ok(Self::from_state(scope, store, state))
    }

    pub fn open(root: &Path, key: [u8; 32], scope: Scope) -> Result<Self, Error> {
        let store = scope.lock(root, key, None)?;
        let state = store.read()?;
        Ok(Self::from_state(scope, store, state))
    }

    fn from_state(scope: Scope, store: Store<State>, state: State) -> Self {
        Self {
            scope,
            store,
            state,
            waiting: None,
            checked: BTreeMap::new(),
            delayed: BTreeMap::new(),
            peers: BTreeMap::new(),
            revalidate: BTreeMap::new(),
            uncertain: false,
        }
    }

    fn check(&self) -> Result<(), Error> {
        if self.uncertain {
            return Err(Error::Reopen);
        }
        self.store.check()
    }

    // Stop on any error, including one after rename. Never base another
    // decision on a cache whose correspondence to durable state is unknown.
    fn save(&mut self) -> Result<(), Error> {
        self.check()?;
        self.uncertain = true;
        self.store.commit(&self.state)?;
        self.store.check()?;
        self.uncertain = false;
        Ok(())
    }

    /// Enrol previously unseen logs of this device in one transaction.
    /// Discovery cannot restore an exclusion or turn external input local.
    pub fn watch(&mut self, logs: impl IntoIterator<Item = (LogId, Origin)>) -> Result<(), Error> {
        self.check()?;
        let mut add = BTreeMap::new();
        for (id, origin) in logs {
            if let Some(log) = self.state.logs.get(&id) {
                if log.origin != origin {
                    return Err(Error::Protocol);
                }
            } else if add.insert(id, origin).is_some_and(|prior| prior != origin) {
                return Err(Error::Protocol);
            }
        }
        if add.is_empty() {
            return Ok(());
        }
        self.state.logs.extend(add.into_iter().map(|(id, origin)| (id, Log::new(origin))));
        self.save()
    }

    /// Enrol an authorised shared task channel. Its external authors are
    /// still informational. Ordinary discovery cannot remove this guard.
    pub fn watch_shared(&mut self, id: &LogId) -> Result<(), Error> {
        self.watch_shared_after(id, 0.into())
    }

    /// Enrol from a verified admission. The cutoff is the last position
    /// preceding membership, never a hint from a wait or a remote page.
    /// A different admission requires a fresh scope and store.
    pub fn watch_shared_after(&mut self, id: &LogId, cutoff: Number) -> Result<(), Error> {
        self.check()?;
        if self.control(id) {
            return Err(Error::Protocol);
        }
        if let Some(log) = self.state.logs.get_mut(id) {
            if log.origin != Origin::Local || log.cutoff != cutoff {
                return Err(Error::Protocol);
            }
            if log.shared {
                return Ok(());
            }
            // Reject late replies from the former route.
            self.waiting = None;
            log.shared = true;
        } else {
            let mut log = Log::new(Origin::Local);
            log.shared = true;
            log.cutoff = cutoff;
            log.settled = cutoff;
            log.seen = cutoff;
            log.notified = cutoff;
            self.state.logs.insert(id.clone(), log);
        }
        self.invalidate(id);
        self.save()
    }

    /// Route each selected page before sending. Shared IDs never go in
    /// a v0 wait. The host supplies the independent native transport.
    pub fn is_shared(&self, id: &LogId) -> Result<bool, Error> {
        self.check()?;
        Ok(self.state.logs.get(id).ok_or(Error::Protocol)?.shared)
    }

    /// Save a native wait hint in its verified scope before fetching a page.
    pub fn observe_shared_head(&mut self, id: &LogId, last: Number) -> Result<(), Error> {
        if !self.is_shared(id)? {
            return Err(Error::Protocol);
        }
        self.announced(id, last)?;
        self.save()
    }

    /// The host verifies every required peer, admission and membership.
    /// Loss of a peer leaves independent channels alone. Restoration needs
    /// new local control pages and a fresh shared history as well.
    pub fn observe_peer(&mut self, id: &LogId, live: bool) -> Result<(), Error> {
        self.check()?;
        if !self.state.logs.get(id).is_some_and(|log| log.shared) {
            return Err(Error::Protocol);
        }
        if live {
            self.peers.insert(id.clone(), Instant::now());
        } else {
            self.invalidate(id);
        }
        Ok(())
    }

    fn invalidate(&mut self, id: &LogId) {
        self.checked.remove(id);
        self.peers.remove(id);
        self.revalidate.insert(id.clone(), Instant::now());
    }

    fn control(&self, log: &LogId) -> bool {
        log == &self.scope.directory || log == &self.scope.home
    }

    fn select(&mut self, wait: bool, width: usize) -> Result<Vec<LogId>, Error> {
        self.check()?;
        let now = Instant::now();
        let cursor = if wait { &self.state.waited } else { &self.state.polled };
        let available = |id: &LogId| {
            let log = &self.state.logs[id];
            !log.unavailable
                && if wait {
                    !log.behind && !log.shared
                } else {
                    self.delayed.get(id).is_none_or(|(due, _)| now >= *due)
                }
        };
        let mut selected: Vec<_> = [&self.scope.directory, &self.scope.home]
            .into_iter()
            .filter(|id| available(id))
            .cloned()
            .collect();
        let controls = selected.len();
        let (first, rest) = if let Some(at) = cursor {
            use std::ops::Bound::{Excluded, Unbounded};
            (self.state.logs.range((Excluded(at), Unbounded)), self.state.logs.range(..=at))
        } else {
            (self.state.logs.range(..), self.state.logs.range(..))
        };
        let count = if wait { width - controls } else { width };
        selected.extend(
            first
                .chain(rest.take(if cursor.is_some() { usize::MAX } else { 0 }))
                .filter(|(id, _)| !self.control(id) && available(id))
                .take(count)
                .map(|(id, _)| id.clone()),
        );
        if selected.len() > controls && selected.last() != cursor.as_ref() {
            let last = selected.last().cloned();
            if wait {
                self.state.waited = last;
            } else {
                self.state.polled = last;
            }
            self.save()?;
        }
        Ok(selected)
    }

    /// At most one ticket. The overflow cursor is deliberately independent.
    pub fn next_wait(&mut self) -> Result<Option<Ticket>, Error> {
        self.check()?;
        if self.waiting.is_some() {
            return Err(Error::Pending);
        }
        let logs = self.select(true, WAIT_LOGS)?;
        if logs.is_empty() {
            return Ok(None);
        }
        let after = logs.into_iter().map(|id| (id.clone(), self.state.logs[&id].seen)).collect();
        let id = Arc::new(());
        self.waiting = Some(id.clone());
        Ok(Some(Ticket { id, request: Wait { after } }))
    }

    /// On a failed wait or disconnection. Never infer freshness from silence.
    pub fn disconnect(&mut self) {
        self.waiting = None;
        self.checked.clear();
        self.peers.clear();
    }

    /// Persist the complete wait result before any action. A missing log
    /// stays excluded until an explicit, independently authorised readmission.
    pub fn observe_wait(&mut self, ticket: Ticket, ready: &Ready) -> Result<(), Error> {
        self.check()?;
        if !self.waiting.as_ref().is_some_and(|id| Arc::ptr_eq(id, &ticket.id)) {
            return Err(Error::Protocol);
        }
        self.waiting = None;
        let asked = ticket.request.after;
        let mut distinct = BTreeSet::new();
        if ready.logs.iter().any(|(id, n)| asked.get(id).is_none_or(|after| n == after))
            || ready.unavailable.iter().any(|id| {
                !asked.contains_key(id) || ready.logs.contains_key(id) || !distinct.insert(id)
            })
        {
            self.disconnect();
            return Err(Error::Protocol);
        }
        if ready.logs.is_empty() && ready.unavailable.is_empty() {
            return Ok(());
        }
        for (id, &last) in &ready.logs {
            self.announced(id, last)?;
        }
        for id in &ready.unavailable {
            self.invalidate(id);
            self.state.logs.get_mut(id).ok_or(Error::Protocol)?.unavailable = true;
        }
        self.save()
    }

    /// Recheck the same admission of the same log. A different admission
    /// requires a separate binding. Preserve every old high-water mark.
    pub fn readmit(&mut self, log: &LogId) -> Result<(), Error> {
        self.check()?;
        self.checked.remove(log);
        self.state.logs.get_mut(log).ok_or(Error::Protocol)?.unavailable = false;
        self.save()
    }

    fn announced(&mut self, id: &LogId, last: Number) -> Result<(), Error> {
        self.checked.remove(id);
        let log = self.state.logs.get_mut(id).ok_or(Error::Protocol)?;
        log.behind |= last < log.seen;
        log.seen = log.seen.max(last);
        Ok(())
    }

    /// An append is evidence of a head, never of a verified message.
    pub fn observe_append(&mut self, id: &LogId, number: EntryNumber) -> Result<(), Error> {
        self.check()?;
        self.announced(id, number.into())?;
        self.save()
    }

    /// Control logs first, then up to `channels` other logs. Keep calling
    /// even when the sole wait remains in flight. One page per selected log.
    pub fn pages(&mut self, channels: usize) -> Result<Vec<LogId>, Error> {
        if !(1..=WAIT_LOGS - 2).contains(&channels) {
            return Err(Error::Protocol);
        }
        self.select(false, channels)
    }

    /// Give the device worker the highest known head to forward to
    /// Client::observe_wait before pulling or attempting to send.
    pub fn required(&self, id: &LogId) -> Result<Number, Error> {
        self.check()?;
        let log = self.state.logs.get(id).ok_or(Error::Protocol)?;
        if log.unavailable {
            return Err(Error::Pending);
        }
        Ok(log.seen)
    }

    /// Report a lower head until a page reaches the old watermark again.
    pub fn is_behind(&self, id: &LogId) -> Result<bool, Error> {
        self.check()?;
        Ok(self.state.logs.get(id).ok_or(Error::Protocol)?.behind)
    }

    /// Give the worker a bounded exponential delay after a failure or
    /// regressed page, without stalling unrelated logs.
    pub fn retry(&mut self, id: &LogId) -> Duration {
        self.checked.remove(id);
        let pause = self.delayed.get(id).map_or(Duration::from_millis(100), |(_, prev)| {
            (*prev * 2).min(Duration::from_secs(30))
        });
        self.delayed.insert(id.clone(), (Instant::now() + pause, pause));
        pause
    }

    /// Record one already verified page after its local commit. The directory
    /// uses this entry point too. The home requires its own policy decision.
    pub fn observe_page(
        &mut self,
        id: &LogId,
        settled: Number,
        last: Number,
    ) -> Result<Progress, Error> {
        if id == &self.scope.home {
            return Err(Error::Protocol);
        }
        self.page(id, settled, last, None, Progress::CaughtUp)
    }

    /// Apply the home decision at the exact settled prefix. On a stop,
    /// suspend every channel. A later configuration is required to resume.
    pub fn observe_home(
        &mut self,
        settled: Number,
        last: Number,
        enabled: bool,
    ) -> Result<Progress, Error> {
        self.page(&self.scope.home.clone(), settled, last, Some(enabled), Progress::CaughtUp)
    }

    fn page(
        &mut self,
        id: &LogId,
        settled: Number,
        last: Number,
        enabled: Option<bool>,
        progress: Progress,
    ) -> Result<Progress, Error> {
        self.check()?;
        self.checked.remove(id);
        let log = self.state.logs.get_mut(id).ok_or(Error::Protocol)?;
        if log.unavailable {
            return Err(Error::Pending);
        }
        if let Some(enabled) = enabled {
            if settled == log.settled && enabled != self.state.enabled {
                return Err(Error::Protocol);
            }
            if settled > log.settled && self.state.enabled != enabled {
                self.checked.retain(|id, _| id == &self.scope.directory);
                self.state.enabled = enabled;
            }
        }
        let prior = (log.settled, log.seen, log.behind);
        log.behind = progress == Progress::Behind
            || last < log.seen
            || last < settled
            || settled < log.settled;
        log.settled = log.settled.max(settled);
        log.seen = log.seen.max(last).max(settled);
        let behind = log.behind;
        if prior != (log.settled, log.seen, log.behind) {
            self.save()?;
        }
        if behind {
            self.retry(id);
            return Ok(Progress::Behind);
        }
        self.delayed.remove(id);
        if settled < last || progress == Progress::More {
            return Ok(Progress::More);
        }
        self.checked.insert(id.clone(), Instant::now());
        Ok(Progress::CaughtUp)
    }

    fn current(&self, log: &LogId) -> bool {
        let current = |at: &Instant| {
            at.elapsed() < Duration::from_secs(5)
                && self.revalidate.get(log).is_none_or(|since| at >= since)
        };
        self.state.enabled
            && self
                .state
                .logs
                .get(log)
                .is_some_and(|state| !state.shared || self.peers.get(log).is_some_and(current))
            && [&self.scope.directory, &self.scope.home, log]
                .iter()
                .all(|id| self.checked.get(*id).is_some_and(current))
    }

    /// Necessary local gate only. Recheck eligibility, claims, audience,
    /// current access and approval before any actual operation.
    pub fn can_work(&self, log: &LogId) -> Result<bool, Error> {
        self.check()?;
        Ok(!self.control(log)
            && self.current(log)
            && self.state.logs.get(log).is_some_and(|l| l.origin == Origin::Local))
    }

    /// Feed the highest durable announcement to the right device and
    /// channel, even after reopening before this channel saw a wait result.
    pub fn inform(&self, client: &mut Client) -> Result<(), Error> {
        if client.device != self.scope.device {
            return Err(Error::WrongDevice);
        }
        if self.is_shared(&client.log)? {
            return Err(Error::Protocol);
        }
        let last = self.required(&client.log)?;
        client.observe_wait(&Ready {
            logs: BTreeMap::from([(client.log.clone(), last)]),
            unavailable: vec![],
        })
    }

    /// Only on the owner's explicit decision for this local channel and
    /// exact unconfirmed head. Supply its authoritative projection. A staged
    /// input may still require the client's copy to complete settlement.
    /// If interrupted between writes, the scheduler still enforces the hold.
    pub fn forget_unsettled<S: Serialize + serde::de::DeserializeOwned>(
        &mut self,
        client: &mut Client,
        inbox: &mut Inbox<S>,
        expected: Number,
    ) -> Result<(), Error> {
        self.check()?;
        if client.device != self.scope.device || inbox.scope != self.scope {
            return Err(Error::WrongDevice);
        }
        let id = &client.log;
        let log = self.state.logs.get(id).ok_or(Error::Protocol)?;
        if self.control(id) || log.shared || log.origin != Origin::Local {
            return Err(Error::Protocol);
        }
        let state = client.store.read()?;
        if log.unavailable
            || !log.behind
            || log.seen != expected
            || expected <= log.settled
            || state.settled.number != log.settled
            || state.seen > expected
        {
            return Err(Error::Pending);
        }
        // Promote a matching commit, or preserve the input needed for replay.
        inbox.read(client)?;
        self.disconnect();
        client.forget()?;
        client.store.check()?;
        let log = self.state.logs.get_mut(&client.log).ok_or(Error::Protocol)?;
        log.seen = log.settled;
        self.delayed.remove(&client.log);
        self.invalidate(&client.log);
        self.save()
    }

    /// After Client::pull and consume, carry both its high-water mark and
    /// its committed cursor. A prior Behind answer needs a fresh pull.
    pub fn observe_client(
        &mut self,
        client: &Client,
        progress: Progress,
    ) -> Result<Progress, Error> {
        if client.device != self.scope.device {
            return Err(Error::WrongDevice);
        }
        self.checked.remove(&client.log);
        let state = client.store.read()?;
        if self.control(&client.log) || self.is_shared(&client.log)? {
            return Err(Error::Protocol);
        }
        self.page(&client.log, state.settled.number, state.seen, None, progress)
    }

    /// Consider verified inbox positions once, in ascending order. The
    /// caller checks local session, project, message and hop rules first.
    /// Reserve durably before any external wake, even if the caller dies.
    pub fn try_wake(
        &mut self,
        log: &LogId,
        at: EntryNumber,
        source: Origin,
        eligible: bool,
        now: Number,
        budget: Budget,
    ) -> Result<Wake, Error> {
        self.check()?;
        if self.control(log) || !self.current(log) {
            return Ok(Wake::Suspended);
        }
        let local = self.state.logs.get_mut(log).ok_or(Error::Protocol)?;
        if at.get() > local.settled.get() {
            return Ok(Wake::Suspended);
        }
        if at.get() <= local.notified.get() {
            return Ok(Wake::Seen);
        }
        local.notified = at.into();
        // A local channel may contain a remote author. Either restriction applies.
        let origin = if local.origin == Origin::External { Origin::External } else { source };
        self.state.clock = self.state.clock.max(now);
        let wakes = &mut self.state.wakes;
        while wakes.front().is_some_and(|(t, _)| t.get() + 3600 <= now.get()) {
            wakes.pop_front();
        }
        let external = || wakes.iter().filter(|(_, origin)| *origin == Origin::External).count();
        let allowed = eligible
            && self.state.clock == now
            && wakes.len() < budget.per_hour as usize
            && (origin == Origin::Local || external() < budget.external_per_hour as usize);
        if allowed {
            wakes.push_back((now, origin));
        }
        self.save()?;
        Ok(if allowed { Wake::Reserved } else { Wake::Inbox })
    }
}
