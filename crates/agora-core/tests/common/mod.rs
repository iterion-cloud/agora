//! What the tests work with: a relay in memory, and an organisation with real
//! keys. No fixture here is shared: every test grows its own.

#![allow(dead_code)]

use agora_awslc::AwsLc;
use agora_conformance::{
    reference::{Faults, Holder, Reference},
    wire::Wire,
};
use agora_contract::{
    directory::Level,
    ids::{AccountId, AgentId, DeviceId, EntryNumber, LogId, Number, PersonId, RequestId},
    relay::{
        Append, Appended, Audience, Chain, CreateLog, Entry, Grant, Kind, Limits, Log, Page,
        Position, Relay, Role, Slot,
    },
};
use agora_core::{
    directory::{Error, Ledger},
    ids,
    keys::{Code, Machine, Organisation, Pair, PersonDevice},
};
use std::collections::BTreeMap;

/// The organisation of every test. A fictitious one.
const ORGANISATION: &str = "exemple";

fn limits() -> Limits {
    let each = |n: u64| Number::try_from(n).expect("a number");
    Limits { entry_bytes: each(1 << 20), wait_seconds: each(30), retention_days: each(45) }
}

/// A person's device with two new keys, or a machine, or a code.
pub fn person(level: Level) -> PersonDevice {
    let pair = || Pair::generate(&AwsLc).expect("the provider draws a key pair");
    PersonDevice {
        id: ids::device(&AwsLc).expect("an identifier"),
        level,
        key: pair(),
        authority: pair(),
    }
}

pub fn machine() -> Machine {
    Machine {
        id: ids::device(&AwsLc).expect("an identifier"),
        key: Pair::generate(&AwsLc).expect("a key pair"),
    }
}

pub fn code() -> Code {
    Code(Pair::generate(&AwsLc).expect("a key pair"))
}

pub fn at(number: u64) -> EntryNumber {
    EntryNumber::try_from(number).expect("a number from 1")
}

/// The relay of the tests, in memory, for one organisation. The first device
/// given belongs to an administrator of it.
pub struct World {
    relay: Reference,
    tokens: BTreeMap<DeviceId, (String, AccountId)>,
}

impl World {
    pub fn new(devices: &[DeviceId]) -> Self {
        let tokens = devices.iter().enumerate().map(|(i, device)| {
            let token = format!("token-{i}");
            let account = AccountId::try_from(format!("account-{i}")).expect("an account");
            (device.clone(), (token, account))
        });
        Self {
            relay: Reference::new(
                devices
                    .iter()
                    .enumerate()
                    .map(|(i, device)| {
                        let token = format!("token-{i}");
                        let account =
                            AccountId::try_from(format!("account-{i}")).expect("an account");
                        let holder = Holder {
                            organisation: ORGANISATION,
                            account,
                            device: device.clone(),
                            administrator: i == 0,
                            enabled: true,
                        };
                        (token, holder)
                    })
                    .collect(),
                limits(),
            ),
            tokens: tokens.collect(),
        }
    }

    /// An honest relay until something is set here.
    pub fn faults(&self) -> &Faults {
        &self.relay.faults
    }

