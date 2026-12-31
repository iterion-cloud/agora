mod common;
use agora_awslc::AwsLc;
use agora_contract::{
    frame::{Detail, Envelope, Header, Point},
    policy::{Class, Policy, Rejected, Writers},
};
use agora_core::{
    directory::Sight,
    frame::{Author, open},
    group::{Error, Identity, Snapshot, Verdict},
};
use common::{Grown, clock, request};
use openmls_memory_storage::MemoryStorage;
use openmls_traits::OpenMlsProvider;

#[derive(Default)]
struct Provider(MemoryStorage);
impl OpenMlsProvider for Provider {
    type CryptoProvider = AwsLc;
    type RandProvider = AwsLc;
    type StorageProvider = MemoryStorage;
    fn crypto(&self) -> &AwsLc {
        &AwsLc
    }
    fn rand(&self) -> &AwsLc {
        &AwsLc
    }
    fn storage(&self) -> &MemoryStorage {
        &self.0
    }
}

#[test]
fn two_devices_exchange_private_notes_through_the_relay() {
    let mut g = Grown::new();
    let (log, mut chain) = g.channel();
    let (a, b) = (Provider::default(), Provider::default());
    let alice = Identity { device: &g.admin.id, pair: &g.admin.key };
    let bob = Identity { device: &g.member.id, pair: &g.member.key };
    let directory = Grown::point(&g.ledger);
    let snapshot = Snapshot::new(&g.ledger, directory).unwrap();
    let bytes = Policy {
        channel: log.clone(),
        name: "team".to_owned().try_into().unwrap(),
        home: None,
        class: Class::Internal,
        writers: Writers::Everyone,
        admins: vec![g.admin_person.clone()],
        by: g.admin.id.clone(),
        replaces: None,
    }
    .write()
    .unwrap();
    let policy = g.admin.authority().policy(&AwsLc, &bytes).unwrap();
    let mut future = policy.clone();
    future[8 + agora_contract::policy::FORMAT.len() - 1] = b'1';
    assert!(matches!(
        alice.create(&a, &log, snapshot, &future),
        Err(Error::Rejected(Rejected::Format))
    ));
    let mut extended = bytes.clone();
    extended.splice(1..1, br#""future":true,"#.iter().copied());
    let extended = g.admin.authority().policy(&AwsLc, &extended).unwrap();
    assert!(matches!(
        alice.create(&a, &log, snapshot, &extended),
        Err(Error::Rejected(Rejected::Unknown))
    ));
    let mut first = alice.create(&a, &log, snapshot, &policy).unwrap();
    let package = bob.package(&b, clock(), false).unwrap();
    assert!(matches!(
        first.invite(&a, &alice, snapshot, &[(&g.machine.id, &package)]),
        Err(Error::Identity)
    ));
    let (change, welcome) = first.invite(&a, &alice, snapshot, &[(bob.device, &package)]).unwrap();
    let author = Author { device: alice.device, key: &alice.pair.seed };
    let mut post = |detail, content| {
        let request = request();
        let env = Envelope {
            log: &log,
            device: alice.device,
            request: &request,
            cites: chain.position(),
        };
        let append = author.sign(&AwsLc, env, &Header { directory, detail }, content).unwrap();
        let entry = g.world.post(alice.device, &log, &append).unwrap();
        let position = chain.read(&entry).unwrap();
        (entry, position)
    };
    let (change, pos) = post(Detail::Change, change);
    open(&AwsLc, &log, &change, &alice.pair.key).unwrap();
    first.apply_change(&a, &g.ledger, &change).unwrap();
    let (other, _) = post(
        Detail::Welcome {
            to: vec![g.machine.id.clone()],
            change: Point { number: change.number, digest: pos.digest },
        },
        welcome.clone(),
    );
    assert!(matches!(bob.join(&b, &log, &g.ledger, &change, pos, &other), Err(Error::Invitation)));
    let (welcome, _) = post(
        Detail::Welcome {
            to: vec![bob.device.clone()],
            change: Point { number: change.number, digest: pos.digest },
        },
        welcome,
    );
    let wrong = agora_contract::relay::Position { digest: directory.digest, ..pos };
    assert!(matches!(
        bob.join(&b, &log, &g.ledger, &change, wrong, &welcome),
        Err(Error::Invitation)
    ));
    let mut second = bob.join(&b, &log, &g.ledger, &change, pos, &welcome).unwrap();
    {
        let text = b"A private message in the group";
        let request = request();
        let env = Envelope {
            log: &log,
            device: alice.device,
            request: &request,
            cites: chain.position(),
        };
        let note = first.write(&a, &alice, snapshot, env, text).unwrap();
        assert!(!note.payload.as_bytes().windows(text.len()).any(|w| w == text));
        let entry = g.world.post(alice.device, &log, &note).unwrap();
        chain.read(&entry).unwrap();
        let mut invalid = entry.clone();
        invalid.cites = chain.position();
        invalid.payload = vec![1u8].try_into().unwrap();
        assert_eq!(
            second.read(&b, &g.ledger, &invalid),
            Err(Error::Frame(agora_core::frame::Error::Frame(
                agora_contract::frame::Rejected::Position
            )))
        );
        assert_eq!(second.read(&b, &g.ledger, &entry).unwrap(), text);
    }
    let base_id = request();
    let env =
        Envelope { log: &log, device: bob.device, request: &base_id, cites: chain.position() };
    let mut updated = first.policy().policy.clone();
    updated.writers = Writers::Admins;
    updated.replaces = Some(first.policy().digest);
    let signed = g.admin.authority().policy(&AwsLc, &updated.write().unwrap()).unwrap();
    assert_eq!(
        second.change_policy(&b, &bob, snapshot, &signed),
        Err(Error::Rejected(Rejected::Rights))
    );
    assert_eq!(
        first.change_policy(&a, &alice, snapshot, &policy),
        Err(Error::Rejected(Rejected::Replaces))
    );
    let change = first.change_policy(&a, &alice, snapshot, &signed).unwrap();
    assert_eq!(first.policy().policy.writers, Writers::Everyone);
    let uid = request();
    let update_env =
        Envelope { device: alice.device, request: &uid, cites: chain.position(), ..env };
    let append = author
        .sign(&AwsLc, update_env, &Header { directory, detail: Detail::Change }, change)
        .unwrap();
    let entry = g.world.post(alice.device, &log, &append).unwrap();
    chain.read(&entry).unwrap();
    first.apply_change(&a, &g.ledger, &entry).unwrap();
    second.apply_change(&b, &g.ledger, &entry).unwrap();
    assert_eq!(first.policy().policy, updated);
    assert_eq!(second.policy(), first.policy());
    assert_eq!(second.write(&b, &bob, snapshot, env, b"not allowed"), Err(Error::Policy));
    let mut restored = updated.clone();
    restored.writers = Writers::Everyone;
    restored.replaces = Some(first.policy().digest);
    let signed = g.admin.authority().policy(&AwsLc, &restored.write().unwrap()).unwrap();
    let change = first.change_policy(&a, &alice, snapshot, &signed).unwrap();
    let uid = request();
    let update_env =
        Envelope { device: alice.device, request: &uid, cites: chain.position(), ..env };
    let append = author
        .sign(&AwsLc, update_env, &Header { directory, detail: Detail::Change }, change)
        .unwrap();
    let entry = g.world.post(alice.device, &log, &append).unwrap();
    chain.read(&entry).unwrap();
    first.apply_change(&a, &g.ledger, &entry).unwrap();
    second.apply_change(&b, &g.ledger, &entry).unwrap();
    let reply_id = request();
    let env =
        Envelope { log: &log, device: bob.device, request: &reply_id, cites: chain.position() };
    let note = second.write(&b, &bob, snapshot, env, b"received").unwrap();
    let reply = g.world.post(bob.device, &log, &note).unwrap();
    chain.read(&reply).unwrap();
    assert_eq!(
        second.remove(&b, &bob, snapshot, alice.device),
        Err(Error::Rejected(Rejected::Removes))
    );
    // The directory alone does not determine the channel cut-off.
    let revoke = g.ledger.revoke(
        &AwsLc,
        alice.device,
        agora_core::directory::By::Organisation(&g.organisation),
        agora_contract::directory::Target::Device(bob.device.clone()),
    );
    common::kept(revoke, &g.world, &mut g.ledger, alice.device);
    let point = Grown::point(&g.ledger);
    let current = Snapshot::new(&g.ledger, point).unwrap();
    let old = Snapshot::new(&g.ledger, directory).unwrap();
    let mut post_control = |detail, content| {
        let uid = request();
        let env =
            Envelope { log: &log, device: alice.device, request: &uid, cites: chain.position() };
        let signed =
            author.sign(&AwsLc, env, &Header { directory: point, detail }, content).unwrap();
        let entry = g.world.post(alice.device, &log, &signed).unwrap();
        chain.read(&entry).unwrap();
        entry
    };
    let wrong = post_control(Detail::Revocation { statement: common::at(2) }, vec![]);
    assert_eq!(first.revoke(&a, &g.ledger, &wrong), Err(Error::Identity));
    let announcement = post_control(Detail::Revocation { statement: point.number }, vec![]);
    first.revoke(&a, &g.ledger, &announcement).unwrap();
    assert_eq!(first.read(&a, &g.ledger, &reply).unwrap(), b"received");
    let late_id = request();
    let late_env = Envelope { log: &log, device: bob.device, request: &late_id, cites: env.cites };
    let late = second.write(&b, &bob, old, late_env, b"late").unwrap();
    let late = g.world.post(bob.device, &log, &late).unwrap();
    chain.read(&late).unwrap();
    // Repeating the announcement must not move the cut-off past the late note.
    let repeat_id = request();
    let repeat_env =
        Envelope { device: alice.device, request: &repeat_id, cites: chain.position(), ..env };
    let header =
        Header { directory: point, detail: Detail::Revocation { statement: point.number } };
    let repeat = author.sign(&AwsLc, repeat_env, &header, vec![]).unwrap();
    let repeat = g.world.post(alice.device, &log, &repeat).unwrap();
    chain.read(&repeat).unwrap();
    first.revoke(&a, &g.ledger, &repeat).unwrap();
    assert_eq!(first.read(&a, &g.ledger, &late), Err(Error::Revoked));
    assert_eq!(first.apply_change(&a, &g.ledger, &late), Err(Error::Revoked));
    second.revoke(&b, &g.ledger, &announcement).unwrap();
    assert_eq!(second.write(&b, &bob, old, late_env, b"late"), Err(Error::Revoked));
    let uid = request();
    let env = Envelope { log: &log, device: alice.device, request: &uid, cites: env.cites };
    assert_eq!(first.write(&a, &alice, current, env, b"wait"), Err(Error::Revoked));
    // A change prepared for nothing does not keep the removal out.
    first.remove(&a, &alice, current, bob.device).unwrap();
    first.drop_change(&a).unwrap();
    let removal = first.remove(&a, &alice, current, bob.device).unwrap();
    assert_eq!(first.remove(&a, &alice, current, bob.device), Err(Error::Pending));
    let env = Envelope { cites: chain.position(), ..env };
    let signed = author
        .sign(&AwsLc, env, &Header { directory: point, detail: Detail::Change }, removal)
        .unwrap();
    let entry = g.world.post(alice.device, &log, &signed).unwrap();
    first.apply_change(&a, &g.ledger, &entry).unwrap();
    second.apply_change(&b, &g.ledger, &entry).unwrap();
    let uid = request();
    let env = Envelope { request: &uid, cites: chain.read(&entry).unwrap(), ..env };
    let note = first.write(&a, &alice, current, env, b"new epoch").unwrap();
    let entry = g.world.post(alice.device, &log, &note).unwrap();
    assert_eq!(second.read(&b, &g.ledger, &entry), Err(Error::Removed));
}

#[test]
fn a_newcomer_accepts_a_historical_signer_without_restoring_signing_rights() {
    use agora_contract::relay::{Audience, Chain};
    let mut g = Grown::new();
    let alice = Identity { device: &g.admin.id, pair: &g.admin.key };
    let bob = Identity { device: &g.member.id, pair: &g.member.key };
    let agent = Identity { device: &g.machine.id, pair: &g.machine.key };
    let (a, b, c) = (Provider::default(), Provider::default(), Provider::default());
    let log = g
        .world
        .channel(alice.device, Audience::Members, &[bob.device.clone(), agent.device.clone()])
        .unwrap();
    let mut chain = Chain::start(&log);
    let mut post = |id: &Identity<'_>, directory: Point, detail, content| {
        let uid = request();
        let env = Envelope { log: &log, device: id.device, request: &uid, cites: chain.position() };
        let author = Author { device: id.device, key: &id.pair.seed };
        let append = author.sign(&AwsLc, env, &Header { directory, detail }, content).unwrap();
        let entry = g.world.post(id.device, &log, &append).unwrap();
        let pos = chain.read(&entry).unwrap();
        (entry, pos)
    };
    let directory = Grown::point(&g.ledger);
    let snapshot = Snapshot::new(&g.ledger, directory).unwrap();
    let policy = Policy {
        channel: log.clone(),
        name: "history".to_owned().try_into().unwrap(),
        home: None,
        class: Class::Internal,
        writers: Writers::Everyone,
        admins: vec![g.admin_person.clone(), g.member_person.clone()],
        by: alice.device.clone(),
        replaces: None,
    };
    let signed = g.admin.authority().policy(&AwsLc, &policy.write().unwrap()).unwrap();
    let mut first = alice.create(&a, &log, snapshot, &signed).unwrap();
    let package = bob.package(&b, clock(), false).unwrap();
    let (commit, w) = first.invite(&a, &alice, snapshot, &[(bob.device, &package)]).unwrap();
    let (change, pos) = post(&alice, directory, Detail::Change, commit);
    first.apply_change(&a, &g.ledger, &change).unwrap();
    let (welcome, _) = post(
        &alice,
        directory,
        Detail::Welcome {
            to: vec![bob.device.clone()],
            change: Point { number: change.number, digest: pos.digest },
        },
        w,
    );
    let mut second = bob.join(&b, &log, &g.ledger, &change, pos, &welcome).unwrap();
    let line = g.ledger.revoke(
        &AwsLc,
        bob.device,
        agora_core::directory::By::Organisation(&g.organisation),
        agora_contract::directory::Target::Device(alice.device.clone()),
    );
    common::kept(line, &g.world, &mut g.ledger, bob.device);
    let current = Grown::point(&g.ledger);
    let now = Snapshot::new(&g.ledger, current).unwrap();
    assert!(g.ledger.key(alice.device, current.number).is_none());
    // She still reads what is written there, until she is out.
    let owners = second.owners(&g.ledger).unwrap();
    assert_eq!(owners.len(), 2);
    let roster = second.roster(&g.ledger).unwrap();
    for (person, device) in [(&g.admin_person, alice.device), (&g.member_person, bob.device)] {
        assert!(roster.iter().any(|(id, owner)| id == device && owner.person() == person));
        assert_eq!(g.ledger.known(device).map(|known| known.owner.person()), Some(person));
    }
    assert_eq!(g.ledger.known(&common::machine().id), None);
    for person in [&g.admin_person, &g.member_person] {
        assert!(owners.iter().any(|owner| owner.person() == person));
    }
    // The one who signed the policy goes out before anyone else comes in.
    let statement = current.number;
    let (entry, _) = post(&bob, current, Detail::Revocation { statement }, vec![]);
    second.revoke(&b, &g.ledger, &entry).unwrap();
    let removal = second.remove(&b, &bob, now, alice.device).unwrap();
    let (entry, _) = post(&bob, current, Detail::Change, removal);
    second.apply_change(&b, &g.ledger, &entry).unwrap();
    let package = agent.package(&c, clock(), false).unwrap();
    let to = [(agent.device, &package[..])];
    assert!(matches!(first.invite(&a, &alice, now, &to), Err(Error::Identity)));
    let (commit, w) = second.invite(&b, &bob, now, &to).unwrap();
    let (change, pos) = post(&bob, current, Detail::Change, commit);
    second.apply_change(&b, &g.ledger, &change).unwrap();
    let (welcome, _) = post(
        &bob,
        current,
        Detail::Welcome {
            to: vec![agent.device.clone()],
            change: Point { number: change.number, digest: pos.digest },
        },
        w,
    );
    let third = agent
        .join(&c, &log, &g.ledger, &change, pos, &welcome)
        .expect("a policy signed before the revocation");
    assert_eq!(third.policy(), second.policy());
}

