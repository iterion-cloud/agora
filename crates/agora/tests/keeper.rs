//! What a keeper owes to its channel, one promise at a time, then histories drawn from a
//! seed with all of it at once.
#![cfg(feature = "daemon")]
mod bench;
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/crowd/mod.rs"]
mod crowd;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
use agora::{
    follow::Follow,
    keeper::{Decision, Keeper, Next, REREAD},
    room::{Came, Desk, Dropped, Order, Room, Standing, What},
};
use agora_client::{Client, Error};
use agora_contract::{
    directory::Target,
    frame::Point,
    ids::{DeviceId, LogId, RequestId},
    policy::Writers,
    relay::{Entry, Kind, Page, Position, Slot},
};
use agora_core::{
    directory::{By, Ledger, Sight},
    group::{self, Snapshot},
};
use bench::{
    BEHIND, Death, Draft, HOSTILE, Heard, Home, Player, State, TestDesk, Way, ghost, homes, inside,
    lines,
};
use common::Grown;
use crowd::{AGENT, CAROL, Crowd, LAPTOP};
use pair::{
    Dice, changed,
    lie::{LIES, Lie},
    now, root,
};
use std::{
    cell::Cell,
    io,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    time::{Duration, Instant},
};

const TEN: Duration = Duration::from_secs(10);

fn revoke(g: &Grown, target: &DeviceId) {
    let mut ledger = g.reader(&g.admin.id);
    let by = By::Organisation(&g.organisation);
    let line = ledger.revoke(&agora_awslc::AwsLc, &g.admin.id, by, Target::Device(target.clone()));
    common::kept(line, &g.world, &mut ledger, &g.admin.id);
}
/// What the client can do and a keeper does not. It leaves with the next turn.
fn by_hand<T>(player: &mut Player, how: impl FnOnce(&mut Client, Snapshot<'_>) -> T) -> T {
    player.settle();
    player.keeper = None;
    let place = &player.home.place;
    let device = player.device().clone();
    let mut client = Client::open(&place.root, *place.key, device, place.log.clone()).unwrap();
    while client.pull(&player.way).unwrap() != agora_contract::relay::Progress::CaughtUp {}
    let ledger = player.home.follow.ledger();
    let done = how(&mut client, now(&ledger));
    drop(client);
    player.keeper = Some(Keeper::new(&player.home.machine, &player.home.follow, place.clone()));
    done
}
fn kinds(player: &Player) -> Vec<Kind> {
    let g = player.way.g;
    let all = g.world.page(&g.admin.id, &player.home.place.log, 0).unwrap();
    all.iter().map(|entry| entry.kind).collect()
}
fn warns(player: &Player) -> bool {
    matches!(player.standing(), Some(Standing::Warns(_)))
}
/// The relay refuses each entry with this code, and answers all the rest.
fn refuses(player: &Player, status: u16, code: &str) {
    let body = format!(r#"{{"error_code":"{code}","error":"","setting":"entry_bytes"}}"#);
    *player.way.rule.borrow_mut() = Some(Box::new(move |method, path| {
        (method == "POST" && path.ends_with("/entries")).then(|| (status, body.clone()))
    }));
}
fn close(g: &Grown, log: &LogId) {
    let closed = g.world.send(&g.admin.id, "DELETE", &format!("/v0/logs/{log}"), None).unwrap();
    assert_eq!(closed.status, 204);
}
fn again(player: &mut Player, turns: usize) -> usize {
    (0..turns).filter(|_| player.turn() == Next::Again).count()
}
fn follows(player: &Player) -> bool {
    player.standing() == Some(Standing::Follows)
}
/// Alice lets this one in, up to its first turn.
fn let_in(alice: &mut Player, to: &mut Player) {
    alice.settle();
    let to_device = [to.device().clone()];
    alice.keeper.as_mut().unwrap().invite(&alice.way, &to_device).unwrap().unwrap();
    alice.settle();
    to.knock();
    assert!(to.keeper.is_some(), "it stays outside");
}

#[test]
fn what_one_says_the_other_hears_in_order() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    alice.desk.say("one");
    alice.desk.say("two");
    assert_eq!(alice.settle(), Next::Wait(REREAD));
    bob.desk.say("three");
    bob.settle();
    alice.restart();
    alice.settle();
    assert_eq!(bob.desk.book().notes(), ["one", "two"]);
    assert_eq!(alice.desk.book().notes(), ["three"]);
    assert_eq!(alice.desk.book().stands, [Standing::Follows, Standing::Follows]);
    assert!(alice.desk.book().is_done() && bob.desk.book().is_done());
    // The room comes with the entries: its policy, and whose each device is.
    assert_eq!(bob.desk.book().members, [a.machine.id.clone(), b.machine.id.clone()].into());
    assert_eq!(bob.desk.book().name, "team");
}

#[test]
fn a_revoked_device_is_taken_out_before_anything_is_said() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    alice.settle();
    bob.settle();
    let before = kinds(&alice).len();
    revoke(&crowd.g, bob.device());
    alice.desk.say("secret");
    // Others may announce it too.
    let Next::Wait(wait) = alice.settle() else { panic!("no wait") };
    assert!(wait <= TEN);
    assert_eq!(kinds(&alice).len(), before);
    alice.later();
    alice.later();
    alice.settle();
    assert_eq!(kinds(&alice)[before..], [Kind::Revocation, Kind::Change, Kind::Note]);
    assert_eq!(alice.desk.book().members, [a.machine.id.clone()].into());
    assert_eq!(bob.settle(), Next::Stop);
    assert!(bob.desk.book().notes().is_empty());
    assert_eq!(bob.why(), "this device was revoked");
}

#[test]
fn members_leave_each_other_time_to_take_a_device_out() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let c = Home::new(&crowd, AGENT, &a.place.log);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let mut agent = Player::outside(&crowd.g, &c);
    let_in(&mut alice, &mut agent);
    bob.settle();
    agent.settle();
    revoke(&crowd.g, agent.device());
    alice.settle();
    bob.settle();
    // It does not wait for the others to say it.
    assert_eq!(agent.settle(), Next::Stop);
    assert_eq!(agent.why(), "this device was revoked");
    // The others go on, and it starts again: what they say is not for it.
    alice.desk.say("not for the agent");
    agent.start();
    assert_eq!(agent.settle(), Next::Stop);
    assert!(agent.desk.book().refused.is_empty());
    let before = bob.way.posts();
    (0..3).for_each(|_| _ = alice.later());
    (0..3).for_each(|_| _ = bob.later());
    assert_eq!(bob.way.posts(), before, "what is done is not done again");
    assert_eq!(bob.desk.book().members.len(), 2);
}

#[test]
fn a_device_comes_in_and_its_owner_sees_who_opened() {
    let crowd = Crowd::new();
    let [a, _b] = homes(&crowd);
    let c = Home::new(&crowd, AGENT, &a.place.log);
    let mut alice = inside(&crowd.g, &a);
    let mut agent = Player::outside(&crowd.g, &c);
    alice.desk.say("before");
    let_in(&mut alice, &mut agent);
    alice.desk.say("after");
    alice.settle();
    // It dies before the desk stored it, then after.
    for done in [false, true] {
        *agent.desk.dies.lock().unwrap() = Some(Death { calls: 0, done });
        // A desk that refuses is not asked at full speed.
        assert!(matches!(agent.turn(), Next::Wait(wait) if wait >= Duration::from_millis(500)));
        assert!(agent.is_dead());
        assert_eq!(agent.desk.book().entered.len(), usize::from(done));
        agent.restart();
    }
    agent.desk.say("hello");
    agent.settle();
    assert_eq!(agent.desk.book().entered, [alice.device().clone(), alice.device().clone()]);
    agent.restart();
    agent.settle();
    assert_eq!(agent.desk.book().entered.len(), 2, "it is said once it is known");
    assert_eq!(agent.desk.book().notes(), ["after"]);
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["hello"]);
    // Those that are in are left out of the next invitation.
    let again = [agent.device().clone()];
    let none = alice.keeper.as_mut().unwrap().invite(&alice.way, &again).unwrap();
    assert_eq!(none, None);
}

/// Only the author of the change can make the welcome.
#[test]
fn a_welcome_is_owed_after_a_crash() {
    let crowd = Crowd::new();
    let [a, _b] = homes(&crowd);
    let c = Home::new(&crowd, AGENT, &a.place.log);
    let mut alice = inside(&crowd.g, &a);
    let mut agent = Player::outside(&crowd.g, &c);
    alice.settle();
    let to = [agent.device().clone()];
    alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
    // The change reaches the log, and the process ends before it reads the answer.
    for calls in 0.. {
        alice.way.dies.set(Some(Death { calls, done: true }));
        alice.turn();
        alice.restart();
        if kinds(&alice).last() == Some(&Kind::Change) {
            break;
        }
    }
    alice.way.heal();
    alice.restart();
    alice.settle();
    assert_eq!(kinds(&alice).last(), Some(&Kind::Welcome));
    agent.knock();
    assert!(agent.keeper.is_some());
}

#[test]
fn notes_from_before_a_change_are_written_again_in_order() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let c = Home::new(&crowd, AGENT, &a.place.log);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let mut agent = Player::outside(&crowd.g, &c);
    bob.settle();
    bob.desk.say_all(&["one", "two"]);
    bob.way.refuse("POST", 503, "draining");
    bob.turn();
    assert!(bob.desk.book().drafts.iter().all(|d| matches!(d.state, State::Queued(_))));
    let_in(&mut alice, &mut agent);
    bob.way.heal();
    bob.desk.say("three");
    // It dies between the client and the desk, each time that a note is given back.
    for calls in 0..60 {
        *bob.desk.dies.lock().unwrap() = (calls < 30).then_some(Death { calls, done: false });
        bob.settle();
        bob.restart();
        if bob.desk.book().is_done() {
            break;
        }
    }
    assert!(bob.desk.book().is_done(), "{}", bob.trace());
    bob.settle();
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["one", "two", "three"]);
}

