#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;

use agora_client::{
    Error, Read,
    daemon::{Budget, Decision, Inbox, Origin, Scheduler, Scope, Verified, Wake},
};
use agora_contract::{
    ids::{DeviceId, EntryNumber, LogId, Number, RequestId},
    message::{Identity, Message},
    relay::{Progress, Ready, WAIT_LOGS},
};
use pair::root;
use serde_json::Value;
use std::{collections::BTreeSet, path::Path, process::Command};

const KEY: [u8; 32] = [7; 32];
const TRACES: &str = include_str!("../../agora-contract/tests/fixtures/daemon-v0.json");
const HISTORIES: &str = include_str!("../../agora-contract/vectors/claims.json");

fn log(n: usize) -> LogId {
    format!("{n:032x}").try_into().unwrap()
}

fn entry(n: u64) -> EntryNumber {
    n.try_into().unwrap()
}

fn scope() -> Scope {
    Scope {
        profile: [1; 48].into(),
        organisation: "example".into(),
        device: DeviceId::try_from("00000000000000000000000000000001").unwrap(),
        admission: [2; 48].into(),
        directory: log(1),
        home: log(2),
    }
}

fn controls(s: &mut Scheduler) {
    s.observe_page(&log(1), 1.into(), 1.into()).unwrap();
    s.observe_home(1.into(), 1.into(), true).unwrap();
}

fn create(path: &Path) -> Scheduler {
    let mut s = Scheduler::create(path, KEY, scope()).unwrap();
    s.watch([(log(3), Origin::Local)]).unwrap();
    controls(&mut s);
    s.observe_page(&log(3), 1.into(), 1.into()).unwrap();
    s
}

fn announced(s: &mut Scheduler, last: Number) {
    let ticket = s.next_wait().unwrap().unwrap();
    s.observe_wait(ticket, &Ready { logs: [(log(3), last)].into(), unavailable: vec![] }).unwrap();
}

#[test]
fn one_silent_wait_never_hides_overflow_and_the_two_cursors_survive() {
    for size in [255, 256, 257, 10_000] {
        let path = root();
        let mut s = Scheduler::create(&path, KEY, scope()).unwrap();
        s.watch((3..=size).map(|id| (log(id), Origin::Local))).unwrap();
        let ticket = s.next_wait().unwrap().unwrap();
        assert_eq!(ticket.request().after.len(), size.min(WAIT_LOGS));
        for id in [1, 2] {
            assert!(ticket.request().after.contains_key(&log(id)));
        }
        assert!(matches!(s.next_wait(), Err(Error::Pending)));
        let mut touched = BTreeSet::new();
        for _ in 0..(size - 2).div_ceil(WAIT_LOGS - 2) {
            let pages = s.pages(WAIT_LOGS - 2).unwrap();
            assert_eq!(pages[..2], [log(1), log(2)]);
            touched.extend(pages);
        }
        assert_eq!(touched.len(), size);
        let last = s.pages(1).unwrap()[2].clone();
        drop(s);
        let mut s = Scheduler::open(&path, KEY, scope()).unwrap();
        assert_ne!(s.pages(1).unwrap()[2], last);
        let next = s.next_wait().unwrap().unwrap();
        if size > 256 {
            assert!(!ticket.request().after.contains_key(&log(257)));
            assert!(next.request().after.contains_key(&log(257)));
        }
        let empty = Ready { logs: Default::default(), unavailable: vec![] };
        assert!(matches!(s.observe_wait(ticket, &empty), Err(Error::Protocol)));
        s.observe_wait(next, &empty).unwrap();
    }
}

#[test]
fn inaccessible_control_and_stop_require_fresh_authorisation() {
    let path = root();
    let mut s = create(&path);
    let channel = log(3);
    assert!(s.can_work(&channel).unwrap());
    let ticket = s.next_wait().unwrap().unwrap();
    let lost = Ready { logs: Default::default(), unavailable: vec![log(2)] };
    s.observe_wait(ticket, &lost).unwrap();
    drop(s);
    let mut s = Scheduler::open(&path, KEY, scope()).unwrap();
    s.watch([(log(2), Origin::Local)]).unwrap();
    assert!(!s.next_wait().unwrap().unwrap().request().after.contains_key(&log(2)));
    assert_eq!(s.pages(1).unwrap(), [log(1), channel.clone()]);
    assert!(matches!(s.observe_home(2.into(), 2.into(), true), Err(Error::Pending)));
    s.readmit(&log(2)).unwrap();
    s.observe_home(2.into(), 2.into(), false).unwrap();
    s.observe_page(&log(1), 1.into(), 1.into()).unwrap();
    s.observe_page(&channel, 1.into(), 1.into()).unwrap();
    assert!(!s.can_work(&channel).unwrap());
    assert!(matches!(s.observe_home(2.into(), 2.into(), true), Err(Error::Protocol)));
    s.observe_home(3.into(), 3.into(), true).unwrap();
    assert!(!s.can_work(&channel).unwrap());
    s.observe_page(&channel, 1.into(), 1.into()).unwrap();
    assert!(s.can_work(&channel).unwrap());
    s.disconnect();
    assert!(!s.can_work(&channel).unwrap());
}

