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
    up::{Control, Down, KEY, SEED, Setup, TOKEN, keep_token, up},
};
use agora_client::Error;
use agora_contract::{
    ids::{DeviceId, LogId},
    relay::{Audience, Chain, Kind},
};
use agora_vault::{Key, Vault};
use bench::{
    Player, TestDesk, homes, inside,
    whole::{GIVEN, Machine, copy, enrol, stock, stores, until},
};
use crowd::{AGENT, Crowd};
use std::{
    fs,
    sync::{Arc, atomic::Ordering::Relaxed},
};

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
    let invite = |alice: &mut Player| {
        let to = std::slice::from_ref(&device);
        alice.keeper.as_mut().unwrap().invite(&alice.way, to).unwrap().unwrap();
        alice.settle();
    };
    agent.run(|control| {
        // The relay is away at first, and what keeps this machine out is told.
        until("a trouble", || !control.troubles().is_empty());
        assert_eq!(stock(&copy(&agent)).available.get(), 0);
        agent.line.away.store(false, Relaxed);
        control.news(&log);
        until("the key packages", || stock(&agent).last_resort);
        until("the troubles pass", || control.troubles().is_empty());
        invite(&mut alice);
        control.news(&log);
        agent.until("it is in", |book| book.standing() == Some(&Standing::Follows));
        assert_eq!(agent.desk.book().entered, std::slice::from_ref(&a.machine.id));
        // Nobody rings here: the relay says that the log moved.
        alice.desk.say("hello");
        alice.settle();
        agent.until("a note", |book| book.notes() == ["hello"]);
        agent.desk.say("hello, Alice");
        control.stir()(&log);
        agent.until("the answer", bench::Book::is_done);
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
        agent.until("it is out", bench::Book::is_over);
        invite(&mut alice);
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
/// The store of the channel was made, and the process ended before it wrote down that the
/// welcome had served.
#[test]
fn a_welcome_that_has_served_does_not_bring_a_device_back() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, AGENT, state.path());
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    let to = [agent.setup.device.clone()];
    agent.run(|_| until("the key packages", || stock(&agent).last_resort));
    let (kept, before) = (state.path().join("arrivals/state"), state.path().join("before"));
    fs::copy(&kept, &before).unwrap();
    alice.settle();
    alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
    alice.settle();
    let follows = |book: &bench::Book| book.standing() == Some(&Standing::Follows);
    agent.run(|_| agent.until("it is in", follows));
    fs::copy(&before, &kept).unwrap();
    remove(&mut alice, &to[0]);
    agent.run(|control| {
        agent.until("it is out", bench::Book::is_over);
        alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
        alice.settle();
        alice.desk.say("again");
        alice.settle();
        until("it is in again", || {
            control.news(&a.place.log);
            agent.desk.book().notes() == ["again"]
        });
        assert!(agent.desk.book().refused.is_empty());
    });
}
fn remove(alice: &mut Player, target: &DeviceId) {
    let (home, id) = (alice.home, alice.id());
    alice.settle();
    alice.keeper = None;
    let place = home.place.clone();
    let device = home.machine.id.clone();
    let mut client =
        agora_client::Client::open(&place.root, place.key, device, place.log.clone()).unwrap();
    client.pull(&alice.way).unwrap();
    client.remove(&id, pair::now(&home.follow.ledger()), target).unwrap();
    drop(client);
    alice.keeper = Some(agora::keeper::Keeper::new(&home.machine, &home.follow, place));
    alice.settle();
}

#[test]
fn a_revocation_wakes_every_channel() {
    let crowd = Arc::new(Crowd::new());
    let [a, b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    alice.settle();
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, AGENT, state.path());
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    // A first run publishes the packages.
    agent.run(|_| until("the key packages", || stock(&agent).last_resort));
    let to = [agent.setup.device.clone()];
    alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
    alice.settle();
    agent.run(|_| {
        agent.until("it is in", |book| book.standing() == Some(&Standing::Follows));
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

/// A newcomer to the directory leaves its keys in a log of its own.
#[test]
fn the_deposit_of_a_newcomer_is_no_channel() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let setup = enrol(&crowd, AGENT, state.path());
    let agent = Machine::new(&crowd, setup, TestDesk::default());
    let (g, me) = (&crowd.g, std::slice::from_ref(&agent.setup.device));
    let make = |audience, first: &[u8]| {
        let log = g.world.channel(&g.admin.id, audience, me).unwrap();
        let (cites, payload) = (Chain::start(&log).position(), first.to_vec().try_into().unwrap());
        g.world.post(&g.admin.id, &log, &g.world.append(Kind::Join, cites, payload)).unwrap();
        log
    };
    let deposit = make(Audience::Members, br#"{"kind":"person"}"#);
    // Anyone could write that in a public channel, which stays one.
    let public = make(Audience::Organisation, br#"{"kind":"person"}"#);
    // The relay lists the logs in their order: once this one was looked at, so was the first.
    let mut frames = std::iter::repeat_with(|| make(Audience::Members, b"\0\0"));
    let frame = frames.find(|log| *log > deposit).unwrap();
    agent.run(|_| {
        until("the others", || [&public, &frame].iter().all(|log| stores(state.path(), log) == 1));
    });
    assert_eq!(stores(state.path(), &deposit), 0);
    let entries = |log| g.world.page(&g.admin.id, log, 0).unwrap().len();
    assert_eq!([entries(&deposit), entries(&frame)], [1, 1]);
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
        Vault::open(&state.path().join("vault"), &agent.setup.vault, Key::Given(&GIVEN)).unwrap()
    };
    // The key of someone else is not the one of this seed.
    open().put(KEY, crowd.id(0).pair.key.as_bytes()).unwrap();
    assert!(matches!(start(&GIVEN), Err(Down::Entry(KEY))));
    open().put(KEY, crowd.id(AGENT).pair.key.as_bytes()).unwrap();
    // The vault and the settings speak of one device.
    let token = agora_transport::Token::new("iag_test".to_owned()).unwrap();
    keep_token(&mut open(), crowd.id(0).device, &token).unwrap();
    assert!(matches!(start(&GIVEN), Err(Down::Device)));
    open().put(TOKEN, b"iag_test").unwrap();
    assert!(matches!(start(&GIVEN), Err(Down::Entry(TOKEN))));
    for name in [TOKEN, SEED] {
        open().remove(name).unwrap();
        assert!(matches!(start(&GIVEN), Err(Down::Entry(missing)) if missing == name));
    }
}
