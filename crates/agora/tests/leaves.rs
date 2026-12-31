//! What leaves in a channel, what comes back, and what never leaves.

#[path = "world/homes.rs"]
mod homes;
mod world;

use agora::{
    book::{IN_HAND, LOST, RETURNS, Stands},
    room::{Dropped, Order, Standing},
};
use agora_contract::{
    harness::{Event, Held, Outcome, Unsent},
    ids::{EntryNumber, MessageId, RequestId, Session},
    message::{Content, Introduction, Message, Receipt, Scope, State},
    policy::{Class, Writers},
    relay::Position,
};
use serde_json::{Value, json};
use std::sync::atomic::Ordering::Relaxed;
use world::*;

fn free() -> Value {
    json!({"preset": "autonomous", "limits": {"default": {"ask": []}}})
}
fn careful() -> Value {
    json!({})
}
fn asks_about_an_audience() -> Value {
    json!({"preset": "autonomous", "limits": {"default": {"ask": ["wider_audience"]}}})
}
fn so_many_an_hour(most: u32) -> Value {
    json!({"preset": "autonomous", "limits": {"default": {"ask": [], "per_hour": most}}})
}
fn is_sent(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Sent { .. })
}
fn is_held(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Held { .. })
}
fn is_queued(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Queued { .. })
}
fn refused(outcome: &Outcome) -> Option<Unsent> {
    if let Outcome::Refused { why, .. } = outcome { Some(*why) } else { None }
}
fn to_one(text: &str) -> Value {
    json!({"channel": "room", "text": text, "to": [owner(OTHER).person().to_string()]})
}
fn to_session(c: usize, session: &Session) -> Value {
    let to = format!("{}:{session}", me().agent);
    json!({"channel": NAMES[c], "kind": "action", "text": "do this first", "to": [to]})
}
fn approves(world: &mut World, i: usize, scope: Scope) {
    let draft = world.drafts()[i].2.clone();
    world.approve(&draft, scope, OWNER);
}
fn declines(world: &mut World, i: usize) {
    let draft = world.drafts()[i].1.id.clone();
    world.decline(&draft);
}
/// Which of the drafts before it each one takes the place of.
fn replaces(world: &World) -> Vec<Option<usize>> {
    let drafts = world.drafts();
    let place = |id: &MessageId| drafts.iter().position(|(_, one, _)| one.id == *id).unwrap();
    let each = drafts.iter().map(|(_, one, _)| match &one.content {
        Content::Draft(body) => body.replaces.as_ref().map(place),
        other => panic!("{other:?}"),
    });
    each.collect()
}
fn halts(world: &mut World) {
    world.act(|book, given| book.halt(given));
}
fn says_role(world: &mut World, a: &Session, role: &str) {
    let join = serde_json::from_value(json!({"session": a.as_str(), "role": role})).unwrap();
    world.act(|book, given| book.join(&at_work(a), join, given)).unwrap();
}
fn lets_go(world: &mut World, c: usize, request: &RequestId, why: Dropped) {
    let log = world.logs[c].id.clone();
    world.keepers[c].outbox.retain(|out| out.0 != *request);
    world.act(|book, given| book.dropped(&log, request, why, given)).unwrap();
}
/// Everything of this agent in the log, introductions included.
fn all_mine(world: &World, c: usize) -> Vec<Message> {
    let all = world.logs[c].messages().into_iter();
    all.filter(|(_, author, _)| *author == ME).map(|(.., message)| message).collect()
}
fn followed(world: &World, name: &str) -> agora::book::Followed {
    world.book.followed().into_iter().find(|one| one.label.as_str() == name).unwrap()
}

// The home.

#[test]
fn an_answer_to_the_owner_arrives_in_the_home_at_once() {
    let always = json!({"limits": {"default": {"send": "ask"}}});
    for config in [free(), careful(), always] {
        let mut world = World::running(config);
        let a = world.join("a", "/work/a");
        let at = world.says(HOME, OWNER, Content::Question, "how far are you?", vec![]).0;
        world.settle();
        let key = format!("almost done, with ghp_{}", "a1B2c3".repeat(6));
        let answer = json!({"channel": "home", "text": key, "answers": format!("home#{at}")});
        let n = world.sends(&a, answer).unwrap();
        world.settle();
        assert!(is_sent(&world.outcome(&a, n)));
        assert_eq!((world.texts(HOME), world.drafts().len()), (vec![key], 0));
        let first = &all_mine(&world, HOME)[0];
        assert!(matches!(&first.content, Content::Introduction(who) if who.role.is_some()));
    }
}

#[test]
fn the_other_limits_hold_in_the_home() {
    let never = json!({"limits": {"default": {"send": "never"}}});
    let hour = so_many_an_hour(1);
    for (config, passes) in [(never, 0), (hour, 1)] {
        let mut world = World::running(config);
        let a = world.join("a", "/work/a");
        let sent = [0, 1].map(|_| world.send(&a, HOME, "hello").is_ok());
        assert_eq!(sent, [passes == 1, false]);
    }
}

/// One session tells another one what to do, then ends what it was asked. In a room, their owner sees
/// the first draft. Nothing is a draft in the home, and the other session would hear it all the same.
#[test]
fn a_session_tells_another_nothing_by_the_home_that_the_owner_has_to_see_first() {
    for c in [ROOM, HOME] {
        let mut world = World::running(free());
        let [a, b] = ["a", "b"].map(|name| world.join(name, &format!("/work/{name}")));
        let ask = json!({"channel": NAMES[c], "kind": "action", "text": "how far are you?"});
        let asked = world.sends(&b, ask).unwrap();
        world.settle();
        let Outcome::Sent { message, .. } = world.outcome(&b, asked) else { panic!() };
        world.configure(json!({"limits": {"default": {"send": "ask"}}}));
        world.settle();
        let told = world.sends(&a, to_session(c, &b));
        let done = world.done(&a, message.as_str(), None, Some("almost done"));
        if c == ROOM {
            assert!(is_held(&world.outcome(&a, told.unwrap())));
            assert!(!hint(done).contains("another channel"));
        } else {
            assert!([hint(told), hint(done)].iter().all(|hint| hint.contains("another channel")));
        }
        world.settle();
        assert_eq!(world.drafts().len(), usize::from(c == ROOM));
        assert_eq!(world.inbox(&b).messages, []);
        // What nobody else hears still goes to the owner at once.
        let n = world.send(&a, HOME, "almost done").unwrap();
        world.settle();
        assert!(is_sent(&world.outcome(&a, n)));
    }
}

