//! `agora.directory/0`: the lines of an organisation's directory, who may sign
//! each, and what a reader knows after them. See `docs/directory.md`.
//!
//! The signatures are checked by the caller, who holds the cryptography.

use crate::{
    Fields, encode,
    ids::{AgentId, DeviceId, Digest, EntryNumber, LogId, Number, Payload, PersonId, Shape},
    json, present,
    relay::{Entry, Kind, sha384},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// The first field of a line.
pub const FORMAT: &str = "agora.directory/0";

/// The first field of what the signers of a line sign.
const LINE: &str = "agora.directory/0 line";

/// An ML-DSA-87 public key.
pub const KEY_BYTES: usize = 2592;

pub use crate::frame::SIGNATURE_BYTES;

/// How a key is named: the SHA-384 of its bytes. The one of the organisation's
/// key names the organisation.
pub fn fingerprint(key: &[u8]) -> Digest {
    sha384(key)
}

/// Who signs a line.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Signer {
    /// The key an administrator keeps away from every server.
    Organisation,
    /// The code a person wrote down when they joined. It serves once.
    Recovery,
    /// A person's device, with the key it uses only when its owner confirms.
    Device(DeviceId),
}

impl TryFrom<String> for Signer {
    type Error = Shape;
    fn try_from(s: String) -> Result<Self, Shape> {
        match s.as_str() {
            "organisation" => Ok(Self::Organisation),
            "recovery" => Ok(Self::Recovery),
            _ => DeviceId::try_from(s).map(Self::Device),
        }
    }
}

impl From<Signer> for String {
    fn from(s: Signer) -> String {
        match s {
            Signer::Organisation => "organisation".into(),
            Signer::Recovery => "recovery".into(),
            Signer::Device(d) => d.into(),
        }
    }
}

/// Where a person's device stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// An agent runs on the same machine, under the same account.
    Shared,
    Separate,
}

/// A person's device and its two keys. One signs all day in its owner's name;
/// the other signs what its owner confirms, and nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Own {
    pub device: DeviceId,
    pub level: Level,
    pub key: Digest,
    pub authority: Digest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Person(PersonId),
    Agent(AgentId),
    Device(DeviceId),
}

/// What a line says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Statement {
    /// The first line that counts. With `restorers`, the last of them posts the
    /// lines of an earlier directory next, and a checkpoint closes them. Until
    /// then, another of these lines can name one more, after all the others.
    Organisation {
        key: Digest,
        log: LogId,
        restorers: Vec<DeviceId>,
    },
    /// A person joins, with a first device.
    Person {
        person: PersonId,
        own: Own,
        recovery: Digest,
    },
    /// One more device of a person. `recovery` replaces the code.
    Device {
        person: PersonId,
        own: Own,
        recovery: Option<Digest>,
    },
    /// A machine where an agent of a person runs.
    Agent {
        agent: AgentId,
        person: PersonId,
        device: DeviceId,
        key: Digest,
    },
    Revocation(Target),
    /// The lines that counted before this one, in this log and in no other.
    Checkpoint {
        log: LogId,
        read: Checkpoint,
    },
}

impl Statement {
    /// Whether it was signed for one log. After a restore, every other line that
    /// counted is posted again, and nothing else is.
    pub fn of_one_log(&self) -> bool {
        matches!(self, Self::Organisation { .. } | Self::Checkpoint { .. })
    }
}

/// How many lines counted, and their digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub lines: Number,
    pub digest: Digest,
}

#[derive(Serialize, Deserialize)]
struct RawOrganisation {
    key: Digest,
    log: LogId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    restorers: Vec<DeviceId>,
}

#[derive(Serialize, Deserialize)]
struct RawCheckpoint {
    log: LogId,
    lines: Number,
    digest: Digest,
}

#[derive(Serialize, Deserialize)]
struct RawPerson {
    person: PersonId,
    device: DeviceId,
    level: Level,
    key: Digest,
    authority: Digest,
    recovery: Digest,
}

#[derive(Serialize, Deserialize)]
struct RawDevice {
    person: PersonId,
    device: DeviceId,
    level: Level,
    key: Digest,
    authority: Digest,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    recovery: Option<Digest>,
}

#[derive(Serialize, Deserialize)]
struct RawAgent {
    agent: AgentId,
    person: PersonId,
    device: DeviceId,
    key: Digest,
}

#[derive(Serialize, Deserialize)]
struct RawRevocation {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    person: Option<PersonId>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    agent: Option<AgentId>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    device: Option<DeviceId>,
}

