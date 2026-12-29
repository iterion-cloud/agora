//! A relay in memory, that follows `docs/relay.md` and nothing more. It proves
//! the checks, and lets a client be tried without a server. It keeps nothing,
//! empties nothing and caps neither rate nor volume.

use crate::{
    bench::random,
    wire::{Answer, Request, Wire},
};
use agora_contract::{
    ids::{AccountId, DeviceId, EntryNumber, LogId, Number, RequestId},
    relay::{
        Access, Append, Appended, Audience, Code, CreateLog, Entry, FORMAT, Grant, KeyPackage,
        Kind, Limits, Log, Logs, PAGE_BYTES, PAGE_ENTRIES, Page, Place, Publish, Ready, Refusal,
        Relay, Role, Slot, Stock, Take, Taken, Versions, Wait, read,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicI64, Ordering::Relaxed},
    },
    time::{Duration, Instant, SystemTime},
};

/// Who holds a token.
#[derive(Clone, Debug)]
pub struct Holder {
    pub organisation: &'static str,
    pub account: AccountId,
    pub device: DeviceId,
    /// Of the organisation.
    pub administrator: bool,
    /// Agora is on for the organisation.
    pub enabled: bool,
}

pub struct Reference {
    holders: BTreeMap<String, Holder>,
    limits: Limits,
    state: Mutex<State>,
    /// Something changed that a wait may look at.
    news: Condvar,
    pub faults: Faults,
}

#[derive(Default)]
struct State {
    directories: BTreeMap<&'static str, LogId>,
    logs: BTreeMap<LogId, Journal>,
    created: HashMap<(DeviceId, RequestId), (Audience, LogId)>,
    packages: BTreeMap<DeviceId, Vec<KeyPackage>>,
    /// Every package that a device published, until it expires.
    published: HashMap<(DeviceId, Vec<u8>), Number>,
    taken: HashMap<(DeviceId, RequestId), (DeviceId, KeyPackage)>,
}

struct Journal {
    organisation: &'static str,
    /// Nothing for the directory.
    audience: Option<Audience>,
    access: BTreeMap<AccountId, Role>,
    closed: bool,
    entries: Vec<Entry>,
    accepted: HashMap<(DeviceId, RequestId), usize>,
    last_change: Option<EntryNumber>,
}

type Outcome = Result<Option<Vec<u8>>, Refusal>;

fn refuse(error_code: Code) -> Refusal {
    let error = format!("{error_code:?}");
    Refusal { error_code, error, setting: None, last_change: None }
}

fn number(n: usize) -> Number {
    Number::try_from(n as u64).expect("a relay in memory holds fewer entries")
}

/// What this relay does wrong, for the tests of a client.
#[derive(Default)]
pub struct Faults {
    /// How far its clock is ahead, in seconds.
    pub ahead: AtomicI64,
    /// It appends the notes that it must refuse as stale.
    pub takes_stale_notes: AtomicBool,
}
impl Faults {
    fn now(&self) -> Number {
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let seconds = since.expect("a clock after 1970").as_secs();
        let shown = seconds.saturating_add_signed(self.ahead.load(Relaxed));
        Number::try_from(shown).expect("a clock before 2^53")
    }
}

fn body<T: DeserializeOwned + Serialize>(request: &Request) -> Result<T, Refusal> {
    read(request.body.unwrap_or_default()).map_err(|_| refuse(Code::Malformed))
}

fn answer(value: &impl Serialize) -> Outcome {
    Ok(Some(serde_json::to_vec(value).expect("an answer is JSON")))
}

impl Journal {
    fn new(organisation: &'static str, audience: Option<Audience>) -> Self {
        Self {
            organisation,
            audience,
            access: BTreeMap::new(),
            closed: false,
            entries: vec![],
            accepted: HashMap::new(),
            last_change: None,
        }
    }

    fn lets_read(&self, who: &Holder) -> bool {
        let place = self.access.get(&who.account);
        self.organisation == who.organisation
            && match self.audience {
                Some(Audience::Members) => place.is_some(),
                Some(Audience::Organisation) => place != Some(&Role::ShutOut),
                None => true,
            }
    }

    /// Of the log, or of its organisation.
    fn administered(&self, by: &Holder) -> bool {
        self.organisation == by.organisation
            && (by.administrator || self.access.get(&by.account) == Some(&Role::Administrator))
    }

    fn last(&self) -> Number {
        number(self.entries.len())
    }
}

impl State {
    fn readable(&mut self, log: &str, who: &Holder) -> Result<&mut Journal, Refusal> {
        self.found(log, |journal| journal.lets_read(who))
    }