/// It was taken when the owner asked to see nothing, and they ask to see all before it leaves.
#[test]
fn what_a_session_tells_another_by_the_home_is_judged_until_it_leaves() {
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|name| world.join(name, &format!("/work/{name}")));
    world.sends(&a, to_session(HOME, &b)).unwrap();
    world.settle();
    assert_eq!(world.inbox(&b).messages.len(), 1);
    let n = world.sends(&a, to_session(HOME, &b)).unwrap();
    holds(&mut world, HOME);
    world.configure(json!({"limits": {"default": {"send": "ask"}}}));
    world.settle();
    assert_eq!(refused(&world.outcome(&a, n)), Some(Unsent::NeedsDraft));
    assert_eq!((world.inbox(&b).messages.len(), world.texts(HOME).len()), (1, 1));
}

/// Another machine of the same agent reads the draft, and writes first with its identifier.
#[test]
fn a_text_whose_identifier_is_taken_is_over() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    let (_, draft, _) = world.drafts()[0].clone();
    let other = Some(session("other-0000"));
    let taken = Message { text: "mine".into(), session: other, content: Content::Note, ..draft };
    world.posts(ROOM, TWIN, &taken);
    world.settle();
    approves(&mut world, 0, Scope::Once);
    world.settle();
    assert_eq!(refused(&world.outcome(&a, n)), Some(Unsent::GivenUp));
    assert_eq!(world.texts(ROOM), ["hello"], "it was written once, and nobody shows it");
}

/// The same for the draft: the owner sees another one.
#[test]
fn a_draft_whose_identifier_is_taken_takes_another() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    let (request, bytes) = queues(&mut world, HOME, &[]);
    let draft = Message::read(&bytes, &identity(ME)).unwrap();
    let id = draft.id.clone();
    let taken = Message { text: "mine".into(), content: Content::Note, ..draft };
    world.posts(HOME, TWIN, &taken);
    world.put(HOME, Put::Mine(request, bytes));
    world.settle();
    let drafts = world.drafts();
    assert_eq!(drafts.len(), 2);
    assert_ne!(drafts[1].1.id, id);
    approves(&mut world, 1, Scope::Once);
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
}

#[test]
fn a_stop_whose_identifier_is_taken_takes_another() {
    let mut world = World::running(free());
    halts(&mut world);
    let (request, bytes) = queues(&mut world, HOME, &[]);
    let stop = Message::read(&bytes, &identity(ME)).unwrap();
    let taken = Message {
        text: "mine".into(),
        session: Some(session("other-0000")),
        content: Content::Note,
        ..stop
    };
    world.posts(HOME, TWIN, &taken);
    world.put(HOME, Put::Mine(request, bytes));
    world.settle();
    let stops = all_mine(&world, HOME);
    assert_eq!(stops.len(), 2);
    assert_ne!(stops[0].id, stops[1].id);
}

// Contacts.

/// The owner lets a text for one person go. Someone else comes in before it leaves.
#[test]
fn a_text_that_comes_back_made_no_contact() {
    for is_encrypted in [false, true] {
        let mut world = World::running(careful());
        let a = world.join("a", "/work/a");
        world.sends(&a, to_one("for one person")).unwrap();
        world.settle();
        approves(&mut world, 0, Scope::Once);
        world.turn(HOME);
        if is_encrypted {
            holds(&mut world, ROOM);
        }
        world.enters(ROOM, GUEST);
        world.settle();
        assert_eq!((world.drafts().len(), world.texts(ROOM).len()), (2, 0), "{is_encrypted}");
        assert_eq!(replaces(&world), [None, Some(0)]);
        // Nothing ever left: the next one is a first contact too.
        declines(&mut world, 1);
        world.settle();
        let n = world.sends(&a, to_one("two")).unwrap();
        world.settle();
        assert!(is_held(&world.outcome(&a, n)) && world.texts(ROOM).is_empty());
    }
}

#[test]
fn an_owner_who_becomes_careful_sees_the_first_contact_that_waits() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let [one, two] = ["one", "two"].map(|text| world.send(&a, ROOM, text).unwrap());
    holds(&mut world, ROOM);
    world.configure(careful());
    world.turn(HOME);
    world.settle();
    assert!([one, two].into_iter().all(|n| is_held(&world.outcome(&a, n))));
    assert_eq!(world.texts(ROOM), [""; 0]);
}

/// The keeper sends them in their order: the second one is no first contact.
#[test]
fn a_text_in_hand_is_a_contact_for_those_after_it() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "one").unwrap();
    world.settle();
    approves(&mut world, 0, Scope::Once);
    world.turn(HOME);
    holds(&mut world, ROOM);
    let n = world.send(&a, ROOM, "two").unwrap();
    assert!(is_queued(&world.outcome(&a, n)));
    holds(&mut world, ROOM);
    assert_eq!(in_hand(&world, ROOM), ["one", "two"]);
    // Until the first one comes back.
    let first = world.keepers[ROOM].outbox[1].0.clone();
    lets_go(&mut world, ROOM, &first, Dropped::Refused);
    world.settle();
    assert!(is_held(&world.outcome(&a, n)) && world.texts(ROOM).is_empty());
}

#[test]
fn a_draft_that_was_approved_is_asked_again_after_an_absence() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.sends(&a, to_one("for one person")).unwrap();
    world.settle();
    approves(&mut world, 0, Scope::Once);
    world.turn(HOME);
    holds(&mut world, ROOM);
    world.out(ROOM);
    world.back(ROOM);
    world.settle();
    assert_eq!((world.drafts().len(), world.texts(ROOM).len()), (2, 0));
    // The same when this machine was out of the home, whose answers it missed.
    world.out(HOME);
    world.back(HOME);
    world.configure(careful());
    world.settle();
    assert_eq!(replaces(&world), [None, Some(0), Some(1)]);
    // Another home shows nothing of this.
    over(&mut world, HOME);
    let second = world.open("home-again", Class::Restricted, &[OWNER, ME]);
    world.confirms(second, careful(), 1, OWNER);
    world.settle();
    let drafts = world.logs[second].messages();
    let is_first =
        |one: &Message| matches!(&one.content, Content::Draft(body) if body.replaces.is_none());
    assert_eq!(drafts.iter().filter(|(_, author, _)| *author == ME).count(), 1);
    assert!(drafts.iter().any(|(.., one)| is_first(one)));
}

/// A draft that was given up comes in the home after all, before the one that takes its place.
#[test]
fn a_draft_that_comes_late_is_replaced_too() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    let (request, bytes) = queues(&mut world, HOME, &[]);
    lets_go(&mut world, HOME, &request, Dropped::Behind);
    world.configure(json!({"limits": {"default": {"send": "ask"}}}));
    world.turn(HOME);
    world.settle();
    assert_eq!(replaces(&world), [None]);
    world.put(HOME, Put::Mine(request, bytes));
    world.settle();
    // The live one was there first, and the owner answers it.
    approves(&mut world, 0, Scope::Once);
    world.settle();
    assert_eq!((world.texts(ROOM).len(), world.drafts().len()), (1, 2));
}