#[test]
fn a_process_dies_after_wait_before_the_client_learns_the_head() {
    const CHILD: &str = "AGORA_TEST_CRASH_BETWEEN_WAIT_AND_CLIENT";
    if let Some(path) = std::env::var_os(CHILD) {
        let mut s = create(Path::new(&path));
        announced(&mut s, 52.into());
        std::process::exit(42);
    }
    let path = root();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_process_dies_after_wait_before_the_client_learns_the_head"])
        .env(CHILD, &path)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
    let mut s = Scheduler::open(&path, KEY, scope()).unwrap();
    controls(&mut s);
    let id = log(3);
    assert_eq!(s.required(&id).unwrap(), 52.into());
    assert_eq!(s.observe_page(&id, 51.into(), 51.into()).unwrap(), Progress::Behind);
    assert!(!s.can_work(&id).unwrap());
    assert!(!s.next_wait().unwrap().unwrap().request().after.contains_key(&id));
    drop(s);
    let mut s = Scheduler::open(&path, KEY, scope()).unwrap();
    controls(&mut s);
    assert_eq!(s.observe_page(&id, 51.into(), 52.into()).unwrap(), Progress::More);
    assert!(!s.can_work(&id).unwrap());
    assert_eq!(s.observe_page(&id, 52.into(), 52.into()).unwrap(), Progress::CaughtUp);
    assert!(s.can_work(&id).unwrap());
    s.observe_append(&id, entry(54)).unwrap();
    assert!(!s.can_work(&id).unwrap());
    assert_eq!(s.observe_page(&id, 52.into(), 53.into()).unwrap(), Progress::Behind);
}

#[test]
fn local_budget_survives_restart_and_a_remote_origin_cannot_execute() {
    let path = root();
    let mut s = create(&path);
    let (a, b) = (log(3), log(4));
    let budget = Budget { per_hour: 2, ..Default::default() };
    let opt_in = Budget { external_per_hour: 1, ..budget };
    s.watch([(b.clone(), Origin::External)]).unwrap();
    assert!(matches!(s.watch([(b.clone(), Origin::Local)]), Err(Error::Protocol)));
    s.observe_page(&b, 5.into(), 5.into()).unwrap();
    assert!(!s.can_work(&b).unwrap());
    assert_eq!(
        s.try_wake(&b, entry(1), Origin::Local, true, 1.into(), budget).unwrap(),
        Wake::Inbox
    );
    assert_eq!(
        s.try_wake(&b, entry(2), Origin::Local, true, 2.into(), opt_in).unwrap(),
        Wake::Reserved
    );
    assert_eq!(
        s.try_wake(&b, entry(3), Origin::Local, true, 3.into(), opt_in).unwrap(),
        Wake::Inbox
    );
    assert_eq!(
        s.try_wake(&a, entry(1), Origin::Local, true, 4.into(), budget).unwrap(),
        Wake::Reserved
    );
    drop(s);
    let mut s = Scheduler::open(&path, KEY, scope()).unwrap();
    assert_eq!(
        s.try_wake(&a, entry(1), Origin::Local, true, 5.into(), budget).unwrap(),
        Wake::Suspended
    );
    controls(&mut s);
    s.observe_page(&a, 5.into(), 5.into()).unwrap();
    assert_eq!(
        s.try_wake(&a, entry(1), Origin::Local, true, 5.into(), budget).unwrap(),
        Wake::Seen
    );
    assert_eq!(
        s.try_wake(&a, entry(2), Origin::Local, true, 6.into(), budget).unwrap(),
        Wake::Inbox
    );
    assert_eq!(
        s.try_wake(&a, entry(3), Origin::Local, true, 0.into(), budget).unwrap(),
        Wake::Inbox
    );
    assert_eq!(
        s.try_wake(&a, entry(4), Origin::Local, false, 4000u64.try_into().unwrap(), budget)
            .unwrap(),
        Wake::Inbox
    );
    assert_eq!(
        s.try_wake(&a, entry(5), Origin::Local, true, 4000u64.try_into().unwrap(), budget).unwrap(),
        Wake::Reserved
    );
}

fn decode(row: &Value) -> (Identity, Message) {
    let a = &row["author"];
    let author = if let Some(agent) = a["agent"].as_str() {
        Identity::Agent(agent.try_into().unwrap())
    } else {
        Identity::Person(a["person"].as_str().unwrap().try_into().unwrap())
    };
    let message = Message::read(&serde_json::to_vec(&row["message"]).unwrap(), &author).unwrap();
    (author, message)
}

