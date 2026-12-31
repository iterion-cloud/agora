//! What the relay speaks of counts until it is shown, however it came to a machine.
#![cfg(feature = "daemon")]
mod bench;
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/crowd/mod.rs"]
mod crowd;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
use agora_contract::{ids::LogId, relay::Kind};
use bench::{
    Book, Player, homes, inside,
    whole::{invite, published, until},
};
use crowd::Crowd;
use std::sync::{Arc, atomic::Ordering::Relaxed};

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
    let agent = published(&crowd, state.path());
    let (log, directory, me) = (&a.place.log, &crowd.g.log, &agent.setup.device);
    invite(&mut alice, me);
    agent.run(|control| {
        agent.until("it is in", Book::follows);
        say(&mut alice, "so that this wait ends");
        until("a wait for both", || agent.line.waits_for(&[log, directory]));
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
    let agent = published(&crowd, state.path());
    invite(&mut alice, &agent.setup.device);
    agent.run(|_| {
        agent.until("it is in", Book::follows);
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