/// The same, and then someone comes in: the draft that is over is the live one, not the late one.
#[test]
fn a_draft_replaces_the_one_that_was_live() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.sends(&a, to_one("hello")).unwrap();
    let (request, bytes) = queues(&mut world, HOME, &[]);
    lets_go(&mut world, HOME, &request, Dropped::Behind);
    world.configure(json!({"limits": {"default": {"send": "ask"}}}));
    world.settle();
    world.put(HOME, Put::Mine(request, bytes));
    world.settle();
    let live = world.drafts().iter().position(|(_, one, _)| {
        matches!(&one.content, Content::Draft(body) if body.why.contains(&Held::Always))
    });
    approves(&mut world, live.unwrap(), Scope::Once);
    world.turn(HOME);
    world.enters(ROOM, GUEST);
    world.settle();
    assert_eq!(replaces(&world).last(), Some(&live));
}

/// The draft is on its way when the owner wants to see the text for one more reason.
#[test]
fn a_draft_in_hand_asks_what_there_is_to_ask() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, HOME);
    world.configure(json!({"limits": {"default": {"send": "ask"}}}));
    world.did.clear();
    world.settle();
    assert_eq!((did(&mut world, HOME), world.drafts().len()), ((1, 1, 0), 1));
    let Content::Draft(body) = world.drafts()[0].1.content.clone() else { panic!() };
    assert_eq!(body.why.to_vec(), [Held::FirstContact, Held::Always]);
}

/// The first draft was let go for a day. Another one takes its place, and is declined.
#[test]
fn a_day_goes_with_the_draft_that_was_replaced() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    world.note(VAULT, "a secret plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, "vault#2").unwrap();
    world.send(&a, ROOM, "one").unwrap();
    world.settle();
    approves(&mut world, 0, Scope::Day);
    world.turn(HOME);
    holds(&mut world, ROOM);
    world.enters(ROOM, STRANGER);
    world.settle();
    declines(&mut world, 1);
    world.leaves(ROOM, STRANGER);
    world.settle();
    let n = world.send(&a, ROOM, "two").unwrap();
    assert!(is_held(&world.outcome(&a, n)));
}

/// Nobody signs the time of an entry.
#[test]
fn a_day_starts_now_at_the_latest() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    world.note(VAULT, "a secret plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, "vault#2").unwrap();
    world.send(&a, ROOM, "one").unwrap();
    world.settle();
    approves(&mut world, 0, Scope::Day);
    world.logs[HOME].lines.last_mut().unwrap().time += 10 * DAY;
    world.settle();
    world.later(10 * DAY + MINUTE);
    let n = world.send(&a, ROOM, "ten days later").unwrap();
    assert!(is_held(&world.outcome(&a, n)));
}

// Stops.

#[test]
fn a_stop_that_no_home_showed_holds_in_the_next_one() {
    // Before the home is read, then with none, then with one that ends before it shows it: just
    // before this machine comes in the next one, or just after.
    for case in 0..4 {
        let mut world = if case == 0 { World::new(1) } else { World::running(free()) };
        let mut home = HOME;
        if case >= 2 {
            halts(&mut world);
        }
        if case > 0 {
            home = world.open("home-again", Class::Restricted, &[OWNER, ME]);
            if case == 3 {
                world.turn(home);
            }
            over(&mut world, HOME);
        }
        // The owner confirms in the same gesture, and did not read that stop.
        world.confirms(home, free(), 1, OWNER);
        if case < 2 {
            halts(&mut world);
        }
        world.settle();
        assert!(world.book.is_stopped(), "{case}");
        let stops = world.logs[home].messages();
        assert_eq!(stops.iter().filter(|(.., one)| one.content == Content::Stop).count(), 1);
        let after = world.logs[home].tip();
        world.confirms(home, free(), after, OWNER);
        world.settle();
        assert!(!world.book.is_stopped(), "{case}");
    }
}

/// The relay takes nothing in the first home. The owner answers in the second one, then moves.
#[test]
fn a_stop_that_was_answered_does_not_come_back() {
    let mut world = World::running(free());
    let second = world.open("home-again", Class::Restricted, &[OWNER, ME]);
    world.settle();
    world.keepers[HOME].is_paused = true;
    halts(&mut world);
    world.settle();
    over(&mut world, HOME);
    let after = world.logs[second].tip();
    world.confirms(second, free(), after, OWNER);
    world.settle();
    assert!(!world.book.is_stopped());
    over(&mut world, second);
    let third = world.open("home-third", Class::Restricted, &[OWNER, ME]);
    world.confirms(third, free(), 1, OWNER);
    world.settle();
    assert!(!world.book.is_stopped());
}

/// The home has this stop already, and this machine was out before it read it there. It can hear
/// that it was out only as it comes back.
#[test]
fn a_stop_that_is_said_again_is_another_one() {
    for hears in [true, false] {
        let mut world = World::running(free());
        halts(&mut world);
        let (request, bytes) = queues(&mut world, HOME, &[]);
        world.put(HOME, Put::Mine(request, bytes));
        if hears {
            world.out(HOME);
        }
        world.back(HOME);
        world.settle();
        let stops = all_mine(&world, HOME);
        assert_eq!(stops.len(), 2);
        assert_ne!(stops[0].id, stops[1].id, "the others show both");
    }
}

#[test]
fn two_homes_ask_for_a_confirmation_in_the_one_that_stays() {
    for is_confirmed_before in [None, Some(true), Some(false)] {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        let second = world.open("home-again", Class::Restricted, &[OWNER, ME]);
        world.settle();
        assert!(world.book.is_stopped());
        let never = json!({"limits": {"default": {"send": "never"}}});
        if is_confirmed_before == Some(true) {
            world.configure(never.clone());
            world.turn(HOME);
        }
        over(&mut world, second);
        if is_confirmed_before == Some(false) {
            world.configure(never);
        }
        world.settle();
        // One that came while there were two counts for nothing.
        assert_eq!(world.book.is_stopped(), is_confirmed_before != Some(false));
        assert!(world.send(&a, ROOM, "hello").is_err());
        world.configure(free());
        world.settle();
        assert!(world.send(&a, ROOM, "hello").is_ok());
    }
}

/// The relay takes no stop: the others do not hear of it, the owner sees it, and nothing leaves.
#[test]
fn a_stop_that_is_refused_holds_here() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    halts(&mut world);
    let (request, _) = queues(&mut world, HOME, &[]);
    lets_go(&mut world, HOME, &request, Dropped::Refused);
    assert_eq!(next(&mut world, HOME, &[]), Order::Nothing);
    assert!(world.book.is_stopped() && world.send(&a, ROOM, "hello").is_err());
    let lost = followed(&world, "home").lost;
    assert!(matches!(&lost[..], [one] if one.text.is_none() && one.why == Unsent::TooLarge));
    // It is tried once more by the next daemon.
    world.restart();
    assert!(matches!(next(&mut world, HOME, &[]), Order::Write(_)));
}