/// `docs/frame.md`: what counts for nothing blocks nobody. These are the refusals after
/// which a reader stops.
#[test]
fn a_reader_stops_only_where_going_on_would_split_the_group() {
    use agora_contract::relay::Kind;
    let mine = common::person(agora_contract::directory::Level::Separate).key.key.fingerprint();
    for stop in [
        Error::Directory(Sight::Another { mine }),
        Error::Rejected(Rejected::Format),
        Error::Rejected(Rejected::Unknown),
        Error::Removed,
        Error::NotRemembered,
    ] {
        assert_eq!(stop.verdict(Kind::Change), Verdict::Stop, "{stop:?}");
    }
    assert_eq!(Error::Mls("").verdict(Kind::Change), Verdict::Stop);
    assert_eq!(Error::Mls("").verdict(Kind::Note), Verdict::Worthless);
    assert_eq!(Error::Directory(Sight::Ahead).verdict(Kind::Note), Verdict::ReadDirectory);
    for worthless in [
        Error::PastEpoch,
        Error::LaterEpoch,
        Error::WrongGroup,
        Error::Revoked,
        Error::Rejected(Rejected::Rights),
        Error::Frame(agora_core::frame::Error::Frame(agora_contract::frame::Rejected::Format)),
    ] {
        assert_eq!(worthless.verdict(Kind::Change), Verdict::Worthless, "{worthless:?}");
    }
}

#[test]
fn welcome_position_precedes_empty_recipients() {
    use agora_contract::frame::{FORMAT, Frame, Rejected};
    use agora_contract::relay::{Entry, Kind};
    let g = Grown::new();
    let (log, chain) = g.channel();
    let point = Grown::point(&g.ledger);
    let header =
        Header { directory: point, detail: Detail::Welcome { to: vec![], change: point } }.write();
    let mut bytes = Vec::new();
    for field in [FORMAT.as_bytes(), header.as_slice(), &[], &[]] {
        bytes.extend_from_slice(&(field.len() as u64).to_be_bytes());
        bytes.extend_from_slice(field);
    }
    let entry = Entry {
        number: common::at(1),
        time: Default::default(),
        device: g.admin.id.clone(),
        request: request(),
        kind: Kind::Welcome,
        cites: chain.position(),
        payload: bytes.try_into().unwrap(),
    };
    assert_eq!(Frame::read(&log, &entry), Err(Rejected::Position));
    assert_eq!(Header::read(Kind::Welcome, &header), Err(Rejected::Header));
}
