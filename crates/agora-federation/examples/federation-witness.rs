//! Synthetic interop witness. Stdio of one trusted local test, no listener.
//! Never load user keys. Never output private keys, notes or input errors.
use agora_awslc::AwsLc;
use agora_contract::ids::{LogId, Number, RequestId};
use agora_core::keys::{Key, Pair, SIGNATURE_BYTES, holds};
use agora_federation::request::{self, Identity, Operation};
use agora_federation::{Action, Envelope, Right};
use agora_federation::{
    Challenge, Channel, Endpoint, Error, Event, Op, Pairing, Peer, Role, Scope, SignedEvent, Status,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use openmls_traits::random::OpenMlsRand;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};
use tempfile::{TempDir, tempdir};
use zeroize::Zeroizing;

const MAX_DATA: usize = 8 << 20;
const MAX_LINE: u64 = 12 << 20;
const NOTE: &[u8] = b"Agora synthetic shared note";

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Command {
    Start {
        role: Role,
    },
    Init {
        host: String,
        peer: String,
        log: LogId,
        expires: u64,
        remote_operator_key: String,
        remote_device_key: String,
    },
    Consent {
        now: u64,
        event: Event,
    },
    Invite {
        package: String,
    },
    Join {
        welcome: String,
    },
    Acknowledge {
        package: String,
    },
    Status {
        challenge: Challenge,
    },
    Seal {
        consent: Option<String>,
        now: u64,
        event: Event,
    },
    Observe {
        proof: SignedEvent,
    },
    Validate {
        proof: SignedEvent,
    },
    Reopen,
    Abandon {
        event: Event,
    },
    Ready {
        now: u64,
        event: Event,
    },
    VerifyReady {
        now: u64,
        event: Event,
        signature: String,
    },
    Prove {
        sender: Role,
        data: String,
    },
    Check {
        sender: Role,
        data: String,
        signature: String,
    },
    Wire {
        sender: Role,
        caller: Identity,
        nonce: String,
        #[serde(default)]
        after: Number,
        note: Option<Box<agora_contract::relay::Append>>,
        now: u64,
    },
    Encrypt(Note),
    Decrypt(Note),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    sender: Role,
    request: RequestId,
    cites: agora_contract::relay::Position,
    now: u64,
    log: LogId,
    invite: String,
    principal: String,
    device: String,
    membership: String,
    epoch: u64,
    live: bool,
    payload: Option<String>,
}

fn decode(data: &str) -> Result<Vec<u8>, Error> {
    if data.is_empty() || data.len() > MAX_DATA.div_ceil(3) * 4 {
        return Err(Error::Scope);
    }
    STANDARD.decode(data).ok().filter(|v| v.len() <= MAX_DATA).ok_or(Error::Scope)
}

fn generate() -> Result<Pair, Error> {
    Pair::generate(&AwsLc).map_err(|_| Error::Proof)
}

/// A test process owns just one side of the pairing. The coordinator
/// exchanges only public keys at startup, before any invitation.
struct Local {
    role: Role,
    operator: Pair,
    device: Pair,
}

impl Local {
    fn require(&self, role: Role) -> Result<(), Error> {
        (self.role == role).then_some(()).ok_or(Error::Scope)
    }

    fn attest(&self, peer: &Peer) -> Result<Endpoint, Error> {
        Endpoint::new(peer, self.role, self.device.clone(), |data| {
            self.operator.seed.sign(&AwsLc, data).map_err(|_| Error::Proof)
        })
    }

    fn sign_event(&self, event: &Event) -> Result<String, Error> {
        let data = event.to_sign(self.role);
        Ok(STANDARD.encode(self.operator.seed.sign(&AwsLc, &data).map_err(|_| Error::Proof)?))
    }

    fn status(&self, challenge: &Challenge) -> Option<Status> {
        let own = challenge.sign(self.role, &self.operator.seed).ok()?;
        // Simulate the other operator's independent live check over the
        // test pipes. This message never carries note text or a private key.
        write_reply(&json!({"status_request":challenge})).ok()?;
        let answer: Answer = serde_json::from_slice(&read_line().ok()?).ok()?;
        if !answer.ok {
            return None;
        }
        let other = answer.signature?;
        let (host_signature, peer_signature) = match self.role {
            Role::Host => (own, other),
            Role::Peer => (other, own),
        };
        Some(Status { host_signature, peer_signature })
    }
}