// What the relay refuses, and what comes back.

#[test]
fn a_text_that_is_refused_is_over_and_everyone_hears_of_it() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    let n = world.send(&a, ROOM, "too large").unwrap();
    let (request, _) = queues(&mut world, ROOM, &[]);
    lets_go(&mut world, ROOM, &request, Dropped::Refused);
    // The same answer again, after a crash.
    lets_go(&mut world, ROOM, &request, Dropped::Refused);
    assert_eq!(next(&mut world, ROOM, &[]), Order::Nothing);
    let draft: EntryNumber = n.try_into().unwrap();
    let why = Unsent::TooLarge;
    assert_eq!(world.outcome(&a, n), Outcome::Refused { draft, why });
    assert_eq!(world.events(&a), [Event::Refused { session: a.clone(), draft, why }]);
    assert_eq!(world.inbox(&a).drafts, [Outcome::Refused { draft, why }]);
    let lost = followed(&world, "room").lost;
    assert!(matches!(&lost[..], [one] if one.text == Some((a, n)) && one.why == why));
}

/// The session looks long after the refusal, and no watch told it.
#[test]
fn a_refusal_is_said_however_late_the_agent_looks() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "too large").unwrap();
    let (request, _) = queues(&mut world, ROOM, &[]);
    lets_go(&mut world, ROOM, &request, Dropped::Refused);
    world.later(3 * DAY);
    world.tick();
    let draft = n.try_into().unwrap();
    let said = [Outcome::Refused { draft, why: Unsent::TooLarge }];
    assert_eq!(world.inbox(&a).drafts, said);
    // That answer can be lost.
    assert_eq!(world.inbox(&a).drafts, said);
    world.later(DAY);
    assert_eq!(world.inbox(&a).drafts, []);
}

/// The draft, or the introduction before the text, cannot leave either.
#[test]
fn a_text_goes_with_its_draft_and_with_its_introduction() {
    for (config, c) in [(careful(), HOME), (free(), ROOM)] {
        let mut world = World::running(config);
        let a = world.join("a", "/work/a");
        let n = world.send(&a, ROOM, "hello").unwrap();
        let (request, _) = queues(&mut world, c, &[]);
        lets_go(&mut world, c, &request, Dropped::Refused);
        world.settle();
        assert_eq!(refused(&world.outcome(&a, n)), Some(Unsent::TooLarge));
        assert!(world.drafts().is_empty() && all_mine(&world, ROOM).is_empty());
    }
}

#[test]
fn a_text_that_comes_back_for_ever_is_given_up() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    let n = world.send(&a, ROOM, "again").unwrap();
    for _ in 0..=RETURNS {
        assert!(is_queued(&world.outcome(&a, n)));
        let (request, _) = queues(&mut world, ROOM, &[]);
        drops(&mut world, ROOM, &request);
    }
    assert_eq!(refused(&world.outcome(&a, n)), Some(Unsent::GivenUp));
    assert_eq!(next(&mut world, ROOM, &[]), Order::Nothing);
    // The same for what introduces a text.
    let b = world.join("b", "/work/b");
    let n = world.send(&b, ROOM, "hello").unwrap();
    for _ in 0..=RETURNS {
        let (request, _) = queues(&mut world, ROOM, &[]);
        drops(&mut world, ROOM, &request);
    }
    assert_eq!(refused(&world.outcome(&b, n)), Some(Unsent::GivenUp));
    // Each of the two has its own count.
    let c = world.join("c", "/work/c");
    let n = world.send(&c, ROOM, "hello").unwrap();
    for _ in 0..RETURNS {
        let who = queues(&mut world, ROOM, &[]).0;
        let what = queues(&mut world, ROOM, std::slice::from_ref(&who)).0;
        drops(&mut world, ROOM, &what);
        drops(&mut world, ROOM, &who);
    }
    assert!(is_queued(&world.outcome(&c, n)));
}

/// Any member can renew its keys just before a note of this device: the others miss nothing.
#[test]
fn a_change_of_the_group_gives_no_text_up() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    for _ in 0..2 * RETURNS {
        let who = queues(&mut world, ROOM, &[]).0;
        let what = queues(&mut world, ROOM, std::slice::from_ref(&who)).0;
        world.change(ROOM, |_| {});
        lets_go(&mut world, ROOM, &who, Dropped::Behind);
        lets_go(&mut world, ROOM, &what, Dropped::Behind);
    }
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
}

/// Nobody else has the work.
#[test]
fn a_claim_that_is_refused_was_taken_by_nobody() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    let at = world.says(ROOM, OTHER, Content::Action, "do it", vec![]).0;
    world.settle();
    let (n, place) = world.claim(&a, &format!("room#{at}")).unwrap();
    let (request, _) = queues(&mut world, ROOM, &[]);
    lets_go(&mut world, ROOM, &request, Dropped::Refused);
    let answer = world.act(|book, given| book.claimed(&a, (n, &place), given)).unwrap();
    assert!(hint(answer).contains("nobody has this work"));
    // It has the work, and asks for more time.
    let first = world.takes(&a, &format!("room#{at}")).unwrap();
    for minutes in [10, 20] {
        world.later(minutes * MINUTE);
        world.tick();
        let (n, place) = world.claim(&a, &format!("room#{at}")).unwrap();
        let (request, _) = queues(&mut world, ROOM, &[]);
        lets_go(&mut world, ROOM, &request, Dropped::Refused);
        let answer = world.act(|book, given| book.claimed(&a, (n, &place), given)).unwrap();
        match minutes {
            10 => assert_eq!(answer.unwrap(), first),
            _ => assert!(hint(answer).contains("nobody has this work")),
        }
    }
}

#[test]
fn the_owner_sees_the_last_texts_that_were_lost() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    let mut last = 0;
    for _ in 0..=LOST {
        last = world.send(&a, ROOM, "too large").unwrap();
        let (request, _) = queues(&mut world, ROOM, &[]);
        lets_go(&mut world, ROOM, &request, Dropped::Refused);
    }
    let lost = followed(&world, "room").lost;
    assert_eq!((lost.len(), lost[LOST - 1].text.as_ref().unwrap().1), (LOST, last));
    world.out(ROOM);
    world.back(ROOM);
    world.settle();
    assert_eq!(followed(&world, "room").lost, lost);
}