#[test]
fn a_note_that_is_recalled_does_not_leave() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    bob.desk.say_all(&["one", "two"]);
    bob.way.refuse("POST", 503, "draining");
    bob.turn();
    bob.desk.cancel();
    bob.way.heal();
    // The client lets go of it, and the desk does not hear.
    *bob.desk.dies.lock().unwrap() = Some(Death { calls: 1, done: false });
    bob.turn();
    assert_eq!(bob.desk.book().trace.last().unwrap(), "dies, done false: dropped, Recalled");
    bob.restart();
    bob.settle();
    let states: Vec<_> = bob.desk.book().drafts.iter().map(|d| d.state.clone()).collect();
    assert_eq!(states, [State::Cancelled, State::Sent]);
    // One that the client has not is answered too.
    let nobody: RequestId = common::request();
    bob.desk.say("never queued");
    let last = bob.desk.book().drafts.len() - 1;
    bob.desk.book().drafts[last].state = State::Queued(nobody);
    bob.desk.book().drafts[last].cancelled = true;
    bob.settle();
    assert_eq!(bob.desk.book().drafts[last].state, State::Cancelled);
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["two"]);
}

#[test]
fn a_closed_channel_is_over_and_a_false_closure_passes() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    // Said once, on the list of the logs, it is not believed.
    let said = std::cell::Cell::new(false);
    let log = &a.place.log;
    let list =
        format!(r#"{{"logs":[{{"log":"{log}","audience":"members","last":1,"closed":true}}]}}"#);
    *bob.way.rule.borrow_mut() = Some(Box::new(move |_, path| {
        (path == "/v0/logs" && !said.replace(true)).then(|| (200, list.clone()))
    }));
    bob.settle();
    assert!(follows(&bob));
    bob.way.heal();
    // Nor said twice of a note, when the list says otherwise.
    bob.way.lie.set(Some((Lie::Closed, 2)));
    bob.desk.say("one");
    bob.settle();
    assert!(bob.desk.book().is_done() && follows(&bob));
    close(&crowd.g, &a.place.log);
    bob.desk.say_all(&["two", "three"]);
    let closing = "the relay says that this channel is closed: nothing leaves";
    // It could be wrong for a while, and open it again.
    assert!(matches!(bob.settle(), Next::Wait(_)));
    assert_eq!(bob.why(), closing);
    let queued = |d: &bench::Draft| matches!(d.state, State::Queued(_));
    assert!(bob.desk.book().drafts[1..].iter().all(queued));
    bob.now += REREAD - Duration::from_secs(1);
    assert!(matches!(bob.settle(), Next::Wait(_)));
    assert_eq!(bob.why(), closing);
    bob.now += Duration::from_secs(1);
    assert_eq!(bob.settle(), Next::Stop);
    let over = "this channel was closed: nobody can write there any more";
    assert_eq!(bob.why(), over);
    assert_eq!(bob.desk.book().dropped, [Dropped::Behind; 2]);
    // Its texts are the desk's again.
    let states = |bob: &Player| bob.desk.book().drafts.iter().map(|d| d.state.clone()).collect();
    let all: Vec<_> = states(&bob);
    assert_eq!(all, [State::Sent, State::Ready, State::Ready]);
    // After a start, it says so again, and nothing else, whatever the relay answers.
    bob.start();
    bob.way.refuse("", 503, "draining");
    assert_eq!(bob.settle(), Next::Stop);
    assert!(bob.desk.book().refused.is_empty());
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["one"]);
}

#[test]
fn a_note_too_large_for_the_relay_goes_back_and_the_owner_hears() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    // Said once, it is asked again at once.
    bob.way.lie.set(Some((Lie::TooLarge, 1)));
    bob.desk.say("one");
    assert_eq!(bob.settle(), Next::Wait(REREAD));
    assert_eq!(bob.desk.book().stands, [Standing::Follows]);
    bob.way.refuse("/entries", 200, "none");
    *bob.way.rule.borrow_mut() = Some(Box::new(|method, path| {
        let refusal = r#"{"error_code":"entry_too_large","error":"","setting":"entry_bytes"}"#;
        (method == "POST" && path.ends_with("/entries")).then(|| (413, refusal.to_owned()))
    }));
    bob.desk.say("two");
    assert!(matches!(bob.settle(), Next::Wait(_)));
    assert_eq!(bob.why(), "the relay does not take an entry of that size");
    // The desk knows why, and does not give it again.
    assert_eq!(bob.desk.book().dropped, [Dropped::Refused]);
    assert_eq!(bob.desk.book().drafts[1].state, State::Refused);
    let posts = bob.way.posts();
    (0..3).for_each(|_| _ = bob.settle());
    assert_eq!(bob.way.posts(), posts);
    assert!(follows(&bob));
    // Each one waits longer than the one before.
    (0..7).for_each(|n| bob.desk.say(format!("again {n}")));
    let waits: Vec<_> = (0..7).map(|_| bob.settle()).collect();
    assert!(matches!(waits[6], Next::Wait(wait) if wait >= Duration::from_secs(16)), "{waits:?}");
    bob.way.heal();
    bob.desk.say("three");
    bob.settle();
    assert!(bob.desk.book().is_done() && follows(&bob));
}

#[test]
fn what_the_relay_announced_and_does_not_show_waits_for_the_owner() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    bob.settle();
    bob.way.lie.set(Some((Lie::Acknowledged, 1)));
    bob.desk.say("one");
    // A server that lags would say the same for a moment.
    (0..2).for_each(|_| _ = bob.settle());
    assert!(follows(&bob));
    bob.settle();
    assert_eq!(bob.why(), BEHIND);
    bob.desk.say("two");
    bob.settle();
    assert_eq!(bob.desk.book().drafts[1].state, State::Ready);
    let keeper = bob.keeper.as_mut().unwrap();
    keeper.decide(&bob.way, &bob.desk, Decision::Forget).unwrap();
    assert_eq!(bob.settle(), Next::Wait(REREAD));
    assert!(bob.desk.book().is_done() && follows(&bob));
}

/// The relay gives twice a number that was already passed.
#[test]
fn a_note_in_the_wrong_place_is_written_again() {
    for late in [false, true] {
        let crowd = Crowd::new();
        let [a, b] = homes(&crowd);
        let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
        bob.settle();
        bob.desk.say("mine");
        bob.way.refuse("POST", 503, "draining");
        bob.turn();
        let cited = kinds(&bob).len() as u64;
        alice.desk.say_all(&["one", "two"]);
        alice.settle();
        // After what the note cites, or before.
        let number = if late { cited + 1 } else { 1 };
        *bob.way.rule.borrow_mut() = Some(Box::new(move |method, path| {
            let answer = format!(r#"{{"number":{number},"time":1}}"#);
            (method == "POST" && path.ends_with("/entries")).then_some((200, answer))
        }));
        bob.settle();
        assert_eq!(bob.why(), "the relay gave an entry a number that had already served");
        assert_eq!(bob.desk.book().drafts[0].state, State::Ready);
        bob.way.heal();
        bob.settle();
        assert!(bob.desk.book().is_done() && follows(&bob));
        alice.settle();
        assert_eq!(alice.desk.book().notes(), ["mine"]);
    }
}

#[test]
fn each_refusal_has_its_words_and_none_of_the_relay() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    let sends = "the relay refuses what this program sends";
    let away = "the relay does not answer";
    for (words, status, code, at_once, said) in [
        ("GET", 401, "token_refused", true, "the relay refuses the token of this device"),
        ("GET", 403, "not_enabled", true, "Agora is off for this organisation"),
        ("POST", 507, "volume_exceeded", true, "the relay takes nothing more from this account"),
        ("POST", 409, "request_reused", false, sends),
        ("POST", 403, "not_allowed", false, sends),
        ("GET", 400, "malformed", false, sends),
        (
            "POST",
            404,
            "unknown_log",
            false,
            "the relay no longer shows this channel to this account",
        ),
        (
            "GET",
            404,
            "unknown_log",
            false,
            "the relay does not have the directory of this organisation",
        ),
        ("GET", 429, "rate_exceeded", false, away),
        ("GET", 503, "draining", false, away),
        ("GET /v", 502, "no code of the relay", false, away),
        (
            "GET /versions",
            404,
            "no code of the relay",
            false,
            "the relay does not answer as a relay does",
        ),
    ] {
        bob.settle();
        assert!(follows(&bob), "before {code}");
        bob.desk.say(code);
        bob.way.refuse(words, status, code);
        for turn in 0..3 {
            assert_eq!(follows(&bob), turn == 0 || !at_once, "{code}, turn {turn}");
            assert!(matches!(bob.settle(), Next::Wait(wait) if wait <= Duration::from_secs(4)));
        }
        match bob.standing().unwrap() {
            Standing::Away => assert_eq!(said, away, "{code}"),
            Standing::Paused(why) => assert_eq!(why.en, said, "{code}"),
            other => panic!("{code}: {other:?}"),
        }
        bob.way.heal();
    }
    bob.settle();
    assert!(follows(&bob) && bob.desk.book().is_done());
    assert!(!format!("{:?}", bob.desk.book().stands).contains(HOSTILE));
}