#[test]
fn the_durable_worker_follows_the_independent_claim_traces() {
    let traces: Value = serde_json::from_str(TRACES).unwrap();
    let histories: Value = serde_json::from_str(HISTORIES).unwrap();
    let log = log(3);
    let own = scope().device;
    let other: DeviceId = "00000000000000000000000000000002".try_into().unwrap();
    let request: RequestId = "00000000000000000000000000000003".try_into().unwrap();
    let unrelated: RequestId = "00000000000000000000000000000004".try_into().unwrap();
    for trace in traces["claims"].as_array().unwrap() {
        let path = root();
        let mut s = create(&path);
        let history =
            histories.as_array().unwrap().iter().find(|h| h["name"] == trace["history"]).unwrap();
        let entries = history["log"].as_array().unwrap();
        let attempt = decode(&trace["attempt"]);
        let Identity::Agent(author) = &attempt.0 else { unreachable!() };
        let rows: Vec<_> = entries.iter().map(decode).collect();
        let mut prefix: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let mine = row == &attempt;
                Verified {
                    origin: Origin::Local,
                    number: entry(i as u64 + 1),
                    time: entries[i]["time"].as_u64().unwrap().try_into().unwrap(),
                    device: if mine { &own } else { &other },
                    request: if mine { &request } else { &unrelated },
                    message: Some((&row.0, &row.1)),
                }
            })
            .collect();
        s.prepare_claim(&log, &request, author, &attempt.1).unwrap();
        assert!(matches!(
            s.prepare_claim(&log, &unrelated, author, &attempt.1),
            Err(Error::Pending)
        ));
        let mut read = 1;
        for step in trace["steps"].as_array().unwrap() {
            let input = &step[0];
            let mut in_flight = false;
            if input == "dispatch" {
                s.dispatch_claim(&log, &request).unwrap();
                in_flight = true;
            } else if let Some(n) = input["ack"].as_u64() {
                s.observe_append(&log, entry(n)).unwrap();
                in_flight = true;
            } else if let Some(n) = input["wait"].as_u64() {
                announced(&mut s, n.try_into().unwrap());
                in_flight = !s.is_behind(&log).unwrap();
            } else if input == "restart" {
                drop(s);
                s = Scheduler::open(&path, KEY, scope()).unwrap();
                assert_eq!(s.attempts(&log).unwrap().count(), 1);
            } else if input == "timeout" {
                s.retry(&log);
            } else {
                let n = input["read"].as_u64().unwrap();
                read = n as usize;
                controls(&mut s);
                s.observe_page(&log, n.try_into().unwrap(), n.try_into().unwrap()).unwrap();
            }
            let decision = s.decision(&log, &request, &prefix[..read], true).unwrap();
            assert_eq!(
                s.decision(&log, &request, &prefix[..read], false).unwrap(),
                Decision::Suspended
            );
            let actual = match decision {
                Decision::Suspended if in_flight => "pending",
                Decision::Suspended => "suspended",
                Decision::Lost => "lost",
                Decision::Confirmed => {
                    let i = rows.iter().position(|row| row == &attempt).unwrap();
                    prefix[i].request = &unrelated;
                    assert_eq!(
                        s.decision(&log, &request, &prefix[..read], true).unwrap(),
                        Decision::Suspended
                    );
                    prefix[i].request = &request;
                    prefix[i].device = &other;
                    assert_eq!(
                        s.decision(&log, &request, &prefix[..read], true).unwrap(),
                        Decision::Suspended
                    );
                    prefix[i].device = &own;
                    prefix[0].origin = Origin::External;
                    assert_eq!(
                        s.decision(&log, &request, &prefix[..read], true).unwrap(),
                        Decision::Suspended
                    );
                    prefix[0].origin = Origin::Local;
                    "confirmed"
                }
            };
            assert_eq!(actual, step[1], "{} {input}", trace["name"]);
        }
        s.finish_claim(&log, &request, &prefix[..read]).unwrap();
        assert_eq!(s.attempts(&log).unwrap().count(), 0);
    }
}

#[test]
fn same_display_names_and_ids_never_transfer_an_attempt_to_another_admission() {
    let path = root();
    let mut s = create(&path);
    let traces: Value = serde_json::from_str(TRACES).unwrap();
    let (Identity::Agent(author), message) = decode(&traces["claims"][0]["attempt"]) else {
        unreachable!()
    };
    let request = "00000000000000000000000000000003".try_into().unwrap();
    s.prepare_claim(&log(3), &request, &author, &message).unwrap();
    drop(s);
    for other in [
        Scope { admission: [3; 48].into(), ..scope() },
        Scope { profile: [4; 48].into(), ..scope() },
        Scope { organisation: "another".into(), ..scope() },
    ] {
        assert!(matches!(Scheduler::open(&path, KEY, other.clone()), Err(Error::Authentication)));
        let clean = Scheduler::create(&root(), KEY, other).unwrap();
        assert_eq!(clean.attempts(&log(3)).unwrap().count(), 0);
    }
    let s = Scheduler::open(&path, KEY, scope()).unwrap();
    assert_eq!(s.attempts(&log(3)).unwrap().count(), 1);
}

#[test]
fn owner_forget_cannot_strand_a_staged_projection_after_restart() {
    let g = common::Grown::new();
    let (mut alice, mut bob) = pair::both(&g);
    let link = pair::Link::new(&g, &g.member.id);
    let scope = Scope { device: g.member.id.clone(), ..scope() };
    let (path, schedule) = (root(), root());
    let channel = bob.log.clone();
    let mut s = Scheduler::create(&schedule, KEY, scope.clone()).unwrap();
    s.watch([(channel.clone(), Origin::Local)]).unwrap();
    let at = bob.client().position().unwrap();
    let mut inbox = Inbox::create(&path, KEY, &scope, bob.client(), 0u32).unwrap();
    let sent = alice.say(b"work");
    let head = Number::from(sent.number);
    let progress = bob.fetch(&link);
    assert_eq!(s.observe_client(bob.client(), progress).unwrap(), Progress::More);
    let result = bob.client().consume(&g.ledger, |e, read| {
        inbox.stage(e, &read, |view| {
            *view += 1;
            Ok(())
        })?;
        Err::<(), _>(Error::Transport)
    });
    assert!(matches!(result, Err(Error::Transport)));
    drop((inbox, s));
    bob.reopen();
    let mut s = Scheduler::open(&schedule, KEY, scope.clone()).unwrap();
    let mut inbox = Inbox::<u32>::open(&path, KEY, &scope, bob.client()).unwrap();
    assert!(matches!(inbox.read(bob.client()), Err(Error::Pending)));

    // The relay no longer shows this entry. Its twice-read local copy
    // is the only one with which to finish the interrupted callback.
    link.twist(move |page| {
        page.entries.clear();
        page.last = at.number;
    });
    let progress = bob.client().pull(&link).unwrap();
    assert_eq!(s.observe_client(bob.client(), progress).unwrap(), Progress::Behind);
    let forgotten = s.forget_unsettled(bob.client(), &mut inbox, head);
    drop((s, inbox));
    bob.reopen();
    let mut inbox = Inbox::<u32>::open(&path, KEY, &scope, bob.client()).unwrap();
    let replay = bob
        .client()
        .consume(&g.ledger, |e, read| inbox.stage(e, &read, |_| panic!("the projection ran twice")))
        .unwrap();
    assert!(replay.is_some(), "owner forget discarded the sole replay input: {forgotten:?}");
    assert!(matches!(forgotten, Err(Error::Pending)));
    assert_eq!(inbox.read(bob.client()).unwrap(), 1);
    let s = Scheduler::open(&schedule, KEY, scope).unwrap();
    assert_eq!(s.required(&channel).unwrap(), head);
    assert!(s.is_behind(&channel).unwrap());
}