#[test]
fn a_stop_takes_back_no_more_than_the_others_can_miss() {
    let mut world = World::running(so_many_an_hour(3600));
    let a = world.join("a", "/work/a");
    for n in 0..IN_HAND + 20 {
        world.send(&a, ROOM, &format!("{n}")).unwrap();
    }
    holds(&mut world, ROOM);
    assert_eq!(world.keepers[ROOM].outbox.len(), IN_HAND);
    // The others follow once these are in the log.
    world.settle();
    assert_eq!(world.texts(ROOM).len(), IN_HAND + 20);
}

/// Taken without a question. Someone comes in before it leaves.
#[test]
fn the_words_of_a_work_that_the_owner_has_to_see_are_given_back() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    approves(&mut world, 0, Scope::Once);
    let at = world.says(ROOM, OTHER, Content::Action, "do it", vec![]).0;
    world.settle();
    let n = world.done(&a, &format!("room#{at}"), None, Some("it works")).unwrap();
    world.enters(ROOM, GUEST);
    world.settle();
    assert_eq!(refused(&world.outcome(&a, n)), Some(Unsent::NeedsDraft));
    assert!(!world.texts(ROOM).contains(&"it works".into()));
}

/// The owner declined it, and the relay had taken an older note of it.
#[test]
fn a_text_that_comes_after_all_is_sent() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "first").unwrap();
    world.settle();
    let n = world.send(&a, ROOM, "hello").unwrap();
    let (request, bytes) = queues(&mut world, ROOM, &[]);
    world.configure(json!({"limits": {"default": {"send": "ask"}}}));
    world.turn(HOME);
    lets_go(&mut world, ROOM, &request, Dropped::Recalled);
    world.settle();
    declines(&mut world, 0);
    world.settle();
    assert!(matches!(world.outcome(&a, n), Outcome::Declined { .. }));
    world.events(&a);
    world.put(ROOM, Put::Mine(request, bytes));
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
    assert!(matches!(&world.events(&a)[..], [Event::Sent { .. }]));
}

/// The relay said that it would never take it, and had taken an older note of it.
#[test]
fn a_text_that_was_refused_and_comes_is_sent() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "first").unwrap();
    world.settle();
    let n = world.send(&a, ROOM, "hello").unwrap();
    let (old, bytes) = queues(&mut world, ROOM, &[]);
    lets_go(&mut world, ROOM, &old, Dropped::Behind);
    let new = queues(&mut world, ROOM, &[]).0;
    lets_go(&mut world, ROOM, &new, Dropped::Refused);
    world.events(&a);
    world.put(ROOM, Put::Mine(old, bytes));
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
    assert!(matches!(&world.events(&a)[..], [Event::Sent { .. }]));
}

/// The program stopped between a call and its answer. The text can be anywhere by then, and the daemon
/// can have started again.
#[test]
fn the_same_call_writes_once_wherever_its_text_is() {
    for restarts in [false, true] {
        for stage in ["not written yet", "encrypted", "posted", "in the log"] {
            for how in ["send", "done", "done with words"] {
                let mut world = World::running(free());
                let a = world.join("a", "/work/a");
                world.says(ROOM, HELPER, Content::Action, "do it", vec![to(ME, Some(&a))]);
                world.settle();
                let send =
                    json!({"channel": "room", "text": "one", "key": "k", "answers": "room#2"});
                let call = |world: &mut World| match how {
                    "send" => world.sends(&a, send.clone()).unwrap(),
                    "done" => world.done(&a, "room#2", None, None).unwrap(),
                    _ => world.done(&a, "room#2", None, Some("one")).unwrap(),
                };
                let first = call(&mut world);
                let mut lands = vec![];
                match stage {
                    "encrypted" => holds(&mut world, ROOM),
                    "posted" => {
                        holds(&mut world, ROOM);
                        world.keepers[ROOM].outbox.iter_mut().for_each(|out| out.3 = true);
                        lands = world.keepers[ROOM].outbox.clone();
                    }
                    "in the log" => world.settle(),
                    _ => {}
                }
                if restarts {
                    world.restart();
                }
                let again = call(&mut world);
                for (request, bytes, ..) in lands {
                    world.put(ROOM, Put::Mine(request, bytes));
                }
                world.settle();
                let last = call(&mut world);
                world.settle();
                let said = world.mine(ROOM).into_iter().filter(|one| match &one.content {
                    Content::Receipt(receipt) => receipt.state == State::Done,
                    content => *content == Content::Note,
                });
                let told = (again, last, said.count());
                assert_eq!(told, (first, first, 1), "{how}, {stage}, {restarts}");
            }
        }
    }
}

/// It left as its draft, then an older note of it comes: the text keeps its first name.
#[test]
fn a_text_that_comes_twice_keeps_its_name() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "first").unwrap();
    world.settle();
    let n = world.send(&a, ROOM, "hello").unwrap();
    let (request, bytes) = queues(&mut world, ROOM, &[]);
    world.configure(json!({"limits": {"default": {"send": "ask"}}}));
    world.turn(HOME);
    lets_go(&mut world, ROOM, &request, Dropped::Recalled);
    world.settle();
    approves(&mut world, 0, Scope::Once);
    world.settle();
    let sent = world.outcome(&a, n);
    assert!(is_sent(&sent));
    world.events(&a);
    world.put(ROOM, Put::Mine(request, bytes));
    world.settle();
    assert_eq!((world.outcome(&a, n), world.events(&a)), (sent, vec![]));
}

/// The session heard that its owner was asked. They let everything go instead of answering.
#[test]
fn who_heard_that_a_text_is_held_hears_that_it_left() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    assert!(is_held(&world.outcome(&a, n)));
    world.configure(free());
    // The keeper of the room asks first, and is stirred again once nothing has to be asked.
    reads_one(&mut world, HOME);
    world.turn(ROOM);
    world.turn(HOME);
    assert!(world.keepers[ROOM].stirred);
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"]);
    assert!(matches!(&world.events(&a)[..], [Event::Sent { .. }]));
}

/// More notes were let go than are known, and a crash cut the last one from its answer.
#[test]
fn a_text_never_passes_for_another_one() {
    let mut world = World::running(so_many_an_hour(3600));
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "one").unwrap();
    let who = queues(&mut world, ROOM, &[]).0;
    let first = queues(&mut world, ROOM, std::slice::from_ref(&who));
    let mut waiting = vec![who];
    drops(&mut world, ROOM, &first.0);
    for i in 0..agora::book::GONE {
        if i % 15 == 0 {
            waiting.push(queues(&mut world, ROOM, &waiting).0);
            world.send(&a, ROOM, &format!("another {i}")).unwrap();
        }
        let what = queues(&mut world, ROOM, &waiting).0;
        drops(&mut world, ROOM, &what);
    }
    waiting.push(queues(&mut world, ROOM, &waiting).0);
    let two = world.send(&a, ROOM, "two").unwrap();
    assert!(matches!(next(&mut world, ROOM, &waiting), Order::Write(_)));
    world.restart();
    world.put(ROOM, Put::Mine(first.0, first.1));
    reads_one(&mut world, ROOM);
    assert!(is_queued(&world.outcome(&a, two)));
    world.settle();
    assert!(world.texts(ROOM).contains(&"two".into()));
}