#[test]
fn a_relay_of_another_version_or_for_another_device_is_told_at_once() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    let log = &crowd.g.log;
    let device = &a.machine.id;
    let other = format!(
        r#"{{"account":"a","device":"{device}","directory":"{log}","limits":{{"entry_bytes":9,"wait_seconds":9,"retention_days":9}}}}"#
    );
    for (at, body, said) in [
        (
            "/versions",
            format!(r#"{{"relay":["{HOSTILE}"]}}"#),
            "the relay speaks no version that this program knows: update it",
        ),
        ("/v0/relay", other, "the token is the one of another device"),
    ] {
        *bob.way.rule.borrow_mut() =
            Some(Box::new(move |_, path| (path == at).then(|| (200, body.clone()))));
        bob.settle();
        assert_eq!(bob.why(), said);
        bob.way.heal();
        bob.settle();
        assert!(follows(&bob));
    }
}

#[test]
fn a_device_that_was_removed_stops_for_good() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let id = alice.id();
    by_hand(&mut alice, |client, at| client.remove(&id, at, bob.device()).unwrap());
    alice.settle();
    // It has to say so before it stops.
    let calls = 1;
    *bob.desk.dies.lock().unwrap() = Some(Death { calls, done: false });
    assert_ne!(bob.settle(), Next::Stop, "{}", bob.trace());
    bob.restart();
    assert_eq!(bob.settle(), Next::Stop);
    assert_eq!(bob.why(), "this device was removed from this channel");
    assert!(bob.desk.book().notes().is_empty());
    let last = bob.desk.book().heard.last().unwrap().1.clone();
    assert_eq!(last, Heard::Control(alice.device().clone(), Kind::Change));
    // After a start, it says so again, and nothing else.
    for text in ["secret", "and more"] {
        bob.start();
        assert_eq!(bob.settle(), Next::Stop);
        assert!(bob.desk.book().refused.is_empty(), "{:?}", bob.desk.book().refused);
        assert!(bob.desk.book().notes().is_empty());
        alice.desk.say(text);
        alice.settle();
    }
}

/// Only its arrival opens the channel again for the desk.
#[test]
fn a_device_that_comes_back_says_first_that_it_is_in() {
    let crowd = Crowd::new();
    let [a, _b] = homes(&crowd);
    let (first, second) = (Home::new(&crowd, AGENT, &a.place.log), root());
    let mut alice = inside(&crowd.g, &a);
    let mut agent = Player::outside(&crowd.g, &first);
    let_in(&mut alice, &mut agent);
    alice.desk.say("one");
    alice.settle();
    agent.settle();
    let id = alice.id();
    by_hand(&mut alice, |client, at| client.remove(&id, at, agent.device()).unwrap());
    alice.desk.say("while it is out");
    alice.settle();
    // Its text waits for its return.
    agent.desk.say("two");
    assert_eq!(agent.settle(), Next::Stop);
    agent.outside_again(second);
    let_in(&mut alice, &mut agent);
    alice.desk.say("three");
    alice.settle();
    agent.settle();
    alice.settle();
    let book = agent.desk.book();
    assert_eq!(book.entered.len(), 2);
    assert_eq!(book.notes(), ["one", "three"]);
    assert!(book.refused.is_empty() && book.is_done(), "{:?}", book.refused);
    assert_eq!(alice.desk.book().notes(), ["two"]);
}

#[test]
fn who_may_not_write_is_told_and_goes_on_reading() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let id = alice.id();
    by_hand(&mut alice, |client, at| {
        let how = |policy: &mut agora_contract::policy::Policy| policy.writers = Writers::Admins;
        let policy = client.group(|group| changed(&crowd.g.admin, group, how)).unwrap();
        client.change_policy(&id, at, &policy).unwrap();
    });
    alice.settle();
    bob.desk.say("no");
    bob.settle();
    assert_eq!(bob.why(), "this account may not write in this channel");
    alice.desk.say("read me");
    alice.settle();
    bob.settle();
    assert_eq!(bob.desk.book().notes(), ["read me"]);
}

/// The home may hold a stop that the desk has not read yet.
#[test]
fn a_note_that_the_desk_holds_does_not_leave() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    bob.desk.say("one");
    bob.way.refuse("POST", 503, "draining");
    bob.turn();
    bob.way.heal();
    bob.restart();
    bob.desk.holds.store(true, Relaxed);
    let posts = bob.way.posts();
    for _ in 0..4 {
        // It is no failure: neither a shorter wait nor a word to the owner.
        assert_eq!(bob.settle(), Next::Wait(REREAD));
        assert!(follows(&bob));
        assert!(!bob.keeper.as_mut().unwrap().is_asked(&bob.desk).unwrap());
    }
    assert_eq!(bob.way.posts(), posts);
    // What the others write is read meanwhile.
    alice.desk.say("two");
    alice.settle();
    bob.settle();
    assert_eq!(bob.desk.book().notes(), ["two"]);
    bob.desk.holds.store(false, Relaxed);
    assert!(bob.keeper.as_mut().unwrap().is_asked(&bob.desk).unwrap());
    bob.settle();
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["one"]);
    assert!(!bob.keeper.as_mut().unwrap().is_asked(&bob.desk).unwrap());
}

/// The desk had more to say: one of them may have to come back.
#[test]
fn nothing_leaves_before_the_desk_has_judged_it_all() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    (0..70).for_each(|n| bob.desk.say(n.to_string()));
    assert_eq!(bob.turn(), Next::Again);
    assert_eq!(bob.way.posts(), 0);
    bob.settle();
    assert!(bob.desk.book().is_done());
    assert_eq!(bob.way.posts(), 70);
}

/// The relay shows this device another last line of the directory, and always the same one.
fn mislead(player: &Player) {
    let last = player.way.g.reader(player.device()).position().number;
    let twist = move |page: &mut Page| {
        for slot in &mut page.entries {
            if let Slot::Entry(entry) = slot
                && last == entry.number.into()
            {
                entry.time = 1u8.into();
            }
        }
    };
    *player.way.pages.borrow_mut() = Some((player.way.g.log.clone(), Box::new(twist)));
}
/// It hides the last line.
fn hide(player: &Player) {
    let last = player.way.g.reader(player.device()).position().number;
    let twist = move |page: &mut Page| {
        page.entries.retain(|slot| last != slot.number().into());
        page.last = page.last.min((last.get() - 1).try_into().unwrap());
    };
    *player.way.pages.borrow_mut() = Some((player.way.g.log.clone(), Box::new(twist)));
}
fn tip(player: &Player) -> Point {
    Grown::point(&player.way.g.reader(player.device()))
}
fn decide(player: &mut Player, decision: Decision) -> Result<(), agora_client::Error> {
    player.keeper.as_mut().unwrap().decide(&player.way, &player.desk, decision)
}

/// The relay showed Bob a false directory, and his owner approves the right one. What he read
/// there decided nothing: the channel goes on. What he wrote by the false one is for nobody, and
/// the others go by the right one: he has to come in again.
#[test]
fn the_owner_says_once_which_directory_is_the_right_one() {
    for wrote in [false, true] {
        let crowd = Crowd::new();
        let [a, b] = homes(&crowd);
        let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
        alice.settle();
        // Bob can be invited again.
        drop(Player::outside(&crowd.g, &b));
        bob.settle();
        revoke(&crowd.g, crowd.id(CAROL).device);
        mislead(&bob);
        let right = tip(&alice);
        if wrote {
            bob.desk.say("mine");
            bob.way.refuse("POST", 503, "draining");
        }
        bob.turn();
        let is_queued = |draft: &Draft| matches!(draft.state, State::Queued(_));
        assert_eq!(bob.desk.book().drafts.iter().any(is_queued), wrote);
        bob.way.heal();
        alice.desk.say("yours");
        alice.settle();
        bob.way.refuse("POST", 503, "draining");
        assert!(matches!(bob.settle(), Next::Wait(_)));
        let said = bob.why();
        assert!(said.starts_with("two directories of the organisation exist"), "{said}");
        let mine = Grown::point(&bob.home.follow.ledger());
        assert_ne!(mine.digest, right.digest);
        // Those that the owner compares: his, and the one that the entry of Alice cites.
        assert!([mine, right].iter().all(|one| said.contains(&one.digest.to_string())), "{said}");
        bob.way.heal();
        // Nobody shows this one, and nothing changes.
        let follow = &bob.home.follow;
        let nobody = Point { digest: mine.digest, number: common::at(1) };
        assert!(follow.change(&bob.way, nobody).is_err());
        assert_eq!(Grown::point(&follow.ledger()), mine);
        follow.change(&bob.way, right).unwrap();
        if !wrote {
            bob.desk.say("mine");
            assert_eq!(bob.settle(), Next::Wait(REREAD));
            assert!(follows(&bob) && bob.desk.book().is_done());
            assert_eq!(bob.desk.book().notes(), ["yours"]);
            alice.settle();
            assert_eq!(alice.desk.book().notes(), ["mine"]);
            continue;
        }
        let posts = bob.way.posts();
        assert_eq!(bob.settle(), Next::Stop);
        assert!(bob.desk.book().is_over());
        let said = bob.why();
        assert!(
            said.starts_with("this device went by a false directory in this channel"),
            "{said}"
        );
        // All but the note of Alice.
        let read = kinds(&alice).len() - 1;
        let place = format!("The channel is {}, and this device read it up to", b.place.log);
        assert!(said.ends_with(&format!("{place} the entry {read}")), "{said}");
        assert_eq!(bob.way.posts(), posts);
        // The next start says the same.
        bob.start();
        assert_eq!((bob.settle(), bob.why()), (Next::Stop, said));
        // The same device, in another store.
        let id = alice.id();
        by_hand(&mut alice, |client, at| client.remove(&id, at, bob.device()).unwrap());
        alice.settle();
        bob.outside_again(root());
        let_in(&mut alice, &mut bob);
        bob.settle();
        alice.settle();
        assert!(follows(&bob) && bob.desk.book().is_done());
        assert_eq!(alice.desk.book().notes(), ["mine"]);
    }
}