/// What a line of any kind starts with.
#[derive(Serialize, Deserialize)]
struct Head {
    kind: String,
    by: Vec<Signer>,
}

/// A line as it is written: what it says, and who signs it, in the order of
/// the signatures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub statement: Statement,
    pub by: Vec<Signer>,
}

impl Line {
    pub fn read(bytes: &[u8]) -> Result<Self, Rejected> {
        fn as_type<T: DeserializeOwned + Serialize>(d: &Value) -> Result<T, Rejected> {
            json::typed(d).map_err(|_| Rejected::Malformed)
        }
        let d = json::document(bytes).map_err(|_| Rejected::Malformed)?;
        let Head { kind, by } = as_type(&d)?;
        let statement = match kind.as_str() {
            "organisation" => {
                let RawOrganisation { key, log, restorers } = as_type(&d)?;
                Statement::Organisation { key, log, restorers }
            }
            "person" => {
                let RawPerson { person, device, level, key, authority, recovery } = as_type(&d)?;
                Statement::Person { person, own: Own { device, level, key, authority }, recovery }
            }
            "device" => {
                let RawDevice { person, device, level, key, authority, recovery } = as_type(&d)?;
                Statement::Device { person, own: Own { device, level, key, authority }, recovery }
            }
            "agent" => {
                let RawAgent { agent, person, device, key } = as_type(&d)?;
                Statement::Agent { agent, person, device, key }
            }
            "revocation" => {
                let raw: RawRevocation = as_type(&d)?;
                Statement::Revocation(match (raw.person, raw.agent, raw.device) {
                    (Some(p), None, None) => Target::Person(p),
                    (None, Some(a), None) => Target::Agent(a),
                    (None, None, Some(d)) => Target::Device(d),
                    _ => return Err(Rejected::Malformed),
                })
            }
            "checkpoint" => {
                let RawCheckpoint { log, lines, digest } = as_type(&d)?;
                Statement::Checkpoint { log, read: Checkpoint { lines, digest } }
            }
            _ => return Err(Rejected::Unknown),
        };
        Ok(Self { statement, by })
    }

    pub fn write(&self) -> Vec<u8> {
        fn with<T: Serialize>(kind: &str, by: &[Signer], rest: T) -> Vec<u8> {
            #[derive(Serialize)]
            struct Whole<T> {
                #[serde(flatten)]
                head: Head,
                #[serde(flatten)]
                rest: T,
            }
            let head = Head { kind: kind.to_owned(), by: by.to_vec() };
            serde_json::to_vec(&Whole { head, rest }).expect("a line is always JSON")
        }
        let by = &self.by;
        match self.statement.clone() {
            Statement::Organisation { key, log, restorers } => {
                with("organisation", by, RawOrganisation { key, log, restorers })
            }
            Statement::Person { person, own: Own { device, level, key, authority }, recovery } => {
                with("person", by, RawPerson { person, device, level, key, authority, recovery })
            }
            Statement::Device { person, own: Own { device, level, key, authority }, recovery } => {
                with("device", by, RawDevice { person, device, level, key, authority, recovery })
            }
            Statement::Agent { agent, person, device, key } => {
                with("agent", by, RawAgent { agent, person, device, key })
            }
            Statement::Revocation(target) => {
                let (person, agent, device) = match target {
                    Target::Person(p) => (Some(p), None, None),
                    Target::Agent(a) => (None, Some(a), None),
                    Target::Device(d) => (None, None, Some(d)),
                };
                with("revocation", by, RawRevocation { person, agent, device })
            }
            Statement::Checkpoint { log, read: Checkpoint { lines, digest } } => {
                with("checkpoint", by, RawCheckpoint { log, lines, digest })
            }
        }
    }

    /// The keys that travel beside the line, in this order: those it brings in,
    /// then the one of the recovery code when it signs. `None` for that one:
    /// only the directory knows its fingerprint.
    fn attached(&self) -> Vec<Option<Digest>> {
        let mut keys = match &self.statement {
            Statement::Organisation { key, .. } | Statement::Agent { key, .. } => vec![Some(*key)],
            Statement::Person { own, .. } | Statement::Device { own, .. } => {
                vec![Some(own.key), Some(own.authority)]
            }
            Statement::Revocation(_) | Statement::Checkpoint { .. } => vec![],
        };
        keys.extend(self.by.iter().filter(|b| **b == Signer::Recovery).map(|_| None));
        keys
    }

