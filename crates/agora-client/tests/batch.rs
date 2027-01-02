#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Client, Error, Read};
use agora_contract::{
    ids::{DeviceId, Digest, LogId},
    relay::{Entry, Kind, Progress},
};
use agora_core::{
    directory::{Ledger, Sight},
    group,
};
use common::Grown;
use openmls_traits::random::OpenMlsRand;
use pair::{Link, Pair, both, guest, host, pair, people, revoke, root};
use std::{
    io::{Read as _, Write},
    path::PathBuf,
    process::{self, Command, Stdio},
    sync::atomic::Ordering::Relaxed,
    time::Duration,
};

fn note(text: &[u8]) -> Read {
    Read::Note(text.to_vec())
}

fn reads(batch: Vec<(Entry, Read)>) -> Vec<Read> {
    batch.into_iter().map(|(_, read)| read).collect()
}

fn take(client: &mut Client, g: &Grown, limit: usize, budget: Duration) -> Vec<Read> {
    client.consume_batch(&g.ledger, limit, budget, |batch| Ok(reads(batch))).unwrap().unwrap()
}

fn take_with_status(
    client: &mut Client,
    g: &Grown,
    limit: usize,
    budget: Duration,
) -> (Vec<Read>, bool) {
    client
        .consume_batch_with_status(&g.ledger, limit, budget, |batch| Ok(reads(batch)))
        .unwrap()
        .unwrap()
}

#[test]
fn a_wrong_directory_cannot_settle_even_our_own_note_at_the_front_of_a_batch() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let request = bob.queue(b"kept").unwrap();
    bob.flush(&link);
    alice.say(b"answer");
    assert_eq!(bob.fetch(&link), Progress::CaughtUp);
    bob.reopen();
    let before = bob.client().position().unwrap();
    let wrong = pair::another_directory(&g, &g.ledger);
    let result = bob.client().consume_batch::<()>(&wrong, 8, Duration::MAX, |_| {
        panic!("no delivery under a different directory")
    });
    assert!(matches!(result, Err(Error::Group(group::Error::Directory(Sight::Another { .. })))));
    bob.reopen();
    assert_eq!(bob.client().position().unwrap(), before);
    assert_eq!(bob.client().waiting().unwrap(), [request]);
    assert_eq!(take(bob.client(), &g, 8, Duration::MAX), [Read::Sent, note(b"answer")]);
}

#[cfg(feature = "profiling")]
#[test]
fn a_ready_batch_commits_once_only_after_acceptance() {
    use agora_client::profile::{self, Stage};

    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    for text in [b"a", b"b", b"c"] {
        alice.say(text);
    }
    assert_eq!(bob.fetch(&link), Progress::CaughtUp);
    let expected = vec![note(b"a"), note(b"b"), note(b"c")];
    let _ = profile::take();
    let refused =
        bob.client().consume_batch_with_status::<()>(&g.ledger, 8, Duration::MAX, |batch| {
            assert_eq!(reads(batch), expected);
            Err(Error::Protocol)
        });
    assert!(matches!(refused, Err(Error::Protocol)));
    let counters = profile::take();
    assert_eq!(counters[&Stage::Settle].calls, 3);
    assert!(!counters.contains_key(&Stage::Commit));

    let preparation_reads = counters[&Stage::FileRead].calls;
    assert_eq!(take_with_status(bob.client(), &g, 8, Duration::MAX), (expected, false));
    let counters = profile::take();
    assert_eq!(counters[&Stage::Batch].calls, 1);
    assert_eq!(counters[&Stage::FileRead].calls, preparation_reads);
    assert_eq!(counters[&Stage::Settle].calls, 3);
    assert_eq!(counters[&Stage::Commit].calls, 1);
}

#[test]
fn the_limits_apply_only_to_the_confirmed_prefix() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    for text in [b"a", b"b", b"c", b"d"] {
        alice.say(text);
    }
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    let last = alice.say(b"e");
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    let none = |client: &mut Client, limit| {
        let got =
            client.consume_batch_with_status::<()>(&g.ledger, limit, Duration::MAX, |_| panic!());
        assert_eq!(got.unwrap(), None);
    };
    none(bob.client(), 0);
    assert_eq!(
        take_with_status(bob.client(), &g, 2, Duration::MAX),
        (vec![note(b"a"), note(b"b")], true)
    );
    assert_eq!(take_with_status(bob.client(), &g, 8, Duration::ZERO), (vec![note(b"c")], true));
    assert_eq!(take_with_status(bob.client(), &g, 8, Duration::MAX), (vec![note(b"d")], false));
    bob.reopen();
    none(bob.client(), 8);
    assert_eq!(bob.client().oldest().unwrap(), Some(last));
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    assert_eq!(take_with_status(bob.client(), &g, 8, Duration::MAX), (vec![note(b"e")], false));
    none(bob.client(), 8);
}