/// The folder of the directory is lost, then the relay shows less, or something else.
#[test]
fn a_channel_waits_for_the_lines_that_it_went_by() {
    for hides in [true, false] {
        let crowd = Crowd::new();
        let [a, b] = homes(&crowd);
        let organisation = crowd.g.organisation.0.key.fingerprint();
        let follow = Follow::open(&root(), organisation, crowd.g.log.clone()).unwrap();
        let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
        alice.settle();
        revoke(&crowd.g, crowd.id(CAROL).device);
        bob.desk.say("before");
        bob.settle();
        bob.keeper = Some(Keeper::new(&b.machine, &follow, b.place.clone()));
        if hides {
            hide(&bob)
        } else {
            mislead(&bob)
        }
        alice.desk.say("yours");
        alice.settle();
        bob.desk.say("mine");
        let posts = bob.way.posts();
        for _ in 0..4 {
            assert!(matches!(bob.settle(), Next::Wait(_)));
        }
        let words = if hides {
            "the relay shows less of the directory"
        } else {
            "two directories of the organisation exist"
        };
        let said = bob.why();
        assert!(said.starts_with(words), "{said}");
        assert!(bob.desk.book().notes().is_empty());
        assert_eq!(bob.way.posts(), posts);
        bob.way.heal();
        if !hides {
            // Its owner approves the one that the channel goes by.
            follow.change(&bob.way, tip(&alice)).unwrap();
        }
        bob.settle();
        assert!(follows(&bob) && bob.desk.book().is_done());
        assert_eq!(bob.desk.book().notes(), ["yours"]);
    }
}

/// The relay lied to Bob once, twice alike: it showed one line too many.
#[test]
fn a_directory_that_went_too_far_serves_to_read_until_its_owner_decides() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    alice.settle();
    let right = tip(&bob);
    let longer = |page: &mut Page| {
        if let Some(Slot::Entry(entry)) = page.entries.last() {
            let number = common::at(entry.number.get() + 1);
            page.entries.push(Slot::Entry(Entry { number, ..entry.clone() }));
            page.last = number.into();
        }
    };
    *bob.way.pages.borrow_mut() = Some((crowd.g.log.clone(), Box::new(longer)));
    bob.settle();
    bob.way.heal();
    let mine = Grown::point(&bob.home.follow.ledger());
    assert_eq!(mine.number.get(), right.number.get() + 1);
    alice.desk.say("yours");
    alice.settle();
    bob.desk.say("mine");
    let posts = bob.way.posts();
    for _ in 0..4 {
        assert!(matches!(bob.settle(), Next::Wait(_)));
    }
    assert_eq!(bob.desk.book().notes(), ["yours"]);
    assert_eq!(bob.way.posts(), posts);
    // The owner compares both ends with the holder of the key.
    let said = bob.why();
    for Point { number, digest } in [mine, right] {
        assert!(said.contains(&format!("line {}, {digest}", number.get())), "{said}");
    }
    bob.home.follow.change(&bob.way, right).unwrap();
    bob.settle();
    assert!(follows(&bob) && bob.desk.book().is_done());
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["mine"]);
}

/// One of those that a change lets in is revoked before their welcome leaves.
#[test]
fn a_welcome_that_may_not_leave_is_made_again_for_the_others() {
    let crowd = Crowd::new();
    let [a, _b] = homes(&crowd);
    let others = [AGENT, CAROL].map(|who| Home::new(&crowd, who, &a.place.log));
    let mut alice = inside(&crowd.g, &a);
    let [mut agent, mut carol] = others.each_ref().map(|home| Player::outside(&crowd.g, home));
    alice.settle();
    // The list may name one twice.
    let to = [agent.device(), carol.device(), carol.device()].map(Clone::clone);
    let invite = |alice: &mut Player, to: &[DeviceId]| {
        alice.keeper.as_mut().unwrap().invite(&alice.way, to).unwrap().unwrap();
    };
    invite(&mut alice, &to);
    alice.turn();
    assert_eq!(kinds(&alice).last(), Some(&Kind::Change));
    revoke(&crowd.g, agent.device());
    (0..5).for_each(|_| _ = alice.later());
    assert!(!kinds(&alice)[3..].contains(&Kind::Welcome), "{:?}", kinds(&alice));
    // The other one read nothing: it is out too, and can be invited again.
    let members = alice.desk.book().members.clone();
    assert!(to.iter().all(|device| !members.contains(device)));
    assert!(follows(&alice));
    invite(&mut alice, &to[1..]);
    alice.settle();
    carol.knock();
    agent.knock();
    assert!(carol.keeper.is_some() && agent.keeper.is_none());
}

/// Bob is no administrator: he lets devices in, and may not take them out.
#[test]
fn a_member_that_reads_nothing_is_told_to_the_owner() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let others = [AGENT, CAROL].map(|who| Home::new(&crowd, who, &a.place.log));
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let [agent, carol] = others.each_ref().map(|home| Player::outside(&crowd.g, home));
    bob.settle();
    let to = [agent.device(), carol.device()].map(Clone::clone);
    bob.keeper.as_mut().unwrap().invite(&bob.way, &to).unwrap().unwrap();
    bob.turn();
    revoke(&crowd.g, agent.device());
    (0..5).for_each(|_| _ = bob.later());
    assert!(bob.why().starts_with("a device that this one let in reads nothing"));
    assert!(warns(&bob), "the channel goes on");
    bob.desk.say("one");
    assert_eq!(bob.settle(), Next::Wait(REREAD));
    assert!(bob.desk.book().is_done());
    let id = alice.id();
    by_hand(&mut alice, |client, at| client.remove(&id, at, carol.device()).unwrap());
    alice.settle();
    bob.settle();
    assert!(follows(&bob), "{:?}", bob.standing());
}

/// Between two turns, without a word to the relay.
#[test]
fn the_desk_is_asked_again_with_time() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    let asked = |bob: &mut Player| bob.keeper.as_mut().unwrap().is_asked(&bob.desk).unwrap();
    assert!(!asked(&mut bob), "it has read nothing yet");
    bob.settle();
    assert!(!asked(&mut bob));
    bob.desk.say("one");
    bob.way.asked.borrow_mut().clear();
    assert!(asked(&mut bob) && asked(&mut bob));
    assert!(bob.way.asked.borrow().is_empty());
    bob.settle();
    assert_eq!(bob.desk.book().drafts[0].at.len(), 1);
    // While the last turn failed, the next one asks.
    bob.desk.say("two");
    bob.way.refuse("GET", 503, "draining");
    bob.settle();
    assert!(!asked(&mut bob));
}

/// The last line of the directory is hidden, that an entry of the channel cites.
#[test]
fn an_entry_ahead_of_the_directory_waits_for_it() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    alice.settle();
    bob.settle();
    revoke(&crowd.g, crowd.id(CAROL).device);
    alice.desk.say("one");
    alice.settle();
    let hide = |from: u32| {
        let asked = std::cell::Cell::new(0);
        move |page: &mut Page| {
            asked.set(asked.get() + 1);
            if asked.get() <= from && page.entries.pop().is_some() {
                page.last = (page.last.get() - 1).try_into().unwrap();
            }
        }
    };
    let directory = &crowd.g.log;
    *bob.way.pages.borrow_mut() = Some((directory.clone(), Box::new(hide(99))));
    (0..2).for_each(|_| _ = bob.settle());
    assert!(follows(&bob));
    bob.settle();
    let said = bob.why();
    assert!(said.starts_with("an entry names a line that the directory does not have"), "{said}");
    assert!(said.contains(&alice.device().as_str()[..8]), "{said}");
    // It comes while the channel is read.
    *bob.way.pages.borrow_mut() = Some((directory.clone(), Box::new(hide(2))));
    assert_eq!(bob.turn(), Next::Wait(REREAD));
    assert!(follows(&bob));
    assert_eq!(bob.desk.book().notes(), ["one"]);
}

/// Write a note that cites this directory.
fn cite(player: &mut Player, ledger: &Ledger) {
    player.settle();
    player.keeper = None;
    let (place, device) = (&player.home.place, player.device().clone());
    let mut client = Client::open(&place.root, *place.key, device, place.log.clone()).unwrap();
    client.pull(&player.way).unwrap();
    client.queue(&player.id(), now(ledger), b"to come").unwrap();
    client.flush_one(now(ledger), &player.way).unwrap().unwrap();
}

