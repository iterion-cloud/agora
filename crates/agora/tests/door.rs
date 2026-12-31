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
use agora::{
    keeper::Decision,
    up::{Control, vault_name},
};
use agora_client::{Client, Error};
use agora_contract::{
    ids::{DeviceId, LogId},
    policy::Class,
    relay::{Audience, Chain, Kind, Slot},
};
use agora_vault::{Key, Vault};
use bench::{
    Book, Home, Player, TestDesk, ghost, homes, inside, lines,
    whole::{GIVEN, Machine, enrol, invite, let_in, published, remove, stock, until},
};
use crowd::{AGENT, Crowd};
use std::{
    fs::{self, DirBuilder},
    iter,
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
fn vault(agent: &Machine) -> Vault {
    let (dir, name) = (agent.setup.state.join("vault"), vault_name(&agent.setup.device));
    Vault::open(&dir, &name, Key::Given(&GIVEN)).unwrap()
}
/// The relay dropped these entries of this log.
fn emptied(agent: &Machine, log: &LogId, gone: impl Fn(u64) -> bool + Send + 'static) {
    let of = log.clone();
    agent.line.twist(move |log, page| {
        for slot in page.entries.iter_mut().filter(|_| *log == of) {
            if gone(slot.number().get()) {
                *slot = Slot::Emptied(slot.number());
            }
        }
    });
}
/// The owner hears that this device has to be invited again there.
fn is_told(control: &Control, log: &LogId) -> bool {
    let troubles = control.troubles();
    troubles.get(&Some(log.clone())).is_some_and(|why| why.en.contains("does not serve"))
}
fn write_first(crowd: &Crowd, by: &DeviceId, log: &LogId, payload: &[u8]) {
    let (cites, world) = (Chain::start(log).position(), &crowd.g.world);
    let first = world.append(Kind::Join, cites, payload.to_vec().try_into().unwrap());
    world.post(by, log, &first).unwrap();
}
/// A log that names this device, where nobody lets it in.
fn made(crowd: &Crowd, device: &DeviceId, first: &[u8]) -> LogId {
    let (g, list) = (&crowd.g, std::slice::from_ref(device));
    let log = g.world.channel(&g.admin.id, Audience::Members, list).unwrap();
    write_first(crowd, &g.admin.id, &log, first);
    log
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
        until("the trouble passes", || control.troubles().is_empty());
    });
}

/// The machine ends as it comes in: once the store of the channel has its content, and before it
/// writes down that the welcome has served, or else before that store has its name.
fn cut(agent: &Machine, log: &LogId, named: bool) {
    let place = channel(agent, log);
    let wall =
        if named { place.join("1/wall") } else { agent.setup.state.join("arrivals/state.next") };
    // The first look at this log builds it. The next round comes 5 seconds after this one.
    let (there, page) = (wall.clone(), log.clone());
    agent.line.twist(move |of, _| {
        if *of == page {
            DirBuilder::new().recursive(true).mode(0o700).create(&there).unwrap();
        }
    });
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
        agent.run(|control| {
            // Nothing is new there.
            agent.until("it is in", Book::follows);
            remove(&mut alice, me);
            control.news(log);
            agent.until("it is out", Book::is_over);
            // The same welcome serves once.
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
        agent.run(|control| until("a trouble", || is_told(control, log)));
        put_right(&mut alice, &b.machine.id, me);
        agent.run(|_| agent.until("it is in", Book::follows));
        assert_eq!(agent.desk.book().entered, std::slice::from_ref(&a.machine.id), "{named}");
        // The other one is left where it is.
        let place = channel(&agent, log);
        assert!(["1.new/state", "2/state"].iter().all(|state| place.join(state).exists()));
        assert!(!place.join("1/state").exists());
    }
}

/// The machine was off for longer than the relay keeps its entries.
#[test]
fn an_arrival_that_was_cut_is_told_once_its_welcome_is_gone() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    let me = &agent.setup.device;
    invite(&mut alice, me);
    cut(&agent, log, false);
    let welcome = last(&crowd, log);
    emptied(&agent, log, move |number| number <= welcome);
    agent.run(|control| {
        until("a trouble", || is_told(control, log));
        remove(&mut alice, me);
        invite(&mut alice, me);
        until("it is in", || {
            control.news(log);
            agent.desk.book().follows()
        });
        until("the trouble passes", || !is_told(control, log));
    });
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
    let first = br#"{"kind":"person"}"#;
    // The relay lists the logs in their order: once the second one was read, so was the first.
    let mut two = [(); 2].map(|()| made(&crowd, me, first));
    two.sort();
    let [deposit, second] = two;
    let (log, chain, p, group) = pair::made(g, Class::Internal);
    crowd.open(&log);
    write_first(&crowd, &crowd.carol.id, &log, first);
    let home = Home::new(&crowd, 0, &log);
    let (place, device) = (&home.place, home.machine.id.clone());
    drop(Client::create(&place.root, *place.key, device, chain.position(), p, group).unwrap());
    invite(&mut inside(g, &home), me);
    agent.run(|control| {
        until("it is in", || {
            control.news(&log);
            agent.desk.book().follows()
        });
        until("a whole look", || [&deposit, &second].iter().all(|log| agent.line.reads(log) >= 2));
    });
    write_first(&crowd, &g.admin.id, &second, first);
    agent.run(|_| until("another start", || agent.line.reads(&second) > 2));
    // It was read once, twice alike.
    assert_eq!(agent.line.reads(&deposit), 2);
    assert_eq!((last(&crowd, &deposit), channel(&agent, &deposit).exists()), (1, false));
    let vault = vault(&agent);
    assert!(vault.get(&format!("channel {log} 1")).unwrap().is_some());
    assert!(vault.get(&format!("channel {deposit} 1")).unwrap().is_none());
}