#[test]
fn neither_a_change_nor_a_stale_echo_can_join_a_run_of_notes() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    g.world.faults().takes_stale_notes.store(true, Relaxed);
    let stale = bob.queue(b"old").unwrap();
    alice.say(b"before");
    alice.rename();
    alice.say(b"one");
    alice.say(b"two");
    let echo = bob.flush_one(&link).unwrap().unwrap();
    alice.say(b"after");
    assert_eq!(bob.fetch(&link), Progress::CaughtUp);
    let next = |client: &mut Client| take_with_status(client, &g, 8, Duration::MAX);
    assert_eq!(next(bob.client()), (vec![note(b"before")], true));
    assert_eq!(next(bob.client()), (vec![Read::Control], true));
    bob.reopen();
    assert_eq!(next(bob.client()), (vec![note(b"one"), note(b"two")], true));
    // Trying the stale echo while building that batch must not settle it.
    bob.reopen();
    assert_eq!(bob.client().oldest().unwrap().unwrap().number, echo.number);
    assert_eq!(bob.client().waiting().unwrap(), [stale]);
    assert_eq!(next(bob.client()), (vec![Read::Worthless(group::Error::PastEpoch)], true));
    assert!(bob.client().waiting().unwrap().is_empty());
    assert_eq!(next(bob.client()), (vec![note(b"after")], false));
}

#[test]
fn a_revocation_must_be_settled_alone_before_reading_on() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.invite_agent();
    assert_eq!(bob.read(&link).1, ["change"]);
    alice.say(b"one");
    alice.say(b"two");
    revoke(&g, &mut alice.ledger, &g.machine.id);
    let announced = alice.announce();
    assert_eq!(announced.kind, Kind::Revocation);
    let removal = alice.remove(&g.machine.id);
    alice.say(b"after");
    assert_eq!(bob.fetch(&link), Progress::CaughtUp);
    assert_eq!(take(bob.client(), &g, 8, Duration::MAX), [note(b"one"), note(b"two")]);
    let blocked = bob.client().consume_batch::<()>(&g.ledger, 8, Duration::MAX, |_| panic!());
    assert!(matches!(blocked, Err(Error::Group(group::Error::Directory(Sight::Ahead)))));
    bob.reopen();
    assert_eq!(bob.client().oldest().unwrap().as_ref(), Some(&announced));
    assert!(bob.client().shut_out().unwrap().is_empty());
    bob.read_directory();
    let ledger = bob.ledger.clone();
    let next =
        |client: &mut Client| client.consume_batch(&ledger, 8, Duration::MAX, Ok).unwrap().unwrap();
    assert_eq!(next(bob.client()), [(announced, Read::Control)]);
    bob.reopen();
    assert_eq!(bob.client().shut_out().unwrap(), std::slice::from_ref(&g.machine.id));
    assert_eq!(next(bob.client()), [(removal, Read::Control)]);
    assert!(bob.client().shut_out().unwrap().is_empty());
    assert_eq!(reads(next(bob.client())), [note(b"after")]);
}

#[test]
fn a_host_can_retry_a_partial_delivery_with_one_effect_per_position() {
    use std::collections::BTreeSet;

    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let log = bob.log.clone();
    let first = alice.say(b"same").number;
    let second = alice.say(b"same").number;
    let third = alice.say(b"last").number;
    assert_eq!(bob.fetch(&link), Progress::CaughtUp);
    let start = bob.client().position().unwrap();
    // The host's effects survive independently of the client's checkpoint.
    let mut seen = BTreeSet::new();
    let mut effects = Vec::new();
    for refuse in [true, false] {
        let result = bob.client().consume_batch(&g.ledger, 8, Duration::MAX, |batch| {
            assert!(batch.iter().map(|(entry, _)| entry.number).eq([first, second, third]));
            for (entry, read) in batch {
                if refuse && entry.number == second {
                    return Err(Error::Protocol);
                }
                if seen.insert((log.clone(), entry.number)) {
                    effects.push((entry.number, read));
                }
            }
            Ok(())
        });
        if refuse {
            assert!(matches!(result, Err(Error::Protocol)));
            assert_eq!(effects, [(first, note(b"same"))]);
            bob.reopen();
            assert_eq!(bob.client().position().unwrap(), start);
        } else {
            assert_eq!(result.unwrap(), Some(()));
        }
    }
    assert_eq!(effects, [(first, note(b"same")), (second, note(b"same")), (third, note(b"last"))]);
    bob.reopen();
    assert_eq!(bob.consume().unwrap(), None);
}

#[test]
fn a_note_ahead_of_the_directory_remains_readable_after_the_good_prefix() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.say(b"one");
    alice.say(b"two");
    revoke(&g, &mut alice.ledger, &g.machine.id);
    let later = alice.say(b"later");
    assert_eq!(bob.fetch(&link), Progress::CaughtUp);
    assert_eq!(
        take_with_status(bob.client(), &g, 8, Duration::MAX),
        (vec![note(b"one"), note(b"two")], true)
    );
    let blocked =
        bob.client().consume_batch_with_status::<()>(&g.ledger, 8, Duration::MAX, |_| panic!());
    assert!(matches!(blocked, Err(Error::Group(group::Error::Directory(Sight::Ahead)))));
    bob.reopen();
    assert_eq!(bob.client().oldest().unwrap(), Some(later));
    bob.read_directory();
    assert_eq!(bob.consume().unwrap().as_deref(), Some("later"));
    assert_eq!(bob.consume().unwrap(), None);
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Resume {
    dir: PathBuf,
    device: DeviceId,
    log: LogId,
    organisation: Digest,
    directory: LogId,
    entries: Vec<Entry>,
}