/// Alice has a line ready, that her note cites, and could post it once Bob went past.
#[test]
fn an_entry_that_cites_a_line_to_come_is_passed_once_it_cannot_come() {
    for more in [1, 2] {
        let crowd = Crowd::new();
        let g = &crowd.g;
        let [a, b] = homes(&crowd);
        let (mut alice, mut bob) = (inside(g, &a), inside(g, &b));
        alice.settle();
        bob.settle();
        cite(&mut alice, &ghost(g, more));
        (0..3).for_each(|_| _ = bob.settle());
        let said = bob.why();
        assert!(said.starts_with("an entry names a line that the directory does not"), "{said}");
        assert!(said.contains("first posts an empty line in the directory"), "{said}");
        let entry = common::at(kinds(&bob).len() as u64);
        // No line is posted for another entry.
        let wrong = Decision::Skip(common::at(entry.get() + 1));
        assert!(decide(&mut bob, wrong).is_err());
        assert_eq!(lines(g, bob.device()), 0);
        // The relay takes nothing more from this account: the entry stays, and he hears why.
        bob.way.refuse("POST", 507, "volume_exceeded");
        assert!(matches!(decide(&mut bob, Decision::Skip(entry)), Err(Error::Refused(_))));
        // The relay says that it has his line, and it is not so.
        *bob.way.rule.borrow_mut() = Some(Box::new(|method, path| {
            let is_line = method == "POST" && path.ends_with("/entries");
            is_line.then(|| (200, r#"{"number":2,"time":1}"#.to_owned()))
        }));
        assert!(decide(&mut bob, Decision::Skip(entry)).is_err());
        assert_eq!(lines(g, bob.device()), 0);
        bob.way.heal();
        // The relay takes it, and does not show it. He stops there.
        let (end, me) = (g.reader(bob.device()).position().number, bob.device().clone());
        let twist = move |page: &mut Page| {
            page.entries.retain(|slot| !matches!(slot, Slot::Entry(one) if one.device == me));
            page.last = page.last.min(end);
        };
        *bob.way.pages.borrow_mut() = Some((g.log.clone(), Box::new(twist)));
        assert!(decide(&mut bob, Decision::Skip(entry)).is_err());
        assert_eq!(lines(g, bob.device()), 1);
        bob.restart();
        bob.way.heal();
        let done = decide(&mut bob, Decision::Skip(entry));
        if more == 1 {
            // His line is where the other one was to be: which directory is right?
            let two = group::Error::Directory(Sight::Another { mine: tip(&bob).digest });
            assert!(matches!(done, Err(Error::Stopped(why)) if why == two));
            bob.settle();
            assert!(bob.why().starts_with("two directories of the organisation exist"));
            decide(&mut bob, Decision::Skip(entry)).unwrap();
        } else {
            done.unwrap();
        }
        assert_eq!(lines(g, bob.device()), 1);
        bob.settle();
        assert!(follows(&bob) && bob.desk.book().notes().is_empty());
    }
}

/// A server that lags hides the line, and Bob's owner lets the note pass.
#[test]
fn an_entry_whose_line_was_only_hidden_is_read_and_not_passed() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    alice.settle();
    bob.settle();
    revoke(&crowd.g, crowd.id(CAROL).device);
    alice.desk.say("one");
    alice.settle();
    hide(&bob);
    (0..3).for_each(|_| _ = bob.settle());
    assert!(bob.why().starts_with("an entry names a line that the directory does not have"));
    let entry = Decision::Skip(common::at(kinds(&bob).len() as u64));
    assert!(decide(&mut bob, entry).is_err());
    bob.way.heal();
    decide(&mut bob, entry).unwrap();
    bob.settle();
    assert!(follows(&bob));
    assert_eq!(bob.desk.book().notes(), ["one"]);
}

/// His owner lets a note pass by a false directory, that is as long as the right one, or longer.
#[test]
fn whoever_let_an_entry_pass_by_a_false_directory_has_to_come_back() {
    for is_longer in [false, true] {
        let crowd = Crowd::new();
        let g = &crowd.g;
        let [a, b] = homes(&crowd);
        let (mut alice, mut bob) = (inside(g, &a), inside(g, &b));
        alice.settle();
        let right = tip(&alice);
        if is_longer {
            let next = common::at(right.number.get() + 1);
            let twist = move |page: &mut Page| {
                if let Some(Slot::Entry(entry)) = page.entries.last() {
                    page.entries.push(Slot::Entry(Entry { number: next, ..entry.clone() }));
                }
                page.last = next.into();
            };
            *bob.way.pages.borrow_mut() = Some((g.log.clone(), Box::new(twist)));
            bob.settle();
            cite(&mut alice, &ghost(g, 1));
        } else {
            bob.settle();
            revoke(g, crowd.id(CAROL).device);
            mislead(&bob);
            alice.desk.say("yours");
            alice.settle();
        }
        bob.settle();
        assert!(bob.why().starts_with("two directories of the organisation exist"));
        let entry = common::at(kinds(&bob).len() as u64);
        decide(&mut bob, Decision::Skip(entry)).unwrap();
        bob.settle();
        assert!(follows(&bob), "nothing tells him yet");
        let right = tip(&alice);
        bob.way.heal();
        bob.home.follow.change(&bob.way, right).unwrap();
        assert_eq!(bob.settle(), Next::Stop);
        assert!(bob.why().starts_with("this device went by a false directory in this channel"));
    }
}

#[test]
fn a_directory_that_does_not_count_lets_nothing_leave() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let nobody = crowd.g.member.key.key.fingerprint();
    let follow = Follow::open(&root(), nobody, crowd.g.log.clone()).unwrap();
    let mut bob = inside(&crowd.g, &b);
    bob.keeper = Some(Keeper::new(&b.machine, &follow, b.place.clone()));
    bob.desk.say("one");
    (0..3).for_each(|_| _ = bob.settle());
    assert!(matches!(bob.standing(), Some(Standing::Paused(_))));
    assert_eq!(bob.way.posts(), 0);
}

/// The relay shows Bob something else in the place of a change.
#[test]
fn a_device_that_missed_a_change_tells_its_owner_and_can_go_past_an_entry() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let c = Home::new(&crowd, AGENT, &a.place.log);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let mut agent = Player::outside(&crowd.g, &c);
    bob.settle();
    *bob.way.pages.borrow_mut() = Some((
        a.place.log.clone(),
        Box::new(|page: &mut Page| {
            for slot in &mut page.entries {
                if let Slot::Entry(entry) = slot
                    && entry.kind == Kind::Change
                {
                    entry.payload = vec![1].try_into().unwrap();
                }
            }
        }),
    ));
    let_in(&mut alice, &mut agent);
    alice.desk.say("one");
    alice.settle();
    bob.settle();
    assert!(follows(&bob), "one member may lie: {:?}", bob.standing());
    agent.desk.say("two");
    agent.settle();
    bob.settle();
    assert!(bob.why().starts_with("several members write after a change"));
    assert!(warns(&bob));
    // A start does not forget it.
    bob.restart();
    bob.settle();
    assert!(warns(&bob) && bob.why().starts_with("several members write after a change"));

    // This one was made for a group that Alice does not have.
    alice.settle();
    let entry = kinds(&alice).len() as u64 + 1;
    let log = a.place.log.clone();
    let mine = alice.id();
    *alice.way.pages.borrow_mut() = Some((
        log,
        Box::new(move |page: &mut Page| {
            if let Some(Slot::Entry(last)) = page.entries.last_mut() {
                last.device = mine.device.clone();
                last.kind = Kind::Note;
            }
        }),
    ));
    agent.desk.say("three");
    agent.settle();
    alice.settle();
    let said = alice.why();
    assert!(said.contains(&format!("(entry {entry}, a note of the device ")), "{said}");
    let keeper = alice.keeper.as_mut().unwrap();
    let wrong = Decision::Skip(common::at(entry + 1));
    assert!(keeper.decide(&alice.way, &alice.desk, wrong).is_err());
    keeper.decide(&alice.way, &alice.desk, Decision::Skip(common::at(entry))).unwrap();
    assert_eq!(alice.desk.book().heard.last().unwrap(), &(entry, Heard::Nothing));
    alice.way.heal();
    alice.settle();
    assert!(follows(&alice));
}

#[test]
fn a_store_that_does_not_open_is_told() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    let mut place = b.place.clone();
    *place.key = [7; 32];
    bob.keeper = Some(Keeper::new(&b.machine, &b.follow, place));
    assert_eq!(bob.settle(), Next::Stop);
    assert_eq!(bob.why(), "the store of this channel does not open with the key of this device");
    // What the desk does not store is asked again, and nothing is lost.
    bob.start();
    bob.desk.say("one");
    *bob.desk.dies.lock().unwrap() = Some(Death { calls: 9, done: false });
    for _ in 0..12 {
        bob.settle();
        bob.desk.dead.store(false, Relaxed);
    }
    assert!(bob.desk.book().is_done() && follows(&bob));
}

/// A note that is encrypted again leaves a gap, and beyond 1,000 the others read nothing more.
#[test]
fn a_refusal_that_lasts_encrypts_a_text_once() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    bob.settle();
    // It says so of each note, and its list says that the log is open.
    refuses(&bob, 409, "log_closed");
    bob.desk.say("one");
    assert!(again(&mut bob, 40) < 10);
    assert_eq!(bob.why(), "turn after turn, nothing goes on here");
    let queued = bob.desk.book().trace.iter().filter(|one| *one == "queued").count();
    assert_eq!(queued, 1);
    bob.way.heal();
    bob.settle();
    assert!(follows(&bob) && bob.desk.book().is_done());
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["one"]);
}

#[test]
fn a_relay_that_never_says_the_same_twice_is_left_alone_and_told() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    bob.settle();
    alice.desk.say("one");
    alice.settle();
    let odd = Cell::new(false);
    let twist = move |page: &mut Page| {
        if let Some(Slot::Entry(last)) = page.entries.last_mut()
            && odd.replace(!odd.get())
        {
            last.time = 1u8.into();
        }
    };
    *bob.way.pages.borrow_mut() = Some((a.place.log.clone(), Box::new(twist)));
    assert!(again(&mut bob, 20) < 10);
    assert_eq!(bob.why(), "turn after turn, nothing goes on here");
    bob.way.heal();
    bob.settle();
    assert!(follows(&bob));
    assert_eq!(bob.desk.book().notes(), ["one"]);
}