#[derive(Deserialize)]
struct Answer {
    ok: bool,
    signature: Option<String>,
}

fn input(data: &str) -> Result<Vec<u8>, Error> {
    let bytes = decode(data)?;
    if !agora_federation::request::canonical_input(&bytes) {
        return Err(Error::Scope);
    }
    Ok(bytes)
}

struct Witness {
    peer: Option<Peer>,
    pairing: Pairing,
    local: Local,
    remote_device: Key,
    key: Zeroizing<[u8; 32]>,
    dir: TempDir,
    pending: Option<SignedEvent>,
    group: Option<Channel>,
}

impl Witness {
    fn init(local: Local, pairing: Pairing, remote_device: Key) -> Result<Self, Error> {
        if remote_device == local.device.key {
            return Err(Error::Conflict);
        }
        let key = Zeroizing::new(AwsLc.random_array().map_err(|_| Error::Proof)?);
        let dir = tempdir().map_err(|_| Error::Denied)?;
        let peer = Peer::create(dir.path(), *key, pairing.clone())?;
        Ok(Self {
            peer: Some(peer),
            pairing,
            local,
            remote_device,
            key,
            dir,
            pending: None,
            group: None,
        })
    }

    fn seal(
        &mut self,
        event: Event,
        now: u64,
        consent: Option<String>,
    ) -> Result<SignedEvent, Error> {
        self.local.require(Role::Host)?;
        if consent.is_some() != (event.op == Op::Accept) {
            return Err(Error::Proof);
        }
        let peer = self.peer.as_mut().ok_or(Error::Denied)?;
        if let Some(pending) = &self.pending {
            return (pending.event == event).then(|| pending.clone()).ok_or(Error::Conflict);
        }
        peer.propose(&event, now)?;
        let proof = SignedEvent {
            host_signature: self.local.sign_event(&event)?,
            peer_signature: consent.unwrap_or_default(),
            event,
        };
        proof.verify(&self.pairing)?;
        self.pending = Some(proof.clone());
        Ok(proof)
    }

    fn observe(&mut self, proof: SignedEvent) -> Result<Option<String>, Error> {
        let peer = self.peer.as_mut().ok_or(Error::Denied)?;
        let old = peer.head();
        let seen = peer.observe(&proof);
        // Recorded evidence retires the persisted group. A refusal that
        // changed nothing keeps it, so the store decides, not the outcome.
        if self.group.as_ref().is_some_and(|g| g.check(peer).is_err()) {
            self.group = None;
        }
        let moved = peer.head() != old;
        seen?;
        if self.pending.as_ref().is_some_and(|p| p.event == proof.event) {
            self.pending = None;
        }
        if self.local.role == Role::Peer && moved && proof.event.op == Op::Accept {
            let package = self.local.attest(peer)?.package(peer)?;
            return Ok(Some(STANDARD.encode(package)));
        }
        Ok(None)
    }

    fn remote_status(&mut self, challenge: &Challenge) -> Result<String, Error> {
        self.local.require(challenge.caller.other())?;
        let peer = self.peer.as_mut().ok_or(Error::Denied)?;
        // Both fixtures use a fixed clock independent of the challenge.
        const NOW: u64 = 100;
        peer.check_time(NOW)?;
        // Sign for the durable admission and group, never for a retired handle.
        let retired = self.group.as_ref().is_none_or(|g| g.check(peer).is_err());
        let event = &peer.latest().ok_or(Error::Denied)?.event;
        if retired
            || challenge.now != NOW
            || challenge.head != peer.head()
            || self.pending.is_some()
            || event.expires <= NOW
            || self.pairing.expires <= NOW
            || (challenge.action == Action::Append
                && challenge.caller == Role::Peer
                && event.right != Right::Write)
        {
            return Err(Error::Suspended);
        }
        challenge.sign(self.local.role, &self.local.operator.seed)
    }

    fn note(&mut self, note: Note, decrypt: bool) -> Result<Option<String>, Error> {
        if self.pending.is_some() {
            return Err(Error::Suspended);
        }
        let Note {
            sender,
            request,
            cites,
            now,
            log,
            invite,
            principal,
            device,
            membership,
            epoch,
            live,
            payload,
        } = note;
        self.local.require(if decrypt { sender.other() } else { sender })?;
        let scope = Scope { log, invite, principal, device, membership, epoch };
        let envelope = Envelope { request, cites };
        let peer = self.peer.as_mut().ok_or(Error::Denied)?;
        let group = self.group.as_ref().ok_or(Error::Denied)?;
        let status = |c: &Challenge| if live { self.local.status(c) } else { None };
        match (decrypt, payload) {
            (false, None) => Ok(Some(
                STANDARD.encode(group.encrypt(peer, &scope, &envelope, now, NOTE, status)?),
            )),
            (true, Some(data)) => {
                if group.decrypt(peer, &scope, &envelope, now, &decode(&data)?, status)? != NOTE {
                    return Err(Error::Proof);
                }
                Ok(None)
            }
            _ => Err(Error::Scope),
        }
    }