fn in_child(stage: &str) -> ! {
    let mut input = std::io::stdin().lock();
    let mut key = [0; 32];
    input.read_exact(&mut key).unwrap();
    let args: Resume = serde_json::from_reader(input).unwrap();
    let mut ledger = Ledger::new(args.organisation, args.directory);
    for entry in args.entries {
        ledger.read(&entry, &AwsLc).unwrap();
    }
    let mut client = Client::open(&args.dir, key, args.device, args.log).unwrap();
    let delivered = client.consume_batch_with_status(&ledger, 8, Duration::MAX, |batch| {
        assert_eq!(reads(batch), [note(b"one"), Read::Sent, note(b"two")]);
        if stage == "before" {
            process::exit(42);
        }
        Ok(())
    });
    assert_eq!(delivered.unwrap(), Some(((), false)));
    process::exit(43);
}

#[test]
fn the_whole_batch_survives_an_abrupt_exit_before_or_after_commit() {
    if let Ok(stage) = std::env::var("AGORA_BATCH_CHILD") {
        in_child(&stage);
    }
    let g = Grown::new();
    let Pair { log, mut chain, a, first, b, second } = pair(&g);
    let (alice, bob) = people(&g);
    let (uplink, downlink) = (Link::new(&g, alice.device), Link::new(&g, bob.device));
    let mut alice = host(&g, alice, log.clone(), &chain, a, first);
    let (dir, key) = (root(), AwsLc.random_array().unwrap());
    let start = chain.position();
    let client = Client::create(&dir, key, bob.device.clone(), start, b, second).unwrap();
    let mut bob = guest(&g, (bob, g.ledger.clone()), log.clone(), (dir.clone(), key), client);

    alice.queue(b"one").unwrap();
    alice.queue(b"two").unwrap();
    let mine = bob.queue(b"mine").unwrap();
    let later = bob.queue(b"later").unwrap();
    alice.flush_one(&uplink).unwrap().unwrap();
    bob.flush_one(&downlink).unwrap().unwrap();
    alice.flush_one(&uplink).unwrap().unwrap();
    assert_eq!(bob.fetch(&downlink), Progress::CaughtUp);
    let expected = g.world.page(&g.member.id, &log, start.number.get()).unwrap();
    for entry in &expected {
        chain.read(entry).unwrap();
    }
    let refused = bob.client().consume_batch::<()>(&g.ledger, 8, Duration::MAX, |batch| {
        assert!(batch.iter().map(|(entry, _)| entry).eq(&expected));
        assert_eq!(reads(batch), [note(b"one"), Read::Sent, note(b"two")]);
        Err(Error::Protocol)
    });
    assert!(matches!(refused, Err(Error::Protocol)));
    assert_eq!(bob.client().position().unwrap(), start);
    assert_eq!(bob.client().waiting().unwrap(), [mine.clone(), later.clone()]);

    let args = Resume {
        dir,
        device: g.member.id.clone(),
        log,
        organisation: *g.ledger.organisation(),
        directory: g.log.clone(),
        entries: g.world.page(&g.member.id, &g.log, 0).unwrap(),
    };
    // Only the synthetic fixture crosses the anonymous pipe. Neither exit runs Drop.
    let crash = |stage, code| {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "the_whole_batch_survives_an_abrupt_exit_before_or_after_commit"])
            .env("AGORA_BATCH_CHILD", stage)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(&key).unwrap();
        serde_json::to_writer(&mut input, &args).unwrap();
        drop(input);
        assert_eq!(child.wait().unwrap().code(), Some(code));
    };
    drop(bob.client.take());
    crash("before", 42);
    bob.reopen();
    assert_eq!(bob.client().position().unwrap(), start);
    assert_eq!(bob.client().waiting().unwrap(), [mine, later.clone()]);
    drop(bob.client.take());
    crash("after", 43);
    bob.reopen();
    assert_eq!(bob.client().position().unwrap(), chain.position());
    assert_eq!(bob.client().waiting().unwrap(), [later]);
    assert_eq!(bob.consume().unwrap(), None);
    assert!(matches!(bob.flush_one(&downlink), Err(Error::Pending)));
    assert_eq!(bob.read(&downlink), (Progress::CaughtUp, vec![]));
    bob.flush(&downlink);
    assert_eq!(bob.read(&downlink).1, ["sent"]);
    assert_eq!(alice.read(&uplink).1, ["sent", "mine", "sent", "later"]);
    alice.queue(b"three").unwrap();
    alice.flush(&uplink);
    assert_eq!(bob.read(&downlink).1, ["three"]);
}
