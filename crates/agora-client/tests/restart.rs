#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Client, Error, Provider, Read};
use agora_contract::{
    ids::{DeviceId, LogId},
    policy::Class,
    relay::{Progress, Ready},
};
use agora_core::{
    directory::{Ledger, Sight},
    group::{self, Group},
};
use common::{Grown, kept};
use openmls_traits::random::OpenMlsRand;
use pair::{Link, Pair, both, made, now, pair, people, root};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[test]
fn a_note_keeps_its_place_until_settled_across_restarts() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let id = people(&g).1;
    let link = Link::new(&g, id.device);
    let offer = |c: &mut Client, text: &[u8], limit| c.try_queue(&id, now(&g.ledger), text, limit);
    assert_eq!(offer(bob.client(), b"one", 0).unwrap(), None);
    let one = bob.queue(b"one").unwrap();
    let two = offer(bob.client(), b"two", 2).unwrap().unwrap();
    let full = |c: &mut Client| {
        assert_eq!(offer(c, b"three", 2).unwrap(), None);
        assert_eq!(c.waiting().unwrap(), [one.clone(), two.clone()]);
    };
    full(bob.client());
    bob.reopen();
    full(bob.client());
    assert!(matches!(offer(bob.client(), b"three", 3), Err(Error::Pending)));
    assert_eq!(bob.read(&link).0, Progress::CaughtUp);
    link.lose.set(true);
    assert!(matches!(bob.flush_one(&link), Err(Error::Transport)));
    bob.reopen();
    full(bob.client());
    assert_eq!(bob.read(&link).1, ["sent"]);
    assert_eq!(bob.client().waiting().unwrap(), std::slice::from_ref(&two));
    let three = offer(bob.client(), b"three", 2).unwrap().unwrap();
    assert!(bob.flush_one(&link).unwrap().is_some());
    assert_eq!(offer(bob.client(), b"four", 2).unwrap(), None);
    bob.reopen();
    assert_eq!(offer(bob.client(), b"four", 2).unwrap(), None);
    assert_eq!(bob.client().waiting().unwrap(), [two, three]);
    assert_eq!(bob.read(&link).1, ["sent"]);
    assert!(offer(bob.client(), b"four", 2).unwrap().is_some());
    bob.flush(&link);
    assert_eq!(bob.read(&link).1, ["sent", "sent"]);
    assert!(bob.client().waiting().unwrap().is_empty());
    alice.catch_up();
    assert_eq!(alice.heard, ["one", "two", "three", "four"]);
}