    fn run(&mut self, command: Command) -> Result<Value, Error> {
        let mut reply = json!({"ok":true});
        let peer = self.peer.as_mut().ok_or(Error::Denied)?;
        match command {
            Command::Start { .. } | Command::Init { .. } => return Err(Error::Denied),
            Command::Status { challenge } => {
                reply["signature"] = json!(self.remote_status(&challenge)?);
            }
            Command::Consent { event, now } => {
                self.local.require(Role::Peer)?;
                if event.op != Op::Accept {
                    return Err(Error::Denied);
                }
                peer.propose(&event, now)?;
                reply["signature"] = json!(self.local.sign_event(&event)?);
            }
            Command::Invite { package } => {
                self.local.require(Role::Host)?;
                let (group, welcome) = self.local.attest(peer)?.invite(peer, &decode(&package)?)?;
                self.group = Some(group);
                reply["payload"] = json!(STANDARD.encode(welcome));
            }
            Command::Join { welcome } => {
                self.local.require(Role::Peer)?;
                let endpoint = Endpoint::resume(peer, self.local.device.clone())?;
                self.group = Some(endpoint.join(peer, &decode(&welcome)?)?);
            }
            Command::Acknowledge { package } => {
                self.local.require(Role::Host)?;
                self.group
                    .as_ref()
                    .ok_or(Error::Denied)?
                    .acknowledge_welcome(peer, &decode(&package)?)?;
            }
            Command::Seal { now, event, consent } => {
                reply["proof"] = json!(self.seal(event, now, consent)?)
            }
            Command::Observe { proof } => reply["payload"] = json!(self.observe(proof)?),
            Command::Validate { proof } => proof.verify(&self.pairing)?,
            Command::Ready { now, event } => {
                self.local.require(Role::Host)?;
                reply["signature"] = json!(peer.ready(&event, &self.local.device, now)?);
            }
            Command::VerifyReady { now, event, signature } => {
                self.local.require(Role::Host)?;
                peer.verify_ready(&event, &self.local.device.key, &signature, now)?;
            }
            Command::Abandon { event } => {
                if self.pending.as_ref().is_none_or(|p| p.event != event)
                    || peer.head() != event.previous
                    || matches!(event.op, Op::Withdraw | Op::Cancel)
                {
                    return Err(Error::Conflict);
                }
                self.pending = None;
            }
            Command::Reopen => {
                self.group = None;
                let old = self.peer.take().ok_or(Error::Denied)?.head();
                let peer = Peer::open(self.dir.path(), *self.key, self.pairing.clone())?;
                if old != peer.head() {
                    return Err(Error::Conflict);
                }
                // The evidence stays readable whatever happens to the group.
                self.peer = Some(peer);
                let peer = self.peer.as_mut().ok_or(Error::Denied)?;
                if peer.latest().is_some_and(|p| p.event.op == Op::Accept) {
                    // A gap or a conflict survives the restart and suspends the
                    // group without making the evidence unreadable.
                    match Channel::open(peer, self.local.role, self.local.device.clone()) {
                        Ok(group) => self.group = Some(group),
                        Err(Error::Denied | Error::Behind | Error::Conflict) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            Command::Prove { sender, data } => {
                self.local.require(sender)?;
                let proof = self
                    .local
                    .device
                    .seed
                    .sign(&AwsLc, &input(&data)?)
                    .map_err(|_| Error::Proof)?;
                reply["signature"] = json!(STANDARD.encode(proof));
            }
            Command::Check { sender, data, signature } => {
                let key = if sender == self.local.role {
                    &self.local.device.key
                } else {
                    &self.remote_device
                };
                if signature.len() != SIGNATURE_BYTES.div_ceil(3) * 4
                    || !holds(&AwsLc, key.as_bytes(), &input(&data)?, &decode(&signature)?)
                {
                    return Err(Error::Proof);
                }
            }
            Command::Wire { sender, caller, nonce, note, now, after } => {
                self.local.require(sender)?;
                let event = &peer.latest().ok_or(Error::Denied)?.event;
                let scope = Scope::from(event);
                if self.pending.is_some()
                    || self.group.is_none()
                    || caller.origin
                        != (if sender == Role::Host { &event.host } else { &event.peer }).as_str()
                {
                    return Err(Error::Scope);
                }
                let operation = match note {
                    None => request::Command::Read(after),
                    Some(n) if after == 0.into() => request::Command::Append(*n),
                    _ => return Err(Error::Scope),
                };
                let nonce = decode(&nonce)?.try_into().map_err(|_| Error::Scope)?;
                let op = Operation::prepare(peer, &scope, caller, operation, nonce)?;
                let signed =
                    op.encode(peer, &self.local.device.seed, now, |c| self.local.status(c))?;
                reply["payload"] = json!(STANDARD.encode(signed));
            }
            Command::Encrypt(note) => reply["payload"] = json!(self.note(note, false)?),
            Command::Decrypt(note) => {
                self.note(note, true)?;
            }
        }
        let peer = self.peer.as_ref().ok_or(Error::Denied)?;
        reply["head"] = json!(peer.head());
        reply["epoch"] = json!(peer.epoch());
        Ok(reply)
    }
}

#[derive(Default)]
struct Process {
    local: Option<Local>,
    current: Option<Witness>,
}

impl Process {
    fn run(&mut self, command: Command) -> Result<Value, Error> {
        if let Some(witness) = &mut self.current {
            return witness.run(command);
        }
        match command {
            Command::Start { role } if self.local.is_none() => {
                let local = Local { role, operator: generate()?, device: generate()? };
                let reply = json!({"ok":true,
                    "operator_key":STANDARD.encode(local.operator.key.as_bytes()),
                    "device_key":STANDARD.encode(local.device.key.as_bytes())});
                self.local = Some(local);
                Ok(reply)
            }
            Command::Init { host, peer, log, expires, remote_operator_key, remote_device_key } => {
                let local = self.local.take().ok_or(Error::Denied)?;
                let public = |s: &str| Key::from_bytes(&decode(s)?).map_err(|_| Error::Proof);
                let remote = public(&remote_operator_key)?;
                let own = local.operator.key.clone();
                let (host_key, peer_key) = match local.role {
                    Role::Host => (own, remote),
                    Role::Peer => (remote, own),
                };
                let pairing = Pairing { host, peer, log, expires, host_key, peer_key };
                let reply = json!({"ok":true, "host_pin":pairing.host_key.fingerprint(),
                                    "peer_pin":pairing.peer_key.fingerprint()});
                self.current = Some(Witness::init(local, pairing, public(&remote_device_key)?)?);
                Ok(reply)
            }
            _ => Err(Error::Denied),
        }
    }
}

fn read_line() -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let size = io::stdin().lock().take(MAX_LINE).read_until(b'\n', &mut line)?;
    if size == 0 || !line.ends_with(b"\n") {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(line)
}

fn write_reply(reply: &Value) -> io::Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{reply}")?;
    output.flush()
}

fn main() -> io::Result<()> {
    let mut process = Process::default();
    while let Ok(line) = read_line() {
        let reply = serde_json::from_slice::<Command>(&line)
            .ok()
            .and_then(|c| process.run(c).ok())
            .unwrap_or_else(|| json!({"ok":false}));
        write_reply(&reply)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Two witnesses that observed the same admission. The guest's package
    // is ready and no group is built yet.
    fn accepted() -> (Witness, Witness, Event, Event, Pair, String) {
        let local =
            Local { role: Role::Peer, operator: generate().unwrap(), device: generate().unwrap() };
        let host =
            Local { role: Role::Host, operator: generate().unwrap(), device: generate().unwrap() };
        let vector: Value =
            serde_json::from_slice(include_bytes!("../../../federation/vectors/event.json"))
                .unwrap();
        let mut accept: Event = serde_json::from_value(vector["event"].clone()).unwrap();
        accept.time = 100;
        let invite =
            Event { seq: 1, previous: [0; 48].into(), op: Op::Invite, epoch: 0, ..accept.clone() };
        assert_eq!(invite.digest(), accept.previous);
        let pairing = Pairing {
            host: accept.host.clone(),
            peer: accept.peer.clone(),
            log: accept.log.clone(),
            host_key: host.operator.key.clone(),
            peer_key: local.operator.key.clone(),
            expires: 9999,
        };
        let mut b = Witness::init(local, pairing.clone(), host.device.key.clone()).unwrap();
        let mut a = Witness::init(host, pairing, b.local.device.key.clone()).unwrap();
        let operator = a.local.operator.clone();
        let mut package = None;
        for event in [&invite, &accept] {
            let proof = SignedEvent::sign(
                event,
                &operator.seed,
                (event.op == Op::Accept).then_some(&b.local.operator.seed),
            )
            .unwrap();
            a.observe(proof.clone()).unwrap();
            package = b.observe(proof).unwrap();
        }
        (a, b, invite, accept, operator, package.unwrap())
    }

    fn join(a: &mut Witness, b: &mut Witness, package: String) {
        let welcome = a.run(Command::Invite { package }).unwrap();
        b.run(Command::Join { welcome: welcome["payload"].as_str().unwrap().into() }).unwrap();
    }

    fn challenge_for(accept: &Event) -> Challenge {
        Challenge {
            head: accept.digest(),
            caller: Role::Host,
            action: Action::Read,
            request: agora_core::ids::request(&AwsLc).unwrap(),
            now: 100,
            nonce: agora_core::ids::request(&AwsLc).unwrap(),
        }
    }

    fn withdrawal(accept: &Event) -> Event {
        Event { seq: 3, previous: accept.digest(), op: Op::Withdraw, ..accept.clone() }
    }

    // Deliver evidence to a witness with a real, previously usable group.
    // The historical prefix may stay unchanged even when that group retires.
    fn admission() -> (Witness, Event, Event, Pair, Challenge) {
        let (mut a, mut b, invite, accept, operator, package) = accepted();
        join(&mut a, &mut b, package);
        let challenge = challenge_for(&accept);
        assert!(b.remote_status(&challenge).is_ok());
        (b, invite, accept, operator, challenge)
    }

    #[test]
    fn a_refused_proof_keeps_the_usable_group() {
        let (mut b, _, accept, operator, challenge) = admission();
        // A wrong signature is refused before anything is recorded.
        let mut forged = SignedEvent::sign(&withdrawal(&accept), &operator.seed, None).unwrap();
        let first = if forged.host_signature.starts_with('A') { "B" } else { "A" };
        forged.host_signature.replace_range(..1, first);
        assert!(matches!(b.observe(forged), Err(Error::Proof)));
        assert!(b.remote_status(&challenge).is_ok());
    }

    #[test]
    fn reopen_waits_for_a_group_that_is_not_built_yet() {
        let (mut a, mut b, _, accept, _, package) = accepted();
        let challenge = challenge_for(&accept);
        // Either side may stop between the acceptance and the group.
        a.run(Command::Reopen).unwrap();
        b.run(Command::Reopen).unwrap();
        assert!(b.remote_status(&challenge).is_err());
        join(&mut a, &mut b, package);
        assert!(b.remote_status(&challenge).is_ok());
    }

    #[test]
    fn status_waits_for_missing_evidence() {
        let (mut b, _, accept, operator, challenge) = admission();
        let withdraw = Event { seq: 3, previous: accept.digest(), op: Op::Withdraw, ..accept };
        let resume = Event {
            seq: 4,
            previous: withdraw.digest(),
            op: Op::Resume,
            epoch: 2,
            ..withdraw.clone()
        };
        let proof = SignedEvent::sign(&resume, &operator.seed, None).unwrap();
        assert!(matches!(b.observe(proof), Err(Error::Behind)));
        assert!(b.remote_status(&challenge).is_err());
        b.run(Command::Reopen).unwrap();
        assert!(b.remote_status(&challenge).is_err());
        b.observe(SignedEvent::sign(&withdraw, &operator.seed, None).unwrap()).unwrap();
        assert_eq!(b.peer.as_ref().unwrap().head(), resume.digest());
        assert!(b.remote_status(&challenge).is_err());
    }

    #[test]
    fn status_stays_suspended_on_conflict() {
        let (mut b, mut invite, _, operator, challenge) = admission();
        invite.invite = "different".into();
        let proof = SignedEvent::sign(&invite, &operator.seed, None).unwrap();
        assert!(matches!(b.observe(proof), Err(Error::Conflict)));
        assert!(b.remote_status(&challenge).is_err());
        b.run(Command::Reopen).unwrap();
        assert!(b.remote_status(&challenge).is_err());
    }
}