    /// What the relay answers, refusals included.
    pub fn send(
        &self,
        of: &DeviceId,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<agora_conformance::wire::Answer, String> {
        let authorization = format!("Bearer {}", self.tokens[of].0);
        self.relay
            .send(&agora_conformance::wire::Request {
                method,
                path,
                authorization: Some(&authorization),
                body,
            })
            .map_err(|e| format!("{method} {path}: {e}"))
    }

    fn call(
        &self,
        of: &DeviceId,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        let answer = self.send(of, method, path, body)?;
        if answer.status != if method == "PUT" { 204 } else { 200 } {
            return Err(format!(
                "{method} {path}: {} {}",
                answer.status,
                String::from_utf8_lossy(&answer.body)
            ));
        }
        Ok(answer.body)
    }

    /// The log where the relay keeps the directory of the organisation.
    pub fn directory(&self, of: &DeviceId) -> Result<LogId, String> {
        let bytes = self.call(of, "GET", "/v0/relay", None)?;
        Ok(serde_json::from_slice::<Relay>(&bytes).map_err(|e| e.to_string())?.directory)
    }

    /// A new log, and who may read it.
    pub fn channel(
        &self,
        of: &DeviceId,
        audience: Audience,
        members: &[DeviceId],
    ) -> Result<LogId, String> {
        let request = ids::request(&AwsLc).map_err(|e| e.to_string())?;
        let new =
            serde_json::to_vec(&CreateLog { request, audience }).map_err(|e| e.to_string())?;
        let bytes = self.call(of, "POST", "/v0/logs", Some(&new))?;
        let new: Log = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        for member in members {
            let grant =
                serde_json::to_vec(&Grant { role: Role::Member }).map_err(|e| e.to_string())?;
            let path = format!("/v0/logs/{}/access/{}", new.log, self.tokens[member].1);
            self.call(of, "PUT", &path, Some(&grant))?;
        }
        Ok(new.log)
    }

    /// Posts an entry, and gives it as the relay numbered it.
    pub fn post(&self, of: &DeviceId, log: &LogId, append: &Append) -> Result<Entry, String> {
        let bytes = serde_json::to_vec(append).map_err(|e| e.to_string())?;
        let path = format!("/v0/logs/{log}/entries");
        let bytes = self.call(of, "POST", &path, Some(&bytes))?;
        let added: Appended = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let bytes =
            self.call(of, "GET", &format!("{path}?after={}", added.number.get() - 1), None)?;
        let page: Page = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        match page.entries.as_slice() {
            [Slot::Entry(entry)] => Ok(entry.clone()),
            _ => Err("the entry is not where the relay says".to_owned()),
        }
    }

    /// A log from a number on. The logs of the tests fit in one page.
    pub fn page(&self, of: &DeviceId, log: &LogId, after: u64) -> Result<Vec<Entry>, String> {
        let bytes = self.call(of, "GET", &format!("/v0/logs/{log}/entries?after={after}"), None)?;
        let page: Page = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        page.entries
            .into_iter()
            .map(|slot| match slot {
                Slot::Entry(entry) => Ok(entry),
                Slot::Emptied(number) => Err(format!("entry {} was emptied", number.get())),
            })
            .collect()
    }

    /// An entry to post, carrying any payload: what a forger sends.
    pub fn append(
        &self,
        kind: Kind,
        cites: Position,
        payload: agora_contract::ids::Payload,
    ) -> Append {
        Append { request: ids::request(&AwsLc).expect("an identifier"), kind, cites, payload }
    }
}

/// An organisation as it stands once two people are in, the first with an
/// agent on one machine. Every line was posted to a relay and read back.
pub struct Grown {
    pub world: World,
    pub organisation: Organisation,
    pub log: LogId,
    /// Of the first person, who holds the key of the organisation here.
    pub admin: PersonDevice,
    pub admin_person: PersonId,
    pub admin_code: Code,
    pub member: PersonDevice,
    pub member_person: PersonId,
    pub member_code: Code,
    pub agent: AgentId,
    pub machine: Machine,
    /// The directory, as the first device has read it.
    pub ledger: Ledger,
}

/// Posts a line and reads it back: it counts, or the test ends here.
pub fn kept(line: Result<Append, Error>, world: &World, ledger: &mut Ledger, of: &DeviceId) {
    let log = ledger.log().clone();
    let line = line.expect("the line counts for the one who signs it");
    let entry = world.post(of, &log, &line).expect("the relay takes the line");
    ledger.read(&entry, &AwsLc).expect("the line counts for the one who reads it");
}

/// Puts any payload in a log as it stands, and reads it as the ledger does:
/// the way of a line that was forged.
pub fn forged(
    world: &World,
    log: &LogId,
    ledger: &mut Ledger,
    of: &DeviceId,
    kind: Kind,
    payload: agora_contract::ids::Payload,
) -> Result<agora_contract::directory::Statement, Error> {
    let append = world.append(kind, ledger.position(), payload);
    let entry = world.post(of, log, &append).expect("the relay carries anything");
    ledger.read(&entry, &AwsLc)
}

impl Grown {
    pub fn new() -> Self {
        let organisation = Organisation(Pair::generate(&AwsLc).expect("a key pair"));
        let admin = person(Level::Separate);
        let member = person(Level::Separate);
        let admin_code = code();
        let member_code = code();
        let agent = ids::agent(&AwsLc).expect("an identifier");
        let machine = machine();
        let admin_person = ids::person(&AwsLc).expect("an identifier");
        let member_person = ids::person(&AwsLc).expect("an identifier");
        let world = World::new(&[admin.id.clone(), member.id.clone(), machine.id.clone()]);
        let log = world.directory(&admin.id).expect("the directory has a log");
        let mut ledger = Ledger::new(organisation.0.key.fingerprint(), log.clone());
        let (of, organisation) = (admin.id.clone(), organisation);
        kept(ledger.start(&AwsLc, &of, &organisation, vec![]), &world, &mut ledger, &of);
        kept(
            ledger.enrol(&AwsLc, &of, &organisation, &admin_person, &admin, &admin_code),
            &world,
            &mut ledger,
            &of,
        );
        kept(
            ledger.enrol(&AwsLc, &of, &organisation, &member_person, &member, &member_code),
            &world,
            &mut ledger,
            &of,
        );
        kept(
            ledger.add_machine(&AwsLc, &of, &admin, &admin_person, &agent, &machine),
            &world,
            &mut ledger,
            &of,
        );
        Self {
            world,
            organisation,
            log,
            admin,
            admin_person,
            admin_code,
            member,
            member_person,
            member_code,
            agent,
            machine,
            ledger,
        }
    }

    /// The same directory, as another device reads it from the start. What
    /// counts for nothing is skipped, as it is for anyone.
    pub fn reader(&self, of: &DeviceId) -> Ledger {
        let mut other = Ledger::new(self.organisation.0.key.fingerprint(), self.log.clone());
        for entry in self.world.page(of, &self.log, 0).expect("the log is read") {
            let _ = other.read(&entry, &AwsLc);
        }
        other
    }

    /// A log that only the two people read, and nothing written to it.
    pub fn channel(&self) -> (LogId, Chain) {
        let log = self
            .world
            .channel(&self.admin.id, Audience::Members, std::slice::from_ref(&self.member.id))
            .expect("a channel has a log");
        let chain = Chain::start(&log);
        (log, chain)
    }

    /// The directory as far as the ledger has read: what a header cites.
    pub fn point(ledger: &Ledger) -> agora_contract::frame::Point {
        let position = ledger.position();
        agora_contract::frame::Point { number: at(position.number.get()), digest: position.digest }
    }
}

/// Now, in seconds since 1970.
pub fn clock() -> u64 {
    std::time::UNIX_EPOCH.elapsed().expect("a clock after 1970").as_secs()
}

/// A request identifier.
pub fn request() -> RequestId {
    ids::request(&AwsLc).expect("an identifier")
}