#[test]
fn a_full_outbox_checks_the_signed_directory_without_pinning_unsigned_lines() {
    let g = Grown::new();
    let (mut alice, _) = pair::turned(&g);
    let id = people(&g).0;
    let link = Link::new(&g, id.device);
    // Only the line used to sign the queued note binds the channel.
    pair::revoke(&g, &mut alice.ledger, &g.machine.id);
    let note = alice.queue(b"waiting").unwrap();
    let signed = Grown::point(&alice.ledger);
    let mut later = alice.ledger.clone();
    pair::revoke(&g, &mut later, &g.member.id);
    assert_eq!(alice.client().try_queue(&id, now(&later), b"next", 1).unwrap(), None);
    alice.reopen();
    assert_eq!(alice.client().directory().unwrap(), signed);
    let older = alice.client().try_queue(&id, now(&g.ledger), b"next", 1);
    assert!(matches!(older, Err(Error::Group(group::Error::OlderDirectory))));
    alice.read(&link);
    let held = alice.client().flush_one(now(&later), &link);
    assert!(matches!(held, Err(Error::Group(group::Error::Revoked))));
    assert_eq!(alice.client().waiting().unwrap(), [note]);
    assert_eq!(link.posts.get(), 0);
}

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
    assert!(matches!(sender.flush_one(now(&g.ledger), &uplink), Err(Error::Pending)));
    // The relay has the first note but this replica still ends at the previous position.
    // The two queued requests leave as a batch, the first with the same bytes.
    uplink.twist(move |page| {
        page.entries.clear();
        page.last = at.number;
    });
    assert_eq!(sender.pull(&uplink).unwrap(), Progress::CaughtUp);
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
    let held = receiver.queue(&bob, now(&g.ledger), b"held").unwrap();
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
    assert_eq!(sender.pull(&uplink).unwrap(), Progress::More);
    assert_eq!(sender.pull(&uplink).unwrap(), Progress::CaughtUp);
    for _ in 0..2 {
        sender.consume(&g.ledger, |_, _| Ok(())).unwrap().unwrap();
    }
    sender.queue(&alice, now(&g.ledger), b"three").unwrap();
    let announced = sender.flush_one(now(&g.ledger), &uplink).unwrap().unwrap().number;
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
    let ready = Ready { logs: [(log.clone(), announced.into())].into(), ..Ready::default() };
    let args = (&right, bob.device, &log, at.number.get() + 1, ready);
    serde_json::to_writer(&mut input, &args).unwrap();
    drop(input);
    assert_eq!(child.wait().unwrap().code(), Some(42));
    let mut receiver = Client::open(&right, kb, bob.device.clone(), log.clone()).unwrap();
    // The pending note still occupies its slot after the abrupt exit.
    assert_eq!(receiver.try_queue(&bob, now(&g.ledger), b"later", 1).unwrap(), None);
    assert_eq!(receiver.waiting().unwrap(), std::slice::from_ref(&held));
    // The first page after the crash ends one short of the wait in the child.
    downlink.twist(move |page| {
        page.entries.truncate(2);
        page.last = (announced.get() - 1).try_into().unwrap();
    });
    assert_eq!(receiver.pull(&downlink).unwrap(), Progress::Behind);
    for expected in [b"one", b"two"] {
        let note = receiver.consume(&g.ledger, |_, read| Ok(read)).unwrap().unwrap();
        assert_eq!(note, Read::Note(expected.to_vec()));
    }
    assert_eq!(receiver.consume(&g.ledger, |_, _| Ok(())).unwrap(), None);
    assert!(matches!(receiver.queue(&bob, now(&g.ledger), b"early"), Err(Error::Pending)));
    assert!(matches!(receiver.flush_one(now(&g.ledger), &downlink), Err(Error::Pending)));
    assert_eq!(downlink.posts.get(), 0);
    assert_eq!(receiver.waiting().unwrap(), [held]);
    assert_eq!(receiver.pull(&downlink).unwrap(), Progress::More);
    assert_eq!(receiver.pull(&downlink).unwrap(), Progress::CaughtUp);
    let note = receiver.consume(&g.ledger, |_, read| Ok(read)).unwrap().unwrap();
    assert_eq!(note, Read::Note(b"three".to_vec()));
    assert!(receiver.flush_one(now(&g.ledger), &downlink).unwrap().is_some());
}

fn resume_in_child() -> ! {
    use std::io::Read;
    let mut input = std::io::stdin().lock();
    let mut key = [0; 32];
    input.read_exact(&mut key).unwrap();
    let (dir, device, log, n, ready): (PathBuf, DeviceId, LogId, u64, Ready) =
        serde_json::from_reader(input).unwrap();
    let mut client = Client::open(&dir, key, device, log).unwrap();
    assert_eq!(client.oldest().unwrap().unwrap().number.get(), n);
    client.observe_wait(&ready).unwrap();
    std::process::exit(42);
}

