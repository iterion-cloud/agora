use super::*;
use agora_awslc::AwsLc;
use agora_contract::ids::{DeviceId, LogId, RequestId};
use agora_core::keys::Pair;
use serde::Deserialize;
use tempfile::{TempDir, tempdir};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Encoding {
    event: Event,
    digest: Digest,
    host_input_digest: Digest,
    peer_input_digest: Digest,
}

fn vector() -> Encoding {
    serde_json::from_slice(include_bytes!("../../../federation/vectors/event.json")).unwrap()
}

fn invite() -> Event {
    Event {
        seq: 1,
        previous: [0; 48].into(),
        op: Op::Invite,
        epoch: 0,
        time: 100,
        ..vector().event
    }
}

#[test]
fn shared_encoding() {
    let v = vector();
    assert_eq!(v.event.digest(), v.digest);
    assert_eq!(v.event.previous, invite().digest());
    for (role, expected) in [(Role::Host, v.host_input_digest), (Role::Peer, v.peer_input_digest)] {
        assert_eq!(event::digest(&v.event.to_sign(role)), expected);
    }
}

fn keys() -> Pair {
    Pair::generate(&AwsLc).unwrap()
}

fn request() -> RequestId {
    agora_core::ids::request(&AwsLc).unwrap()
}

struct Lab {
    host: Pair,
    guest: Pair,
    dir: TempDir,
    pairing: Pairing,
}

impl Lab {
    fn new() -> Self {
        let host = keys();
        let guest = keys();
        let pairing = Pairing {
            host: "a".into(),
            peer: "b".into(),
            log: invite().log,
            host_key: host.key.clone(),
            peer_key: guest.key.clone(),
            expires: 10_000,
        };
        Self { host, guest, dir: tempdir().unwrap(), pairing }
    }
    fn create(&self) -> Peer {
        Peer::create(self.dir.path(), [17; 32], self.pairing.clone()).unwrap()
    }
    fn reopen(&self) -> Peer {
        Peer::open(self.dir.path(), [17; 32], self.pairing.clone()).unwrap()
    }
    fn proof(&self, event: &Event) -> SignedEvent {
        SignedEvent::sign(
            event,
            &self.host.seed,
            (event.op == Op::Accept).then_some(&self.guest.seed),
        )
        .unwrap()
    }
    fn status(&self, challenge: &Challenge) -> Option<Status> {
        Some(Status {
            host_signature: challenge.sign(Role::Host, &self.host.seed).unwrap(),
            peer_signature: challenge.sign(Role::Peer, &self.guest.seed).unwrap(),
        })
    }
    fn record(&self, peer: &mut Peer, event: &Event) {
        peer.propose(event, event.time).unwrap();
        peer.observe(&self.proof(event)).unwrap();
    }
    fn admitted(&self) -> Peer {
        let mut peer = self.create();
        self.record(&mut peer, &invite());
        self.record(&mut peer, &vector().event);
        peer
    }
    fn endpoint(&self, peer: &Peer, role: Role) -> Endpoint {
        let operator = if role == Role::Host { &self.host } else { &self.guest };
        Endpoint::new(peer, role, keys(), |data| {
            operator.seed.sign(&AwsLc, data).map_err(|_| Error::Proof)
        })
        .unwrap()
    }
    fn groups(&self, host: &mut Peer, guest: &mut Peer) -> (Channel, Channel) {
        let b = self.endpoint(guest, Role::Peer);
        let package = b.package(guest).unwrap();
        let (a, welcome) = self.endpoint(host, Role::Host).invite(host, &package).unwrap();
        let b = b.join(guest, &welcome).unwrap();
        (a, b)
    }
}