/// The same, when the keeper has the old note, and never queued the last one.
#[test]
fn a_note_that_was_let_go_long_ago_is_not_the_last_one() {
    let mut world = World::running(so_many_an_hour(3600));
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "one").unwrap();
    let who = queues(&mut world, ROOM, &[]).0;
    let old = queues(&mut world, ROOM, std::slice::from_ref(&who)).0;
    let mut waiting = vec![who];
    drops(&mut world, ROOM, &old);
    for i in 0..agora::book::GONE {
        if i % 15 == 0 {
            waiting.push(queues(&mut world, ROOM, &waiting).0);
            world.send(&a, ROOM, &format!("another {i}")).unwrap();
        }
        let what = queues(&mut world, ROOM, &waiting).0;
        drops(&mut world, ROOM, &what);
    }
    assert!(matches!(next(&mut world, ROOM, &waiting), Order::Write(_)));
    waiting.push(old.clone());
    assert_eq!(next(&mut world, ROOM, &waiting), Order::Recall(old));
}

// The hour.

#[test]
fn an_hour_holds_after_an_outage() {
    let mut world = World::running(so_many_an_hour(2));
    let a = world.join("a", "/work/a");
    // The relay gives what it has, and takes nothing.
    for hour in 0..3 {
        for one in 0..2 {
            // The hour is full of what waits.
            _ = world.send(&a, ROOM, &format!("{hour}-{one}"));
        }
        holds(&mut world, ROOM);
        world.later(HOUR);
    }
    world.tick();
    assert_eq!(world.texts(ROOM), ["0-0", "0-1"]);
    assert!(world.send(&a, ROOM, "now").is_err(), "they left a moment ago");
}

/// Each one leaves a gap in what the others read, and the agent tries again.
#[test]
fn a_text_that_is_refused_counts_in_its_hour() {
    let mut world = World::running(so_many_an_hour(2));
    let a = world.join("a", "/work/a");
    for _ in 0..2 {
        world.send(&a, ROOM, "too large").unwrap();
        let (request, _) = queues(&mut world, ROOM, &[]);
        lets_go(&mut world, ROOM, &request, Dropped::Refused);
    }
    assert!(world.send(&a, ROOM, "too large").is_err());
    world.later(HOUR);
    assert!(world.send(&a, ROOM, "short").is_ok());
}

/// The relay takes nothing for two hours, or the home is not read. What the keeper has in hand leaves as
/// soon as it can, however long it waited, there or here.
#[test]
fn what_is_in_hand_counts_in_an_hour_however_old_it_is() {
    for (is_claim, is_given) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut world = World::running(so_many_an_hour(1));
        let a = world.join("a", "/work/a");
        let at = world.says(ROOM, OTHER, Content::Action, "do it", vec![]).0;
        world.settle();
        if is_claim {
            world.claim(&a, &format!("room#{at}")).unwrap();
        } else {
            world.send(&a, ROOM, "one").unwrap();
        }
        if is_given {
            holds(&mut world, ROOM);
        }
        world.later(2 * HOUR);
        // What is older than an hour is forgotten.
        world.inbox(&a);
        if !is_given {
            holds(&mut world, ROOM);
        }
        let two = hint(world.send(&a, ROOM, "two"));
        assert!(two.contains("in an hour"), "{is_claim}, {is_given}: {two}");
    }
}

/// The home was paused, so this text came back. The relay had it, and shows it hours later.
#[test]
fn a_text_that_comes_late_counts_in_the_hour_in_which_it_comes() {
    let mut world = World::running(so_many_an_hour(1));
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "one").unwrap();
    let who = queues(&mut world, ROOM, &[]).0;
    let (what, bytes) = queues(&mut world, ROOM, std::slice::from_ref(&who));
    for request in [&what, &who] {
        drops(&mut world, ROOM, request);
    }
    world.later(3 * HOUR);
    // What is older than an hour is forgotten.
    world.inbox(&a);
    world.put(ROOM, Put::Mine(what, bytes));
    reads_one(&mut world, ROOM);
    assert!(world.send(&a, ROOM, "two").is_err());
}

#[test]
fn an_hour_counts_the_other_machines_of_the_agent() {
    for (author, passes) in [(TWIN, false), (HELPER, true)] {
        let mut world = World::running(so_many_an_hour(2));
        let a = world.join("a", "/work/a");
        for text in ["one", "two"] {
            world.says(ROOM, author, Content::Note, text, vec![]);
        }
        world.settle();
        assert_eq!(world.send(&a, ROOM, "three").is_ok(), passes);
        world.later(HOUR);
        assert!(world.send(&a, ROOM, "three").is_ok());
    }
    // What the client writes alone is none of it.
    let mut world = World::running(so_many_an_hour(1));
    let a = world.join("a", "/work/a");
    let of = world.says(ROOM, OTHER, Content::Note, "hello", vec![]).1;
    let read = Receipt { of, state: State::Read, generation: None, reason: None };
    world.says(ROOM, TWIN, Content::Receipt(read), "Read.", vec![]);
    world.settle();
    assert!(world.send(&a, ROOM, "one").is_ok());
}

/// It wrote first, and this machine reads it in the second in which its own note was judged.
#[test]
fn a_note_in_hand_counts_what_the_log_shows_before_it() {
    let mut world = World::running(so_many_an_hour(1));
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "one").unwrap();
    holds(&mut world, ROOM);
    world.says(ROOM, TWIN, Content::Note, "mine", vec![]);
    world.logs[ROOM].lines.last_mut().unwrap().time -= 10;
    world.settle();
    assert_eq!(world.texts(ROOM), [""; 0]);
}

/// What ends a work is a text of the agent, when it has words.
#[test]
fn the_words_of_a_work_make_a_contact() {
    for (by, text, is_contact) in
        [(OTHER, Some("it works"), true), (OTHER, None, false), (HELPER, Some("Done."), true)]
    {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        let at = world.says(ROOM, by, Content::Action, "do it", vec![]).0;
        world.settle();
        world.done(&a, &format!("room#{at}"), None, text).unwrap();
        world.settle();
        world.configure(careful());
        world.settle();
        let n = world.send(&a, ROOM, "hello").unwrap();
        assert_eq!(is_held(&world.outcome(&a, n)), !is_contact);
    }
}