    /// What every signer signs. It names the organisation and not the log, so
    /// that the line can be posted again after the relay was restored.
    pub fn to_sign(organisation: &Digest, line: &[u8]) -> Vec<u8> {
        Fields::new(LINE).bytes(organisation.as_bytes()).bytes(line).done()
    }

    /// The payload of an entry of kind `statement`.
    pub fn seal(line: &[u8], keys: &[&[u8]], signatures: &[&[u8]]) -> Payload {
        let list = Fields::new(FORMAT).bytes(line);
        let list = keys.iter().chain(signatures).fold(list, |list, field| list.bytes(field));
        Payload::try_from(list.done()).expect("a line is never empty")
    }
}

/// Who a device speaks for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Owner {
    Person(PersonId),
    /// An agent, and the person it belongs to.
    Agent(AgentId, PersonId),
}

/// A device of the directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub owner: Owner,
    /// Signs frames, and in the group.
    pub key: Vec<u8>,
    /// Signs lines. An agent has none.
    pub authority: Option<Vec<u8>>,
    pub level: Option<Level>,
    pub enrolled: EntryNumber,
    pub revoked: Option<EntryNumber>,
}

/// A person of the directory.
#[derive(Clone, Debug)]
pub struct Person {
    /// The line that brought them, with their first device.
    pub at: EntryNumber,
    /// The fingerprint of the key of the recovery code that this line names.
    pub first_recovery: Digest,
    /// The one that serves now.
    pub recovery: Digest,
    pub revoked: bool,
}

/// What a reader knows of the directory, line after line.
#[derive(Clone, Debug)]
pub struct Directory {
    log: LogId,
    organisation: Digest,
    /// Known once the first line has come.
    key: Option<Vec<u8>>,
    /// The devices named to post the lines of an earlier directory, until a
    /// checkpoint counts. The last one does.
    restorers: Vec<DeviceId>,
    people: BTreeMap<PersonId, Person>,
    agents: BTreeMap<AgentId, (PersonId, bool)>,
    devices: BTreeMap<DeviceId, Device>,
    /// Every identifier given. One never serves twice, not even in two roles.
    ids: HashSet<String>,
    /// Every fingerprint seen. The same holds for a key.
    keys: HashSet<Digest>,
    digests: Vec<Digest>,
}

impl Directory {
    /// The directory of the organisation this key names, in this log of the
    /// relay. The fingerprint comes from a person, never from the relay.
    pub fn new(organisation: Digest, log: LogId) -> Self {
        let start = Fields::new("agora.directory/0").bytes(organisation.as_bytes()).done();
        Self {
            log,
            organisation,
            key: None,
            restorers: Vec::new(),
            people: BTreeMap::new(),
            agents: BTreeMap::new(),
            devices: BTreeMap::new(),
            ids: HashSet::new(),
            keys: HashSet::new(),
            digests: vec![sha384(&start)],
        }
    }

    /// Whether anyone can be let in on the word of this directory.
    pub fn settled(&self) -> bool {
        self.key.is_some() && self.restorers.is_empty()
    }

    /// Whether the lines of an earlier directory are being posted again.
    pub fn restoring(&self) -> bool {
        !self.restorers.is_empty()
    }

    /// How many lines counted after the first, and their digest. The first line
    /// names its log and the checkpoints come and go: without them, the same
    /// lines give the same digest in another log.
    pub fn checkpoint(&self) -> Checkpoint {
        let last = self.digests.len() - 1;
        let lines = Number::try_from(last as u64).expect("fewer lines than entries");
        Checkpoint { lines, digest: self.digests[last] }
    }

    /// The digest after so many lines, to compare with a directory read before.
    pub fn digest_after(&self, lines: Number) -> Option<Digest> {
        self.digests.get(usize::try_from(lines.get()).ok()?).copied()
    }

    /// Historical attribution only. This does not grant current signing rights.
    pub fn enrolled(&self, id: &DeviceId, at: EntryNumber) -> Option<&Device> {
        self.devices.get(id).filter(|d| d.enrolled <= at)
    }

    /// A device as the directory had it at this number: enrolled, not revoked.
    pub fn device(&self, id: &DeviceId, at: EntryNumber) -> Option<&Device> {
        self.enrolled(id, at).filter(|d| d.revoked.is_none_or(|r| r > at))
    }

    pub fn person(&self, id: &PersonId) -> Option<&Person> {
        self.people.get(id)
    }

