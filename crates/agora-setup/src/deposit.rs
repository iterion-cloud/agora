//! The public keys of a newcomer, on their way to the person who lets them in: a small log of
//! the relay that the two alone read, and a code that they compare aloud.

use crate::{
    enrol::Error,
    lines::{Invitation, Request, sha384},
    relay, signs,
};
use agora_awslc::AwsLc;
use agora_client::Transport;
use agora_contract::{
    Fields,
    directory::{Level, Line, Own, Owner, Signer, Statement},
    ids::{AgentId, DeviceId, Digest, EntryNumber, LogId, Payload, PersonId, RequestId},
    relay::{Append, Appended, Audience, Chain, CreateLog, Grant, Kind, Log, Role, read},
};
use agora_core::{
    directory::{By, Ledger},
    ids::{self, Drawn},
    keys::{Code, Key, Machine, Organisation, PersonDevice},
};
use serde::{Deserialize, Serialize};
use std::ops::ControlFlow;

/// 160 bits: 8 groups of 4 signs.
const CALL_BYTES: usize = 20;
/// A deposit comes first in its log. Whoever fills that log does not fill the memory of the host.
const ENTRIES: usize = 64;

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

    fn read(payload: &Payload) -> Result<Self, Error> {
        read(payload.as_bytes()).map_err(|_| Error::Deposit)
    }

    pub(crate) fn device(&self) -> &DeviceId {
        let (Self::Person { device, .. } | Self::Machine { device, .. }) = self;
        device
    }

    /// See `Opened::add_machine`.
    pub(crate) fn add_machine(
        &self,
        ledger: &Ledger,
        by: &PersonDevice,
        person: &PersonId,
        agent: &AgentId,
    ) -> Result<Append, Error> {
        let Self::Machine { device, key: day } = self else {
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
        let line = ledger.post(&AwsLc, &by.id, &line, &[&day], &[By::Device(by)]);
        line.map_err(|why| Error::unsigned(ledger, why))
    }

    /// `host` is the person who invites.
    pub(crate) fn entered(
        &self,
        ledger: &Ledger,
        host: &PersonId,
    ) -> Result<Option<Entered>, Error> {
        let last = EntryNumber::try_from(ledger.position().number.get()).ok();
        let Some(found) = last.and_then(|last| ledger.enrolled(self.device(), last)) else {
            return Ok(None);
        };
        // A line of a restore that is not over may be gone in the next one.
        if !ledger.settled() {
            return Err(Error::Unsettled);
        }
        let mut code_replaced = false;
        let asked = match (self, &found.owner) {
            (Self::Person { level, key, authority, recovery, .. }, Owner::Person(person)) => {
                let person = ledger.person(person).ok_or(Error::Misnamed)?;
                code_replaced = person.recovery != *recovery;
                found.key == key.as_bytes()
                    && found.authority.as_deref() == Some(authority.as_bytes())
                    && found.level == Some(*level)
                    && person.first_recovery == *recovery
                    // Not one more device of someone who was there.
                    && person.at == found.enrolled
            }
            (Self::Machine { key, .. }, Owner::Agent(_, person)) => {
                found.key == key.as_bytes() && person == host
            }
            _ => false,
        };
        if !asked {
            return Err(Error::Misnamed);
        }
        if found.revoked.is_some() {
            return Err(Error::Revoked);
        }
        Ok(Some(Entered { owner: found.owner.clone(), code_replaced }))
    }
}

fn digest(deposited: &Payload) -> Digest {
    sha384(&Fields::new("agora.deposit/0").bytes(deposited.as_bytes()).done()).into()
}

/// The same on both screens when the invitation and the answer came as they were sent.
fn call_code(invitation: &Invitation, deposit: &Digest) -> String {
    let Invitation { relay, organisation, directory, account, person } = invitation;
    let signed = Fields::new("agora.call/0")
        .bytes(relay.as_str().as_bytes())
        .bytes(organisation.as_bytes())
        .bytes(directory.as_str().as_bytes())
        .bytes(account.as_str().as_bytes())
        .bytes(person.as_str().as_bytes())
        .bytes(deposit.as_bytes())
        .done();
    let mut code = String::new();
    signs::groups(&sha384(&signed)[..CALL_BYTES], &mut code);
    code
}

/// The side of the newcomer. It holds no secret: keep it on the disk before `send`, and send it
/// again after any stop. The relay knows its requests, so nothing is made twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    invitation: Invitation,
    create: RequestId,
    append: RequestId,
    deposit: Payload,
}

