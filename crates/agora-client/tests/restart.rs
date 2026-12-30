#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Client, Error, Read};
use agora_contract::{
    ids::{DeviceId, LogId},
    relay::Progress,
};
use agora_core::group::{self, Group};
use common::Grown;
use openmls_traits::random::OpenMlsRand;
use pair::{Link, Pair, both, now, pair, people, root};
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};

#[test]
fn lost_ack_and_failed_delivery_survive_restart() {
    if std::env::var_os("AGORA_RESTART_CHILD").is_some() {
        resume_in_child();
    }
    let g = Grown::new();
    let (alice, bob) = people(&g);
    let Pair { log, chain, a, first, b, second } = pair(&g);
    let (left, right) = (root(), root());
    let ka = AwsLc.random_array().unwrap();
    let kb = AwsLc.random_array().unwrap();
    let at = chain.position();
    let mut sender = Client::create(&left, ka, alice.device.clone(), at, a, first).unwrap();
    let mut receiver = Client::create(&right, kb, bob.device.clone(), at, b, second).unwrap();
    let reopen = || Client::open(&left, ka, alice.device.clone(), log.clone());
    assert!(matches!(reopen(), Err(Error::Io(_))));
    let (uplink, downlink) = (Link::new(&g, alice.device), Link::new(&g, bob.device));
    uplink.lose.set(true);
    downlink.twist(|page| _ = page.entries.remove(0));
    let first = sender.queue(&alice, now(&g.ledger), b"one").unwrap();
    let second = sender.queue(&alice, now(&g.ledger), b"two").unwrap();
    assert!(matches!(sender.flush_one(now(&g.ledger), &uplink), Err(Error::Transport)));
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
        assert_eq!(
            sender.flush_one(now(&g.ledger), &uplink).unwrap().unwrap().number.get(),
            at.number.get() + i
        );
    }
    assert!(sender.flush_one(now(&g.ledger), &uplink).unwrap().is_none());
    let entries = g.world.page(alice.device, &log, at.number.get()).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].request, first);
    assert_eq!(entries[1].request, second);
    assert!(matches!(
        receiver.pull(&downlink),
        Err(Error::BadPage(agora_contract::relay::BadPage::Hole))
    ));
    assert_eq!(receiver.position().unwrap(), at);
    assert_eq!(receiver.pull(&downlink).unwrap(), Progress::More);
    assert_eq!(receiver.pull(&downlink).unwrap(), Progress::CaughtUp);
    let failed = receiver.consume::<()>(&g.ledger, |_, read| {
        assert_eq!(read, Read::Note(b"one".to_vec()));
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
    serde_json::to_writer(&mut input, &(&right, bob.device, &log, at.number.get() + 1)).unwrap();
    drop(input);
    assert_eq!(child.wait().unwrap().code(), Some(42));
    let mut receiver = Client::open(&right, kb, bob.device.clone(), log.clone()).unwrap();
    assert_eq!(receiver.pull(&downlink).unwrap(), Progress::CaughtUp);
    for expected in [b"one", b"two"] {
        let note = receiver.consume(&g.ledger, |_, read| Ok(read)).unwrap().unwrap();
        assert_eq!(note, Read::Note(expected.to_vec()));
    }
    assert_eq!(receiver.consume(&g.ledger, |_, _| Ok(())).unwrap(), None);
}

fn resume_in_child() -> ! {
    use std::io::Read;
    let mut input = std::io::stdin().lock();
    let mut key = [0; 32];
    input.read_exact(&mut key).unwrap();
    let (dir, device, log, n): (PathBuf, DeviceId, LogId, u64) =
        serde_json::from_reader(input).unwrap();
    let client = Client::open(&dir, key, device, log).unwrap();
    assert_eq!(client.oldest().unwrap().unwrap().number.get(), n);
    std::process::exit(42);
}

#[test]
fn a_store_takes_one_group_that_belongs_to_its_device() {
    let g = Grown::new();
    let (alice, bob) = people(&g);
    let (key, dir) = (AwsLc.random_array().unwrap(), root());
    let Pair { log, chain, a, first, b, second } = pair(&g);
    let at = chain.position();
    let (elsewhere, _) = g.channel();
    let moved = Group::restore(&b, &elsewhere, second.save());
    assert!(matches!(moved, Err(group::Error::WrongGroup)));
    // The keys of Bob with the group of Alice, then the reverse.
    let half = Client::create(&dir, key, bob.device.clone(), at, b, first).err().unwrap();
    assert!(matches!(half.error, Error::Group(group::Error::Identity)));
    let (b, first) = (half.provider, half.group);
    let half = Client::create(&dir, key, bob.device.clone(), at, a, second).err().unwrap();
    assert!(matches!(half.error, Error::Group(group::Error::Identity)));

    // What was not stored comes back whole.
    let (a, second) = (half.provider, half.group);
    let nowhere = Client::create(&dir.join("absent"), key, bob.device.clone(), at, b, second);
    let nowhere = nowhere.err().unwrap();
    assert!(matches!(nowhere.error, Error::Io(_)));
    let (b, second) = (nowhere.provider, nowhere.group);
    let mut client = Client::create(&dir, key, bob.device.clone(), at, b, second).unwrap();
    client.queue(&bob, now(&g.ledger), b"whole").unwrap();
    client.flush_one(now(&g.ledger), &Link::new(&g, bob.device)).unwrap().unwrap();
    let entry = g.world.page(alice.device, &log, at.number.get()).unwrap().remove(0);
    let mut first = first;
    assert_eq!(first.read(&a, &g.ledger, &entry).unwrap(), b"whole");
    drop(client);
    let again = Client::create(&dir, key, alice.device.clone(), at, a, first).err().unwrap();
    assert!(matches!(again.error, Error::Exists));
}

#[test]
fn each_write_is_a_new_private_file_sealed_for_one_channel() {
    let g = Grown::new();
    let (alice, mut bob) = both(&g);
    let path = bob.dir.join("state");
    let nonce = |bytes: &[u8]| {
        let end = bytes.iter().position(|b| *b == 0).unwrap() + 1;
        bytes[end..end + 12].to_vec()
    };
    let (before, first) = (fs::metadata(&path).unwrap(), nonce(&fs::read(&path).unwrap()));
    // Held open: its number cannot be given to the next file.
    let held = fs::File::open(&path).unwrap();
    bob.queue(b"one").unwrap();
    let (after, second) = (fs::metadata(&path).unwrap(), nonce(&fs::read(&path).unwrap()));
    assert_eq!(after.mode() & 0o777, 0o600);
    assert_ne!(before.ino(), after.ino());
    assert_ne!(first, second);
    drop(held);
    let (elsewhere, _) = g.channel();
    assert_ne!(elsewhere, alice.log);
    bob.log = elsewhere;
    let moved = bob.open();
    assert!(matches!(moved, Err(Error::Authentication)));
}

/// An interrupted write leaves an older state with its keys, and takes room.
#[test]
fn what_an_interrupted_write_left_is_removed() {
    let g = Grown::new();
    let (_, mut bob) = both(&g);
    let left = bob.dir.join("state.next");
    fs::write(&left, b"interrupted").unwrap();
    bob.queue(b"one").unwrap();
    assert!(!left.exists());
    fs::write(&left, b"interrupted").unwrap();
    bob.reopen();
    assert!(!left.exists());
    assert_eq!(bob.client().waiting().unwrap().len(), 1);
}

/// As a restored backup does: the lock is on the directory that was moved away.
#[test]
fn a_directory_put_in_place_of_the_locked_one_is_noticed() {
    let g = Grown::new();
    let (_, mut bob) = both(&g);
    bob.queue(b"one").unwrap();
    let aside = root();
    fs::rename(&bob.dir, &aside).unwrap();
    fs::create_dir(&bob.dir).unwrap();
    fs::copy(aside.join("state"), bob.dir.join("state")).unwrap();
    let sent = bob.flush_one(&Link::new(&g, &g.member.id));
    assert!(matches!(sent, Err(Error::Replaced)));
}

/// Writing from an old copy would use the keys of notes that already left.
#[test]
fn an_old_copy_writes_nothing_and_is_noticed() {
    let g = Grown::new();
    let (_, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let (state, copy) = (bob.dir.join("state"), root().join("copy"));
    fs::copy(&state, &copy).unwrap();
    bob.queue(b"sent since").unwrap();
    bob.flush(&link);
    bob.read(&link);
    let _closed = bob.open().map(drop);
    fs::copy(&copy, &state).unwrap();
    bob.reopen();
    let written = bob.queue(b"over it");
    assert!(matches!(written, Err(Error::Pending)));
    // A server that lags does not show what came after the copy.
    link.twist(|page| {
        page.entries.clear();
        page.last = Default::default();
    });
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    assert!(matches!(bob.queue(b"over it"), Err(Error::Pending)));
    assert_eq!(bob.fetch(&link), Progress::CaughtUp);
    let noticed = bob.consume();
    assert!(matches!(noticed, Err(Error::Stopped(group::Error::NotRemembered))));
    assert!(matches!(bob.queue(b"over it"), Err(Error::Pending)));
}

#[test]
fn a_link_to_a_missing_state_is_not_an_empty_store() {
    let g = Grown::new();
    let (dir, key) = (root(), AwsLc.random_array().unwrap());
    let Pair { chain, b, second, .. } = pair(&g);
    std::os::unix::fs::symlink(dir.join("unmounted"), dir.join("state")).unwrap();
    let made = Client::create(&dir, key, g.member.id.clone(), chain.position(), b, second);
    assert!(matches!(made.err().unwrap().error, Error::Exists));
}
