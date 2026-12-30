//! The public keys of a newcomer, on their way to the person who lets them in: a small log of
//! the relay that the two alone read, and a code that they compare aloud.

use crate::{
    enrol::Error,
    lines::{Request, sha384},
    relay, signs,
};
use agora_awslc::AwsLc;
use agora_client::Transport;
use agora_contract::{
    Fields,
    directory::{Level, Line, Own, Signer, Statement},
    ids::{AccountId, AgentId, DeviceId, Digest, LogId, Payload, PersonId, RequestId},
    relay::{Append, Appended, Audience, Chain, CreateLog, Grant, Kind, Log, Role, read},
};
use agora_core::{
    directory::{By, Ledger},
    ids::{self, Drawn},
    keys::{Code, Key, Machine, Organisation, PersonDevice},
};
use serde::{Deserialize, Serialize};

/// 160 bits: 8 groups of 4 signs.
const CALL_BYTES: usize = 20;

/// What a newcomer shows of their device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Deposit {
    /// The first device of a person.
    Person {
        device: DeviceId,
        level: Level,
        key: Payload,
        authority: Payload,
        /// The fingerprint of the key of their recovery code.
        recovery: Digest,
    },
    /// A machine where an agent runs.
    Machine { device: DeviceId, key: Payload },
}

fn public(key: &Key) -> Payload {
    key.as_bytes().to_vec().try_into().expect("a key is not empty")
}

fn key(bytes: &Payload) -> Result<Key, Error> {
    Key::from_bytes(bytes.as_bytes()).map_err(|_| Error::Deposit)
}

impl Deposit {
    pub fn person(own: &PersonDevice, recovery: &Code) -> Self {
        Self::Person {
            device: own.id.clone(),
            level: own.level,
            key: public(&own.key.key),
            authority: public(&own.authority.key),
            recovery: recovery.0.key.fingerprint(),
        }
    }

    pub fn machine(machine: &Machine) -> Self {
        Self::Machine { device: machine.id.clone(), key: public(&machine.key.key) }
    }
}

fn digest(deposited: &Payload) -> Digest {
    sha384(&Fields::new("agora.deposit/0").bytes(deposited.as_bytes()).done()).into()
}

/// The same on both screens when the invitation and the answer came as they were sent.
fn call_code(organisation: &Digest, deposit: &Digest) -> String {
    let signed =
        Fields::new("agora.call/0").bytes(organisation.as_bytes()).bytes(deposit.as_bytes()).done();
    let mut code = String::new();
    signs::groups(&sha384(&signed)[..CALL_BYTES], &mut code);
    code
}

/// The side of the newcomer. It holds no secret: keep it on the disk before `send`, and send it
/// again after any stop. The relay knows its requests, so nothing is made twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    host: AccountId,
    create: RequestId,
    append: RequestId,
    deposit: Payload,
}

impl Presentation {
    /// For the account that invites.
    pub fn new(host: &AccountId, deposit: &Deposit) -> Result<Self, Drawn> {
        let bytes = serde_json::to_vec(deposit).expect("a deposit is JSON");
        Ok(Self {
            host: host.clone(),
            create: ids::request(&AwsLc)?,
            append: ids::request(&AwsLc)?,
            deposit: bytes.try_into().expect("a deposit is not empty"),
        })
    }

    /// Leaves the keys where the host alone reads them, and answers the line to send back.
    pub fn send(&self, t: &impl Transport, device: &DeviceId) -> Result<Request, Error> {
        let own = relay::connect(t, device)?.account;
        let new = CreateLog { request: self.create.clone(), audience: Audience::Members };
        let log = relay::post::<Log>(t, "/v0/logs", &new)?.log;
        // An account that names itself a member would no longer administer the log.
        if own != self.host {
            let member = serde_json::to_vec(&Grant { role: Role::Member }).expect("a role is JSON");
            let path = format!("/v0/logs/{log}/access/{}", self.host);
            relay::exchange(t, "PUT", &path, Some(&member), 204)?;
        }
        let append = Append {
            request: self.append.clone(),
            kind: Kind::Join,
            cites: Chain::start(&log).position(),
            payload: self.deposit.clone(),
        };
        relay::post::<Appended>(t, &format!("/v0/logs/{log}/entries"), &append)?;
        Ok(Request { log, deposit: digest(&self.deposit) })
    }

    /// What to read aloud, with the organisation of the invitation.
    pub fn call_code(&self, organisation: &Digest) -> String {
        call_code(organisation, &digest(&self.deposit))
    }
}

/// Closes the log of a deposit, once the newcomer sees their line in the directory. It may be
/// done again.
pub fn close(t: &impl Transport, device: &DeviceId, log: &LogId) -> Result<(), Error> {
    relay::connect(t, device)?;
    relay::exchange(t, "DELETE", &format!("/v0/logs/{log}"), None, 204)?;
    Ok(())
}

/// The side of the host: what a newcomer deposited, as it was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    deposit: Deposit,
    digest: Digest,
}

impl Opened {
    /// Reads what the line names. The place of an entry proves nothing, so the one that is taken
    /// is the one with the digest of the line.
    pub fn read(t: &impl Transport, device: &DeviceId, request: &Request) -> Result<Self, Error> {
        relay::connect(t, device)?;
        let mut entries = relay::entries(t, &request.log)?.into_iter();
        let entry = entries.find(|entry| digest(&entry.payload) == request.deposit);
        let payload = entry.ok_or(Error::Swapped)?.payload;
        let deposit = read(payload.as_bytes()).map_err(|_| Error::Deposit)?;
        Ok(Self { deposit, digest: digest(&payload) })
    }

    pub fn deposit(&self) -> &Deposit {
        &self.deposit
    }

    /// What to compare aloud, with the organisation of this device's own directory. Between two
    /// people, sign nothing before they agree.
    pub fn call_code(&self, organisation: &Digest) -> String {
        call_code(organisation, &self.digest)
    }

    /// The line that lets this person in, to give to `enrol::post`.
    pub fn enrol(
        &self,
        ledger: &Ledger,
        poster: &DeviceId,
        organisation: &Organisation,
        person: &PersonId,
    ) -> Result<Append, Error> {
        let Deposit::Person { device, level, key: day, authority, recovery } = &self.deposit else {
            return Err(Error::Machine);
        };
        let (day, authority) = (key(day)?, key(authority)?);
        let own = Own {
            device: device.clone(),
            level: *level,
            key: day.fingerprint(),
            authority: authority.fingerprint(),
        };
        let statement = Statement::Person { person: person.clone(), own, recovery: *recovery };
        let line = Line { statement, by: vec![Signer::Organisation] };
        let by = [By::Organisation(organisation)];
        ledger.post(&AwsLc, poster, &line, &[&day, &authority], &by).map_err(Error::Unsigned)
    }

    /// The line that lets this machine run an agent of `person`, signed by one of their devices.
    pub fn add_machine(
        &self,
        ledger: &Ledger,
        by: &PersonDevice,
        person: &PersonId,
        agent: &AgentId,
    ) -> Result<Append, Error> {
        let Deposit::Machine { device, key: day } = &self.deposit else {
            return Err(Error::Person);
        };
        let day = key(day)?;
        let statement = Statement::Agent {
            agent: agent.clone(),
            person: person.clone(),
            device: device.clone(),
            key: day.fingerprint(),
        };
        let line = Line { statement, by: vec![Signer::Device(by.id.clone())] };
        ledger.post(&AwsLc, &by.id, &line, &[&day], &[By::Device(by)]).map_err(Error::Unsigned)
    }
}