/// It writes that down after its first round, for a machine that is killed, and as it stops.
#[test]
fn a_start_goes_on_from_where_the_last_one_looked() {
    for is_killed in [false, true] {
        let crowd = Arc::new(Crowd::new());
        let state = tempfile::tempdir().unwrap();
        let agent = published(&crowd, state.path());
        let store = state.path().join("arrivals/state");
        let another = || made(&crowd, &agent.setup.device, b"\0\0");
        let early = another();
        let (killed, late) = agent.run(|control| {
            until("a look", || agent.line.reads(&early) >= 2);
            let rounds = agent.line.rounds();
            until("the next round", || {
                control.news(&early);
                agent.line.rounds() > rounds
            });
            let (killed, late) = (fs::read(&store).unwrap(), another());
            until("another look", || {
                control.news(&late);
                agent.line.reads(&late) >= 2
            });
            (killed, late)
        });
        if is_killed {
            fs::write(&store, killed).unwrap();
        }
        let rounds = agent.line.rounds();
        agent.run(|control| {
            until("a whole round", || {
                control.news(&early);
                agent.line.rounds() > rounds + 1
            });
        });
        assert_eq!(agent.line.reads(&early), 2, "{is_killed}");
        assert_eq!(agent.line.reads(&late), if is_killed { 4 } else { 2 });
    }
}

/// The relay no longer has the change that goes with the welcome.
#[test]
fn a_welcome_that_opens_nothing_is_told_until_another_one_does() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    let me = &agent.setup.device;
    invite(&mut alice, me);
    let change = last(&crowd, log) - 1;
    emptied(&agent, log, move |number| number == change);
    agent.run(|control| until("a trouble", || is_told(control, log)));
    agent.line.heal();
    agent.run(|control| {
        until("the same after a start", || is_told(control, log));
        remove(&mut alice, me);
        invite(&mut alice, me);
        until("it is in", || {
            control.news(log);
            agent.desk.book().follows()
        });
        until("the trouble passes", || !is_told(control, log));
    });
}

/// The vault comes from a copy that was made before the machine first ran.
#[test]
fn a_vault_without_the_key_of_the_arrivals_leaves_the_channels() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let agent = let_in(&crowd, state.path(), &mut alice);
    vault(&agent).remove("arrivals").unwrap();
    agent.run(|control| {
        alice.desk.say("hello");
        alice.settle();
        agent.until("the note", |book| book.notes() == ["hello"]);
        let said = "the key in the vault does not open the folder `arrivals`";
        let is_told = |control: &Control| {
            control.troubles().get(&None).is_some_and(|why| why.en.starts_with(said))
        };
        until("a trouble", || is_told(control));
    });
}

/// The retention took what it had still to read, or its store does not open any more.
#[test]
fn another_invitation_opens_a_channel_whose_store_serves_no_more() {
    for damaged in [false, true] {
        let crowd = Arc::new(Crowd::new());
        let [a, _b] = homes(&crowd);
        let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
        let state = tempfile::tempdir().unwrap();
        let agent = let_in(&crowd, state.path(), &mut alice);
        let (me, place) = (&agent.setup.device, channel(&agent, log));
        alice.desk.say("while you were off");
        alice.settle();
        if damaged {
            fs::write(place.join("1/state"), b"damaged").unwrap();
        } else {
            let last = last(&crowd, log);
            emptied(&agent, log, move |number| number <= last);
        }
        agent.run(|control| {
            agent.until("it says so", Book::is_paused);
            remove(&mut alice, me);
            invite(&mut alice, me);
            until("it is in again", || {
                control.news(log);
                agent.desk.book().follows()
            });
        });
        assert_eq!(agent.desk.book().entered.len(), 2, "{damaged}");
        assert!(place.join("2/state").exists());
    }
}