fn next(event: &Event, op: Op) -> Event {
    Event {
        seq: event.seq + 1,
        previous: event.digest(),
        op,
        epoch: event.epoch + u64::from(matches!(op, Op::Accept | Op::Resume)),
        time: event.time + 1,
        ..event.clone()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Suite {
    profile: String,
    host: String,
    peer: String,
    log: LogId,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    op: String,
    now: u64,
    expect: String,
    invite: Option<String>,
    principal: Option<String>,
    device: Option<String>,
    membership: Option<String>,
    expires: Option<u64>,
    right: Option<Right>,
    epoch: Option<u64>,
    live: Option<bool>,
    consent: Option<bool>,
}

impl Step {
    // The vectors supply the local owner's decision and live result. All
    // transitions and authorisations still use signed proofs in this client.
    fn apply(&self, lab: &Lab, peer: &mut Peer) -> Result<&'static str, Error> {
        let id = self.invite.as_deref().unwrap_or_default();
        let last = peer.latest().map(|p| &p.event);
        let (event, outcome) = match self.op.as_str() {
            "invite" => {
                let seq = last.map_or(1, |e| e.seq + 1);
                (
                    Event {
                        invite: id.into(),
                        seq,
                        previous: peer.head(),
                        time: self.now,
                        epoch: peer.epoch(),
                        expires: self.expires.unwrap(),
                        right: self.right.unwrap(),
                        principal: self.principal.clone().unwrap(),
                        device: self.device.clone().unwrap(),
                        membership: self.membership.clone().unwrap(),
                        local: DeviceId::try_from(format!("{seq:032x}")).unwrap(),
                        ..invite()
                    },
                    "invited",
                )
            }
            "accept" => {
                let e = last.ok_or(Error::Denied)?;
                if self.consent != Some(true)
                    || id != e.invite
                    || self.principal.as_ref() != Some(&e.principal)
                    || self.device.as_ref() != Some(&e.device)
                    || self.membership.as_ref() != Some(&e.membership)
                {
                    return Err(Error::Denied);
                }
                if e.op == Op::Accept {
                    peer.check_time(self.now)?;
                    peer.active()?;
                    return if self.live == Some(true) {
                        Ok("admitted")
                    } else {
                        Err(Error::Suspended)
                    };
                }
                (Event { time: self.now, ..next(e, Op::Accept) }, "admitted")
            }
            "withdraw" => {
                let e = last.ok_or(Error::Denied)?;
                if e.invite != id {
                    return Err(Error::Denied);
                }
                if e.op == Op::Cancel {
                    return Ok("cancelled");
                }
                if e.op == Op::Invite {
                    let event = Event { time: self.now.max(e.time), ..next(e, Op::Cancel) };
                    peer.propose(&event, self.now)?;
                    peer.observe(&lab.proof(&event))?;
                    return Ok("cancelled");
                }
                if e.op == Op::Withdraw {
                    return Ok("frozen");
                }
                (Event { time: self.now.max(e.time), ..next(e, Op::Withdraw) }, "frozen")
            }
            "resume" => {
                let e = last.ok_or(Error::Denied)?;
                (
                    Event { epoch: self.epoch.unwrap(), time: self.now, ..next(e, Op::Resume) },
                    "resumed",
                )
            }
            "read" | "append" => {
                let scope = Scope {
                    invite: id.into(),
                    epoch: self.epoch.unwrap(),
                    ..Scope::from(last.ok_or(Error::Denied)?)
                };
                let action = if self.op == "read" { Action::Read } else { Action::Append };
                peer.authorize(&scope, Role::Peer, action, &request(), self.now, |c| {
                    if self.live.unwrap() { lab.status(c) } else { None }
                })?;
                return Ok("allowed");
            }
            _ => panic!("unknown vector operation"),
        };
        peer.propose(&event, self.now)?;
        if self.live == Some(false) {
            return Err(Error::Suspended);
        }
        peer.observe(&lab.proof(&event))?;
        Ok(outcome)
    }
}

#[test]
fn shared_admission_traces_reopen_after_every_step() {
    let suite: Suite =
        serde_json::from_slice(include_bytes!("../../../federation/vectors/admission.json"))
            .unwrap();
    assert_eq!(suite.profile, PROFILE);
    for case in suite.cases {
        let lab = Lab::new();
        assert_eq!(lab.pairing.host, suite.host);
        assert_eq!(lab.pairing.peer, suite.peer);
        assert_eq!(lab.pairing.log, suite.log);
        let mut peer = lab.create();
        for (i, step) in case.steps.iter().enumerate() {
            let actual = match step.apply(&lab, &mut peer) {
                Ok(outcome) => outcome,
                Err(Error::Suspended) => "suspended",
                Err(Error::Denied) => "denied",
                Err(e) => panic!("{e:?}"),
            };
            assert_eq!(actual, step.expect, "{} step {}", case.name, i + 1);
            let head = peer.head();
            drop(peer);
            peer = lab.reopen();
            assert_eq!(peer.head(), head);
        }
    }
}

#[test]
fn signatures_scope_and_signed_disagreements() {
    let lab = Lab::new();
    let mut peer = lab.create();
    let first = lab.proof(&invite());
    let accepted = lab.proof(&vector().event);
    let mut altered = accepted.clone();
    altered.event.membership = "m2".into();
    assert!(matches!(peer.observe(&altered), Err(Error::Proof)));
    altered = accepted.clone();
    altered.peer_signature = altered.host_signature.clone();
    assert!(matches!(peer.observe(&altered), Err(Error::Proof)));
    altered = first.clone();
    altered.peer_signature = accepted.peer_signature.clone();
    assert!(matches!(peer.observe(&altered), Err(Error::Proof)));
    let future = lab.proof(&Event { expires: 10001, ..invite() });
    assert!(matches!(peer.observe(&future), Err(Error::Scope)));
    let wrong = lab.proof(&Event { log: LogId::try_from("b".repeat(32)).unwrap(), ..invite() });
    assert!(matches!(peer.observe(&wrong), Err(Error::Scope)));
    let collision = Event { device: invite().local.to_string(), ..invite() };
    assert!(matches!(peer.propose(&collision, 102), Err(Error::Scope)));
    assert!(matches!(peer.observe(&accepted), Err(Error::Behind)));
    drop(peer);
    let mut peer = lab.reopen();
    assert!(matches!(peer.active(), Err(Error::Behind)));
    peer.observe(&first).unwrap();
    assert_eq!(peer.epoch(), 1);
    peer.observe(&accepted).unwrap();
    peer.validate(&first).unwrap();
    let different = lab.proof(&Event { time: 102, ..vector().event });
    assert!(matches!(peer.observe(&different), Err(Error::Conflict)));
    drop(peer);
    assert!(matches!(lab.reopen().active(), Err(Error::Conflict)));
    assert!(
        Peer::open(
            lab.dir.path(),
            [17; 32],
            Pairing { peer_key: keys().key, ..lab.pairing.clone() }
        )
        .is_err()
    );
    assert!(Peer::open(lab.dir.path(), [18; 32], lab.pairing.clone()).is_err());
}

#[test]
fn a_valid_signature_does_not_authorise_a_changed_admission() {
    for changed in [
        Event { membership: "replacement".into(), ..vector().event },
        Event { cutoff: 1, ..vector().event },
        Event { previous: [5; 48].into(), ..vector().event },
        Event { time: 200, ..vector().event },
        Event { epoch: 2, ..vector().event },
    ] {
        let lab = Lab::new();
        let mut peer = lab.create();
        lab.record(&mut peer, &invite());
        assert!(matches!(peer.observe(&lab.proof(&changed)), Err(Error::Conflict)));
        drop(peer);
        assert!(matches!(lab.reopen().active(), Err(Error::Conflict)));
    }
}

#[test]
fn delayed_acceptance_cannot_undo_known_expiry() {
    let lab = Lab::new();
    let mut peer = lab.create();
    lab.record(&mut peer, &invite());
    peer.check_time(200).unwrap();
    drop(peer);
    let mut peer = lab.reopen();
    assert!(matches!(peer.propose(&vector().event, 102), Err(Error::Denied)));
    // A genuine delayed signature can still be part of the historical prefix.
    peer.observe(&lab.proof(&vector().event)).unwrap();
    assert!(matches!(peer.active(), Err(Error::Denied)));
    drop(peer);
    assert!(matches!(lab.reopen().active(), Err(Error::Denied)));
}

#[test]
fn each_live_check_requires_both_roles_and_its_own_challenge() {
    let lab = Lab::new();
    let mut peer = lab.admitted();
    let request = request();
    let scope = Scope::from(peer.active().unwrap());
    let mut old = None;
    peer.authorize(&scope, Role::Peer, Action::Read, &request, 102, |c| {
        old = lab.status(c);
        lab.status(c)
    })
    .unwrap();
    assert!(matches!(
        peer.authorize(&scope, Role::Peer, Action::Read, &request, 102, |_| old),
        Err(Error::Suspended)
    ));
    assert!(matches!(
        peer.authorize(&scope, Role::Peer, Action::Read, &request, 102, |c| {
            let mut proof = lab.status(c)?;
            proof.peer_signature = c.sign(Role::Host, &lab.guest.seed).ok()?;
            Some(proof)
        }),
        Err(Error::Suspended)
    ));
    for changed in [
        Scope { device: "other".into(), ..scope.clone() },
        Scope { principal: "other".into(), ..scope.clone() },
        Scope { membership: "other".into(), ..scope.clone() },
        Scope { log: LogId::try_from("f".repeat(32)).unwrap(), ..scope.clone() },
        Scope { invite: "other".into(), ..scope.clone() },
        Scope { epoch: 3, ..scope.clone() },
    ] {
        assert!(matches!(
            peer.authorize(&changed, Role::Peer, Action::Read, &request, 102, |_| panic!(
                "out of scope"
            )),
            Err(Error::Denied)
        ));
    }
    assert!(matches!(
        peer.authorize(&scope, Role::Peer, Action::Read, &request, 200, |_| panic!("expired")),
        Err(Error::Denied)
    ));
    drop(peer);
    assert!(matches!(
        lab.reopen()
            .authorize(&scope, Role::Peer, Action::Read, &request, 103, |_| panic!("expired")),
        Err(Error::Denied)
    ));
}

fn envelope() -> Envelope {
    Envelope {
        request: request(),
        cites: agora_contract::relay::Chain::start(&invite().log).position(),
    }
}

fn second_view(lab: &Lab) -> (TempDir, Peer) {
    let dir = tempdir().unwrap();
    let mut peer = Peer::create(dir.path(), [42; 32], lab.pairing.clone()).unwrap();
    lab.record(&mut peer, &invite());
    lab.record(&mut peer, &vector().event);
    (dir, peer)
}

#[test]
fn two_stores_authenticate_and_retire_the_old_group() {
    let lab = Lab::new();
    let mut a = lab.admitted();
    let (_dir, mut b) = second_view(&lab);
    let bad = Endpoint::new(&a, Role::Host, keys(), |data| {
        lab.guest.seed.sign(&AwsLc, data).map_err(|_| Error::Proof)
    });
    assert!(matches!(bad, Err(Error::Proof)));
    let (host, guest) = lab.groups(&mut a, &mut b);
    assert!(Channel::open(&a, Role::Host, keys()).is_err());
    let id = envelope();
    let scope = Scope::from(a.active().unwrap());
    let live = |c: &Challenge| lab.status(c);
    let bytes = b"synthetic note in a shared channel";
    let encrypted = host.encrypt(&mut a, &scope, &id, 102, bytes, live).unwrap();
    assert!(!encrypted.windows(bytes.len()).any(|w| w == bytes));
    assert!(matches!(
        guest.decrypt(&mut b, &scope, &id, 102, &encrypted, |_| None),
        Err(Error::Suspended)
    ));
    assert!(guest.decrypt(&mut b, &scope, &envelope(), 102, &encrypted, live).is_err());
    let mut changed = id.clone();
    changed.cites.digest = [7; 48].into();
    assert!(matches!(
        guest.decrypt(&mut b, &scope, &changed, 102, &encrypted, live),
        Err(Error::Scope)
    ));
    let mut changed = id.clone();
    changed.cites.number = 1.into();
    assert!(matches!(
        guest.decrypt(&mut b, &scope, &changed, 102, &encrypted, live),
        Err(Error::Scope)
    ));
    let mut corrupt = encrypted.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    assert!(guest.decrypt(&mut b, &scope, &id, 102, &corrupt, live).is_err());
    assert_eq!(guest.decrypt(&mut b, &scope, &id, 102, &encrypted, live).unwrap(), bytes);
    assert!(guest.decrypt(&mut b, &scope, &id, 102, &encrypted, live).is_err());
    let answer = guest.encrypt(&mut b, &scope, &id, 102, b"reply", live).unwrap();
    assert_eq!(host.decrypt(&mut a, &scope, &id, 102, &answer, live).unwrap(), b"reply");
    let id = envelope();
    let late = host.encrypt(&mut a, &scope, &id, 102, b"late", live).unwrap();
    let withdraw = Event { cutoff: 3, ..next(&vector().event, Op::Withdraw) };
    let resume = next(&withdraw, Op::Resume);
    let fresh = Event {
        invite: "fresh".into(),
        local: DeviceId::try_from("2".repeat(32)).unwrap(),
        right: Right::Read,
        ..next(&resume, Op::Invite)
    };
    let accepted = next(&fresh, Op::Accept);
    for peer in [&mut a, &mut b] {
        lab.record(peer, &withdraw);
        assert!(peer.history.groups.is_empty());
        assert!(guest.decrypt(peer, &scope, &id, 102, &late, live).is_err());
        lab.record(peer, &resume);
        let reused = Event { local: invite().local, ..fresh.clone() };
        assert!(peer.propose(&reused, reused.time).is_err());
        lab.record(peer, &fresh);
        lab.record(peer, &accepted);
    }
    let fresh = Scope::from(&accepted);
    assert!(guest.decrypt(&mut b, &fresh, &id, 110, &late, live).is_err());
    let (host, guest) = lab.groups(&mut a, &mut b);
    assert!(guest.decrypt(&mut b, &fresh, &id, 110, &late, live).is_err());
    assert!(guest.encrypt(&mut b, &fresh, &id, 110, b"read only", live).is_err());
    let new = host.encrypt(&mut a, &fresh, &id, 110, b"new", live).unwrap();
    assert_eq!(guest.decrypt(&mut b, &fresh, &id, 110, &new, live).unwrap(), b"new");
}

#[test]
fn a_handle_reports_its_retired_group() {
    fn files(dir: &Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(std::ffi::OsString, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    walk(&entry.path(), out);
                } else {
                    out.push((entry.file_name(), std::fs::read(entry.path()).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, &mut out);
        out.sort();
        out
    }
    let lab = Lab::new();
    let mut a = lab.admitted();
    let (dir, mut b) = second_view(&lab);
    let (host, guest) = lab.groups(&mut a, &mut b);
    let scope = Scope::from(a.active().unwrap());
    let live = |c: &Challenge| lab.status(c);
    let id = envelope();
    let note = host.encrypt(&mut a, &scope, &id, 102, b"before", live).unwrap();
    host.check(&a).unwrap();
    guest.check(&b).unwrap();
    // A signed future position keeps the prefix and retires the persisted group.
    let withdraw = Event { cutoff: 2, ..next(&vector().event, Op::Withdraw) };
    let resume = next(&withdraw, Op::Resume);
    assert!(matches!(b.observe(&lab.proof(&resume)), Err(Error::Behind)));
    assert_eq!(b.head(), vector().event.digest());
    assert!(b.history.groups.is_empty());
    assert!(matches!(guest.check(&b), Err(Error::Behind)));
    assert!(guest.decrypt(&mut b, &scope, &id, 102, &note, live).is_err());
    drop(b);
    let mut b = Peer::open(dir.path(), [42; 32], lab.pairing.clone()).unwrap();
    let before = files(dir.path());
    assert!(matches!(guest.check(&b), Err(Error::Behind)));
    assert_eq!(files(dir.path()), before);
    assert!(matches!(Channel::open(&b, Role::Peer, keys()), Err(Error::Behind)));
    // The missing position arrives. The retired group never returns.
    b.observe(&lab.proof(&withdraw)).unwrap();
    assert_eq!(b.head(), resume.digest());
    assert!(matches!(guest.check(&b), Err(Error::Denied)));
    assert!(matches!(Channel::open(&b, Role::Peer, keys()), Err(Error::Denied)));

    let lab = Lab::new();
    let mut a = lab.admitted();
    let (_dir, mut b) = second_view(&lab);
    let (_host, guest) = lab.groups(&mut a, &mut b);
    guest.check(&b).unwrap();
    // A signed disagreement retires the group while the prefix stays in place.
    let other = Event { invite: "other".into(), ..invite() };
    assert!(matches!(b.observe(&lab.proof(&other)), Err(Error::Conflict)));
    assert_eq!(b.head(), vector().event.digest());
    assert!(b.history.groups.is_empty());
    assert!(matches!(guest.check(&b), Err(Error::Conflict)));
    drop(b);
    let b = Peer::open(_dir.path(), [42; 32], lab.pairing.clone()).unwrap();
    assert!(matches!(guest.check(&b), Err(Error::Conflict)));
}

#[test]
fn a_group_that_is_not_built_yet_is_not_a_damaged_one() {
    let lab = Lab::new();
    let mut a = lab.admitted();
    let (_dir, mut b) = second_view(&lab);
    // Both sides observed the acceptance and built no group yet.
    assert!(matches!(Channel::open(&a, Role::Host, keys()), Err(Error::Denied)));
    assert!(matches!(Channel::open(&b, Role::Peer, keys()), Err(Error::Denied)));
    let (host, guest) = lab.groups(&mut a, &mut b);
    host.check(&a).unwrap();
    guest.check(&b).unwrap();
    // A recorded group that cannot be loaded is a damaged one.
    notes::damage(&mut b).unwrap();
    assert!(matches!(guest.check(&b), Err(Error::Group)));
    assert!(matches!(Channel::open(&b, Role::Peer, keys()), Err(Error::Group)));
}

// The parent and child derive the same synthetic identities independently.
// No key crosses process arguments, environment, stdout or a fixture file.
fn fixture_key(tag: u8) -> Pair {
    use agora_core::keys::{Key, Seed};
    let seed = Seed::from_bytes(&[tag; 32]).unwrap();
    let key = Key::from_bytes(&agora_awslc::public_key(seed.as_bytes()).unwrap()).unwrap();
    Pair::restore(&AwsLc, seed, key).unwrap()
}

fn fixture() -> Lab {
    let mut lab = Lab::new();
    lab.host = fixture_key(1);
    lab.guest = fixture_key(2);
    lab.pairing.host_key = lab.host.key.clone();
    lab.pairing.peer_key = lab.guest.key.clone();
    lab
}

#[test]
fn crash_recovery() {
    use std::{
        fs,
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    let lab = fixture();
    let id = Envelope { request: RequestId::try_from("5".repeat(32)).unwrap(), ..envelope() };
    let scope = Scope::from(&vector().event);
    let note = b"synthetic durable handoff";
    let live = |c: &Challenge| lab.status(c);
    const CHILD: &str = "AGORA_FEDERATION_CRASH_STEP";
    if let Ok(step) = std::env::var(CHILD) {
        assert!(Path::new("synthetic-store").is_file());
        let mut peer = Peer::open(Path::new("."), [17; 32], lab.pairing.clone()).unwrap();
        let host = Channel::open(&peer, Role::Host, fixture_key(3)).unwrap();
        let guest = Channel::open(&peer, Role::Peer, fixture_key(4)).unwrap();
        match step.as_str() {
            "send" => {
                host.encrypt(&mut peer, &scope, &id, 102, note, live).unwrap();
            }
            "interrupted" | "receive" => {
                let payload =
                    host.recover(&mut peer, &scope, Action::Append, &id, 102, live).unwrap();
                if step == "interrupted" {
                    // Simulate a failed state replacement after MLS decryption.
                    fs::create_dir("state.next").unwrap();
                    assert!(matches!(
                        guest.decrypt(&mut peer, &scope, &id, 102, &payload, live),
                        Err(Error::Store(_))
                    ));
                    assert!(matches!(
                        peer.active(),
                        Err(Error::Store(agora_client::Error::Reopen))
                    ));
                    fs::remove_dir("state.next").unwrap();
                } else {
                    assert_eq!(
                        guest.decrypt(&mut peer, &scope, &id, 102, &payload, live).unwrap(),
                        note
                    );
                }
            }
            "withdraw" => lab.record(&mut peer, &next(&vector().event, Op::Withdraw)),
            _ => panic!("unexpected step"),
        }
        // Keep the lock and all live state until the parent abruptly kills us.
        fs::write("ready", b"").unwrap();
        thread::sleep(Duration::from_secs(30));
        panic!("child was not stopped");
    }

    let mut peer = lab.admitted();
    let host = Endpoint::new(&peer, Role::Host, fixture_key(3), |data| {
        lab.host.seed.sign(&AwsLc, data).map_err(|_| Error::Proof)
    })
    .unwrap();
    let guest = Endpoint::new(&peer, Role::Peer, fixture_key(4), |data| {
        lab.guest.seed.sign(&AwsLc, data).map_err(|_| Error::Proof)
    })
    .unwrap();
    let package = guest.package(&mut peer).unwrap();
    let (_, welcome) = host.invite(&mut peer, &package).unwrap();
    guest.join(&mut peer, &welcome).unwrap();
    drop(peer);
    let root = lab.dir.path();
    fs::write(root.join("synthetic-store"), b"").unwrap();
    let kill = |step: &str| {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::crash_recovery"])
            .env(CHILD, step)
            .current_dir(root)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(25);
        while !root.join("ready").exists() {
            assert!(child.try_wait().unwrap().is_none(), "child failed at {step}");
            assert!(Instant::now() < deadline, "child timeout at {step}");
            thread::sleep(Duration::from_millis(10));
        }
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        fs::remove_file(root.join("ready")).unwrap();
    };
    kill("send");
    let mut peer = lab.reopen();
    let host = Channel::open(&peer, Role::Host, fixture_key(3)).unwrap();
    let guest = Channel::open(&peer, Role::Peer, fixture_key(4)).unwrap();
    let payload = host.recover(&mut peer, &scope, Action::Append, &id, 102, live).unwrap();
    assert!(matches!(
        host.encrypt(&mut peer, &scope, &id, 102, b"different", live),
        Err(Error::Conflict)
    ));
    assert_eq!(
        host.pending(&mut peer, &scope, Action::Append, 102, live).unwrap(),
        std::slice::from_ref(&id)
    );
    drop(peer);
    kill("interrupted");
    let mut peer = lab.reopen();
    assert!(guest.pending(&mut peer, &scope, Action::Read, 102, live).unwrap().is_empty());
    assert_eq!(host.recover(&mut peer, &scope, Action::Append, &id, 102, live).unwrap(), payload);
    drop(peer);
    kill("receive");
    let mut peer = lab.reopen();
    assert!(!fs::read(root.join("state")).unwrap().windows(note.len()).any(|w| w == note));
    assert!(guest.decrypt(&mut peer, &scope, &id, 102, &payload, live).is_err());
    assert!(matches!(
        guest.recover(&mut peer, &scope, Action::Read, &id, 102, |_| None),
        Err(Error::Suspended)
    ));
    assert_eq!(guest.recover(&mut peer, &scope, Action::Read, &id, 102, live).unwrap(), note);
    guest.acknowledge(&mut peer, &scope, Action::Read, &id).unwrap();
    guest.acknowledge(&mut peer, &scope, Action::Read, &id).unwrap();
    drop(peer);
    let mut peer = lab.reopen();
    assert!(guest.recover(&mut peer, &scope, Action::Read, &id, 102, live).is_err());
    assert!(guest.decrypt(&mut peer, &scope, &id, 102, &payload, live).is_err());
    drop(peer);
    kill("withdraw");
    let mut peer = lab.reopen();
    assert_eq!(peer.latest().unwrap().event.op, Op::Withdraw);
    assert!(peer.history.groups.is_empty());
    assert!(host.recover(&mut peer, &scope, Action::Append, &id, 102, live).is_err());
}

#[test]
fn readiness_is_bound_to_retired_group_and_exact_successor() {
    let lab = Lab::new();
    let mut a = lab.admitted();
    let (_dir, mut b) = second_view(&lab);
    let device = keys();
    let host = Endpoint::new(&a, Role::Host, device.clone(), |data| {
        lab.host.seed.sign(&AwsLc, data).map_err(|_| Error::Proof)
    })
    .unwrap();
    let guest = lab.endpoint(&b, Role::Peer);
    let package = guest.package(&mut b).unwrap();
    let (_, welcome) = host.invite(&mut a, &package).unwrap();
    guest.join(&mut b, &welcome).unwrap();
    let withdraw = Event { cutoff: 12, ..next(&vector().event, Op::Withdraw) };
    let resume = next(&withdraw, Op::Resume);
    assert!(a.ready(&resume, &device, resume.time).is_err());
    lab.record(&mut a, &withdraw);
    lab.record(&mut b, &withdraw);
    drop(a);
    let mut a = lab.reopen();
    assert!(a.ready(&resume, &keys(), resume.time).is_err());
    assert!(b.ready(&resume, &device, resume.time).is_err());
    let proof = a.ready(&resume, &device, resume.time).unwrap();
    b.verify_ready(&resume, &device.key, &proof, resume.time).unwrap();
    assert!(b.verify_ready(&resume, &keys().key, &proof, resume.time).is_err());
    let altered = Event { time: resume.time + 1, ..resume.clone() };
    assert!(b.verify_ready(&altered, &device.key, &proof, resume.time).is_err());
    let late = Event { time: withdraw.time + 900, ..resume.clone() };
    assert!(a.ready(&late, &device, resume.time).is_err());
    drop(a);
    let mut a = lab.reopen();
    assert!(
        a.ready(&resume, &device, resume.time).is_ok(),
        "an unsigned timestamp closed the channel"
    );
    lab.record(&mut b, &resume);
    assert!(b.verify_ready(&resume, &device.key, &proof, resume.time).is_err());
}

#[test]
fn lost_package_and_welcome_recover_exact_bytes_until_confirmed() {
    let lab = Lab::new();
    let mut a = lab.admitted();
    let (dir, mut b) = second_view(&lab);
    let scope = Scope::from(a.active().unwrap());
    let host_keys = keys();
    let guest_keys = keys();
    let make_host = |peer: &Peer| {
        Endpoint::new(peer, Role::Host, host_keys.clone(), |data| {
            lab.host.seed.sign(&AwsLc, data).map_err(|_| Error::Proof)
        })
        .unwrap()
    };
    let guest = Endpoint::new(&b, Role::Peer, guest_keys.clone(), |data| {
        lab.guest.seed.sign(&AwsLc, data).map_err(|_| Error::Proof)
    })
    .unwrap();
    let package = guest.package(&mut b).unwrap();
    drop((guest, b));
    let reopen_guest = || Peer::open(dir.path(), [42; 32], lab.pairing.clone()).unwrap();
    let mut b = reopen_guest();
    assert!(Endpoint::resume(&b, keys()).is_err());
    let guest = Endpoint::resume(&b, guest_keys.clone()).unwrap();
    assert_eq!(guest.package(&mut b).unwrap(), package);
    let (host, welcome) = make_host(&a).invite(&mut a, &package).unwrap();
    drop((host, a));
    let mut a = lab.reopen();
    let host = Channel::open(&a, Role::Host, host_keys.clone()).unwrap();
    let live = |c: &Challenge| lab.status(c);
    assert!(host.recover_welcome(&mut a, &scope, &package, 102, |_| None).is_err());
    assert!(host.recover_welcome(&mut a, &scope, &package[1..], 102, live).is_err());
    assert!(make_host(&a).invite(&mut a, &package).is_err());
    assert_eq!(host.recover_welcome(&mut a, &scope, &package, 102, live).unwrap(), welcome);
    assert!(guest.join(&mut b, &welcome[1..]).is_err());
    drop(b);
    let mut b = reopen_guest();
    Endpoint::resume(&b, guest_keys.clone()).unwrap().join(&mut b, &welcome).unwrap();
    drop(b);
    let mut b = reopen_guest();
    assert!(Endpoint::resume(&b, guest_keys.clone()).is_err());
    let guest = Channel::open(&b, Role::Peer, guest_keys).unwrap();
    host.acknowledge_welcome(&mut a, &package).unwrap();
    drop(a);
    let mut a = lab.reopen();
    assert!(host.recover_welcome(&mut a, &scope, &package, 102, live).is_err());
    let id = envelope();
    let body = host.encrypt(&mut a, &scope, &id, 102, b"hello", live).unwrap();
    assert_eq!(guest.decrypt(&mut b, &scope, &id, 102, &body, live).unwrap(), b"hello");
}

#[test]
fn observed_freeze_deadline_cannot_reopen_after_clock_rollback() {
    let lab = Lab::new();
    let mut p = lab.admitted();
    let withdrawal = next(&vector().event, Op::Withdraw);
    lab.record(&mut p, &withdrawal);
    let resume = next(&withdrawal, Op::Resume);
    p.propose(&resume, resume.time).unwrap();
    p.check_time(withdrawal.time + 900).unwrap();
    drop(p);
    let mut p = lab.reopen();
    assert!(matches!(p.propose(&resume, resume.time), Err(Error::Denied)));
    p.observe(&lab.proof(&resume)).unwrap();
    assert!(matches!(
        p.propose(
            &Event {
                invite: "fresh".into(),
                local: DeviceId::try_from("2".repeat(32)).unwrap(),
                ..next(&resume, Op::Invite)
            },
            resume.time + 1
        ),
        Err(Error::Denied)
    ));
}

#[test]
fn rejected_timestamp_cannot_retire_the_only_group() {
    let lab = Lab::new();
    let mut peer = lab.admitted();
    let scope = Scope::from(peer.active().unwrap());
    let host = lab.endpoint(&peer, Role::Host);
    let guest = lab.endpoint(&peer, Role::Peer);
    let package = guest.package(&mut peer).unwrap();
    let (host, welcome) = host.invite(&mut peer, &package).unwrap();
    guest.join(&mut peer, &welcome).unwrap();
    let id = envelope();
    let payload =
        host.encrypt(&mut peer, &scope, &id, 102, b"still queued", |c| lab.status(c)).unwrap();
    let bad = Event { time: 200, ..next(&vector().event, Op::Invite) };
    assert!(peer.propose(&bad, 103).is_err());
    drop(peer);
    let mut peer = lab.reopen();
    let retry = host
        .recover(&mut peer, &scope, Action::Append, &id, 103, |c| lab.status(c))
        .expect("unsigned time erased outbox");
    assert_eq!(retry, payload);
}