/// Two roots in the same directory log, even the same person and device.
/// A host may encounter the same channel id under two profiles.
#[test]
fn an_existing_store_keeps_its_root_and_outbox_across_a_profile_switch() {
    let g = Grown::new();
    let alice = people(&g).0;
    let device = alice.device;
    let (log, chain, a, first) = made(&g, Class::Internal);
    let policy = first.policy().policy.write().unwrap();
    let (left, right) = (root(), root());
    let (ka, kb) = (AwsLc.random_array().unwrap(), AwsLc.random_array().unwrap());
    let at = chain.position();
    let mut old = Client::create(&left, ka, device.clone(), at, a, first).unwrap();
    let pending = old.queue(&alice, now(&g.ledger), b"first").unwrap();
    let mark = old.directory().unwrap();
    drop(old);
    let original = fs::read(left.join("state")).unwrap();

    let other = Grown::new().organisation;
    let mut ledger = Ledger::new(other.0.key.fingerprint(), g.log.clone());
    for line in g.world.page(device, &g.log, 0).unwrap() {
        let _ = ledger.read(&line, &AwsLc);
    }
    let start = ledger.start(&AwsLc, device, &other, vec![]);
    kept(start, &g.world, &mut ledger, device);
    let enrol = ledger.enrol(&AwsLc, device, &other, &g.admin_person, &g.admin, &g.admin_code);
    kept(enrol, &g.world, &mut ledger, device);
    let old_ledger = g.reader(device);
    assert_eq!(Grown::point(&old_ledger), Grown::point(&ledger));
    assert_ne!(old_ledger.organisation(), ledger.organisation());

    let b = Provider::default();
    let signed = g.admin.authority().policy(&AwsLc, &policy).unwrap();
    let second = alice.create(&b, &log, now(&ledger), &signed).unwrap();
    let mut new = Client::create(&right, kb, device.clone(), at, b, second).unwrap();
    assert!(new.waiting().unwrap().is_empty());
    let own = new.queue(&alice, now(&ledger), b"second").unwrap();
    let wrong = Client::open(&left, kb, device.clone(), log.clone());
    assert!(matches!(wrong, Err(Error::Authentication)));
    let mut old = Client::open(&left, ka, device.clone(), log).unwrap();
    let link = Link::new(&g, device);
    for wrong in [old.flush_one(now(&ledger), &link), new.flush_one(now(&old_ledger), &link)] {
        assert!(matches!(wrong, Err(Error::Group(group::Error::Directory(Sight::Another { .. })))));
    }
    assert_eq!(link.posts.get(), 0);
    assert_eq!(old.directory().unwrap(), mark);
    assert_eq!(old.position().unwrap(), at);
    assert_eq!(old.waiting().unwrap(), [pending]);
    assert_eq!(new.waiting().unwrap(), [own]);
    assert!(fs::read(left.join("state")).unwrap() == original);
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

#[cfg(feature = "profiling")]
#[test]
fn tracking_neither_loads_nor_writes_the_group() {
    use agora_client::profile::{self, Stage};

    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let entry = alice.say(b"page");
    let ready = Ready { logs: [(bob.log.clone(), entry.number.into())].into(), ..Ready::default() };
    let _ = profile::take();
    bob.client().observe_wait(&ready).unwrap();
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    let tracking = profile::take();
    for stage in [Stage::GroupRead, Stage::GroupWrite, Stage::Restore, Stage::Capture] {
        assert!(!tracking.contains_key(&stage));
    }
    for stage in [Stage::Commit, Stage::FileRead, Stage::FileWrite] {
        assert_eq!(tracking[&stage].calls, 3);
    }
    assert_eq!(bob.consume().unwrap().as_deref(), Some("page"));
    let settlement = profile::take();
    for stage in [Stage::GroupRead, Stage::GroupWrite, Stage::Commit] {
        assert_eq!(settlement[&stage].calls, 1);
    }
    for stage in [Stage::FileWrite, Stage::FileSync, Stage::DirectorySync] {
        assert_eq!(settlement[&stage].calls, 2);
    }
}

/// A successful group commit leaves one file, including after a reopen.
fn active_group(dir: &Path) -> &'static str {
    match (dir.join("group.0").is_file(), dir.join("group.1").is_file()) {
        (true, false) => "group.0",
        (false, true) => "group.1",
        _ => panic!("expected exactly one group file"),
    }
}

#[test]
fn tracking_survives_restarts_without_replacing_the_group() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let waiting = bob.queue(b"outgoing").unwrap();
    let at = bob.client().position().unwrap();
    let incoming = alice.say(b"incoming");
    let ready =
        Ready { logs: [(bob.log.clone(), incoming.number.into())].into(), ..Ready::default() };
    let dir = bob.dir.clone();
    let name = active_group(&dir);
    let path = dir.join(name);
    // Keep the inode alive so a replacement cannot get the same number.
    let held = fs::File::open(&path).unwrap();
    let original = fs::read(&path).unwrap();
    let unchanged = || {
        assert_eq!(active_group(&dir), name);
        assert_eq!(fs::metadata(&path).unwrap().ino(), held.metadata().unwrap().ino());
        assert!(fs::read(&path).unwrap() == original);
    };
    bob.client().observe_wait(&ready).unwrap();
    unchanged();
    bob.reopen();
    link.twist(move |page| {
        page.entries.clear();
        page.last = at.number;
    });
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    assert!(matches!(bob.flush_one(&link), Err(Error::Pending)));
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    unchanged();
    bob.reopen();
    assert!(bob.client().oldest().unwrap().as_ref() == Some(&incoming));
    assert_eq!(bob.consume().unwrap(), None);
    assert_eq!(bob.client().waiting().unwrap(), std::slice::from_ref(&waiting));
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    unchanged();
    bob.reopen();
    assert_eq!(bob.client().position().unwrap(), at);
    assert_eq!(bob.client().waiting().unwrap(), [waiting]);
    unchanged();
    assert_eq!(bob.consume().unwrap().as_deref(), Some("incoming"));
    assert_eq!(bob.consume().unwrap(), None);
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    bob.flush(&link);
    assert_eq!(bob.read(&link).1, ["sent"]);
    assert!(bob.client().waiting().unwrap().is_empty());
    alice.catch_up();
    assert_eq!(alice.heard, ["outgoing"]);
}