/// Alice lets the agent in by lines of the directory that nobody has posted.
#[test]
fn a_welcome_that_cites_a_line_to_come_is_passed_once_it_cannot_come() {
    for more in [1, 2] {
        let crowd = Arc::new(Crowd::new());
        let g = &crowd.g;
        let [a, _b] = homes(&crowd);
        let (log, mut alice) = (&a.place.log, inside(g, &a));
        let state = tempfile::tempdir().unwrap();
        let agent = published(&crowd, state.path());
        let me = &agent.setup.device;
        alice.settle();
        alice.keeper = None;
        let (ledger, id, device) = (ghost(g, more), alice.id(), a.machine.id.clone());
        let mut client = Client::open(&a.place.root, *a.place.key, device, log.clone()).unwrap();
        client.pull(&alice.way).unwrap();
        client.take(&alice.way, &id, pair::now(&ledger), me).unwrap();
        client.invite(&id, pair::now(&ledger), std::slice::from_ref(me)).unwrap();
        client.flush_one(pair::now(&ledger), &alice.way).unwrap();
        (0..2).for_each(|_| _ = client.pull(&alice.way).unwrap());
        while client.consume(&ledger, |_, _| Ok(())).unwrap().is_some() {}
        client.welcome(&id, pair::now(&ledger)).unwrap().unwrap();
        client.flush_one(pair::now(&ledger), &alice.way).unwrap();
        let (entry, end) = (common::at(last(&crowd, log)), g.reader(me).position().number);
        agent.run(|control| {
            let skip = |n| control.decide(log, Decision::Skip(n)).recv().unwrap();
            until("a trouble", || {
                let troubles = control.troubles();
                let why = troubles.get(&Some(log.clone())).map(|why| why.en.clone());
                why.is_some_and(|why| why.contains("first posts an empty line in the directory"))
            });
            assert!(matches!(skip(common::at(entry.get() + 1)), Err(Error::NotWaiting)));
            assert_eq!(lines(g, me), 0);
            // The relay takes its line, and does not show it.
            let (directory, by) = (g.log.clone(), me.clone());
            agent.line.twist(move |log, page| {
                if *log == directory {
                    page.entries
                        .retain(|slot| !matches!(slot, Slot::Entry(one) if one.device == by));
                    page.last = page.last.min(end);
                }
            });
            assert!(skip(entry).is_err());
            assert_eq!(lines(g, me), 1);
            agent.line.heal();
            let done = skip(entry);
            if more == 1 {
                assert!(matches!(done, Err(Error::Stopped(_))), "{done:?}");
                skip(entry).unwrap();
            } else {
                done.unwrap();
            }
            assert_eq!(lines(g, me), 1);
            until("it is past", || control.troubles().is_empty());
        });
        assert!(!channel(&agent, log).join("1").exists());
    }
}

/// The door reads the logs one after the other, in the order of the list.
#[test]
fn a_log_that_is_never_the_same_does_not_hold_the_others() {
    // One time in two, the other one comes first.
    let mut draws = iter::repeat_with(|| {
        let crowd = Arc::new(Crowd::new());
        let (homes, other) = (homes(&crowd), made(&crowd, crowd.id(AGENT).device, b"\0\0"));
        (crowd, homes, other)
    });
    let (crowd, [a, _b], other) = draws.find(|(_, [a, _], other)| *other < a.place.log).unwrap();
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    write_first(&crowd, &crowd.g.admin.id, &other, b"\0\0");
    invite(&mut alice, &agent.setup.device);
    let (of, mut answers) = (other.clone(), 0u64);
    agent.line.twist(move |log, page| {
        answers += 1;
        for slot in page.entries.iter_mut().filter(|_| *log == of) {
            if let Slot::Entry(entry) = slot {
                entry.time = answers.try_into().unwrap();
            }
        }
    });
    agent.run(|control| {
        agent.until("it is in", Book::follows);
        let answer = control.decide(&other, Decision::Skip(common::at(9))).recv().unwrap();
        assert!(matches!(answer, Err(Error::NotWaiting)));
    });
}

/// What this device owes to the relay every day is refused, and the packages that others already
/// took serve all the same.
#[test]
fn a_relay_that_takes_no_package_does_not_close_the_door() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    invite(&mut alice, &agent.setup.device);
    agent.line.rule(|_, path| {
        let full = r#"{"error_code":"rate_exceeded","error":"","setting":"packages"}"#;
        (path == "/v0/key-packages").then_some((429, full))
    });
    agent.run(|control| {
        agent.until("it is in", Book::follows);
        until("a trouble", || control.troubles().contains_key(&None));
        agent.line.heal();
        until("it passes", || {
            control.news(&crowd.g.log);
            control.troubles().is_empty()
        });
    });
}

#[test]
fn a_machine_that_was_revoked_says_so_and_offers_nothing() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let agent = Machine::new(&crowd, enrol(&crowd, AGENT, state.path()), TestDesk::default());
    pair::revoke(&crowd.g, &mut crowd.g.ledger.clone(), &agent.setup.device);
    let said = "this device was revoked: enrol the machine again";
    agent.run(|control| {
        until("a trouble", || control.troubles().values().any(|why| why.en == said));
    });
    assert_eq!(stock(&agent).available.get(), 0);
}