    /// The devices of a person and the machines of their agents, revoked or not.
    pub fn devices(&self, of: &PersonId) -> impl Iterator<Item = (&DeviceId, &Device)> {
        self.devices.iter().filter(move |(_, device)| device.owner.person() == of)
    }

    /// The devices that stopped counting with this line.
    pub fn revoked_by(&self, line: EntryNumber) -> impl Iterator<Item = &DeviceId> {
        self.devices.iter().filter(move |(_, d)| d.revoked == Some(line)).map(|(id, _)| id)
    }

    /// Takes the next entry of the log. `holds` checks one signature: the key,
    /// what is signed, the signature. A refused line changes nothing.
    pub fn read(
        &mut self,
        entry: &Entry,
        holds: impl Fn(&[u8], &[u8], &[u8]) -> bool,
    ) -> Result<Statement, Rejected> {
        if entry.kind != Kind::Statement {
            return Err(Rejected::Kind);
        }
        let (format, rest) = encode::first(entry.payload.as_bytes()).ok_or(Rejected::Framing)?;
        if format != FORMAT.as_bytes() {
            let ours = format.starts_with(b"agora.directory/");
            return Err(if ours { Rejected::Format } else { Rejected::Framing });
        }
        let (bytes, rest) = encode::first(rest).ok_or(Rejected::Framing)?;
        let fields = encode::all(rest).ok_or(Rejected::Framing)?;
        let line = Line::read(bytes)?;
        let attached = line.attached();
        if fields.len() != attached.len() + line.by.len() {
            return Err(Rejected::Framing);
        }
        let (keys, signatures) = fields.split_at(attached.len());
        let own = |(key, name): (&&[u8], &Option<Digest>)| {
            key.len() == KEY_BYTES && name.is_none_or(|name| fingerprint(key) == name)
        };
        if !keys.iter().zip(&attached).all(own) {
            return Err(Rejected::Key);
        }
        // A line between two earlier ones would change every digest after it.
        // Those that name the log were signed for it: anyone may post them.
        let of_this_log = line.statement.of_one_log();
        if !of_this_log && self.restorers.last().is_some_and(|d| *d != entry.device) {
            return Err(Rejected::Early);
        }
        let signers = self.signers(&line, keys)?;
        self.fits(&line.statement)?;
        let signed = Line::to_sign(&self.organisation, bytes);
        let holds = |(key, signature): (&Vec<u8>, &&[u8])| {
            signature.len() == SIGNATURE_BYTES && holds(key, &signed, signature)
        };
        if !signers.iter().zip(signatures).all(holds) {
            return Err(Rejected::Signature);
        }
        self.apply(&line.statement, keys, entry.number);
        if !of_this_log {
            let last = self.checkpoint().digest;
            let next = Fields::new(LINE).bytes(last.as_bytes()).bytes(bytes).done();
            self.digests.push(sha384(&next));
        }
        Ok(line.statement)
    }

    /// The keys the signatures have to hold under, when these signers may sign
    /// this.
    fn signers(&self, line: &Line, attached: &[&[u8]]) -> Result<Vec<Vec<u8>>, Rejected> {
        let refused = Err(Rejected::Signer);
        let organisation = || self.key.clone().ok_or(Rejected::Signer).map(|k| vec![k]);
        match (&line.statement, &line.by[..]) {
            (Statement::Organisation { .. }, [Signer::Organisation]) => {
                Ok(vec![attached[0].to_vec()])
            }
            (Statement::Person { .. } | Statement::Checkpoint { .. }, [Signer::Organisation]) => {
                organisation()
            }
            (Statement::Revocation(_), [Signer::Organisation]) => organisation(),
            (Statement::Revocation(target), [Signer::Device(by)]) => {
                let (person, _, key) = self.hand(by)?;
                let whose = match target {
                    Target::Person(_) => None,
                    Target::Agent(a) => self.agents.get(a).map(|(p, _)| p),
                    Target::Device(d) => self.devices.get(d).map(|d| d.owner.person()),
                };
                if whose == Some(person) { Ok(vec![key]) } else { refused }
            }
            (Statement::Agent { person, .. }, [Signer::Device(by)]) => {
                let (whose, _, key) = self.hand(by)?;
                if whose == person { Ok(vec![key]) } else { refused }
            }
            (Statement::Device { person, .. }, [Signer::Device(by)]) => {
                let (whose, level, key) = self.hand(by)?;
                if whose == person && level == Level::Separate { Ok(vec![key]) } else { refused }
            }
            (Statement::Device { person, recovery: Some(_), .. }, [Signer::Recovery]) => {
                let code = attached[2];
                let known = self.people.get(person).map(|p| p.recovery);
                if known == Some(fingerprint(code)) { Ok(vec![code.to_vec()]) } else { refused }
            }
            (
                Statement::Device { person, recovery: Some(_), .. },
                [Signer::Device(one), Signer::Device(two)],
            ) => {
                let ((a, _, first), (b, _, second)) = (self.hand(one)?, self.hand(two)?);
                // Those who came later can be inventions of whoever holds the
                // organisation's key.
                let earlier =
                    |id| self.people.get(person).is_none_or(|p| self.people[id].at < p.at);
                if a != b && earlier(a) && earlier(b) { Ok(vec![first, second]) } else { refused }
            }
            _ => refused,
        }
    }