    /// A log this account can read or administer. The directory has no list and
    /// no administrator.
    fn managed(&mut self, log: &str, who: &Holder) -> Result<&mut Journal, Refusal> {
        let journal = self.found(log, |j| j.lets_read(who) || j.administered(who))?;
        if journal.audience.is_none() { Err(refuse(Code::NotAllowed)) } else { Ok(journal) }
    }

    fn found(
        &mut self,
        log: &str,
        may: impl Fn(&Journal) -> bool,
    ) -> Result<&mut Journal, Refusal> {
        let id = LogId::try_from(log).ok();
        let journal = id.and_then(|id| self.logs.get_mut(&id));
        journal.filter(|journal| may(journal)).ok_or_else(|| refuse(Code::UnknownLog))
    }
}

impl Reference {
    pub fn new(holders: BTreeMap<String, Holder>, limits: Limits) -> Self {
        let mut state = State::default();
        for holder in holders.values() {
            let organisation = holder.organisation;
            state.directories.entry(organisation).or_insert_with(|| {
                let id = LogId::try_from(random()).expect("32 hexadecimal digits");
                state.logs.insert(id.clone(), Journal::new(organisation, None));
                id
            });
        }
        let (state, news, faults) = (Mutex::new(state), Condvar::new(), Faults::default());
        Self { holders, limits, state, news, faults }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("no request panics")
    }

    fn handle(&self, r: &Request) -> Outcome {
        let token = r.authorization.and_then(|a| a.strip_prefix("Bearer "));
        let who = token.and_then(|t| self.holders.get(t)).ok_or(refuse(Code::TokenRefused))?;
        let (path, query) = r.path.split_once('?').unwrap_or((r.path, ""));
        let parts: Vec<_> = path.split('/').skip(1).collect();
        if !who.enabled && path != "/versions" {
            return Err(refuse(Code::NotEnabled));
        }
        match (r.method, &parts[..]) {
            ("GET", ["versions"]) => answer(&Versions { relay: vec![FORMAT.into()] }),
            ("GET", ["v0", "relay"]) => answer(&Relay {
                account: who.account.clone(),
                device: who.device.clone(),
                directory: self.state().directories[who.organisation].clone(),
                limits: self.limits,
            }),
            ("GET", ["v0", "logs"]) => self.list(who, query),
            ("POST", ["v0", "logs"]) => self.create(who, body(r)?),
            ("DELETE", ["v0", "logs", log]) => self.close(who, log),
            ("POST", ["v0", "logs", log, "entries"]) => self.append(who, log, r),
            ("GET", ["v0", "logs", log, "entries"]) => self.page(who, log, query),
            ("POST", ["v0", "wait"]) => self.wait(who, &body(r)?),
            ("GET", ["v0", "logs", log, "access"]) => self.access(who, log),
            ("PUT", ["v0", "logs", log, "access", account]) => self.grant(who, log, account, r),
            ("DELETE", ["v0", "logs", log, "access", account]) => self.remove(who, log, account),
            ("GET", ["v0", "key-packages"]) => self.stock(who),
            ("POST", ["v0", "key-packages"]) => self.publish(who, body(r)?),
            ("POST", ["v0", "key-packages", "take"]) => self.take(who, body(r)?),
            _ => Err(refuse(Code::Malformed)),
        }
    }

    fn list(&self, who: &Holder, query: &str) -> Outcome {
        let all = match query {
            "" => false,
            "all=true" if who.administrator => true,
            "all=true" => return Err(refuse(Code::NotAllowed)),
            _ => return Err(refuse(Code::Malformed)),
        };
        let state = self.state();
        let logs = state.logs.iter().filter_map(|(id, journal)| {
            let seen = if all { journal.administered(who) } else { journal.lets_read(who) };
            let audience = journal.audience.filter(|_| seen)?;
            Some(Log { log: id.clone(), audience, last: journal.last(), closed: journal.closed })
        });
        answer(&Logs { logs: logs.collect() })
    }

    /// What one request carries, once decoded.
    fn fits(&self, bytes: usize) -> Result<(), Refusal> {
        if number(bytes) > self.limits.entry_bytes {
            let setting = Some("entry_bytes".to_owned());
            return Err(Refusal { setting, ..refuse(Code::EntryTooLarge) });
        }
        Ok(())
    }