#[test]
fn the_owner_hears_when_too_many_texts_were_refused() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let id = bob.id();
    let give_up = |client: &mut Client, at: Snapshot<'_>| {
        for _ in 0..500 {
            let note = client.queue(&id, at, b"too large").unwrap();
            client.abandon(&note, agora_client::Dropped::Refused).unwrap();
            client.know_dropped(&note).unwrap();
        }
    };
    by_hand(&mut bob, give_up);
    bob.desk.say("one");
    bob.settle();
    assert!(bob.why().starts_with("the relay refused too many texts in a row"));
    // Anyone who changes the group starts a new count.
    let_in(&mut alice, &mut Player::outside(&crowd.g, &Home::new(&crowd, AGENT, &a.place.log)));
    bob.settle();
    assert!(follows(&bob) && bob.desk.book().is_done());
    alice.settle();
    assert_eq!(alice.desk.book().notes(), ["one"]);
}

/// It says no to each note, and never takes one back.
#[test]
fn a_desk_that_sulks_is_left_alone() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    bob.settle();
    bob.desk.sulks.store(true, Relaxed);
    bob.desk.say("one");
    assert!(again(&mut bob, 20) < 10);
    assert_eq!(bob.why(), "turn after turn, nothing goes on here");
    assert_eq!(bob.way.posts(), 0);
    bob.desk.sulks.store(false, Relaxed);
    bob.settle();
    assert!(follows(&bob) && bob.desk.book().is_done());
}

/// The owner stops the agent while the relay answers for the first note.
#[test]
fn a_stop_holds_the_notes_that_have_not_left() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let desk = TestDesk::default();
    let posts = Cell::new(0);
    let way = Way::new(&crowd.g, &b.machine.id, &b.place.log);
    let mut bob = Keeper::new(&b.machine, &b.follow, b.place.clone());
    let mut settle = || while bob.turn(&way, &desk, Instant::now()) == Next::Again {};
    settle();
    desk.say_all(&["one", "two", "three"]);
    *way.rule.borrow_mut() = Some(Box::new(|method, path| {
        if method == "POST" && path.ends_with("/entries") {
            posts.set(posts.get() + 1);
            desk.holds.store(true, Relaxed);
        }
        None
    }));
    settle();
    assert_eq!(posts.get(), 1);
    desk.holds.store(false, Relaxed);
    way.heal();
    settle();
    assert!(desk.book().is_done());
}

/// The keepers of a process share the directory. Another one reads that Bob is revoked, or the
/// relay says that there is one more line.
#[test]
fn a_revocation_read_meanwhile_holds_what_is_not_sent() {
    let second = "the second note leaves";
    for (when, is_read) in [("the log is read", true), (second, true), (second, false)] {
        let crowd = Crowd::new();
        let [a, b] = homes(&crowd);
        let desk = TestDesk::default();
        let other = Way::new(&crowd.g, &a.machine.id, &a.place.log);
        let entries = format!("/v0/logs/{}/entries", a.place.log);
        let (told, posts, late) = (Cell::new(false), Cell::new(0), Cell::new(0));
        let way = Way::new(&crowd.g, &a.machine.id, &a.place.log);
        let mut alice = Keeper::new(&a.machine, &a.follow, a.place.clone());
        while alice.turn(&way, &desk, Instant::now()) == Next::Again {}
        desk.say_all(&["1", "2", "3", "4"]);
        // Right before the relay is asked for what comes first in an exchange.
        *way.rule.borrow_mut() = Some(Box::new(|method, path| {
            let writes = method == "POST" && path == entries;
            let now = if when == "the log is read" {
                path.starts_with(&entries) && !writes
            } else {
                path == "/v0/relay" && posts.get() == 1
            };
            if now && !told.replace(true) {
                revoke(&crowd.g, &b.machine.id);
                if is_read {
                    a.follow.read(&other).unwrap();
                } else {
                    let last = a.follow.ledger().position().number.get() + 1;
                    a.follow.told().hear(last.try_into().unwrap());
                }
            }
            if writes {
                posts.set(posts.get() + 1);
                late.set(late.get() + u32::from(told.get()));
            }
            None
        }));
        assert_eq!(alice.turn(&way, &desk, Instant::now()), Next::Again);
        assert!(told.get());
        assert_eq!(late.get(), 0, "when {when}");
        way.heal();
        for minute in 1..5 {
            let now = Instant::now() + Duration::from_secs(60 * minute);
            while alice.turn(&way, &desk, now) == Next::Again {}
        }
        assert!(desk.book().is_done() && !desk.book().members.contains(&b.machine.id));
    }
}

/// Its relay hides the line, and the owner has to know what they go past.
#[test]
fn the_words_say_what_an_entry_is_before_it_is_passed() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let c = Home::new(&crowd, LAPTOP, &a.place.log);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let mut laptop = Player::outside(&crowd.g, &c);
    let_in(&mut alice, &mut laptop);
    laptop.settle();
    alice.settle();
    bob.settle();
    revoke(&crowd.g, bob.device());
    hide(&alice);
    laptop.settle();
    while kinds(&alice).last() != Some(&Kind::Revocation) {
        laptop.now += Duration::from_secs(1);
        laptop.turn();
    }
    let entry = kinds(&alice).len();
    (0..3).for_each(|_| _ = alice.settle());
    let said = alice.why();
    assert!(said.contains(&format!("(entry {entry}, a revocation of the device ")), "{said}");
    assert!(said.contains("may read what this one writes"), "{said}");
    // Once the line is there, the entry is judged and not passed.
    alice.way.heal();
    decide(&mut alice, Decision::Skip(common::at(entry as u64))).unwrap();
    let control = Heard::Control(laptop.device().clone(), Kind::Revocation);
    assert_eq!(alice.desk.book().heard.last().unwrap().1, control);
}

/// The entry that stopped Bob is another one when his owner decides.
#[test]
fn a_skip_that_fails_leaves_the_desk_as_it_was() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let log = a.place.log.clone();
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    bob.settle();
    alice.desk.say("one");
    alice.settle();
    let (entry, mine) = (kinds(&alice).len() as u64, bob.device().clone());
    let twist = move |page: &mut Page| {
        if let Some(Slot::Entry(last)) = page.entries.last_mut() {
            last.device = mine.clone();
        }
    };
    *bob.way.pages.borrow_mut() = Some((log.clone(), Box::new(twist)));
    bob.settle();
    assert!(matches!(bob.standing(), Some(Standing::Paused(_))));
    // Then the true one, whose second look is lost on the way.
    *bob.way.pages.borrow_mut() = None;
    let (looks, entries) = (Cell::new(0), format!("/v0/logs/{log}/entries?after="));
    *bob.way.rule.borrow_mut() = Some(Box::new(move |method, path| {
        if method == "GET" && path.starts_with(&entries) {
            looks.set(looks.get() + 1);
            return (looks.get() == 2).then(|| (502, String::new()));
        }
        None
    }));
    bob.turn();
    assert!(decide(&mut bob, Decision::Skip(common::at(entry))).is_err());
    bob.way.heal();
    bob.settle();
    assert_eq!(bob.desk.book().notes(), ["one"]);
}

/// A server that lost its last entry: what comes next takes its number.
#[test]
fn a_relay_that_went_back_is_told() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    alice.desk.say_all(&["one", "two"]);
    alice.settle();
    bob.settle();
    let kept = kinds(&alice).len() as u64 - 1;
    let twist = move |page: &mut Page| {
        page.entries.retain(|slot| slot.number().get() <= kept);
        page.last = kept.try_into().unwrap();
    };
    *bob.way.pages.borrow_mut() = Some((a.place.log.clone(), Box::new(twist)));
    bob.desk.say("mine");
    let posts = bob.way.posts();
    (0..3).for_each(|_| _ = bob.settle());
    assert_eq!(bob.why(), BEHIND);
    assert_eq!(bob.way.posts(), posts);
}

/// The relay refuses the change that takes Bob out, and says that the log is open.
#[test]
fn a_removal_that_never_gets_through_is_told() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    alice.settle();
    bob.settle();
    revoke(&crowd.g, bob.device());
    alice.desk.say("one");
    while kinds(&alice).last() != Some(&Kind::Revocation) {
        alice.later();
    }
    refuses(&alice, 409, "log_closed");
    (0..30).for_each(|_| _ = alice.later());
    let said = alice.why();
    assert!(said.contains("A revoked device is still in this channel"), "{said}");
    alice.way.heal();
    (0..3).for_each(|_| _ = alice.later());
    assert!(follows(&alice) && alice.desk.book().is_done());
}

/// What the disk knows is said first, whatever the relay answers.
#[test]
fn what_is_over_is_still_over_after_a_start() {
    for ends in ["removed", "revoked"] {
        let crowd = Crowd::new();
        let [a, b] = homes(&crowd);
        let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
        alice.settle();
        bob.settle();
        bob.desk.say("mine");
        bob.way.refuse("POST", 503, "draining");
        bob.turn();
        bob.way.heal();
        if ends == "removed" {
            let id = alice.id();
            by_hand(&mut alice, |client, at| client.remove(&id, at, &b.machine.id).unwrap());
            alice.settle();
        } else {
            revoke(&crowd.g, bob.device());
        }
        assert_eq!(bob.settle(), Next::Stop);
        let said = bob.why();
        // Nobody knows what left before a revocation.
        let is_queued = matches!(bob.desk.book().drafts[0].state, State::Queued(_));
        assert_eq!(is_queued, ends == "revoked");
        bob.start();
        bob.way.refuse("", 401, "token_refused");
        assert_eq!(bob.settle(), Next::Stop, "{ends}");
        assert_eq!(bob.why(), said);
        assert!(bob.desk.book().refused.is_empty());
    }
}

/// It was closed while this device was off, and the network comes later.
#[test]
fn a_closure_is_found_out_after_a_start_without_network() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    bob.settle();
    bob.restart();
    close(&crowd.g, &b.place.log);
    bob.way.refuse("", 503, "draining");
    (0..3).for_each(|_| _ = bob.settle());
    bob.way.heal();
    bob.settle();
    assert_eq!(bob.why(), "the relay says that this channel is closed: nothing leaves");
}