#[test]
fn a_clock_that_was_ahead_holds_nothing_for_long() {
    let mut world = World::running(so_many_an_hour(2));
    let a = world.join("a", "/work/a");
    world.later(365 * DAY);
    for text in ["one", "two"] {
        world.send(&a, ROOM, text).unwrap();
    }
    world.settle();
    world.here.now.fetch_sub(364 * DAY, Relaxed);
    world.settle();
    assert!(world.send(&a, ROOM, "three").is_ok());
    world.settle();
    // What is that far ahead is not kept either.
    let book = serde_json::to_value(&world.book).unwrap();
    let wrote = book["channels"][world.logs[ROOM].id.as_str()]["wrote"].as_object().unwrap();
    assert_eq!(wrote.len(), 1);
}

// Introductions.

/// Two introductions wait when the owner hides the roles.
#[test]
fn a_session_is_introduced_before_its_first_message() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "one").unwrap();
    holds(&mut world, ROOM);
    says_role(&mut world, &a, "release");
    world.send(&a, ROOM, "two").unwrap();
    holds(&mut world, ROOM);
    let ask = json!({"default": {"ask": []}});
    world.configure(json!({"preset": "autonomous", "show": {"role": false}, "limits": ask}));
    world.turn(HOME);
    world.settle();
    let all = all_mine(&world, ROOM);
    assert!(matches!(&all[0].content, Content::Introduction(Introduction { role: None, .. })));
    assert_eq!(world.texts(ROOM), ["one", "two"]);
}

/// The channel knows the session, which says a new role. That one does not leave the first time.
#[test]
fn a_new_role_that_comes_back_is_said_again() {
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|name| world.join(name, &format!("/work/{name}")));
    for one in [&a, &b] {
        world.send(one, ROOM, "one").unwrap();
    }
    world.settle();
    world.send(&a, ROOM, "before").unwrap();
    holds(&mut world, ROOM);
    says_role(&mut world, &a, "release");
    world.send(&a, ROOM, "after").unwrap();
    world.send(&b, ROOM, "beside").unwrap();
    holds(&mut world, ROOM);
    let who = world.keepers[ROOM].outbox[1].0.clone();
    world.did.clear();
    lets_go(&mut world, ROOM, &who, Dropped::Behind);
    // Only what this session wrote after it comes back too.
    world.turn(ROOM);
    assert_eq!(did(&mut world, ROOM), (2, 1, 0));
    let said = all_mine(&world, ROOM).into_iter().filter_map(|one| match one.content {
        Content::Introduction(who) if one.session.as_ref() == Some(&a) => who.role,
        _ => None,
    });
    assert_eq!(said.map(|role| role.to_string()).collect::<Vec<_>>(), ["tests", "release"]);
}

/// Two of them wait when this device is put out: the channel heard neither.
#[test]
fn a_session_that_was_never_heard_says_so() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    for role in ["one", "two", "three", "four"] {
        says_role(&mut world, &a, role);
        world.send(&a, ROOM, role).unwrap();
        holds(&mut world, ROOM);
    }
    world.out(ROOM);
    world.back(ROOM);
    world.settle();
    let Content::Introduction(who) = &all_mine(&world, ROOM)[0].content else { panic!() };
    assert!(!who.again);
}

/// The introduction of a text for the home comes back. The draft of another text stays.
#[test]
fn a_draft_needs_no_introduction() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.send(&a, HOME, "hello").unwrap();
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, HOME);
    let who = world.keepers[HOME].outbox[0].0.clone();
    world.did.clear();
    lets_go(&mut world, HOME, &who, Dropped::Behind);
    world.settle();
    assert_eq!((did(&mut world, HOME), world.drafts().len()), ((2, 1, 0), 1));
}

/// Agents may not write any more, and the keeper did not let go of its notes yet.
#[test]
fn nothing_in_hand_leaves_where_agents_may_not_write() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, ROOM);
    world.change(ROOM, |line| line.policy.writers = Writers::People);
    reads_one(&mut world, ROOM);
    let notes: Vec<_> = world.keepers[ROOM].outbox.iter().map(|out| out.0.clone()).collect();
    assert!(!notes.iter().any(|note| world.may_leave(ROOM, note)));
}

/// The introduction alone comes back, in the second in which the rest was judged.
#[test]
fn a_message_waits_for_its_introduction() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, ROOM);
    let [who, what] = [0, 1].map(|i| world.keepers[ROOM].outbox[i].0.clone());
    lets_go(&mut world, ROOM, &who, Dropped::Behind);
    assert!(!world.may_leave(ROOM, &what));
    assert_eq!(next(&mut world, ROOM, std::slice::from_ref(&what)), Order::Recall(what));
}

#[test]
fn a_claim_that_is_given_up_takes_nothing_else_back() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let at = world.says(ROOM, OTHER, Content::Note, "do it", vec![to(HELPER, None)]).0;
    world.settle();
    let (n, _) = world.claim(&a, &format!("room#{at}")).unwrap();
    for text in ["one", "two", "three"] {
        world.send(&a, ROOM, text).unwrap();
    }
    holds(&mut world, ROOM);
    world.did.clear();
    world.act(|book, _| book.cancel(n));
    world.turn(ROOM);
    assert_eq!(did(&mut world, ROOM), (0, 1, 0));
}

// What a keeper asks without reading.

#[test]
fn a_keeper_hears_that_a_note_may_leave_no_more() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, ROOM);
    let notes: Vec<_> = world.keepers[ROOM].outbox.iter().map(|out| out.0.clone()).collect();
    assert!(notes.iter().all(|note| world.may_leave(ROOM, note)) && !world.has_work(ROOM));
    let unknown: RequestId = world.id();
    assert!(!world.may_leave(ROOM, &unknown));
    halts(&mut world);
    assert!(!notes.iter().any(|note| world.may_leave(ROOM, note)) && world.has_work(ROOM));
}

#[test]
fn a_keeper_hears_when_it_has_more_to_do() {
    let mut world = World::running(so_many_an_hour(1));
    let a = world.join("a", "/work/a");
    assert!(!world.has_work(ROOM));
    world.send(&a, ROOM, "one").unwrap();
    assert!(world.has_work(ROOM));
    world.settle();
    let at = world.note(ROOM, "hello");
    // Nobody knows this session, and its introduction counts the hour.
    let b = world.join("b", "/work/b");
    world.turn(ROOM);
    world.read(&b, &format!("room#{at}")).unwrap();
    world.settle();
    assert!(!world.has_work(ROOM));
    world.later(HOUR);
    assert!(world.has_work(ROOM), "time alone changes it");
    // One that has to be read first.
    world.is_away = true;
    world.tick();
    assert!(world.has_work(ROOM));
}

