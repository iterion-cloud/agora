//! A whole machine, with its threads, against the relay in memory.
#![cfg(feature = "daemon")]
mod bench;
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/crowd/mod.rs"]
mod crowd;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
use agora::{
    keeper::Decision,
    room::Standing,
    up::{Control, Down, KEY, SEED, Setup, TOKEN, up, vault_name},
};
use agora_client::Error;
use agora_contract::{ids::LogId, relay::Kind};
use agora_vault::{Key, Vault};
use bench::{
    Book, TestDesk, homes, inside,
    whole::{GIVEN, Machine, copy, enrol, invite, published, remove, stock, stores, until},
};
use crowd::{AGENT, Crowd};
use std::sync::{Arc, atomic::Ordering::Relaxed};

#[test]
fn a_machine_comes_in_speaks_stops_and_goes_on() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let log = a.place.log.clone();
    let mut alice = inside(&crowd.g, &a);
    alice.settle();
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, AGENT, state.path());
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    agent.line.away.store(true, Relaxed);
    let device = agent.setup.device.clone();
    agent.run(|control| {
        // The relay is away at first, and what keeps this machine out is told.
        until("a trouble", || !control.troubles().is_empty());
        assert_eq!(stock(&copy(&agent)).available.get(), 0);
        agent.line.away.store(false, Relaxed);
        control.news(&log);
        until("the key packages", || stock(&agent).last_resort);
        until("the troubles pass", || control.troubles().is_empty());
        invite(&mut alice, &device);
        control.news(&log);
        agent.until("it is in", Book::follows);
        assert_eq!(agent.desk.book().entered, std::slice::from_ref(&a.machine.id));
        // Nobody rings here: the relay says that the log moved.
        alice.desk.say("hello");
        alice.settle();
        agent.until("a note", |book| book.notes() == ["hello"]);
        agent.desk.say("hello, Alice");
        control.stir()(&log);
        agent.until("the answer", Book::is_done);
        // A keeper that panics leaves its store as it was, and another one goes on.
        agent.desk.panics.store(true, Relaxed);
        alice.desk.say("are you there?");
        alice.settle();
        control.news(&log);
        agent.until("a failure", |book| matches!(book.standing(), Some(Standing::Paused(_))));
        control.news(&log);
        agent.until("the note", |book| book.notes().len() == 2);
        let nothing = control.decide(&log, Decision::Skip(common::at(99))).recv().unwrap();
        assert!(matches!(nothing, Err(Error::NotWaiting)));
    });
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["hello, Alice"]);
    alice.desk.say("while you were off");
    alice.settle();
    agent.run(|control| {
        agent.until("the rest", |book| book.notes().len() == 3);
        assert_eq!(stores(state.path(), &log), 1);
        // Taken out, then let in again: another store, and the same channel.
        remove(&mut alice, &device);
        control.news(&log);
        agent.until("it is out", Book::is_over);
        invite(&mut alice, &device);
        until("it is in again", || {
            control.news(&log);
            agent.desk.book().entered.len() == 2
        });
        assert_eq!(stores(state.path(), &log), 2);
        alice.desk.say("again");
        alice.settle();
        control.news(&log);
        agent.until("a note", |book| book.notes().last() == Some(&"again"));
        // The last store is the one that goes on after a failure.
        agent.desk.panics.store(true, Relaxed);
        alice.desk.say("still there?");
        alice.settle();
        control.news(&log);
        agent.until("a failure", |book| matches!(book.standing(), Some(Standing::Paused(_))));
        control.news(&log);
        agent.until("the last note", |book| book.notes().last() == Some(&"still there?"));
    });
}

#[test]
fn a_revocation_wakes_every_channel() {
    let crowd = Arc::new(Crowd::new());
    let [a, b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    invite(&mut alice, &agent.setup.device);
    agent.run(|_| {
        agent.until("it is in", Book::follows);
        // The listener takes the directory in its next wait.
        alice.desk.say("a note, so that this wait ends");
        alice.settle();
        agent.until("the note", |book| book.notes().len() == 1);
        let mut ledger = crowd.g.ledger.clone();
        pair::revoke(&crowd.g, &mut ledger, &b.machine.id);
        // It leaves the others up to 10 seconds first, then says it in the channel.
        let me = &agent.setup.device;
        let said = bench::Heard::Control(me.clone(), Kind::Revocation);
        agent.until("Bob is revoked here", |book| book.heard.iter().any(|(_, one)| *one == said));
    });
}

/// The one whose relay is away, or that never started, does nothing to the other.
#[test]
fn two_agents_of_one_process_live_and_stop_apart() {
    let crowd = Arc::new(Crowd::new());
    let states = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [one, two] = states
        .each_ref()
        .map(|state| Machine::new(&crowd, enrol(&crowd, AGENT, state.path()), TestDesk::default()));
    one.line.away.store(true, Relaxed);
    two.run(|second| {
        one.run(|first| {
            until("a trouble", || !first.troubles().is_empty());
            until("the key packages", || stock(&two).last_resort);
            let third = tempfile::tempdir().unwrap();
            let setup = Setup { state: third.path().to_owned(), ..one.setup.clone() };
            let connect = |_: &agora_transport::Token| Ok(one.direct());
            let down = up(&setup, Key::Given(&GIVEN), connect, &one.desk, &Arc::default());
            assert!(matches!(down, Err(Down::Vault(_))));
        });
        // The first one has stopped, and this one still answers.
        let log = LogId::try_from("0".repeat(32)).unwrap();
        let answer = second.decide(&log, Decision::Forget).recv().unwrap();
        assert!(matches!(answer, Err(Error::NotWaiting)));
        assert!(second.troubles().is_empty());
    });
}

#[test]
fn a_machine_that_was_not_enrolled_does_not_start() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, AGENT, state.path());
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    let start = |key: &[u8; 32]| {
        let connect = |_: &agora_transport::Token| Ok(agent.direct());
        up(&agent.setup, Key::Given(key), connect, &agent.desk, &Arc::new(Control::new()))
    };
    let shut = start(&[8; 32]);
    assert!(matches!(shut, Err(Down::Vault(agora_vault::Error::Authentication))));
    let open = || {
        let (dir, name) = (state.path().join("vault"), vault_name(&agent.setup.device));
        Vault::open(&dir, &name, Key::Given(&GIVEN)).unwrap()
    };
    // The key of someone else is not the one of this seed.
    open().put(KEY, crowd.id(0).pair.key.as_bytes()).unwrap();
    assert!(matches!(start(&GIVEN), Err(Down::Entry(KEY))));
    open().put(KEY, crowd.id(AGENT).pair.key.as_bytes()).unwrap();
    for name in [TOKEN, SEED] {
        open().remove(name).unwrap();
        assert!(matches!(start(&GIVEN), Err(Down::Entry(missing)) if missing == name));
    }
}