/// Two false answers at the start, then the truth.
#[test]
fn a_channel_that_the_relay_opens_again_goes_on() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let log = &a.place.log;
    let list =
        format!(r#"{{"logs":[{{"log":"{log}","audience":"members","last":1,"closed":true}}]}}"#);
    *bob.way.rule.borrow_mut() =
        Some(Box::new(move |_, path| (path == "/v0/logs").then(|| (200, list.clone()))));
    bob.desk.say("mine");
    bob.settle();
    assert!(matches!(bob.standing(), Some(Standing::Paused(_))));
    bob.way.heal();
    alice.desk.say("yours");
    alice.settle();
    bob.now += REREAD * 2;
    assert_eq!(bob.settle(), Next::Wait(REREAD));
    assert!(follows(&bob) && bob.desk.book().is_done());
    assert_eq!(bob.desk.book().notes(), ["yours"]);
}

/// Only the author of the change can make the welcome, and the desk may wait for long.
#[test]
fn a_welcome_does_not_wait_for_the_desk() {
    let crowd = Crowd::new();
    let [a, _b] = homes(&crowd);
    let c = Home::new(&crowd, AGENT, &a.place.log);
    let mut alice = inside(&crowd.g, &a);
    let mut agent = Player::outside(&crowd.g, &c);
    alice.settle();
    alice.desk.say("held");
    alice.way.refuse("POST", 503, "draining");
    alice.turn();
    alice.way.heal();
    alice.desk.holds.store(true, Relaxed);
    let_in(&mut alice, &mut agent);
    // Nor does a change.
    let id = alice.id();
    by_hand(&mut alice, |client, at| client.remove(&id, at, agent.device()).unwrap());
    alice.settle();
    assert_eq!(kinds(&alice).last(), Some(&Kind::Change));
    assert!(!alice.desk.book().is_done());
}

/// Bob may let others in, and may not write any more.
#[test]
fn a_welcome_does_not_wait_behind_a_text_that_may_not_be_written() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let c = Home::new(&crowd, AGENT, &a.place.log);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    let mut agent = Player::outside(&crowd.g, &c);
    let id = alice.id();
    by_hand(&mut alice, |client, at| {
        let how = |policy: &mut agora_contract::policy::Policy| policy.writers = Writers::Admins;
        let policy = client.group(|group| changed(&crowd.g.admin, group, how)).unwrap();
        client.change_policy(&id, at, &policy).unwrap();
    });
    alice.settle();
    bob.settle();
    bob.desk.say("no");
    let_in(&mut bob, &mut agent);
}

/// Alice stops between her change and its welcome. Her laptop mends it, then she comes back.
#[test]
fn who_came_in_by_another_change_since_stays() {
    let crowd = Crowd::new();
    let [a, _b] = homes(&crowd);
    let others = [LAPTOP, AGENT, CAROL].map(|who| Home::new(&crowd, who, &a.place.log));
    let mut alice = inside(&crowd.g, &a);
    let [mut laptop, agent, mut carol] =
        others.each_ref().map(|home| Player::outside(&crowd.g, home));
    let_in(&mut alice, &mut laptop);
    laptop.settle();
    let to = [agent.device(), carol.device()].map(Clone::clone);
    alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
    alice.turn();
    assert_eq!(kinds(&alice).last(), Some(&Kind::Change));
    let id = laptop.id();
    for target in &to {
        by_hand(&mut laptop, |client, at| client.remove(&id, at, target).unwrap());
        laptop.settle();
    }
    let_in(&mut laptop, &mut carol);
    (0..5).for_each(|_| _ = alice.later());
    carol.settle();
    assert!(follows(&carol) && follows(&alice));
    assert!(alice.desk.book().members.contains(carol.device()));
}

/// One server answers wrong, once, right after the network came back.
#[test]
fn the_first_answer_after_an_outage_is_asked_again() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    bob.settle();
    alice.desk.say("one");
    alice.settle();
    bob.way.dead.set(true);
    (0..12).for_each(|_| _ = bob.turn());
    bob.way.dead.set(false);
    let once = Cell::new(false);
    let twist = move |page: &mut Page| {
        if !page.entries.is_empty() && !once.replace(true) {
            page.entries[0] = Slot::Emptied(page.entries[0].number());
        }
    };
    *bob.way.pages.borrow_mut() = Some((a.place.log.clone(), Box::new(twist)));
    let Next::Wait(wait) = bob.settle() else { panic!("no wait") };
    assert!(wait <= Duration::from_secs(1), "{wait:?}");
    assert_eq!(bob.standing(), Some(Standing::Away));
    bob.settle();
    assert_eq!(bob.desk.book().notes(), ["one"]);
}

#[test]
fn a_device_that_is_removed_gives_its_notes_back_first() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let (mut alice, mut bob) = (inside(&crowd.g, &a), inside(&crowd.g, &b));
    alice.settle();
    bob.settle();
    bob.desk.say("one");
    bob.way.refuse("POST", 503, "draining");
    bob.turn();
    bob.way.heal();
    let id = alice.id();
    by_hand(&mut alice, |client, at| client.remove(&id, at, &b.machine.id).unwrap());
    alice.settle();
    assert_eq!(bob.settle(), Next::Stop);
    assert_eq!(bob.desk.book().drafts[0].state, State::Ready);
    assert_eq!(bob.desk.book().dropped, [Dropped::Behind]);
}

/// Nothing changes from one turn to the next, and the owner hears it once.
#[test]
fn the_same_trouble_is_told_once() {
    let crowd = Crowd::new();
    let [_a, b] = homes(&crowd);
    let mut bob = inside(&crowd.g, &b);
    bob.settle();
    bob.way.refuse("POST", 507, "volume_exceeded");
    bob.desk.say("one");
    let before = bob.desk.book().stands.len();
    (0..5).for_each(|_| _ = bob.settle());
    assert_eq!(bob.desk.book().stands.len(), before + 1);
}

/// It lets a text leave once the home was read, and nothing after a stop that the home holds.
struct Careful {
    home: LogId,
    is_read: AtomicBool,
    stopped: AtomicBool,
}
impl Desk for Careful {
    fn entered(&self, _: Room<'_>, _: &DeviceId, _: Position) -> io::Result<()> {
        Ok(())
    }
    fn came(&self, room: Room<'_>, came: Came<'_>) -> io::Result<()> {
        let is_stop = matches!(came.what, What::Note { bytes, .. } if bytes == b"stop");
        self.stopped.fetch_or(is_stop && *room.log == self.home, Relaxed);
        Ok(())
    }
    fn next(&self, room: Room<'_>, _: &[RequestId]) -> io::Result<Order> {
        self.is_read.fetch_or(*room.log == self.home, Relaxed);
        Ok(Order::Nothing)
    }
    fn has_work(&self, _: &LogId) -> io::Result<bool> {
        Ok(true)
    }
    fn may_leave(&self, _: &LogId, _: &RequestId) -> io::Result<bool> {
        Ok(true)
    }
    fn queued(&self, _: &LogId, _: &RequestId) -> io::Result<()> {
        Ok(())
    }
    fn dropped(&self, _: &LogId, _: &RequestId, _: Dropped) -> io::Result<()> {
        Ok(())
    }
    fn stands(&self, _: &LogId, _: Standing) -> io::Result<()> {
        Ok(())
    }
}
/// A machine wakes, and the minute of the home ends before the news come.
#[test]
fn the_desk_is_asked_what_to_do_only_once_the_log_is_read() {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let home = b.place.log.clone();
    let desk = Careful { home, is_read: false.into(), stopped: false.into() };
    let way = Way::new(&crowd.g, &b.machine.id, &b.place.log);
    let mut bob = Keeper::new(&b.machine, &b.follow, b.place.clone());
    while bob.turn(&way, &desk, Instant::now()) == Next::Again {}
    let mut owner = inside(&crowd.g, &a);
    owner.desk.say("stop");
    owner.settle();
    desk.is_read.store(false, Relaxed);
    assert!(bob.is_asked(&desk).unwrap());
    assert!(!desk.is_read.load(Relaxed), "it would let a text leave");
    while bob.turn(&way, &desk, Instant::now()) == Next::Again {}
    assert!(desk.is_read.load(Relaxed) && desk.stopped.load(Relaxed));
}