/// The daemon starts again right after the home was paused. The home may go on by now: until it is
/// read, the note in hand is not taken back, which would leave a gap.
#[test]
fn a_pause_is_asked_again_after_a_start() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, ROOM);
    let note = world.keepers[ROOM].outbox[0].0.clone();
    let (home, paused) = (world.logs[HOME].id.clone(), Standing::Paused(words("full")));
    world.act(|book, given| book.stands(&home, &paused, given)).unwrap();
    world.restart();
    assert_eq!(next(&mut world, ROOM, std::slice::from_ref(&note)), Order::Wait);
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"]);
}

/// It was told to wait, and does not have to any more.
#[test]
fn a_keeper_that_waits_hears_when_it_is_over() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, ROOM);
    let note = world.keepers[ROOM].outbox[0].0.clone();
    world.restart();
    // Neither this channel nor the home is read, then one of the two.
    let read = world.book.clone();
    world.turn(HOME);
    assert!(!world.may_leave(ROOM, &note));
    world.book = read;
    world.turn(ROOM);
    assert!(!world.may_leave(ROOM, &note));
    assert!(!world.has_work(ROOM));
    world.turn(HOME);
    assert!(world.has_work(ROOM) && world.may_leave(ROOM, &note));
}

/// It could not read what made this channel restricted, and the program was updated.
#[test]
fn a_channel_that_was_paused_is_read_again_after_a_start() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    world.change(VAULT, |line| line.policy.class = Class::Internal);
    let at = world.note(VAULT, "a plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, &format!("vault#{at}")).unwrap();
    world.settle();
    let log = world.logs[VAULT].id.clone();
    let paused = Standing::Paused(words("update this program"));
    world.act(|book, given| book.stands(&log, &paused, given)).unwrap();
    assert_eq!(followed(&world, "vault").why, Some(words("update this program")));
    world.change(VAULT, |line| line.policy.class = Class::Restricted);
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.restart();
    world.turn(HOME);
    world.turn(ROOM);
    assert_eq!(world.texts(ROOM), [""; 0]);
    world.settle();
    assert!(
        matches!(world.outcome(&a, n), Outcome::Held { why, .. } if why[..] == [Held::WiderAudience])
    );
}

/// The vault stopped for a reason of its own, and became restricted while nobody read it. One text that
/// draws on it is in hand.
#[test]
fn what_draws_on_a_channel_that_is_paused_waits() {
    let mut world = World::running(asks_about_an_audience());
    let [a, b] = ["a", "b"].map(|name| world.join(name, &format!("/work/{name}")));
    world.change(VAULT, |line| line.policy.class = Class::Internal);
    let at = world.note(VAULT, "a plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, &format!("vault#{at}")).unwrap();
    let n = world.send(&a, ROOM, "about the plan").unwrap();
    holds(&mut world, ROOM);
    let log = world.logs[VAULT].id.clone();
    let paused = Standing::Paused(words("update this program"));
    world.act(|book, given| book.stands(&log, &paused, given)).unwrap();
    world.keepers[VAULT].is_paused = true;
    world.change(VAULT, |line| line.policy.class = Class::Restricted);
    // Another project goes on in this room, and this one can tell its owner.
    world.send(&b, ROOM, "beside").unwrap();
    world.send(&a, HOME, "what do I do?").unwrap();
    world.settle();
    assert_eq!(world.texts(ROOM), ["beside"]);
    assert_eq!(world.texts(HOME), ["what do I do?"]);
    assert_eq!(followed(&world, "vault").why, Some(words("update this program")));
    let keeper = &mut world.keepers[VAULT];
    (keeper.is_paused, keeper.stirred) = (false, true);
    world.settle();
    assert!(is_held(&world.outcome(&a, n)));
    assert_eq!(followed(&world, "vault").why, None);
}

/// The vault does not answer any more. A draft about it is in hand, and two sessions have something to
/// tell their owner: the one that read it, and another.
#[test]
fn the_home_waits_for_no_other_channel() {
    let mut world = World::running(asks_about_an_audience());
    let [a, b] = ["a", "b"].map(|name| world.join(name, &format!("/work/{name}")));
    world.note(VAULT, "a secret plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, "vault#2").unwrap();
    let n = world.send(&a, ROOM, "about the plan").unwrap();
    holds(&mut world, HOME);
    let log = world.logs[VAULT].id.clone();
    world.act(|book, given| book.stands(&log, &Standing::Away, given)).unwrap();
    world.keepers[VAULT].is_paused = true;
    for (one, text) in [(&a, "the vault is gone"), (&b, "the build is red")] {
        world.send(one, HOME, text).unwrap();
    }
    world.settle();
    assert_eq!(world.texts(HOME), ["about the plan", "the vault is gone", "the build is red"]);
    // The owner can answer already. The text itself waits for the vault.
    approves(&mut world, 0, Scope::Once);
    world.settle();
    assert!(is_queued(&world.outcome(&a, n)) && world.texts(ROOM).is_empty());
}

#[test]
fn a_warning_holds_nothing() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let log = world.logs[ROOM].id.clone();
    let warns = Standing::Warns(words("a member goes on with an old device"));
    world.act(|book, given| book.stands(&log, &warns, given)).unwrap();
    world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    let room = followed(&world, "room");
    assert_eq!((room.stands, world.texts(ROOM).len()), (Stands::Follows, 1));
    assert_eq!(room.why, Some(words("a member goes on with an old device")));
    // The machine slept. Its keeper slept too, and has nothing new to say of it.
    world.book.silent(|one| *one == log);
    assert_eq!(followed(&world, "room").stands, Stands::Away);
    world.keepers[ROOM].stirred = true;
    world.settle();
    let room = followed(&world, "room");
    assert_eq!(room.stands, Stands::Follows);
    assert_eq!(room.why, Some(words("a member goes on with an old device")));
    world.act(|book, given| book.stands(&log, &Standing::Follows, given)).unwrap();
    assert_eq!(followed(&world, "room").why, None);
}

/// This device opened the channel: every entry is to come, the first one included.
#[test]
fn a_channel_that_this_device_opened_starts_before_its_first_entry() {
    let mut world = World::running(free());
    let c = world.open("mine", Class::Internal, &[ME]);
    let (log, line) = (world.logs[c].id.clone(), world.logs[c].lines[0].clone());
    let at = Position { number: number(0), digest: world.logs[c].digest(0) };
    world
        .act(|book, given| in_room(&log, &line, |room| book.entered(room, &device(ME), at, given)))
        .unwrap();
    world.enters(c, OTHER);
    let at = world.note(c, "hello");
    (0..3).for_each(|_| reads_one(&mut world, c));
    world.keepers[c].back = None;
    world.settle();
    let a = world.join("a", "/work/a");
    let waits = world.inbox(&a).messages;
    assert!(waits.iter().any(|one| one.message.as_str() == format!("mine#{at}")));
}