    fn create(&self, who: &Holder, new: CreateLog) -> Outcome {
        let mut state = self.state();
        let request = (who.device.clone(), new.request);
        if let Some((_, log)) = state.created.get(&request)
            && !state.logs[log].lets_read(who)
        {
            return Err(refuse(Code::UnknownLog));
        }
        let (audience, log) = state.created.get(&request).cloned().unwrap_or_else(|| {
            let id = LogId::try_from(random()).expect("32 hexadecimal digits");
            let mut journal = Journal::new(who.organisation, Some(new.audience));
            journal.access.insert(who.account.clone(), Role::Administrator);
            state.logs.insert(id.clone(), journal);
            state.created.insert(request, (new.audience, id.clone()));
            (new.audience, id)
        });
        if audience != new.audience {
            return Err(refuse(Code::RequestReused));
        }
        let journal = &state.logs[&log];
        answer(&Log { log, audience, last: journal.last(), closed: journal.closed })
    }

    fn close(&self, who: &Holder, log: &str) -> Outcome {
        let mut state = self.state();
        let journal = state.managed(log, who)?;
        if !journal.administered(who) {
            return Err(refuse(Code::NotAllowed));
        }
        journal.closed = true;
        Ok(None)
    }

    fn append(&self, who: &Holder, log: &str, r: &Request) -> Outcome {
        let mut state = self.state();
        let journal = state.readable(log, who)?;
        let new: Append = body(r)?;
        self.fits(new.payload.as_bytes().len())?;
        let request = (who.device.clone(), new.request.clone());
        if let Some(entry) = journal.accepted.get(&request).map(|i| &journal.entries[*i]) {
            let same =
                entry.kind == new.kind && entry.cites == new.cites && entry.payload == new.payload;
            return if same {
                answer(&Appended { number: entry.number, time: Some(entry.time) })
            } else {
                Err(refuse(Code::RequestReused))
            };
        }
        if journal.closed {
            return Err(refuse(Code::LogClosed));
        }
        let kept = !self.faults.takes_stale_notes.load(Relaxed);
        let behind = |change: &EntryNumber| kept && new.cites.number < Number::from(*change);
        if let Some(change) = journal.last_change.filter(behind).filter(|_| new.kind == Kind::Note)
        {
            return Err(Refusal { last_change: Some(change), ..refuse(Code::StaleNote) });
        }
        let next = EntryNumber::try_from(journal.entries.len() as u64 + 1).expect("from 1");
        if new.kind == Kind::Change {
            journal.last_change = Some(next);
        }
        journal.accepted.insert(request, journal.entries.len());
        let time = self.faults.now();
        journal.entries.push(Entry {
            number: next,
            time,
            device: who.device.clone(),
            request: new.request,
            kind: new.kind,
            cites: new.cites,
            payload: new.payload,
        });
        self.news.notify_all();
        answer(&Appended { number: next, time: Some(time) })
    }

    fn page(&self, who: &Holder, log: &str, query: &str) -> Outcome {
        let mut state = self.state();
        let journal = state.readable(log, who)?;
        let after = match query.strip_prefix("after=") {
            Some(n) if n.bytes().all(|b| b.is_ascii_digit()) => {
                n.parse().ok().and_then(|n: u64| Number::try_from(n).ok())
            }
            None if query.is_empty() => Some(0u8.into()),
            _ => None,
        };
        let after = after.ok_or(refuse(Code::Malformed))?.get() as usize;
        let mut bytes = 0;
        let mut entries: Vec<Slot> = vec![];
        for entry in journal.entries.iter().skip(after).take(PAGE_ENTRIES) {
            bytes += entry.payload.as_bytes().len();
            if bytes > PAGE_BYTES && !entries.is_empty() {
                break;
            }
            entries.push(Slot::Entry(entry.clone()));
        }
        answer(&Page { entries, last: journal.last() })
    }