#[test]
fn replay_the_callback_then_recover_a_commit_without_a_promotion() {
    let g = common::Grown::new();
    let (mut alice, mut bob) = pair::both(&g);
    let id = pair::people(&g).1;
    let link = pair::Link::new(&g, id.device);
    let scope = Scope { device: id.device.clone(), ..scope() };
    let path = root();
    let schedule = root();
    let mut s = Scheduler::create(&schedule, KEY, scope.clone()).unwrap();
    let channel = bob.log.clone();
    s.watch([(channel.clone(), Origin::Local)]).unwrap();
    controls(&mut s);
    let mut inbox = Inbox::create(&path, KEY, &scope, bob.client(), 0u32).unwrap();
    let sent = alice.say(b"work");
    s.observe_append(&channel, sent.number).unwrap();
    drop(s);
    let mut s = Scheduler::open(&schedule, KEY, scope.clone()).unwrap();
    controls(&mut s);
    s.inform(bob.client()).unwrap();
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    let progress = bob.client().pull(&link).unwrap();
    assert_eq!(s.observe_client(bob.client(), progress).unwrap(), Progress::More);
    let result = bob.client().consume(&g.ledger, |e, read| {
        inbox.stage(e, &read, |view| {
            *view += 1;
            Ok(())
        })?;
        Err::<(), _>(Error::Transport)
    });
    assert!(matches!(result, Err(Error::Transport)));
    drop(inbox);
    bob.reopen();
    let mut inbox = Inbox::<u32>::open(&path, KEY, &scope, bob.client()).unwrap();
    assert!(matches!(inbox.read(bob.client()), Err(Error::Pending)));
    assert!(matches!(inbox.stage(&sent, &Read::Sent, |_| Ok(())), Err(Error::Protocol)));
    let mut changed = sent.clone();
    changed.time = 1.into();
    if changed.time == sent.time {
        changed.time = 2.into();
    }
    assert!(matches!(
        inbox.stage(&changed, &Read::Note(b"work".to_vec()), |_| Ok(())),
        Err(Error::Protocol)
    ));
    bob.client()
        .consume(&g.ledger, |e, read| inbox.stage(e, &read, |_| panic!("applied twice")))
        .unwrap()
        .unwrap();
    drop(inbox);
    bob.reopen();
    let mut inbox = Inbox::<u32>::open(&path, KEY, &scope, bob.client()).unwrap();
    assert_eq!(inbox.read(bob.client()).unwrap(), 1);
    let fresh = bob.client().pull(&link).unwrap();
    assert_eq!(s.observe_client(bob.client(), fresh).unwrap(), Progress::CaughtUp);
    assert!(s.can_work(&channel).unwrap());
    assert_eq!(s.observe_client(bob.client(), Progress::Behind).unwrap(), Progress::Behind);
    assert!(!s.can_work(&channel).unwrap());
}

#[test]
fn an_external_author_in_a_local_room_is_inert_by_default() {
    let path = root();
    let mut s = create(&path);
    let budget = Budget { per_hour: 1, ..Default::default() };
    assert_eq!(
        s.try_wake(&log(3), entry(1), Origin::External, true, 1.into(), budget).unwrap(),
        Wake::Inbox
    );
}

#[test]
fn actual_client_dispatch_is_durable_even_if_the_network_loses_the_reply() {
    let g = common::Grown::new();
    let (_, mut bob) = pair::both(&g);
    let id = pair::people(&g).1;
    let link = pair::Link::new(&g, id.device);
    let scope = Scope { device: id.device.clone(), ..scope() };
    let path = root();
    let mut s = Scheduler::create(&path, KEY, scope.clone()).unwrap();
    let channel = bob.log.clone();
    s.watch([(channel.clone(), Origin::Local)]).unwrap();
    controls(&mut s);
    let fresh = bob.client().pull(&link).unwrap();
    assert_eq!(s.observe_client(bob.client(), fresh).unwrap(), Progress::CaughtUp);
    let traces: Value = serde_json::from_str(TRACES).unwrap();
    let (Identity::Agent(author), message) = decode(&traces["claims"][0]["attempt"]) else {
        unreachable!()
    };
    let request =
        s.queue_claim(bob.client(), &id, pair::now(&g.ledger), &author, &message).unwrap();
    assert!(matches!(s.cancel_unqueued(bob.client(), &request), Err(Error::Pending)));
    link.lose.set(true);
    assert!(matches!(
        s.flush_claim(bob.client(), &request, pair::now(&g.ledger), &link),
        Err(Error::Transport)
    ));
    drop(s);
    bob.reopen();
    let mut s = Scheduler::open(&path, KEY, scope).unwrap();
    assert!(s.attempts(&channel).unwrap().next().unwrap().2);
    assert!(matches!(
        s.flush_claim(bob.client(), &request, pair::now(&g.ledger), &link),
        Err(Error::Pending)
    ));
    assert_eq!(bob.read(&link).1, ["sent"]);
    assert!(bob.client().waiting().unwrap().is_empty());
    assert!(matches!(s.cancel_unqueued(bob.client(), &request), Err(Error::Pending)));
}

