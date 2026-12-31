//! How a machine finds the channels where it is let in, whatever the relay shows, and whenever
//! the machine stops.
#![cfg(feature = "daemon")]
mod bench;
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/crowd/mod.rs"]
mod crowd;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
use agora::up::vault_name;
use agora_client::Client;
use agora_contract::{
    ids::{DeviceId, LogId},
    policy::Class,
    relay::{Audience, Chain, Kind},
};
use agora_vault::{Key, Vault};
use bench::{
    Book, Home, Player, homes, inside,
    whole::{GIVEN, Machine, invite, published, remove, until},
};
use crowd::Crowd;
use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
};

fn last(crowd: &Crowd, log: &LogId) -> u64 {
    crowd.g.world.page(&crowd.g.admin.id, log, 0).unwrap().len() as u64
}
/// Where the machine keeps the stores of this channel.
fn channel(agent: &Machine, log: &LogId) -> PathBuf {
    agent.setup.state.join("channels").join(log.as_str())
}
/// Once this device is revoked, Alice takes it out as her keeper does, then the other one, and
/// lets that one in again.
fn put_right(alice: &mut Player<'_>, revoked: &DeviceId, device: &DeviceId) {
    alice.settle();
    while alice.desk.book().members.contains(revoked) {
        alice.later();
    }
    remove(alice, device);
    invite(alice, device);
}

/// The list of the logs comes from a server that has the welcome, and the pages from another one.
#[test]
fn a_welcome_that_no_page_shows_yet_is_found_later() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    let short = agent.line.lag(log, last(&crowd, log));
    invite(&mut alice, &agent.setup.device);
    agent.run(|_| {
        until("a whole look", || short.load(Relaxed) >= 2);
        agent.line.heal();
        // Nobody rings.
        agent.until("it is in", Book::follows);
    });
}

#[test]
fn a_device_let_in_twice_while_it_was_off_ends_inside() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    let me = &agent.setup.device;
    invite(&mut alice, me);
    remove(&mut alice, me);
    invite(&mut alice, me);
    alice.desk.say("hello");
    alice.settle();
    // Nobody writes or rings any more.
    agent.run(|_| agent.until("the note", |book| book.notes() == ["hello"]));
    let book = agent.desk.book();
    assert_eq!((book.entered.len(), &book.refused[..]), (2, &[][..]));
}

/// The round that finds the welcome read the directory before.
#[test]
fn nobody_comes_in_by_a_device_that_was_revoked_since() {
    let crowd = Arc::new(Crowd::new());
    let [a, b] = homes(&crowd);
    let [mut alice, mut bob] = [&a, &b].map(|home| inside(&crowd.g, home));
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    let (log, me) = (&a.place.log, &agent.setup.device);
    invite(&mut bob, me);
    let mut before = Some(crowd.g.ledger.clone());
    let (all, page, target) = (crowd.clone(), log.clone(), b.machine.id.clone());
    agent.line.twist(move |of, _| {
        if *of == page
            && let Some(mut ledger) = before.take()
        {
            pair::revoke(&all.g, &mut ledger, &target);
        }
    });
    let lines = last(&crowd, &crowd.g.log);
    agent.run(|control| {
        until("Bob is revoked", || last(&crowd, &crowd.g.log) > lines);
        put_right(&mut alice, &b.machine.id, me);
        until("it is in", || {
            control.news(log);
            agent.desk.book().follows()
        });
    });
    assert_eq!(agent.desk.book().entered, std::slice::from_ref(&a.machine.id));
}

#[test]
fn nobody_comes_in_by_a_directory_that_cannot_be_read() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    invite(&mut alice, &agent.setup.device);
    let (page, directory, mut read) = (log.clone(), crowd.g.log.clone(), false);
    agent.line.rule(move |_, path| {
        read |= path.contains(page.as_str());
        (read && path.contains(directory.as_str())).then_some((503, ""))
    });
    agent.run(|control| {
        until("a trouble", || control.troubles().contains_key(&Some(log.clone())));
        assert!(agent.desk.book().entered.is_empty());
        agent.line.heal();
        agent.until("it is in", Book::follows);
        assert!(control.troubles().is_empty());
    });
}