    fn wait(&self, who: &Holder, wait: &Wait) -> Outcome {
        let until = Instant::now() + Duration::from_secs(self.limits.wait_seconds.get());
        let mut state = self.state();
        loop {
            let mut ready = Ready::default();
            for (log, after) in &wait.after {
                match state.readable(log.as_str(), who) {
                    Ok(journal) if journal.last() == *after => {}
                    Ok(journal) => _ = ready.logs.insert(log.clone(), journal.last()),
                    Err(_) => ready.unavailable.push(log.clone()),
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if ready != Ready::default() || left.is_zero() {
                return answer(&ready);
            }
            state = self.news.wait_timeout(state, left).expect("no request panics").0;
        }
    }

    fn access(&self, who: &Holder, log: &str) -> Outcome {
        let mut state = self.state();
        let places = state.managed(log, who)?.access.iter();
        let accounts = places.map(|(a, role)| Place { account: a.clone(), role: *role });
        answer(&Access { accounts: accounts.collect() })
    }

    fn grant(&self, who: &Holder, log: &str, account: &str, r: &Request) -> Outcome {
        let mut state = self.state();
        let journal = state.managed(log, who)?;
        let Grant { role } = body(r)?;
        if role == Role::ShutOut && journal.audience != Some(Audience::Organisation) {
            return Err(refuse(Code::Malformed));
        }
        let account = self.colleague(who, account)?;
        // Only an administrator changes a place that someone already has.
        let plain = role == Role::Member
            && journal.access.get(&account).is_none_or(|now| *now == Role::Member);
        if !plain && !journal.administered(who) {
            return Err(refuse(Code::NotAllowed));
        }
        journal.access.insert(account, role);
        self.news.notify_all();
        Ok(None)
    }

    fn remove(&self, who: &Holder, log: &str, account: &str) -> Outcome {
        let mut state = self.state();
        let journal = state.managed(log, who)?;
        let account = self.colleague(who, account)?;
        if account != who.account && !journal.administered(who) {
            return Err(refuse(Code::NotAllowed));
        }
        journal.access.remove(&account);
        self.news.notify_all();
        Ok(None)
    }

    /// An account of the same organisation.
    fn colleague(&self, who: &Holder, account: &str) -> Result<AccountId, Refusal> {
        let mut holders = self.holders.values();
        let found =
            holders.find(|h| h.organisation == who.organisation && h.account.as_str() == account);
        found.map(|h| h.account.clone()).ok_or_else(|| refuse(Code::NotAllowed))
    }

    fn stock(&self, who: &Holder) -> Outcome {
        let now = self.faults.now();
        let state = self.state();
        let packages = state.packages.get(&who.device).into_iter().flatten();
        let (last, others): (Vec<_>, Vec<_>) =
            packages.filter(|p| p.expires > now).partition(|p| p.last_resort);
        answer(&Stock { available: number(others.len()), last_resort: !last.is_empty() })
    }

    fn publish(&self, who: &Holder, new: Publish) -> Outcome {
        self.fits(new.packages.iter().map(|p| p.package.as_bytes().len()).sum())?;
        let now = self.faults.now();
        let mut state = self.state();
        let State { packages, published, .. } = &mut *state;
        let packages = packages.entry(who.device.clone()).or_default();
        published.retain(|_, expires| *expires > now);
        for package in new.packages.into_iter().filter(|p| p.expires > now) {
            let bytes = (who.device.clone(), package.package.as_bytes().to_vec());
            if published.contains_key(&bytes) {
                continue;
            }
            published.insert(bytes, package.expires);
            if package.last_resort {
                packages.retain(|p| !p.last_resort);
            }
            packages.push(package);
        }
        drop(state);
        self.stock(who)
    }

    fn take(&self, who: &Holder, take: Take) -> Outcome {
        let now = self.faults.now();
        let mut colleagues = self.holders.values();
        let owner = colleagues
            .find(|h| h.organisation == who.organisation && h.device == take.device)
            .ok_or(refuse(Code::UnknownDevice))?;
        let given = |p: &KeyPackage| {
            let package = p.package.clone();
            answer(&Taken { account: owner.account.clone(), package, last_resort: p.last_resort })
        };
        let request = (who.device.clone(), take.request);
        let mut state = self.state();
        if let Some((device, package)) = state.taken.get(&request)
            && package.expires > now
        {
            return if *device == take.device {
                given(package)
            } else {
                Err(refuse(Code::RequestReused))
            };
        }
        let packages = state.packages.entry(take.device.clone()).or_default();
        packages.retain(|p| p.expires > now);
        let package = match packages.iter().position(|p| !p.last_resort) {
            Some(i) => packages.remove(i),
            None => packages.first().cloned().ok_or(refuse(Code::NoKeyPackage))?,
        };
        let out = given(&package);
        state.taken.insert(request, (take.device, package));
        out
    }
}

impl Wire for Reference {
    fn send(&self, request: &Request) -> Result<Answer, String> {
        let (status, body) = match self.handle(request) {
            Ok(Some(body)) => (200, body),
            Ok(None) => (204, vec![]),
            Err(refusal) => {
                let body = serde_json::to_vec(&refusal).map_err(|e| e.to_string())?;
                (refusal.error_code.status(), body)
            }
        };
        Ok(Answer { status, retry_after: None, body })
    }
}