    /// A person's device that can still sign lines.
    fn hand(&self, id: &DeviceId) -> Result<(&PersonId, Level, Vec<u8>), Rejected> {
        let d = self.devices.get(id).filter(|d| d.revoked.is_none()).ok_or(Rejected::Signer)?;
        match (&d.owner, d.level, &d.authority) {
            (Owner::Person(p), Some(level), Some(key)) => Ok((p, level, key.clone())),
            _ => Err(Rejected::Signer),
        }
    }

    /// Whether the line has a place after those before it.
    fn fits(&self, s: &Statement) -> Result<(), Rejected> {
        let fresh = |keys: &[Digest]| {
            let each_once = keys.iter().collect::<HashSet<_>>().len() == keys.len();
            let new = each_once && keys.iter().all(|k| !self.keys.contains(k));
            if new { Ok(()) } else { Err(Rejected::Taken) }
        };
        let unused = |ids: &[&str]| {
            let each_once = ids.iter().collect::<HashSet<_>>().len() == ids.len();
            let new = each_once && ids.iter().all(|id| !self.ids.contains(*id));
            if new { Ok(()) } else { Err(Rejected::Taken) }
        };
        match s {
            Statement::Organisation { key, log, restorers } => {
                // An earlier line gives nothing back to a device that was
                // replaced, even one that comes for the first time.
                let goes_on = match &restorers[..] {
                    [] => self.restorers.is_empty(),
                    [named @ .., _] => named == self.restorers,
                };
                if *key != self.organisation || *log != self.log || !goes_on {
                    return Err(Rejected::Organisation);
                }
                // The key serves again only to name one more device.
                if self.restorers.is_empty() { fresh(&[*key]) } else { Ok(()) }
            }
            Statement::Person { person, own, recovery } => {
                unused(&[person.as_str(), own.device.as_str()])?;
                fresh(&[own.key, own.authority, *recovery])
            }
            Statement::Device { person, own, recovery } => {
                unused(&[own.device.as_str()])?;
                let mut keys = vec![own.key, own.authority];
                keys.extend(recovery);
                fresh(&keys)?;
                let there = self.people.get(person).is_some_and(|p| !p.revoked);
                if there { Ok(()) } else { Err(Rejected::Absent) }
            }
            Statement::Agent { agent, person, device, key } => {
                let known = self.agents.get(agent);
                match known {
                    Some((whose, _)) if whose == person => unused(&[device.as_str()])?,
                    _ => unused(&[agent.as_str(), device.as_str()])?,
                }
                fresh(&[*key])?;
                if known.is_some_and(|(_, revoked)| *revoked) {
                    return Err(Rejected::Absent);
                }
                Ok(())
            }
            Statement::Revocation(target) => {
                let there = match target {
                    Target::Person(p) => self.people.get(p).is_some_and(|p| !p.revoked),
                    Target::Agent(a) => self.agents.get(a).is_some_and(|(_, revoked)| !revoked),
                    Target::Device(d) => self.devices.get(d).is_some_and(|d| d.revoked.is_none()),
                };
                if there { Ok(()) } else { Err(Rejected::Absent) }
            }
            Statement::Checkpoint { log, read } => {
                if *log != self.log {
                    return Err(Rejected::Organisation);
                }
                if *read == self.checkpoint() { Ok(()) } else { Err(Rejected::Checkpoint) }
            }
        }
    }