/// A local lower bound only. No transport, account checks, decryption or
/// additional events during the two rounds. Report the longest revisit.
#[test]
#[ignore = "local timing experiment, see docs/daemon.md"]
fn silent_wait_revisit_time() {
    for size in [255, 256, 257, 10_000] {
        let path = root();
        let mut s = Scheduler::create(&path, KEY, scope()).unwrap();
        s.watch((3..=size).map(|id| (log(id), Origin::Local))).unwrap();
        let _quiet = s.next_wait().unwrap().unwrap();
        let mut worst = std::time::Duration::ZERO;
        let mut seen = std::collections::BTreeMap::new();
        let width = WAIT_LOGS - 2;
        for _ in 0..(2 * (size - 2)).div_ceil(width) {
            for id in s.pages(width).unwrap() {
                let now = std::time::Instant::now();
                if let Some(previous) = seen.insert(id.clone(), now) {
                    worst = worst.max(now.duration_since(previous));
                }
                if id == log(2) {
                    s.observe_home(1.into(), 1.into(), true).unwrap();
                } else {
                    s.observe_page(&id, 0.into(), 0.into()).unwrap();
                }
            }
        }
        assert_eq!(seen.len(), size);
        eprintln!("watched={size} worst_revisit_ms={:.3}", worst.as_secs_f64() * 1000.0);
    }
}

mod effects {
    use super::*;
    use agora_client::daemon::effects::{Delivery, Destination, Effects, Receipt, Status, Work};
    use agora_contract::message::Content;
    use std::fs;

    const BUSINESS: &str = "project-42/iteration-7";
    const INTENT: &[u8] = b"test:mark-iteration-done";

    struct History {
        action: (Identity, Message),
        claim: (Identity, Message),
        renewal: (Identity, Message),
        device: DeviceId,
        requests: [RequestId; 3],
    }

    impl History {
        fn new() -> Self {
            let histories: Value = serde_json::from_str(HISTORIES).unwrap();
            let action = decode(&histories[0]["log"][0]);
            let claim = decode(&histories[0]["log"][1]);
            let mut renewal = claim.clone();
            renewal.1.id = "00000000000000000000000000000002".try_into().unwrap();
            let Content::Claim(c) = &mut renewal.1.content else { unreachable!() };
            c.generation = 2;
            Self {
                action,
                claim,
                renewal,
                device: scope().device,
                requests: std::array::from_fn(|i| format!("{i:032x}").try_into().unwrap()),
            }
        }

        fn prefix(&self) -> Vec<Verified<'_>> {
            [&self.action, &self.claim, &self.renewal]
                .into_iter()
                .enumerate()
                .map(|(i, row)| Verified {
                    number: entry(i as u64 + 1),
                    time: [100u8, 110, 170][i].into(),
                    origin: Origin::Local,
                    device: &self.device,
                    request: &self.requests[i],
                    message: Some((&row.0, &row.1)),
                })
                .collect()
        }

