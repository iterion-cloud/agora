//! What the relay speaks of counts until it is shown, however it came to a machine.
#![cfg(feature = "daemon")]
mod bench;
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/crowd/mod.rs"]
mod crowd;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
use agora_contract::{
    ids::LogId,
    relay::{Audience, Chain, Kind},
};
use bench::{
    Book, Player, homes, inside,
    whole::{let_in, published, until},
};
use crowd::Crowd;
use std::{
    sync::{Arc, atomic::Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

fn last(crowd: &Crowd, log: &LogId) -> u64 {
    crowd.g.world.page(&crowd.g.admin.id, log, 0).unwrap().len() as u64
}
fn say(alice: &mut Player<'_>, text: &str) {
    alice.desk.say(text);
    alice.settle();
}

/// Bob is revoked. The server that says so has the line, and the one that gives the pages does
/// not have it yet.
#[test]
fn nothing_leaves_before_a_line_that_was_announced_is_shown() {
    let crowd = Arc::new(Crowd::new());
    let [a, b] = homes(&crowd);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let agent = let_in(&crowd, state.path(), &mut alice);
    let (log, directory, me) = (&a.place.log, &crowd.g.log, &agent.setup.device);
    agent.run(|control| {
        until("a wait for both", || agent.line.waits_for(&[log, directory]));
        agent.until("it follows", Book::follows);
        let short = agent.line.lag(directory, last(&crowd, directory));
        pair::revoke(&crowd.g, &mut crowd.g.ledger.clone(), &b.machine.id);
        until("a page that lags", || short.load(Relaxed) > 0);
        agent.desk.say("secret");
        control.news(log);
        agent.until("it says so", Book::is_paused);
        let all = crowd.g.world.page(&crowd.g.admin.id, log, 0).unwrap();
        assert!(all.iter().all(|entry| entry.device != *me || entry.kind != Kind::Note));
        agent.line.heal();
        control.news(log);
        agent.until("it goes on", Book::follows);
    });
}

/// The same for an entry of a channel. No wait says it a second time.
#[test]
fn a_channel_is_read_until_it_shows_what_was_announced() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, mut alice) = (&a.place.log, inside(&crowd.g, &a));
    let state = tempfile::tempdir().unwrap();
    let agent = let_in(&crowd, state.path(), &mut alice);
    agent.run(|_| {
        say(&mut alice, "one");
        agent.until("the note", |book| book.notes() == ["one"]);
        until("a wait", || agent.line.waits_for(&[log]));
        let short = agent.line.lag(log, last(&crowd, log));
        say(&mut alice, "two");
        until("a page that lags", || short.load(Relaxed) >= 2);
        agent.line.heal();
        agent.until("the other note", |book| book.notes() == ["one", "two"]);
    });
}

/// A minute is long before a word is heard. Here, a round begins as soon as the test asks.
#[test]
fn a_relay_that_refuses_to_wait_is_heard_at_each_round() {
    let crowd = Arc::new(Crowd::new());
    let [a, _b] = homes(&crowd);
    let (log, directory) = (&a.place.log, &crowd.g.log);
    let mut alice = inside(&crowd.g, &a);
    let state = tempfile::tempdir().unwrap();
    let agent = let_in(&crowd, state.path(), &mut alice);
    agent.line.rule(|_, path| {
        let full = r#"{"error_code":"rate_exceeded","error":"","setting":"waits_per_device"}"#;
        (path == "/v0/wait").then_some((429, full))
    });
    let before = agent.line.waits().len();
    agent.run(|control| {
        // It names what it knows from the first one on, for half a minute.
        until("a wait", || agent.line.waits().len() > before);
        let (names, lasts) = &agent.line.waits()[before];
        assert!([log, directory].iter().all(|log| names.contains(log)), "{names:?}");
        assert!(*lasts <= Duration::from_secs(30), "{lasts:?}");
        agent.until("it follows", Book::follows);
        say(&mut alice, "one");
        let nobody = LogId::try_from("0".repeat(32)).unwrap();
        until("the note", || {
            control.news(&nobody);
            agent.desk.book().notes() == ["one"]
        });
    });
}

/// Anyone in the organisation can write in a public log, as often as the relay lets them.
#[test]
fn what_others_write_costs_one_round_at_a_time() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let agent = published(&crowd, state.path());
    let g = &crowd.g;
    let public = g.world.channel(&g.member.id, Audience::Organisation, &[]).unwrap();
    let write = || {
        let (cites, payload) = (Chain::start(&public).position(), vec![0u8, 0]);
        let junk = g.world.append(Kind::Join, cites, payload.try_into().unwrap());
        g.world.post(&g.member.id, &public, &junk).unwrap();
    };
    write();
    agent.run(|_| {
        until("a look", || agent.line.reads(&public) >= 2);
        // A line of the directory ends the wait under way. The next one names the log too.
        pair::revoke(g, &mut g.ledger.clone(), &crowd.carol.id);
        until("a wait", || agent.line.waits_for(&[&public]));
        let (start, before) = (Instant::now(), agent.line.rounds());
        while start.elapsed() < Duration::from_secs(3) {
            write();
            thread::sleep(Duration::from_millis(20));
        }
        let (rounds, most) = (agent.line.rounds() - before, 1 + start.elapsed().as_secs() / 2);
        assert!((1..=most).contains(&(rounds as u64)), "{rounds} rounds");
    });
}
