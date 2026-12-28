#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
use agora_awslc::AwsLc;
use agora_client::{Client, Error, Provider, Transport};
use agora_contract::{
    frame::{Detail, Envelope, Header, Point},
    ids::{DeviceId, LogId},
    policy::{Class, Policy, Writers},
    relay::{Chain, Code, Progress},
};
use agora_core::{
    frame::{Author, open},
    group::{self, Group, Identity, Snapshot},
};
use common::{Grown, request};
use openmls_traits::random::OpenMlsRand;
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
};
struct Link<'a> {
    g: &'a Grown,
    device: &'a DeviceId,
    lose: Cell<bool>,
    gap: Cell<bool>,
    /// Given once in place of the answer to a POST, which the relay never sees.
    instead: Cell<Option<(u16, Vec<u8>)>>,
}
impl<'a> Link<'a> {
    fn new(g: &'a Grown, device: &'a DeviceId) -> Self {
        Self { g, device, lose: Cell::new(false), gap: Cell::new(false), instead: Cell::new(None) }
    }
}
impl Transport for Link<'_> {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Error> {
        if method == "POST"
            && let Some(answer) = self.instead.take()
        {
            return Ok(answer);
        }
        let answer =
            self.g.world.send(self.device, method, path, body).map_err(|_| Error::Transport)?;
        let bytes = answer.body;
        if answer.status != 200 {
            return Ok((answer.status, bytes));
        }
        if method == "POST" && self.lose.replace(false) {
            return Err(Error::Transport);
        }
        if path.contains("/entries?after=") && self.gap.replace(false) {
            let mut page: agora_contract::relay::Page = serde_json::from_slice(&bytes).unwrap();
            page.entries.remove(0);
            return Ok((200, serde_json::to_vec(&page).unwrap()));
        }
        Ok((200, bytes))
    }
}
fn people(g: &Grown) -> (Identity<'_>, Identity<'_>) {
    let alice = Identity { device: &g.admin.id, pair: &g.admin.key };
    (alice, Identity { device: &g.member.id, pair: &g.member.key })
}
/// A channel where Alice let Bob in, read by both up to the same entry.
struct Pair {
    log: LogId,
    chain: Chain,
    a: Provider,
    first: Group,
    b: Provider,
    second: Group,
}
fn pair(g: &Grown) -> Pair {
    let (log, mut chain) = g.channel();
    let (a, b) = (Provider::default(), Provider::default());
    let (alice, bob) = people(g);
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
    let mut first = alice.create(&a, &log, snapshot, &policy).unwrap();
    let package = bob.package(&b).unwrap();
    let (change, welcome) = first.invite(&a, &alice, snapshot, bob.device, &package).unwrap();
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
    let (welcome, _) = post(
        Detail::Welcome {
            to: vec![bob.device.clone()],
            change: Point { number: change.number, digest: pos.digest },
        },
        welcome,
    );
    let second = bob.join(&b, &log, &g.ledger, &change, pos, &welcome).unwrap();
    Pair { log, chain, a, first, b, second }
}
/// A new directory of the build tree for one store.
fn root() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(request().as_str());
    fs::create_dir(&dir).unwrap();
    dir
}
#[test]
fn lost_ack_and_failed_delivery_survive_restart() {
    if std::env::var_os("AGORA_RESTART_CHILD").is_some() {
        resume_in_child();
    }
    let g = Grown::new();
    let (alice, bob) = people(&g);
    let snapshot = Snapshot::new(&g.ledger, Grown::point(&g.ledger)).unwrap();
    let Pair { log, chain, a, first, b, second } = pair(&g);
    let (left, right) = (root(), root());
    let ka = AwsLc.random_array().unwrap();
    let kb = AwsLc.random_array().unwrap();
    let at = chain.position();
    let mut sender = Client::create(&left, ka, alice.device.clone(), at, a, first).unwrap();
    let mut receiver = Client::create(&right, kb, bob.device.clone(), at, b, second).unwrap();
    let reopen = || Client::open(&left, ka, alice.device.clone(), log.clone());
    assert!(matches!(reopen(), Err(Error::Io(_))));
    let uplink = Link { lose: Cell::new(true), ..Link::new(&g, alice.device) };
    let downlink = Link { gap: Cell::new(true), ..Link::new(&g, bob.device) };
    let first = sender.queue(&alice, snapshot, b"one").unwrap();
    let second = sender.queue(&alice, snapshot, b"two").unwrap();
    assert!(matches!(sender.flush_one(&uplink), Err(Error::Transport)));
    drop(sender);
    assert!(matches!(
        Client::open(&left, kb, alice.device.clone(), log.clone()),
        Err(Error::Authentication)
    ));
    assert_eq!(g.world.page(alice.device, &log, at.number.get()).unwrap().len(), 1);
    assert!(matches!(
        Client::open(&left, ka, bob.device.clone(), log.clone()),
        Err(Error::Authentication)
    ));
    let mut sender = reopen().unwrap();
    for i in 1..=2 {
        assert_eq!(sender.flush_one(&uplink).unwrap().unwrap().number.get(), at.number.get() + i);
    }
    assert!(sender.flush_one(&uplink).unwrap().is_none());
    let entries = g.world.page(alice.device, &log, at.number.get()).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].request, first);
    assert_eq!(entries[1].request, second);
    assert!(matches!(
        receiver.pull(&downlink),
        Err(Error::BadPage(agora_contract::relay::BadPage::Hole))
    ));
    assert_eq!(receiver.position().unwrap(), at);
    assert_eq!(receiver.pull(&downlink).unwrap(), Progress::CaughtUp);
    let failed = receiver.consume::<()>(|p, group, e| {
        assert_eq!(group.read(p, &g.ledger, e)?, b"one");
        Err(Error::Protocol)
    });
    assert!(matches!(failed, Err(Error::Protocol)));
    drop(receiver);
    // Transfer only synthetic test inputs over an anonymous pipe. The child exits
    // without dropping the client; the parent must be able to resume immediately.
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "lost_ack_and_failed_delivery_survive_restart"])
        .env("AGORA_RESTART_CHILD", "1")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(&kb).unwrap();
    serde_json::to_writer(&mut input, &(&right, bob.device, &log, at.number.get() + 2)).unwrap();
    drop(input);
    assert_eq!(child.wait().unwrap().code(), Some(42));
    let mut receiver = Client::open(&right, kb, bob.device.clone(), log.clone()).unwrap();
    assert_eq!(receiver.pull(&downlink).unwrap(), Progress::CaughtUp);
    for expected in [b"one", b"two"] {
        let note = receiver.consume(|p, gp, e| Ok(gp.read(p, &g.ledger, e)?)).unwrap().unwrap();
        assert_eq!(note, expected);
    }
    assert_eq!(receiver.consume(|_, _, _| Ok(())).unwrap(), None);
}