        fn dispatch(&self, s: &mut Scheduler, log: &LogId, generation: usize) {
            let (Identity::Agent(author), msg) =
                (if generation == 1 { &self.claim } else { &self.renewal })
            else {
                unreachable!()
            };
            let req = &self.requests[generation];
            s.prepare_claim(log, req, author, msg).unwrap();
            s.dispatch_claim(log, req).unwrap();
            let last = Number::from(generation as u8 + 1);
            s.observe_page(log, last, last).unwrap();
        }
    }

    fn refresh(s: &mut Scheduler, head: u8) {
        controls(s);
        s.observe_peer(&log(3), true).unwrap();
        s.observe_page(&log(3), head.into(), head.into()).unwrap();
    }

    #[test]
    fn a_shared_claim_starts_at_the_verified_admission_cutoff() {
        let path = root();
        let mut s = Scheduler::create(&path, KEY, scope()).unwrap();
        let shared = log(3);
        s.watch_shared_after(&shared, 2.into()).unwrap();
        refresh(&mut s, 3);
        let history = History::new();
        let (Identity::Agent(author), message) = &history.claim else { unreachable!() };
        let request = &history.requests[1];
        s.prepare_claim(&shared, request, author, message).unwrap();
        s.dispatch_claim(&shared, request).unwrap();
        drop(s);
        let mut s = Scheduler::open(&path, KEY, scope()).unwrap();
        refresh(&mut s, 4);
        let mut prefix = history.prefix();
        prefix.truncate(2);
        let decide = |rows: &[Verified<'_>]| s.decision(&shared, request, rows, true).unwrap();
        assert_eq!(decide(&prefix), Decision::Suspended);
        prefix[0].number = entry(3);
        prefix[1].number = entry(4);
        assert_eq!(decide(&prefix), Decision::Confirmed);
        assert_eq!(decide(&prefix[1..]), Decision::Suspended);
        prefix[0].number = entry(2);
        assert_eq!(decide(&prefix), Decision::Suspended);
        prefix[0].number = entry(3);
        prefix[1].number = entry(5);
        assert_eq!(decide(&prefix), Decision::Suspended);
    }

    struct LocalService<'a> {
        root: &'a Path,
        cut: Option<&'a str>,
        online: bool,
        sends: usize,
        queries: usize,
    }

    impl Destination for LocalService<'_> {
        fn live(&mut self, shared: &[LogId]) -> bool {
            assert_eq!(shared, [log(3)]);
            self.online
        }
        fn apply(&mut self, d: Delivery<'_>) -> Receipt {
            self.sends += 1;
            assert_eq!((d.id, d.intent), (BUSINESS, INTENT));
            if self.cut.is_some() {
                assert_eq!(d.attempt, 1);
                assert_eq!(d.generations, [1]);
            } else {
                assert_eq!(d.attempt, 2);
                assert_eq!(d.generations, [2]);
            }
            if self.cut == Some("before") {
                std::process::exit(42);
            }
            // One durable marker for the stable ID. A duplicate effect fails.
            fs::File::create_new(self.root.join("applied")).unwrap().sync_all().unwrap();
            if self.cut == Some("after") {
                std::process::exit(42);
            }
            Receipt::Applied
        }
        fn reconcile(&mut self, d: Delivery<'_>) -> Receipt {
            self.queries += 1;
            assert_eq!((d.id, d.intent), (BUSINESS, INTENT));
            assert_eq!(d.generations, [1]);
            assert_eq!(d.attempt, 1);
            if self.root.join("applied").exists() {
                Receipt::Applied
            } else {
                // In this fixture, the only possible first writer died.
                Receipt::FencedOut
            }
        }
    }

    #[test]
    fn cut_on_both_sides_of_the_destination_commit() {
        const CHILD: &str = "AGORA_TEST_EXTERNAL_CUT";
        let history = History::new();
        let parent = log(3);
        let prefix = history.prefix();
        let first = Work {
            log: &parent,
            request: &history.requests[1],
            prefix: &prefix[..2],
            local_allowed: true,
        };
        let second = Work {
            log: &parent,
            request: &history.requests[2],
            prefix: &prefix,
            local_allowed: true,
        };
        if let Ok(cut) = std::env::var(CHILD) {
            let path = std::env::current_dir().unwrap();
            let mut s = create(&path.join("scheduler"));
            s.watch_shared(&parent).unwrap();
            refresh(&mut s, 1);
            history.dispatch(&mut s, &parent, 1);
            let mut effects = Effects::create(&path.join("journal"), KEY, [8; 48].into()).unwrap();
            effects.prepare(&s, BUSINESS, INTENT, &first, None).unwrap();
            let mut service =
                LocalService { root: &path, cut: Some(&cut), online: true, sends: 0, queries: 0 };
            effects.apply(&mut s, BUSINESS, &[first], &mut service).unwrap();
            panic!("simulated crash was missed");
        }
        for cut in ["before", "after"] {
            let path = root();
            fs::create_dir(path.join("scheduler")).unwrap();
            fs::create_dir(path.join("journal")).unwrap();
            let exit = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "effects::cut_on_both_sides_of_the_destination_commit"])
                .current_dir(&path)
                .env(CHILD, cut)
                .status()
                .unwrap();
            assert_eq!(exit.code(), Some(42));
            let mut s = Scheduler::open(&path.join("scheduler"), KEY, scope()).unwrap();
            let mut effects = Effects::open(&path.join("journal"), KEY, [8; 48].into()).unwrap();
            let mut service =
                LocalService { root: &path, cut: None, online: true, sends: 0, queries: 0 };
            assert_eq!(effects.status(BUSINESS).unwrap(), Status::Uncertain);
            let first = std::slice::from_ref(&first);
            let second = std::slice::from_ref(&second);
            assert!(matches!(
                effects.reconcile(&mut s, BUSINESS, first, &mut service),
                Err(Error::Pending)
            ));
            refresh(&mut s, 2);
            s.finish_claim(&parent, &history.requests[1], &prefix[..2]).unwrap();
            history.dispatch(&mut s, &parent, 2);
            assert!(matches!(
                effects.prepare(&s, BUSINESS, b"changed", &second[0], None),
                Err(Error::Protocol)
            ));
            assert_eq!(
                effects.prepare(&s, BUSINESS, INTENT, &second[0], None).unwrap(),
                Status::Uncertain
            );
            assert_eq!(
                effects.apply(&mut s, BUSINESS, second, &mut service).unwrap(),
                Status::Uncertain
            );
            assert_eq!(service.sends, 0);
            let observed = effects.reconcile(&mut s, BUSINESS, second, &mut service).unwrap();
            assert_eq!(service.queries, 1);
            assert_eq!(observed, if cut == "before" { Status::Ready } else { Status::Complete });
            for _ in 0..2 {
                assert_eq!(
                    effects.apply(&mut s, BUSINESS, second, &mut service).unwrap(),
                    Status::Complete
                );
            }
            assert_eq!(service.sends, usize::from(cut == "before"));
            assert!(path.join("applied").exists());
        }
    }

    #[test]
    fn a_delegated_operation_cannot_shed_its_shared_parent() {
        let history = History::new();
        let prefix = history.prefix();
        let (shared, local) = (log(3), log(4));
        let mut s = create(&root());
        s.watch_shared(&shared).unwrap();
        s.watch([(local.clone(), Origin::Local)]).unwrap();
        refresh(&mut s, 1);
        s.observe_page(&local, 1.into(), 1.into()).unwrap();
        history.dispatch(&mut s, &shared, 1);
        history.dispatch(&mut s, &local, 1);
        let work = |log| Work {
            log,
            request: &history.requests[1],
            prefix: &prefix[..2],
            local_allowed: true,
        };
        let mut effects = Effects::create(&root(), KEY, [8; 48].into()).unwrap();
        effects.prepare(&s, BUSINESS, INTENT, &work(&shared), None).unwrap();
        effects.prepare(&s, "child", b"test:child", &work(&local), Some(BUSINESS)).unwrap();
        effects.prepare(&s, "independent", b"test:local", &work(&local), None).unwrap();
        assert!(matches!(
            effects.prepare(&s, "child", b"test:child", &work(&local), None),
            Err(Error::Protocol)
        ));
        assert!(matches!(effects.checkpoint(&s, "child", &[work(&local)]), Err(Error::Pending)));
        let chain = [work(&local), work(&shared)];
        assert_eq!(effects.checkpoint(&s, "child", &chain).unwrap(), Status::Ready);
        s.observe_peer(&shared, false).unwrap();
        assert!(matches!(effects.checkpoint(&s, "child", &chain), Err(Error::Pending)));
        assert_eq!(effects.checkpoint(&s, "independent", &[work(&local)]).unwrap(), Status::Ready);
        s.observe_peer(&shared, true).unwrap();
        s.observe_page(&shared, 2.into(), 2.into()).unwrap();
        assert!(matches!(effects.checkpoint(&s, "child", &chain), Err(Error::Pending)));
        controls(&mut s);
        let path = root();
        let mut service =
            LocalService { root: &path, cut: None, online: false, sends: 0, queries: 0 };
        assert!(matches!(
            effects.apply(&mut s, "child", &chain, &mut service),
            Err(Error::Pending)
        ));
        assert_eq!(effects.status("child").unwrap(), Status::Ready);
        assert!(s.can_work(&local).unwrap());
        assert_eq!(service.sends, 0);
        assert!(!s.can_work(&shared).unwrap());
    }
}