#[test]
fn restoring_only_the_manifest_fails_even_after_the_group_slot_is_reused() {
    let g = Grown::new();
    let (_, mut bob) = both(&g);
    let old = active_group(&bob.dir);
    let state = bob.dir.join("state");
    let backup = root().join("state");
    fs::copy(&state, &backup).unwrap();
    bob.queue(b"one").unwrap();
    assert_ne!(active_group(&bob.dir), old);
    bob.queue(b"two").unwrap();
    assert_eq!(active_group(&bob.dir), old);
    drop(bob.client.take());
    fs::copy(backup, state).unwrap();
    assert!(bob.open().is_err());
}

#[test]
fn a_missing_or_damaged_group_never_falls_back_to_the_other_slot() {
    let g = Grown::new();
    for missing in [true, false] {
        let (_, mut bob) = both(&g);
        let old = bob.dir.join(active_group(&bob.dir));
        let backup = root().join("group");
        fs::copy(&old, &backup).unwrap();
        bob.queue(b"waiting").unwrap();
        drop(bob.client.take());
        let active = bob.dir.join(active_group(&bob.dir));
        assert_ne!(active, old);
        fs::copy(backup, old).unwrap();
        if missing {
            fs::remove_file(active).unwrap();
        } else {
            fs::write(active, b"damaged").unwrap();
        }
        assert!(matches!(bob.open(), Err(Error::StorageFormat)));
    }
}

/// Writing from an old copy would use the keys of notes that already left.
#[test]
fn an_old_copy_writes_nothing_and_is_noticed() {
    let g = Grown::new();
    let (_, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let copy = root();
    for name in ["state", active_group(&bob.dir)] {
        fs::copy(bob.dir.join(name), copy.join(name)).unwrap();
    }
    bob.queue(b"sent since").unwrap();
    bob.flush(&link);
    bob.read(&link);
    drop(bob.client.take());
    bob.dir = copy;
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

#[test]
fn a_short_burst_gets_one_deadline_and_still_needs_two_matching_pages() {
    use std::time::{Duration, Instant};
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let log = bob.log.clone();
    let first = alice.say(b"first");
    let mut ready = Ready { logs: [(log.clone(), first.number.into())].into(), ..Ready::default() };
    let delay = Duration::from_secs(30);
    let start = Instant::now();
    let deadline = bob.client().observe_for_batch(&ready, 3, delay).unwrap().unwrap();
    assert!(deadline >= start + delay && deadline <= Instant::now() + delay);
    assert!(bob.client().observe_for_batch(&ready, 3, delay).unwrap().is_none());
    let last = alice.say(b"second");
    ready.logs.insert(log, last.number.into());
    assert!(bob.client().observe_for_batch(&ready, 3, delay).unwrap().is_none());
    assert!(matches!(bob.queue(b"too early"), Err(Error::Pending)));
    let link = Link::new(&g, people(&g).1.device);
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    assert!(bob.consume().unwrap().is_none());
    bob.reopen();
    assert!(bob.client().observe_for_batch(&ready, 3, delay).unwrap().is_none());
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    let count = bob
        .client()
        .consume_batch(&g.ledger, 3, delay, |batch| {
            assert_eq!(batch[0].1, Read::Note(b"first".to_vec()));
            assert_eq!(batch[1].1, Read::Note(b"second".to_vec()));
            Ok(batch.len())
        })
        .unwrap();
    assert_eq!(count, Some(2));
    assert_eq!(bob.client().position().unwrap().number.get(), last.number.get());
}

#[test]
fn skip_the_delay_for_full_batches_disabled_windows_or_competing_work() {
    use std::time::Duration;
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, people(&g).1.device);
    let delay = Duration::from_secs(30);
    for case in ["full", "disabled", "unavailable", "multiple", "restart", "outbox"] {
        if case == "outbox" {
            bob.queue(b"still pending").unwrap();
        }
        let entry = alice.say(b"another");
        let mut ready =
            Ready { logs: [(bob.log.clone(), entry.number.into())].into(), ..Ready::default() };
        if case == "unavailable" {
            ready.unavailable.push(g.channel().0);
        }
        if case == "multiple" {
            ready.logs.insert(g.channel().0, entry.number.into());
        }
        if case == "restart" {
            bob.reopen();
        }
        let target = if case == "full" { 1 } else { 2 };
        let max_delay = if case == "disabled" { Duration::ZERO } else { delay };
        assert_eq!(
            bob.client().observe_for_batch(&ready, target, max_delay).unwrap(),
            None,
            "{case}"
        );
        assert!(matches!(bob.queue(b"too early"), Err(Error::Pending)));
        assert_eq!(bob.read(&link).1, ["another"]);
    }
}