    fn apply(&mut self, s: &Statement, keys: &[&[u8]], at: EntryNumber) {
        let mut enrol = |id: &DeviceId, owner, level, authority: Option<&[u8]>| {
            let device = Device {
                owner,
                key: keys[0].to_vec(),
                authority: authority.map(<[u8]>::to_vec),
                level,
                enrolled: at,
                revoked: None,
            };
            self.ids.insert(id.as_str().to_owned());
            self.devices.insert(id.clone(), device);
        };
        match s {
            Statement::Organisation { key, restorers, .. } => {
                self.key = Some(keys[0].to_vec());
                self.restorers.clone_from(restorers);
                self.keys.insert(*key);
            }
            Statement::Person { person, own, recovery } => {
                enrol(&own.device, Owner::Person(person.clone()), Some(own.level), Some(keys[1]));
                let (first_recovery, recovery) = (*recovery, *recovery);
                let new = Person { at, first_recovery, recovery, revoked: false };
                self.ids.insert(person.as_str().to_owned());
                self.people.insert(person.clone(), new);
                self.keys.extend([own.key, own.authority, recovery]);
            }
            Statement::Device { person, own, recovery } => {
                enrol(&own.device, Owner::Person(person.clone()), Some(own.level), Some(keys[1]));
                self.keys.extend([own.key, own.authority]);
                if let (Some(new), Some(p)) = (recovery, self.people.get_mut(person)) {
                    p.recovery = *new;
                    self.keys.insert(*new);
                }
            }
            Statement::Agent { agent, person, device, key } => {
                enrol(device, Owner::Agent(agent.clone(), person.clone()), None, None);
                self.ids.insert(agent.as_str().to_owned());
                self.agents.insert(agent.clone(), (person.clone(), false));
                self.keys.insert(*key);
            }
            Statement::Revocation(target) => self.revoke(target, at),
            Statement::Checkpoint { .. } => self.restorers.clear(),
        }
    }

    /// A person takes with them their agents and every device; an agent, its
    /// own.
    fn revoke(&mut self, target: &Target, at: EntryNumber) {
        match target {
            Target::Person(p) => {
                if let Some(person) = self.people.get_mut(p) {
                    person.revoked = true;
                }
                self.agents.values_mut().filter(|(whose, _)| whose == p).for_each(|a| a.1 = true);
            }
            Target::Agent(a) => {
                if let Some(agent) = self.agents.get_mut(a) {
                    agent.1 = true;
                }
            }
            Target::Device(_) => {}
        }
        for (id, device) in &mut self.devices {
            let gone = match target {
                Target::Person(p) => device.owner.person() == p,
                Target::Agent(a) => matches!(&device.owner, Owner::Agent(b, _) if a == b),
                Target::Device(d) => d == id,
            };
            if gone && device.revoked.is_none() {
                device.revoked = Some(at);
            }
        }
    }
}

impl Owner {
    pub fn person(&self) -> &PersonId {
        match self {
            Self::Person(p) | Self::Agent(_, p) => p,
        }
    }
}

/// Why a line counts for nothing. Every reader finds the same reason: the first
/// one that applies, in the order of `docs/directory.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// Not a `statement`.
    Kind,
    /// Another version of the format.
    Format,
    /// The payload is not the list this line asks for.
    Framing,
    /// Not strict JSON, or a field missing, null or not of its type.
    Malformed,
    /// A kind of line this version does not know.
    Unknown,
    /// An attached key that is not the one the line names.
    Key,
    /// Between the lines of an earlier directory, from another device than the
    /// one named to post them again.
    Early,
    /// These signers may not sign this.
    Signer,
    /// The line of another organisation, or for another log.
    Organisation,
    /// An identifier or a key that has served already.
    Taken,
    /// A person, an agent or a device that is unknown or revoked.
    Absent,
    /// Not the lines that came before.
    Checkpoint,
    /// A signature that does not hold.
    Signature,
}

impl Rejected {
    pub const ALL: [Self; 13] = [
        Self::Kind,
        Self::Format,
        Self::Framing,
        Self::Malformed,
        Self::Unknown,
        Self::Key,
        Self::Early,
        Self::Signer,
        Self::Organisation,
        Self::Taken,
        Self::Absent,
        Self::Checkpoint,
        Self::Signature,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kind => "kind",
            Self::Format => "format",
            Self::Framing => "framing",
            Self::Malformed => "malformed",
            Self::Unknown => "unknown",
            Self::Key => "key",
            Self::Early => "early",
            Self::Signer => "signer",
            Self::Organisation => "organisation",
            Self::Taken => "taken",
            Self::Absent => "absent",
            Self::Checkpoint => "checkpoint",
            Self::Signature => "signature",
        }
    }
}