struct Story<'a> {
    crowd: &'a Crowd,
    players: Vec<Player<'a>>,
    dice: Dice,
    told: Lie,
    /// Who is lied to, and at which step.
    victim: usize,
    revoked: Vec<usize>,
    /// How many texts each one had written when a device was revoked.
    since: Vec<Vec<usize>>,
    invited: Vec<usize>,
    trace: Vec<String>,
    /// Whose notes may come late: the relay refused some that it had.
    late: [bool; 4],
}
const STEPS: u64 = 40;
impl Story<'_> {
    fn act(&mut self, step: u64) {
        let any = self.dice.roll(4) as usize;
        if self.players[any].over {
            return;
        }
        let what = self.dice.roll(26);
        self.trace.push(format!("{step}: {any} does {what}"));
        let dice = &mut self.dice;
        let player = &mut self.players[any];
        match what {
            0..=2 if player.keeper.is_some() => player.desk.say(format!("{any} at {step}")),
            3 => player.desk.cancel(),
            4 => player.way.lose.set(true),
            5 => player.way.lags.set(true),
            6 | 7 => *player.desk.dies.lock().unwrap() = Some(bench::death(dice, 6)),
            8 => player.way.dies.set(Some(bench::death(dice, 12))),
            9 if dice.roll(3) == 0 => player.restart(),
            10 => {
                let who =
                    [&[AGENT_AT][..], &[CAROL_AT], &[AGENT_AT, CAROL_AT]][dice.roll(3) as usize];
                let to: Vec<_> =
                    who.iter().map(|who| self.players[*who].device().clone()).collect();
                let alice = &mut self.players[0];
                if let Some(keeper) = &mut alice.keeper
                    && keeper.invite(&alice.way, &to).is_ok_and(|sent| sent.is_some())
                {
                    self.invited.extend(who);
                }
            }
            11 if step > 12 && self.revoked.len() < 2 && dice.roll(2) == 0 => {
                let who = 1 + dice.roll(2) as usize;
                if !self.revoked.contains(&who) {
                    revoke(&self.crowd.g, self.players[who].device());
                    self.trace.push(format!("{who} is revoked"));
                    self.revoked.push(who);
                    let written = self.players.iter().map(|p| p.desk.book().drafts.len());
                    self.since.push(written.collect());
                }
            }
            16 | 17 => player.desk.holds.store(true, Relaxed),
            18 | 19 => player.desk.holds.store(false, Relaxed),
            20 => {
                if let Some(keeper) = &mut player.keeper {
                    _ = keeper.is_asked(&player.desk);
                }
            }
            21 => {
                // A refusal that lasts for some turns.
                let all = [Lie::Closed, Lie::TooLarge, Lie::TakenClosed, Lie::TakenTooLarge];
                let lie = all[dice.roll(4) as usize];
                player.way.lie.set(Some((lie, 1 + dice.roll(6) as u8)));
                self.late[any] = true;
            }
            22 => {
                player.way.refuse("", 503, "draining");
                (0..dice.roll(6)).for_each(|_| _ = player.turn());
                *player.way.rule.borrow_mut() = None;
            }
            23 => {
                if let Some(keeper) = &mut player.keeper {
                    _ = keeper.decide(&player.way, &player.desk, Decision::Forget);
                    self.late[any] = true;
                }
            }
            // One of two servers is late by one entry, for each second page.
            24 => {
                let odd = Cell::new(false);
                let lags = move |page: &mut Page| {
                    if odd.replace(!odd.get()) && page.entries.pop().is_some() {
                        page.last = (page.last.get() - 1).try_into().unwrap();
                    }
                };
                *player.way.pages.borrow_mut() =
                    Some((player.home.place.log.clone(), Box::new(lags)));
                (0..1 + dice.roll(4)).for_each(|_| _ = player.turn());
                *player.way.pages.borrow_mut() = None;
            }
            // Another keeper of the same process reads the directory first.
            25 => _ = player.home.follow.read(&player.way),
            _ => (),
        }
        let player = &mut self.players[any];
        if player.is_dead() {
            player.restart();
        }
        player.now += Duration::from_millis(self.dice.roll(6000));
        for _ in 0..=self.dice.roll(2) {
            let next = player.turn();
            self.trace.push(format!("{step}: {any} turns, {next:?}"));
            if player.is_dead() {
                player.restart();
            }
        }
    }
    /// All is honest from here on, and the owners decide what they are asked.
    fn finish(&mut self) {
        for player in &mut self.players {
            player.way.heal();
            player.desk.holds.store(false, Relaxed);
            *player.desk.dies.lock().unwrap() = None;
            player.restart();
        }
        for (who, player) in self.players.iter().enumerate() {
            if player.keeper.is_some() {
                player.desk.say(format!("{who}, the last"));
            }
        }
        let mut quiet = 0;
        for _ in 0..40 {
            let revoked = &self.revoked;
            let wanted = self.invited.iter().filter(|who| !revoked.contains(who));
            let wanted: Vec<_> = wanted.map(|who| self.players[*who].device().clone()).collect();
            // Whoever invites goes through the list until nobody is missing.
            let alice = &mut self.players[0];
            let asked = alice.keeper.as_mut().unwrap().invite(&alice.way, &wanted);
            let mut still = matches!(asked, Ok(None));
            self.trace.push(format!("0 invites {wanted:?}: {asked:?}"));
            for (who, player) in self.players.iter_mut().enumerate() {
                let before = player.desk.book().trace.len();
                let next = player.later();
                self.trace.push(format!("{who} rests, {next:?}, {:?}", player.standing()));
                if matches!(player.standing(), Some(Standing::Paused(why)) if why.en.starts_with(BEHIND))
                {
                    let keeper = player.keeper.as_mut().unwrap();
                    keeper.decide(&player.way, &player.desk, Decision::Forget).unwrap();
                }
                // A member that has someone to take out waits for less.
                let done = next == Next::Wait(REREAD) && follows(player);
                let rests = player.keeper.is_none() || done;
                still &= rests && player.desk.book().trace.len() <= before + 1;
            }
            quiet = if still { quiet + 1 } else { 0 };
            if quiet == 2 {
                return;
            }
        }
        panic!("it never ends well");
    }
    fn check(&self) {
        let room = self.players[0].desk.book().members.clone();
        let refused = matches!(self.told, Lie::Acknowledged | Lie::TooLarge | Lie::Closed);
        for (who, player) in self.players.iter().enumerate() {
            let first = self.players[0].desk.book().digests.clone();
            let book = player.desk.book();
            let member = room.contains(player.device());
            assert!(!member || !self.revoked.contains(&who), "{who} is still there");
            assert_eq!(member, player.keeper.is_some(), "{who}");
            assert!(book.refused.is_empty(), "{who} speaks of a channel that is over");
            if player.keeper.is_some() {
                assert!(book.is_done(), "{who} still has something to say");
                assert_eq!(book.members, room);
            }
            let mut last = 0;
            for draft in &book.drafts {
                assert!(draft.at.len() <= 1, "{} is there twice", draft.text);
                assert!(draft.cancelled || draft.state != State::Cancelled);
                if let Some(at) = draft.at.first() {
                    let late = refused && self.victim == who || self.late[who];
                    assert!(late || *at > last, "{} is out of order", draft.text);
                    last = *at;
                }
            }
            if who == AGENT_AT || who == CAROL_AT {
                let by = self.players[0].device();
                assert!(book.entered.iter().all(|one| one == by));
                assert!(book.heard.is_empty() || !book.entered.is_empty());
            }
            for (n, digest) in &book.digests {
                assert!(first.get(n).is_none_or(|first| first == digest), "at {n}");
            }
            drop(book);
            self.check_reader(who);
        }
    }
    /// What others wrote between its first entry and its last: all of it, once, in order.
    fn check_reader(&self, who: usize) {
        let book = self.players[who].desk.book();
        let (Some((from, _)), Some((to, _))) = (book.heard.first(), book.heard.last()) else {
            return;
        };
        let (from, to) = (*from, *to);
        for (other, author) in self.players.iter().enumerate().filter(|(other, _)| *other != who) {
            let of = |(n, heard): &(u64, Heard)| match heard {
                Heard::Note(device, text) if device == author.device() => Some((*n, text.clone())),
                _ => None,
            };
            let read: Vec<_> = book.heard.iter().filter_map(of).collect();
            if author.keeper.is_some() {
                let theirs = author.desk.book();
                let all = theirs.drafts.iter().flat_map(|d| d.at.iter().map(|n| (*n, &d.text)));
                let mut sent: Vec<_> = all.map(|(n, text)| (n, text.clone())).collect();
                sent.sort();
                sent.retain(|(n, _)| (from..=to).contains(n));
                assert_eq!(read, sent, "what {who} reads of {other}");
            }
            for (revoked, written) in self.revoked.iter().zip(&self.since) {
                if *revoked == who {
                    let secret = author.desk.book().drafts[written[other]..].to_vec();
                    let knows = |d: &bench::Draft| read.iter().any(|(_, text)| *text == d.text);
                    assert!(!secret.iter().any(knows), "{who} reads what came after it");
                }
            }
        }
    }
}
const AGENT_AT: usize = 2;
const CAROL_AT: usize = 3;

fn history(seed: u64) {
    let crowd = Crowd::new();
    let [a, b] = homes(&crowd);
    let log = a.place.log.clone();
    let homes = [a, b, Home::new(&crowd, AGENT, &log), Home::new(&crowd, CAROL, &log)];
    let g = &crowd.g;
    let players = homes.iter().enumerate();
    let players =
        players.map(|(i, home)| if i < 2 { inside(g, home) } else { Player::outside(g, home) });
    let mut dice = Dice::new(seed);
    let told = LIES[seed as usize % LIES.len()];
    // Every fourth history has an honest relay.
    let honest = dice.roll(4) == 0;
    let (when, victim) = (8 + dice.roll(STEPS - 8), dice.roll(2) as usize);
    let again = matches!(told, Lie::TooLarge | Lie::Closed | Lie::TakenTooLarge | Lie::TakenClosed);
    let times = if again { 1 + dice.roll(2) as u8 } else { 1 };
    let mut story = Story {
        crowd: &crowd,
        players: players.collect(),
        dice,
        told,
        victim,
        revoked: vec![],
        since: vec![],
        invited: vec![],
        trace: vec![format!("seed {seed}, {told:?} to {victim} at {when}, honest {honest}")],
        late: [false; 4],
    };
    let all = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for step in 0..STEPS {
            if step == when && !honest {
                story.players[victim].way.lie.set(Some((told, times)));
            }
            story.act(step);
        }
        story.finish();
        story.check();
    }));
    if let Err(why) = all {
        println!("{}", story.trace.join("\n"));
        for (who, player) in story.players.iter().enumerate() {
            println!("--- {who}\n{}", player.trace());
        }
        std::panic::resume_unwind(why);
    }
}

/// `AGORA_SEED` and `AGORA_HISTORIES` draw others.
#[test]
fn nothing_is_lost_doubled_or_out_of_order() {
    pair::histories(4, history);
}