/// The machine ends as it comes in: once the store of the channel has its content, and before it
/// writes down that the welcome has served, or else before that store has its name.
fn cut(agent: &Machine, log: &LogId, named: bool) {
    let place = channel(agent, log);
    let wall =
        if named { place.join("1/wall") } else { agent.setup.state.join("arrivals/state.next") };
    // The first page builds it. The next round comes 5 seconds after this one.
    let there = wall.clone();
    let build = move || DirBuilder::new().recursive(true).mode(0o700).create(&there);
    agent.line.twist(move |_, _| build().unwrap());
    agent.run(|control| {
        until("a trouble", || control.troubles().contains_key(&Some(log.clone())));
        agent.line.heal();
        fs::remove_dir(&wall).unwrap();
    });
    assert!(place.join("1.new/state").exists() && !place.join("1/state").exists());
    assert!(agent.desk.book().entered.is_empty());
}

#[test]
fn an_arrival_that_was_cut_goes_on() {
    for named in [false, true] {
        let crowd = Arc::new(Crowd::new());
        let [a, _b] = homes(&crowd);
        let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
        let state = tempfile::tempdir().unwrap();
        let agent = published(&crowd, state.path());
        let me = &agent.setup.device;
        invite(&mut alice, me);
        cut(&agent, log, named);
        remove(&mut alice, me);
        // It comes in where it was, and learns that it is out. The same welcome serves once.
        agent.run(|control| {
            agent.until("it is out", Book::is_over);
            invite(&mut alice, me);
            until("it is in again", || {
                control.news(log);
                agent.desk.book().follows()
            });
        });
        assert_eq!(agent.desk.book().entered.len(), 2, "{named}");
        let place = channel(&agent, log);
        assert!(["1/state", "2/state"].iter().all(|state| place.join(state).exists()));
    }
}

#[test]
fn an_arrival_that_was_cut_is_judged_again() {
    for named in [false, true] {
        let crowd = Arc::new(Crowd::new());
        let [a, b] = homes(&crowd);
        let [mut alice, mut bob] = [&a, &b].map(|home| inside(&crowd.g, home));
        let state = tempfile::tempdir().unwrap();
        let agent = published(&crowd, state.path());
        let (log, me) = (&a.place.log, &agent.setup.device);
        invite(&mut bob, me);
        cut(&agent, log, named);
        pair::revoke(&crowd.g, &mut crowd.g.ledger.clone(), &b.machine.id);
        put_right(&mut alice, &b.machine.id, me);
        agent.run(|_| agent.until("it is in", Book::follows));
        assert_eq!(agent.desk.book().entered, std::slice::from_ref(&a.machine.id), "{named}");
        // The other one is left where it is.
        let place = channel(&agent, log);
        assert!(["1.new/state", "2/state"].iter().all(|state| place.join(state).exists()));
        assert!(!place.join("1/state").exists());
    }
}

/// A newcomer to the directory leaves its keys in a log of its own, and whoever is on the list of
/// a channel can write first there.
#[test]
fn nothing_is_made_of_a_log_before_a_welcome() {
    let crowd = Arc::new(Crowd::new());
    let g = &crowd.g;
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    let me = &agent.setup.device;
    let ask = |by: &DeviceId, log: &LogId| {
        let (cites, payload) = (Chain::start(log).position(), br#"{"kind":"person"}"#.to_vec());
        let ask = g.world.append(Kind::Join, cites, payload.try_into().unwrap());
        g.world.post(by, log, &ask).unwrap();
    };
    let list = std::slice::from_ref(me);
    let deposit = g.world.channel(&g.admin.id, Audience::Members, list).unwrap();
    ask(&g.admin.id, &deposit);
    let (log, chain, p, group) = pair::made(g, Class::Internal);
    crowd.open(&log);
    ask(&crowd.carol.id, &log);
    let home = Home::new(&crowd, 0, &log);
    let (place, device) = (&home.place, home.machine.id.clone());
    drop(Client::create(&place.root, place.key, device, chain.position(), p, group).unwrap());
    invite(&mut inside(g, &home), me);
    agent.run(|control| {
        until("it is in", || {
            control.news(&log);
            agent.desk.book().follows()
        });
        until("a look at the other", || agent.line.reads(&deposit) > 0);
    });
    // It was read once, twice alike.
    assert_eq!(agent.line.reads(&deposit), 2);
    assert_eq!((last(&crowd, &deposit), channel(&agent, &deposit).exists()), (1, false));
    let vault = state.path().join("vault");
    let vault = Vault::open(&vault, &vault_name(me), Key::Given(&GIVEN)).unwrap();
    assert!(vault.get(&format!("channel {log} 1")).unwrap().is_some());
    assert!(vault.get(&format!("channel {deposit} 1")).unwrap().is_none());
}