impl Presentation {
    /// The answer to this invitation, as it was read.
    pub fn new(invitation: &Invitation, deposit: &Deposit) -> Result<Self, Drawn> {
        let bytes = serde_json::to_vec(deposit).expect("a deposit is JSON");
        Ok(Self {
            invitation: invitation.clone(),
            create: ids::request(&AwsLc)?,
            append: ids::request(&AwsLc)?,
            deposit: bytes.try_into().expect("a deposit is not empty"),
        })
    }

    /// Leaves the keys where the host alone reads them, and answers the line to send back.
    pub fn send(&self, t: &impl Transport, device: &DeviceId) -> Result<Request, Error> {
        if Deposit::read(&self.deposit)?.device() != device {
            return Err(Error::OtherDevice);
        }
        let own = relay::connect(t, device)?.account;
        let host = &self.invitation.account;
        let new = CreateLog { request: self.create.clone(), audience: Audience::Members };
        let Log { log, closed, .. } = relay::post(t, "/v0/logs", &new)?;
        let append = Append {
            request: self.append.clone(),
            kind: Kind::Join,
            cites: Chain::start(&log).position(),
            payload: self.deposit.clone(),
        };
        relay::post::<Appended>(t, &format!("/v0/logs/{log}/entries"), &append)?;
        // An account that names itself a member would no longer administer the log. Nobody has to
        // read one that is closed.
        if own != *host && !closed {
            let member = serde_json::to_vec(&Grant { role: Role::Member }).expect("a role is JSON");
            let path = format!("/v0/logs/{log}/access/{host}");
            relay::exchange(t, "PUT", &path, Some(&member), 204)?;
        }
        Ok(Request { log, deposit: digest(&self.deposit) })
    }

    /// What to read aloud.
    pub fn call_code(&self) -> String {
        call_code(&self.invitation, &digest(&self.deposit))
    }

    /// Whether the directory says of this device what was deposited and nothing else. Nothing as
    /// long as it is not there. Any member can have a line written about a device whose public key
    /// they know, so only this tells that the newcomer is in.
    pub fn entered(&self, ledger: &Ledger) -> Result<Option<Entered>, Error> {
        Deposit::read(&self.deposit)?.entered(ledger, &self.invitation.person)
    }
}

/// The newcomer is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entered {
    pub owner: Owner,
    /// The recovery code of the person is no longer the one of the deposit. Ask them whether they
    /// replaced it.
    pub code_replaced: bool,
}

/// Closes the log of a deposit, once the newcomer `entered`. It may be done again.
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
        let (mut found, mut seen) = (None, 0);
        relay::walk(t, &request.log, |entry| {
            seen += 1;
            found = Some(entry.payload).filter(|payload| digest(payload) == request.deposit);
            let enough = found.is_some() || seen == ENTRIES;
            Ok(if enough { ControlFlow::Break(()) } else { ControlFlow::Continue(()) })
        })?;
        let other = if seen == 0 { Error::Empty } else { Error::Swapped };
        let payload = found.ok_or(other)?;
        Ok(Self { deposit: Deposit::read(&payload)?, digest: digest(&payload) })
    }

    pub fn deposit(&self) -> &Deposit {
        &self.deposit
    }

    /// What to compare with the screen of the newcomer, before anything is signed: aloud between
    /// two people, from one screen to the other for a machine of one's own. `sent` is the
    /// invitation that this device kept when it sent it, and `ledger` the directory of the host.
    pub fn call_code(&self, sent: &Invitation, ledger: &Ledger) -> Result<String, Error> {
        if sent.organisation != *ledger.organisation() {
            return Err(Error::OtherInvitation);
        }
        Ok(call_code(sent, &self.digest))
    }

    /// As `Presentation::entered`, for the screen of the host, who is this person: before it says
    /// that the newcomer is in, and when a line is refused as `taken`.
    pub fn entered(&self, ledger: &Ledger, host: &PersonId) -> Result<Option<Entered>, Error> {
        self.deposit.entered(ledger, host)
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
        if organisation.0.key.fingerprint() != *ledger.organisation() {
            return Err(Error::OtherPaper);
        }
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
        let line = ledger.post(&AwsLc, poster, &line, &[&day, &authority], &by);
        line.map_err(|why| Error::unsigned(ledger, why))
    }

    /// The line that lets this machine run an agent of `person`, signed by one of their devices.
    pub fn add_machine(
        &self,
        ledger: &Ledger,
        by: &PersonDevice,
        person: &PersonId,
        agent: &AgentId,
    ) -> Result<Append, Error> {
        self.deposit.add_machine(ledger, by, person, agent)
    }
}