fn resume_in_child() -> ! {
    use std::io::Read;
    let mut input = std::io::stdin().lock();
    let mut key = [0; 32];
    input.read_exact(&mut key).unwrap();
    let (dir, device, log, n): (PathBuf, DeviceId, LogId, u64) =
        serde_json::from_reader(input).unwrap();
    let client = Client::open(&dir, key, device, log).unwrap();
    assert_eq!(client.position().unwrap().number.get(), n);
    std::process::exit(42);
}

fn refused(client: &mut Client, link: &Link) -> Code {
    match client.flush_one(link) {
        Err(Error::Refused(refusal)) => refusal.error_code,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn stale_notes_are_withdrawn_and_written_again_in_order() {
    let g = Grown::new();
    let (alice, bob) = people(&g);
    let snapshot = Snapshot::new(&g.ledger, Grown::point(&g.ledger)).unwrap();
    let Pair { log, mut chain, a, mut first, b, second } = pair(&g);
    let link = Link::new(&g, bob.device);
    let (dir, key) = (root(), AwsLc.random_array().unwrap());
    let mut client =
        Client::create(&dir, key, bob.device.clone(), chain.position(), b, second).unwrap();
    let one = client.queue(&bob, snapshot, b"one").unwrap();
    let two = client.queue(&bob, snapshot, b"two").unwrap();
    assert!(matches!(client.withdraw(&one), Err(Error::NotRefused)));

    // Alice renames the channel before the notes of Bob leave.
    let mut policy = first.policy().policy.clone();
    policy.name = "renamed".to_owned().try_into().unwrap();
    policy.replaces = Some(first.policy().digest);
    let policy = g.admin.authority().policy(&AwsLc, &policy.write().unwrap()).unwrap();
    let change = first.change_policy(&a, &alice, snapshot, &policy).unwrap();
    let uid = request();
    let env = Envelope { log: &log, device: alice.device, request: &uid, cites: chain.position() };
    let header = Header { directory: Grown::point(&g.ledger), detail: Detail::Change };
    let author = Author { device: alice.device, key: &alice.pair.seed };
    let change = author.sign(&AwsLc, env, &header, change).unwrap();
    let change = g.world.post(alice.device, &log, &change).unwrap();
    chain.read(&change).unwrap();
    first.apply_change(&a, &g.ledger, &change).unwrap();

    assert_eq!(refused(&mut client, &link), Code::StaleNote);
    assert!(matches!(client.withdraw(&two), Err(Error::NotRefused)));
    // The refusal alone tells that there is a change to read first.
    assert!(matches!(client.queue(&bob, snapshot, b"early"), Err(Error::Pending)));
    // A refusal does not outlive the store: the relay is asked again.
    drop(client);
    let mut client = Client::open(&dir, key, bob.device.clone(), log.clone()).unwrap();
    assert!(matches!(client.withdraw(&one), Err(Error::NotRefused)));
    assert_eq!(client.pull(&link).unwrap(), Progress::CaughtUp);
    client.consume(|p, group, e| Ok(group.apply_change(p, &g.ledger, e)?)).unwrap().unwrap();
    // Nothing newer goes ahead of the notes that the change left behind.
    assert!(matches!(client.queue(&bob, snapshot, b"three"), Err(Error::Pending)));
    for old in [&one, &two] {
        assert_eq!(refused(&mut client, &link), Code::StaleNote);
        client.withdraw(old).unwrap();
        assert!(matches!(client.withdraw(old), Err(Error::NotRefused)));
    }
    for text in [&b"one"[..], b"two", b"three"] {
        client.queue(&bob, snapshot, text).unwrap();
    }
    while client.flush_one(&link).unwrap().is_some() {}
    let entries = g.world.page(alice.device, &log, change.number.get()).unwrap();
    let texts = entries.iter().map(|e| first.read(&a, &g.ledger, e).unwrap()).collect::<Vec<_>>();
    assert_eq!(texts, [&b"one"[..], b"two", b"three"]);
}

#[test]
fn only_a_final_refusal_lets_go_of_a_note() {
    let g = Grown::new();
    let (_, bob) = people(&g);
    let snapshot = Snapshot::new(&g.ledger, Grown::point(&g.ledger)).unwrap();
    let Pair { log, chain, b, second, .. } = pair(&g);
    let link = Link::new(&g, bob.device);
    let at = chain.position();
    let mut client =
        Client::create(&root(), AwsLc.random_array().unwrap(), bob.device.clone(), at, b, second)
            .unwrap();
    let answer = |status, body: &str| link.instead.set(Some((status, body.as_bytes().to_vec())));

    let note = client.queue(&bob, snapshot, b"kept").unwrap();
    answer(429, r#"{"error_code":"rate_exceeded","error":"","setting":"rate"}"#);
    assert_eq!(refused(&mut client, &link), Code::RateExceeded);
    assert!(matches!(client.withdraw(&note), Err(Error::NotRefused)));
    // A note is not behind a change that it cites.
    let cited = at.number.get();
    answer(409, &format!(r#"{{"error_code":"stale_note","error":"","last_change":{cited}}}"#));
    assert!(matches!(client.flush_one(&link), Err(Error::Protocol)));
    assert!(matches!(client.withdraw(&note), Err(Error::NotRefused)));
    // A ceiling was raised since the refusal: the note left, the next one stays.
    answer(413, r#"{"error_code":"entry_too_large","error":"","setting":"entry"}"#);
    assert_eq!(refused(&mut client, &link), Code::EntryTooLarge);
    assert_eq!(client.flush_one(&link).unwrap().unwrap().number.get(), cited + 1);
    let large = client.queue(&bob, snapshot, &vec![7; 1 << 20]);
    assert!(matches!(large, Err(Error::Pending)));
    assert_eq!(client.pull(&link).unwrap(), Progress::CaughtUp);
    assert_eq!(client.consume(|_, _, echo| Ok(echo.request.clone())).unwrap(), Some(note.clone()));
    let large = client.queue(&bob, snapshot, &vec![7; 1 << 20]).unwrap();
    let small = client.queue(&bob, snapshot, b"small").unwrap();
    assert!(matches!(client.withdraw(&note), Err(Error::NotRefused)));

    assert_eq!(refused(&mut client, &link), Code::EntryTooLarge);
    client.withdraw(&large).unwrap();
    let closed = g.world.send(&g.admin.id, "DELETE", &format!("/v0/logs/{log}"), None).unwrap();
    assert_eq!(closed.status, 204);
    assert_eq!(refused(&mut client, &link), Code::LogClosed);
    client.withdraw(&small).unwrap();
    assert!(client.flush_one(&link).unwrap().is_none());
}

#[test]
fn the_relay_version_and_the_device_are_checked() {
    struct Later;
    impl Transport for Later {
        fn request(&self, _: &str, _: &str, _: Option<&[u8]>) -> Result<(u16, Vec<u8>), Error> {
            Ok((200, br#"{"relay":["agora.relay/9"]}"#.to_vec()))
        }
    }
    let g = Grown::new();
    let (alice, bob) = people(&g);
    let snapshot = Snapshot::new(&g.ledger, Grown::point(&g.ledger)).unwrap();
    let Pair { chain, b, second, .. } = pair(&g);
    let (key, at) = (AwsLc.random_array().unwrap(), chain.position());
    let mut client = Client::create(&root(), key, g.member.id.clone(), at, b, second).unwrap();
    let Err(Error::Version(spoken)) = client.pull(&Later) else { panic!("a version was found") };
    assert_eq!(spoken, ["agora.relay/9"]);

    // Nothing is written as someone else, nor sent over the connection of someone else.
    assert!(matches!(client.queue(&alice, snapshot, b"no"), Err(Error::WrongDevice)));
    client.queue(&bob, snapshot, b"mine").unwrap();
    let other = Link::new(&g, alice.device);
    assert!(matches!(client.flush_one(&other), Err(Error::WrongDevice)));
    assert_eq!(
        client.flush_one(&Link::new(&g, bob.device)).unwrap().unwrap().number.get(),
        at.number.get() + 1
    );
}

#[test]
fn a_store_takes_one_group_that_belongs_to_its_device() {
    let g = Grown::new();
    let (alice, bob) = people(&g);
    let (key, dir) = (AwsLc.random_array().unwrap(), root());
    let Pair { chain, a, first, b, second, .. } = pair(&g);
    let at = chain.position();
    let (elsewhere, _) = g.channel();
    let moved = Group::restore(&b, &elsewhere, second.save());
    assert!(matches!(moved, Err(group::Error::WrongGroup)));
    // The keys of Bob with the group of Alice, then the reverse.
    let half = Client::create(&dir, key, bob.device.clone(), at, b, first);
    assert!(matches!(half, Err(Error::Group(group::Error::Identity))));
    let half = Client::create(&dir, key, bob.device.clone(), at, a, second);
    assert!(matches!(half, Err(Error::Group(group::Error::Identity))));

    let Pair { chain, a, first, b, second, .. } = pair(&g);
    let at = chain.position();
    drop(Client::create(&dir, key, bob.device.clone(), at, b, second).unwrap());
    let again = Client::create(&dir, key, alice.device.clone(), at, a, first);
    assert!(matches!(again, Err(Error::Exists)));
}