mod claim_recovery {
    use super::*;
    use agora_contract::{
        ids::AgentId,
        relay::{Code, Entry},
    };
    use agora_core::group;
    use pair::{Host, Link, now};
    use std::sync::atomic::Ordering::Relaxed;

    fn start(
        g: &common::Grown,
        bob: &mut Host<'_>,
        link: &Link<'_>,
        path: &Path,
    ) -> (Scheduler, Scope, AgentId, Message, RequestId) {
        let id = pair::people(g).1;
        let scope = Scope { device: id.device.clone(), ..scope() };
        let mut s = Scheduler::create(path, KEY, scope.clone()).unwrap();
        s.watch([(bob.log.clone(), Origin::Local)]).unwrap();
        controls(&mut s);
        let fresh = bob.client().pull(link).unwrap();
        assert_eq!(s.observe_client(bob.client(), fresh).unwrap(), Progress::CaughtUp);
        let traces: Value = serde_json::from_str(TRACES).unwrap();
        let (Identity::Agent(author), message) = decode(&traces["claims"][0]["attempt"]) else {
            unreachable!()
        };
        let first = s.queue_claim(bob.client(), &id, now(&g.ledger), &author, &message).unwrap();
        (s, scope, author, message, first)
    }

    fn settle(
        s: &mut Scheduler,
        g: &common::Grown,
        bob: &mut Host<'_>,
        link: &Link<'_>,
    ) -> Vec<(Entry, Read)> {
        s.inform(bob.client()).unwrap();
        let progress = bob.fetch(link);
        let mut settled = vec![];
        while let Some(row) =
            bob.client().consume(&g.ledger, |e, read| Ok((e.clone(), read))).unwrap()
        {
            settled.push(row);
        }
        assert_eq!(s.observe_client(bob.client(), progress).unwrap(), Progress::CaughtUp);
        settled
    }

    #[test]
    fn queued_claims_from_two_sessions_dispatch_in_order() {
        let g = common::Grown::new();
        let (_, mut bob) = pair::both(&g);
        let id = pair::people(&g).1;
        let link = Link::new(&g, id.device);
        let path = root();
        let (mut s, scope, author, mut message, first) = start(&g, &mut bob, &link, &path);
        message.id = "00000000000000000000000000000002".try_into().unwrap();
        message.session = Some("two-0002".try_into().unwrap());
        let second = s.queue_claim(bob.client(), &id, now(&g.ledger), &author, &message).unwrap();
        assert!(matches!(
            s.flush_claim(bob.client(), &second, now(&g.ledger), &link),
            Err(Error::Pending)
        ));
        assert_eq!(link.posts.get(), 0);
        s.flush_claim(bob.client(), &first, now(&g.ledger), &link).unwrap();
        assert_eq!(link.posts.get(), 1);
        assert!(matches!(
            s.flush_claim(bob.client(), &second, now(&g.ledger), &link),
            Err(Error::Pending)
        ));
        drop(s);
        bob.reopen();
        let mut s = Scheduler::open(&path, KEY, scope).unwrap();
        controls(&mut s);
        let read = settle(&mut s, &g, &mut bob, &link);
        assert_eq!(read[0].0.request, first);
        s.flush_claim(bob.client(), &second, now(&g.ledger), &link).unwrap();
        assert_eq!(link.posts.get(), 2);
        let read = settle(&mut s, &g, &mut bob, &link);
        assert_eq!(read[0].0.request, second);
        assert!(bob.client().waiting().unwrap().is_empty());
    }

    fn stale(echo: bool) {
        let g = common::Grown::new();
        let (mut alice, mut bob) = pair::both(&g);
        let id = pair::people(&g).1;
        let link = Link::new(&g, id.device);
        let path = root();
        let (mut s, scope, author, message, first) = start(&g, &mut bob, &link, &path);
        g.world.faults().takes_stale_notes.store(echo, Relaxed);
        alice.rename();
        let answer = s.flush_claim(bob.client(), &first, now(&g.ledger), &link);
        if echo {
            answer.unwrap();
        } else {
            assert!(matches!(answer,Err(Error::Refused(r)) if r.error_code==Code::StaleNote));
        }
        let suffix = settle(&mut s, &g, &mut bob, &link);
        assert_eq!(suffix[0].1, Read::Control);
        if echo {
            assert_eq!(suffix[1].1, Read::Worthless(group::Error::PastEpoch));
        } else {
            assert!(matches!(
                s.retire_stale_claim(bob.client(), &first, &suffix),
                Err(Error::Pending)
            ));
            bob.client().withdraw(&first).unwrap();
        }
        assert!(bob.client().waiting().unwrap().is_empty());
        drop(s);
        bob.reopen();
        let mut s = Scheduler::open(&path, KEY, scope.clone()).unwrap();
        assert!(matches!(s.retire_stale_claim(bob.client(), &first, &suffix), Err(Error::Pending)));
        controls(&mut s);
        assert!(settle(&mut s, &g, &mut bob, &link).is_empty());
        assert!(matches!(s.cancel_unqueued(bob.client(), &first), Err(Error::Pending)));
        assert!(matches!(
            s.retire_stale_claim(bob.client(), &first, &suffix[1..]),
            Err(Error::Pending)
        ));
        let mut suffix = suffix;
        let time = suffix[0].0.time;
        suffix[0].0.time = if time == 0.into() { 1.into() } else { 0.into() };
        assert!(matches!(s.retire_stale_claim(bob.client(), &first, &suffix), Err(Error::Pending)));
        suffix[0].0.time = time;
        s.retire_stale_claim(bob.client(), &first, &suffix).unwrap();
        drop(s);
        let mut s = Scheduler::open(&path, KEY, scope).unwrap();
        controls(&mut s);
        assert!(settle(&mut s, &g, &mut bob, &link).is_empty());
        let replacement =
            s.queue_claim(bob.client(), &id, now(&g.ledger), &author, &message).unwrap();
        assert_ne!(replacement, first);
        s.flush_claim(bob.client(), &replacement, now(&g.ledger), &link).unwrap();
        let read = settle(&mut s, &g, &mut bob, &link);
        assert_eq!(read[0].0.request, replacement);
        assert_eq!(read[0].1, Read::Sent);
    }

    #[test]
    fn a_stale_refusal_then_change_and_withdrawal_permit_a_new_encryption() {
        stale(false);
    }

    #[test]
    fn a_past_epoch_echo_permits_a_new_encryption() {
        stale(true);
    }

    #[test]
    fn no_claim_flush_can_send_a_control_behind_it() {
        let g = common::Grown::new();
        let (_, mut bob) = pair::both(&g);
        let id = pair::people(&g).1;
        let link = Link::new(&g, id.device);
        let (mut s, _, _, _, first) = start(&g, &mut bob, &link, &root());
        let mut later = g.ledger.clone();
        pair::revoke(&g, &mut later, &g.admin.id);
        bob.client().announce(&id, now(&later)).unwrap().unwrap();
        assert!(matches!(
            s.flush_claim(bob.client(), &first, now(&later), &link),
            Err(Error::Group(group::Error::Revoked))
        ));
        assert_eq!(link.posts.get(), 0);
        assert!(!s.attempts(&bob.log).unwrap().next().unwrap().2);
    }

    #[test]
    fn stale_before_first_send_never_enters_dispatched_state() {
        let g = common::Grown::new();
        let (mut alice, mut bob) = pair::both(&g);
        let link = Link::new(&g, &g.member.id);
        let (mut s, _, _, _, first) = start(&g, &mut bob, &link, &root());
        alice.rename();
        settle(&mut s, &g, &mut bob, &link);
        assert!(matches!(
            s.flush_claim(bob.client(), &first, now(&g.ledger), &link),
            Err(Error::Stale(_))
        ));
        assert_eq!(link.posts.get(), 0);
        assert!(matches!(s.cancel_unqueued(bob.client(), &first), Err(Error::Pending)));
        bob.client().withdraw(&first).unwrap();
        s.cancel_unqueued(bob.client(), &first).unwrap();
    }

    #[test]
    fn a_rejected_change_cannot_release_an_ambiguous_request() {
        let g = common::Grown::new();
        let (mut alice, mut bob) = pair::both(&g);
        let link = Link::new(&g, &g.member.id);
        let (mut s, _, _, _, first) = start(&g, &mut bob, &link, &root());
        alice.post(agora_contract::frame::Detail::Change, b"\0\x01\0\x02 not a commit".to_vec());
        assert!(
            matches!(s.flush_claim(bob.client(),&first,now(&g.ledger),&link),Err(Error::Refused(r)) if r.error_code==Code::StaleNote)
        );
        let suffix = settle(&mut s, &g, &mut bob, &link);
        assert!(matches!(suffix[0].1, Read::Worthless(_)));
        bob.client().withdraw(&first).unwrap();
        assert!(matches!(s.retire_stale_claim(bob.client(), &first, &suffix), Err(Error::Pending)));
        assert_eq!(s.attempts(&bob.log).unwrap().count(), 1);
    }

    #[test]
    fn an_accepted_note_before_a_change_must_still_be_reconciled() {
        let g = common::Grown::new();
        let (mut alice, mut bob) = pair::both(&g);
        let link = Link::new(&g, &g.member.id);
        let (mut s, _, _, _, first) = start(&g, &mut bob, &link, &root());
        link.lose.set(true);
        assert!(matches!(
            s.flush_claim(bob.client(), &first, now(&g.ledger), &link),
            Err(Error::Transport)
        ));
        alice.rename();
        let suffix = settle(&mut s, &g, &mut bob, &link);
        assert_eq!(suffix[0].1, Read::Sent);
        assert_eq!(suffix[1].1, Read::Control);
        assert!(matches!(s.retire_stale_claim(bob.client(), &first, &suffix), Err(Error::Pending)));
        assert!(matches!(
            s.retire_stale_claim(bob.client(), &first, &suffix[1..]),
            Err(Error::Pending)
        ));
        assert_eq!(s.attempts(&bob.log).unwrap().count(), 1);
    }
}
