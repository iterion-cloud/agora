//! What leaves, what waits, and what each session hears of it.

#[path = "world/story.rs"]
mod story;
mod world;

use agora::{
    book::{
        CHANNELS, DAYS, GONE, GROUPS, HAD, KEYS, KNOWN, MET, PROJECTS, RECEIPTS, TEXTS, Unreadable,
    },
    room::{Order, Standing},
    server::Fault,
};
use agora_contract::{
    config::Project,
    harness::{DRAFT_SECONDS, Error, Event, Held, Outcome, Standing as Whose},
    ids::{LogId, MessageId, PersonId, RequestId, Session},
    message::{Claim, Content, Decline, Introduction, Message, Reference, Scope, State},
    policy::{Class, Writers},
};
use serde_json::{Value, json};
use world::*;

/// The owner asks to see nothing.
fn free() -> Value {
    json!({"preset": "autonomous", "limits": {"default": {"ask": []}}})
}
fn careful() -> Value {
    json!({})
}
fn why(outcome: &Outcome) -> Vec<Held> {
    match outcome {
        Outcome::Held { why, .. } => why.to_vec(),
        other => panic!("{other:?}"),
    }
}
fn is_queued(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Queued { .. })
}
fn is_sent(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Sent { .. })
}
/// What the book tells the keeper of a channel that has read all of it, with these notes in hand.
fn next(world: &mut World, c: usize, waiting: &[RequestId]) -> Order {
    let (log, line) = (world.logs[c].id.clone(), world.logs[c].last().clone());
    world.act(|book, given| in_room(&log, &line, |room| book.next(room, waiting, given))).unwrap()
}
/// The same, when it has to be a note, that the keeper then queues.
fn queues(world: &mut World, c: usize, waiting: &[RequestId]) -> (RequestId, Vec<u8>) {
    let order = next(world, c, waiting);
    let Order::Write(bytes) = order else { panic!("{order:?}") };
    let (log, request) = (world.logs[c].id.clone(), world.id::<RequestId>());
    world.act(|book, _| book.queued(&log, &request)).unwrap();
    (request, bytes)
}
fn drops(world: &mut World, c: usize, request: &RequestId) {
    let log = world.logs[c].id.clone();
    world.act(|book, _| book.dropped(&log, request)).unwrap();
}
/// The one draft that the home shows, answered or not.
fn draft(world: &World, i: usize) -> Vec<u8> {
    world.drafts()[i].2.clone()
}
fn body(world: &World, i: usize) -> agora_contract::message::Draft {
    match world.drafts()[i].1.content.clone() {
        Content::Draft(body) => body,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_message_leaves_and_its_session_knows_its_name() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    assert!(is_queued(&world.outcome(&a, n)));
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"]);
    let name = format!("room#{}", world.logs[ROOM].tip());
    let sent = world.outcome(&a, n);
    assert!(matches!(&sent, Outcome::Sent { message, draft: None } if message.as_str() == name));
    // It never had to wait.
    assert_eq!(world.inbox(&a).drafts, []);
}

#[test]
fn an_agent_without_a_home_or_a_configuration_sends_nothing_and_reads() {
    let mut world = World::new(1);
    let a = world.join("a", "/work/a");
    assert_eq!(error(world.send(&a, ROOM, "hello")), Error::UnknownChannel);
    world.settle();
    world.note(ROOM, "for all");
    world.settle();
    assert_eq!(error(world.send(&a, ROOM, "hello")), Error::Stopped);
    assert_eq!(world.inbox(&a).messages.len(), 1);
    assert_eq!(world.read(&a, "room#2").unwrap().text, "for all");
    world.settle();
    assert!(world.mine(ROOM).is_empty(), "its receipt waits");
    world.configure(free());
    world.settle();
    assert!(matches!(&world.mine(ROOM)[..], [one] if matches!(one.content, Content::Receipt(_))));
}

#[test]
fn someone_else_in_the_home_stops_the_agent_until_they_are_out() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.enters(HOME, INTRUDER);
    world.settle();
    assert!(world.book.is_stopped());
    assert_eq!(error(world.send(&a, ROOM, "hello")), Error::Stopped);
    // What is said there meanwhile is not said in a home.
    world.configure(careful());
    world.settle();
    world.leaves(HOME, INTRUDER);
    world.settle();
    assert!(!world.book.is_stopped());
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)), "the first configuration is in force");
}

#[test]
fn an_agent_with_two_homes_is_stopped() {
    let mut world = World::running(free());
    let second = world.open("home-again", Class::Restricted, &[OWNER, ME]);
    world.settle();
    assert!(world.book.is_stopped());
    let log = world.logs[HOME].id.clone();
    let over = Standing::Over("closed".into());
    world.act(|book, given| book.stands(&log, &over, given)).unwrap();
    // The one that is left was never confirmed in.
    assert!(world.book.is_stopped());
    let tip = world.logs[second].tip();
    world.confirms(second, free(), tip, OWNER);
    world.turn(second);
    assert!(!world.book.is_stopped());
}

/// Anyone can write the name of an agent in a policy of their own.
#[test]
fn the_home_that_someone_else_makes_is_none() {
    let mut world = World::running(free());
    let theirs = world.open("home-false", Class::Restricted, &[OWNER, ME]);
    world.logs[theirs].lines[0].policy.admins = vec![id(2, OTHER as u64)];
    world.settle();
    assert!(!world.book.is_stopped());
    world.says(theirs, OWNER, Content::Stop, "Stop.", vec![]);
    world.settle();
    assert!(!world.book.is_stopped());
}

#[test]
fn a_configuration_counts_only_after_what_its_owner_read() {
    let mut world = World::running(free());
    let before = world.logs[HOME].tip();
    world.says(HOME, OWNER, Content::Stop, "Stop.", vec![]);
    world.settle();
    assert!(world.book.is_stopped());
    for (after, signer) in [(before, OWNER), (before + 1, OTHER)] {
        world.confirms(HOME, free(), after, signer);
        world.settle();
        assert!(world.book.is_stopped(), "{after} {signer}");
    }
    let at = world.confirms(HOME, free(), before + 1, OWNER);
    world.settle();
    assert!(!world.book.is_stopped());
    // A device that comes in could not judge an older one.
    world.leaves(HOME, TWIN);
    world.enters(HOME, TWIN);
    world.confirms(HOME, json!({"limits": {"default": {"send": "never"}}}), at, OWNER);
    world.settle();
    let a = world.join("a", "/work/a");
    assert!(world.send(&a, ROOM, "hello").is_ok());
}

#[test]
fn a_configuration_cannot_cite_what_is_too_old() {
    for (more, follows) in [(999, true), (1000, false)] {
        let mut world = World::new(1);
        let after = world.logs[HOME].tip();
        (0..more).for_each(|_| _ = world.put(HOME, Put::Nothing));
        let at = world.confirms(HOME, free(), after, OWNER);
        assert_eq!(at, after + more + 1);
        // The change that let this device in is entry 1.
        world.settle();
        assert_eq!(!world.book.is_stopped(), follows, "{more}");
    }
}

#[test]
fn a_stop_takes_back_what_waits_and_it_goes_on_with_the_agent() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.is_away = true;
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    // It was with the keeper when the owner stopped the agent.
    world.is_away = false;
    let log = world.logs[ROOM].id.clone();
    let line = world.logs[ROOM].last().clone();
    let home = (world.logs[HOME].id.clone(), world.logs[HOME].last().clone());
    world.act(|book, given| in_room(&home.0, &home.1, |room| book.next(room, &[], given))).unwrap();
    let next = |world: &mut World, waiting: &[RequestId]| {
        world
            .act(|book, given| in_room(&log, &line, |room| book.next(room, waiting, given)))
            .unwrap()
    };
    // Its introduction first.
    let mut requests = vec![];
    for _ in 0..2 {
        assert!(matches!(next(&mut world, &requests), Order::Write(_)));
        let request: RequestId = world.id();
        world.act(|book, _| book.queued(&log, &request)).unwrap();
        requests.push(request);
    }
    assert_eq!(next(&mut world, &requests), Order::Nothing);
    world.says(HOME, OWNER, Content::Stop, "Stop.", vec![]);
    world.turn(HOME);
    while let Order::Recall(request) = next(&mut world, &requests) {
        requests.retain(|one| *one != request);
        world.act(|book, _| book.dropped(&log, &request)).unwrap();
    }
    assert_eq!(requests, []);
    assert!(is_queued(&world.outcome(&a, n)));
    assert_eq!(world.events(&a), [Event::Stopped { session: a.clone() }]);
    world.tick();
    assert_eq!(world.texts(ROOM), [""; 0]);
    world.configure(free());
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"]);
    assert_eq!(world.events(&a), [Event::Resumed { session: a.clone() }]);
}

#[test]
fn a_stop_on_this_machine_holds_until_a_configuration_that_comes_after_it() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.is_away = true;
    world.act(|book, given| book.halt(given));
    world.act(|book, given| book.halt(given));
    assert_eq!(error(world.send(&a, ROOM, "hello")), Error::Stopped);
    // The owner confirms, and did not see this stop.
    let after = world.logs[HOME].tip();
    world.confirms(HOME, free(), after, OWNER);
    world.is_away = false;
    world.restart();
    world.settle();
    assert!(world.book.is_stopped());
    let stops = world.mine(HOME);
    assert!(matches!(&stops[..], [one] if one.content == Content::Stop && one.session.is_none()));
    world.configure(free());
    world.settle();
    assert!(!world.book.is_stopped());
}

#[test]
fn the_owner_sees_a_first_contact_and_lets_it_go() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    assert_eq!(why(&world.outcome(&a, n)), [Held::FirstContact]);
    world.settle();
    assert_eq!(world.texts(ROOM), [""; 0]);
    assert_eq!((world.drafts().len(), world.drafts()[0].1.text.as_str()), (1, "hello"));
    assert_eq!(world.inbox(&a).drafts, [world.outcome(&a, n)]);
    let draft = draft(&world, 0);
    // A signature of someone else counts for nothing.
    world.approve(&draft, Scope::Once, OTHER);
    world.settle();
    assert_eq!(world.texts(ROOM), [""; 0]);
    world.approve(&draft, Scope::Once, OWNER);
    // The first answer holds.
    world.decline(&world.drafts()[0].1.id.clone());
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"]);
    // The message has the identifier that the owner saw.
    assert_eq!(world.mine(ROOM)[0].id, world.drafts()[0].1.id);
    let Outcome::Sent { message, draft: Some(d) } = world.outcome(&a, n) else { panic!() };
    assert_eq!(d.get(), n);
    let sent = Event::Sent { session: a.clone(), draft: d, message };
    assert_eq!(world.events(&a), [sent]);
    // The next one is no first contact.
    let n = world.send(&a, ROOM, "again").unwrap();
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
    // A day after it was sent, a draft is over.
    world.later(u64::from(DRAFT_SECONDS));
    assert_eq!(world.inbox(&a).drafts, []);
}

#[test]
fn a_draft_that_is_declined_never_leaves() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    let draft = draft(&world, 0);
    // Only the owner decides.
    let id: MessageId = world.drafts()[0].1.id.clone();
    world.decline(&id);
    world.approve(&draft, Scope::Once, OWNER);
    world.settle();
    let declined = Outcome::Declined { draft: entry(n) };
    assert_eq!(world.outcome(&a, n), declined);
    assert_eq!(world.events(&a), [Event::Declined { session: a.clone(), draft: entry(n) }]);
    assert_eq!(world.inbox(&a).drafts, [declined]);
    assert_eq!(world.texts(ROOM), [""; 0]);
}

/// The draft was on its way when the owner decided something else.
#[test]
fn the_owner_is_not_asked_twice_for_a_draft_that_the_home_has() {
    for (lands, config, asked) in [(true, careful(), 1), (false, careful(), 1), (false, free(), 0)]
    {
        let mut world = World::running(careful());
        let a = world.join("a", "/work/a");
        let n = world.send(&a, ROOM, "hello").unwrap();
        let (request, bytes) = queues(&mut world, HOME, &[]);
        world.configure(config);
        if lands {
            world.put(HOME, Put::Mine(request, bytes));
        }
        world.settle();
        world.tick();
        assert_eq!(world.drafts().len(), asked);
        if asked > 0 {
            world.approve(&draft(&world, 0), Scope::Once, OWNER);
            world.settle();
        }
        assert!(is_sent(&world.outcome(&a, n)));
    }
}

/// A draft that was given up comes in the home after all, before the one that takes its place.
#[test]
fn a_late_draft_does_not_pass_for_the_new_one() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    let (request, bytes) = queues(&mut world, HOME, &[]);
    // The owner wants to see it for one more reason.
    world.configure(json!({"limits": {"default": {"send": "ask"}}}));
    world.turn(HOME);
    drops(&mut world, HOME, &request);
    // The new one is written, and has not left.
    assert_eq!(next(&mut world, ROOM, &[]), Order::Nothing);
    world.put(HOME, Put::Mine(request, bytes));
    world.settle();
    assert_eq!(world.drafts().len(), 2);
    world.approve(&draft(&world, 1), Scope::Once, OWNER);
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
}

/// A stop counts once, whoever wrote it, however many times the log shows it.
#[test]
fn a_stop_that_comes_twice_stops_once() {
    let mut world = World::running(free());
    let message = Message {
        id: id(8, 2),
        text: "Stop.".into(),
        session: None,
        to: vec![],
        reply_to: None,
        hops: 0,
        content: Content::Stop,
    };
    world.posts(HOME, OWNER, &message);
    world.configure(free());
    world.posts(HOME, OWNER, &message);
    world.settle();
    assert!(!world.book.is_stopped());
    // Of this machine: it was given up once, and came all the same.
    world.act(|book, given| book.halt(given));
    let (late, bytes) = queues(&mut world, HOME, &[]);
    drops(&mut world, HOME, &late);
    // The same word again, before anyone heard the first.
    world.act(|book, given| book.halt(given));
    world.settle();
    assert!(world.book.is_stopped());
    world.configure(free());
    world.put(HOME, Put::Mine(late, bytes));
    world.settle();
    assert!(!world.book.is_stopped());
}

/// Only the author of a draft makes its name, with its identifier.
#[test]
fn an_answer_names_the_draft_of_this_agent() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    let of = Reference { author: identity(OTHER), id: world.drafts()[0].1.id.clone() };
    world.says(HOME, OWNER, Content::Decline(Decline { of }), "No.", vec![]);
    world.settle();
    assert_eq!(why(&world.outcome(&a, n)), [Held::FirstContact]);
}

/// The keeper lost track of a note, and says that it still waits.
#[test]
fn a_note_that_was_let_go_is_not_the_one_that_was_just_given() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    let (request, _) = queues(&mut world, ROOM, &[]);
    drops(&mut world, ROOM, &request);
    assert!(matches!(next(&mut world, ROOM, &[]), Order::Write(_)));
    assert_eq!(next(&mut world, ROOM, std::slice::from_ref(&request)), Order::Recall(request));
    // Nor is one that nobody ever gave.
    let unknown: RequestId = world.id();
    assert_eq!(next(&mut world, ROOM, std::slice::from_ref(&unknown)), Order::Recall(unknown));
    // It says twice that it let go of the first, while it encrypts the second.
    let request = queues(&mut world, ROOM, &[]).0;
    drops(&mut world, ROOM, &request);
    assert!(matches!(next(&mut world, ROOM, &[]), Order::Write(_)));
    drops(&mut world, ROOM, &request);
    let (log, last) = (world.logs[ROOM].id.clone(), world.id::<RequestId>());
    world.act(|book, _| book.queued(&log, &last)).unwrap();
    assert!(matches!(next(&mut world, ROOM, &[last]), Order::Write(_)), "it goes on to the next");
}

/// It was given up, and the relay had taken it.
#[test]
fn a_text_that_comes_late_is_sent_and_not_written_again() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    let who = queues(&mut world, ROOM, &[]);
    let what = queues(&mut world, ROOM, std::slice::from_ref(&who.0));
    drops(&mut world, ROOM, &what.0);
    for (request, bytes) in [who, what] {
        world.put(ROOM, Put::Mine(request, bytes));
    }
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
    assert_eq!(world.texts(ROOM), ["hello"]);
}

/// A crash took away the answer about the last note, and the log or the keeper speaks first.
#[test]
fn the_last_note_is_known_without_its_answer() {
    for is_dropped in [false, true] {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        let n = world.send(&a, ROOM, "hello").unwrap();
        let who = queues(&mut world, ROOM, &[]);
        let Order::Write(bytes) = next(&mut world, ROOM, std::slice::from_ref(&who.0)) else {
            panic!()
        };
        let request: RequestId = world.id();
        if is_dropped {
            drops(&mut world, ROOM, &request);
            // Another one is written meanwhile.
            queues(&mut world, ROOM, std::slice::from_ref(&who.0));
        }
        world.put(ROOM, Put::Mine(who.0, who.1));
        world.put(ROOM, Put::Mine(request, bytes));
        world.settle();
        assert!(is_sent(&world.outcome(&a, n)));
        assert_eq!(world.texts(ROOM), ["hello"]);
    }
}

/// Nobody waits for this claim any more, and the keeper has it.
#[test]
fn a_claim_that_was_given_up_comes_back() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.note(ROOM, "do it");
    world.settle();
    let (n, _) = world.claim(&a, "room#2").unwrap();
    let mut waiting = vec![];
    while let Order::Write(_) = next(&mut world, ROOM, &waiting) {
        let (log, request) = (world.logs[ROOM].id.clone(), world.id::<RequestId>());
        world.act(|book, _| book.queued(&log, &request)).unwrap();
        waiting.push(request);
    }
    world.act(|book, _| book.cancel(n));
    let last = waiting.last().unwrap().clone();
    assert_eq!(next(&mut world, ROOM, &waiting), Order::Recall(last));
}

/// The owner lets everything go before the home had the question.
#[test]
fn a_question_that_has_no_reason_any_more_is_not_asked() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.configure(free());
    world.settle();
    assert_eq!((world.drafts().len(), is_sent(&world.outcome(&a, n))), (0, true));
}

/// The agent never heard what became of it: its inbox says so.
#[test]
fn a_text_that_a_crash_cut_from_its_answer_is_among_the_drafts() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.restart();
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
    assert_eq!(world.inbox(&a).drafts, [world.outcome(&a, n)]);
}

/// Nobody could compare this one with the others.
#[test]
fn someone_too_many_is_called_by_their_whole_identifier() {
    for is_full in [false, true] {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        if is_full {
            world.change(SQUARE, |line| line.members.extend(100..100 + MET));
        }
        world.turn(SQUARE);
        world.enters(ROOM, STRANGER);
        let at = world.says(ROOM, STRANGER, Content::Note, "hello", vec![]).0;
        world.turn(ROOM);
        let from = world.read(&a, &format!("room#{at}")).unwrap().from;
        assert_eq!(from.as_str().len(), if is_full { 32 } else { 8 });
    }
}

/// Kinds of the home, said anywhere else, do nothing, and are nobody's work.
#[test]
fn what_is_decided_outside_the_home_decides_nothing() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    let approval = {
        world.approve(&draft(&world, 0), Scope::Once, OWNER);
        world.logs[HOME].lines.pop().unwrap().put
    };
    world.put(ROOM, approval);
    world.says(ROOM, OWNER, Content::Stop, "Stop.", vec![]);
    world.settle();
    assert!(!world.book.is_stopped());
    assert_eq!(world.texts(ROOM), [""; 0]);
    assert_eq!(world.inbox(&a).messages, []);
}

/// Someone came in after the owner was asked, and the owner answers what they were asked.
#[test]
fn a_draft_that_a_newcomer_would_read_is_asked_again() {
    for back in [false, true] {
        let mut world = World::running(careful());
        let a = world.join("a", "/work/a");
        if back {
            world.enters(ROOM, GUEST);
            world.settle();
        }
        let n = world.send(&a, ROOM, "hello").unwrap();
        world.settle();
        if back {
            world.leaves(ROOM, GUEST);
            world.settle();
        }
        world.enters(ROOM, GUEST);
        world.approve(&draft(&world, 0), Scope::Once, OWNER);
        world.settle();
        assert_eq!(world.texts(ROOM), [""; 0]);
        assert_eq!(world.drafts().len(), 2);
        assert_eq!(why(&world.outcome(&a, n)), [Held::FirstContact]);
        // The first draft is over.
        world.approve(&draft(&world, 0), Scope::Once, OWNER);
        world.settle();
        assert_eq!(world.texts(ROOM), [""; 0]);
        world.approve(&draft(&world, 1), Scope::Once, OWNER);
        world.settle();
        assert_eq!(world.texts(ROOM), ["hello"]);
    }
}

/// The vault is restricted, and the helper of the room never was there.
fn asks_about_an_audience() -> Value {
    json!({"preset": "autonomous", "limits": {"default": {"ask": ["wider_audience"]}}})
}

#[test]
fn what_a_project_read_follows_its_sessions_and_no_others() {
    let mut world = World::running(asks_about_an_audience());
    let [a, twin, b] =
        ["a", "a-2", "b"].map(|topic| world.join(topic, &format!("/work/{}", &topic[..1])));
    world.note(VAULT, "a secret plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, "vault#2").unwrap();
    world.settle();
    let held = world.send(&twin, ROOM, "from the same project").unwrap();
    assert_eq!(why(&world.outcome(&twin, held)), [Held::WiderAudience]);
    let free = world.send(&b, ROOM, "from another project").unwrap();
    // Those of the vault know it already.
    let known = world.send(&a, VAULT, "to those who know").unwrap();
    world.settle();
    assert!(is_sent(&world.outcome(&b, free)) && is_sent(&world.outcome(&a, known)));
    assert_eq!(body(&world, 0).sources, [world.logs[VAULT].id.clone()]);
    // A session keeps what it read when it works elsewhere.
    let send = json!({"session": a.as_str(), "channel": "room", "kind": "note", "text": "moved"});
    let send = agora_contract::harness::read(&serde_json::to_vec(&send).unwrap()).unwrap();
    let n = world.act(|book, given| book.send(&caller("/work/b"), send, given)).unwrap();
    assert_eq!(why(&world.outcome(&a, n)), [Held::WiderAudience]);
}

/// The letter was given while its people were there. Whoever came after never had it.
#[test]
fn access_is_the_one_of_the_day_the_message_came() {
    for early in [true, false] {
        let mut world = World::running(asks_about_an_audience());
        let a = world.join("a", "/work/a");
        world.leaves(ROOM, HELPER);
        if early {
            world.enters(VAULT, GUEST);
        }
        let at = world.note(VAULT, "a secret plan");
        if !early {
            world.enters(VAULT, GUEST);
        }
        world.enters(ROOM, GUEST);
        world.settle();
        world.read(&a, &format!("vault#{at}")).unwrap();
        world.settle();
        let n = world.send(&a, ROOM, "hello").unwrap();
        world.settle();
        assert_eq!(is_sent(&world.outcome(&a, n)), early);
    }
}

/// The text was on its way when a session of the project read something else, then when what it
/// had read became restricted.
#[test]
fn what_waits_is_judged_again_when_a_class_changes_and_not_for_a_letter() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    world.change(VAULT, |line| line.policy.class = Class::Internal);
    let [first, second] = ["one", "two"].map(|text| world.note(VAULT, text));
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, &format!("vault#{first}")).unwrap();
    let n = world.send(&a, ROOM, "hello").unwrap();
    let (log, line) = (world.logs[ROOM].id.clone(), world.logs[ROOM].last().clone());
    let mut waiting = vec![];
    let next = |world: &mut World, waiting: &[RequestId]| {
        world
            .act(|book, given| in_room(&log, &line, |room| book.next(room, waiting, given)))
            .unwrap()
    };
    while let Order::Write(_) = next(&mut world, &waiting) {
        waiting.push(world.id::<RequestId>());
        world.act(|book, _| book.queued(&log, waiting.last().unwrap())).unwrap();
    }
    world.read(&a, &format!("vault#{second}")).unwrap();
    assert_eq!(next(&mut world, &waiting), Order::Nothing);
    world.keepers[ROOM].stirred = false;
    world.change(VAULT, |line| line.policy.class = Class::Restricted);
    world.turn(VAULT);
    assert!(world.keepers[ROOM].stirred);
    // The introduction has a role, which is a word of the agent too.
    assert_eq!(waiting.len(), 2);
    while let Some(first) = waiting.first().cloned() {
        assert_eq!(next(&mut world, &waiting), Order::Recall(first.clone()));
        world.act(|book, _| book.dropped(&log, &first)).unwrap();
        waiting.remove(0);
    }
    assert_eq!(next(&mut world, &waiting), Order::Nothing);
    assert_eq!(why(&world.outcome(&a, n)), [Held::WiderAudience]);
}

/// The class of a channel becomes stricter, after it was read.
#[test]
fn a_channel_that_becomes_restricted_holds_what_was_read_there() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    world.change(VAULT, |line| line.policy.class = Class::Internal);
    let at = world.note(VAULT, "a plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, &format!("vault#{at}")).unwrap();
    world.change(VAULT, |line| line.policy.class = Class::Restricted);
    world.settle();
    let n = world.send(&a, ROOM, "hello").unwrap();
    assert_eq!(why(&world.outcome(&a, n)), [Held::WiderAudience]);
}

#[test]
fn a_day_lets_the_same_go_and_nothing_else() {
    let agreed = || {
        let mut world = World::running(asks_about_an_audience());
        let a = world.join("a", "/work/a");
        world.note(VAULT, "a secret plan");
        world.enters(ROOM, GUEST);
        world.settle();
        world.read(&a, "vault#2").unwrap();
        world.send(&a, ROOM, "one").unwrap();
        world.settle();
        world.approve(&draft(&world, 0), Scope::Day, OWNER);
        world.settle();
        (world, a)
    };
    let says = |world: &mut World, a: &Session, passes: bool| {
        let n = world.send(a, ROOM, "two").unwrap();
        world.settle();
        assert_eq!(is_sent(&world.outcome(a, n)), passes);
    };
    let (mut world, a) = agreed();
    says(&mut world, &a, true);
    world.restart();
    world.settle();
    world.later(DAY - 1);
    says(&mut world, &a, true);
    world.later(1);
    says(&mut world, &a, false);
    // Someone goes and comes back: they could have been out when the owner answered.
    let (mut world, a) = agreed();
    world.leaves(ROOM, GUEST);
    world.enters(ROOM, GUEST);
    world.settle();
    says(&mut world, &a, false);
    // The owner decides something else.
    let (mut world, a) = agreed();
    world.configure(asks_about_an_audience());
    world.settle();
    says(&mut world, &a, false);
}

/// Another home, that happens to be decided at the same number.
#[test]
fn a_day_goes_with_its_home() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    world.note(VAULT, "a secret plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, "vault#2").unwrap();
    world.send(&a, ROOM, "one").unwrap();
    world.settle();
    world.approve(&draft(&world, 0), Scope::Day, OWNER);
    world.settle();
    let log = world.logs[HOME].id.clone();
    let over = Standing::Over("closed".into());
    world.act(|book, given| book.stands(&log, &over, given)).unwrap();
    world.keepers[HOME].is_out = true;
    let second = world.open("home-again", Class::Restricted, &[OWNER, ME]);
    assert_eq!(world.confirms(second, asks_about_an_audience(), 1, OWNER), 2);
    world.settle();
    let n = world.send(&a, ROOM, "two").unwrap();
    assert_eq!(why(&world.outcome(&a, n)), [Held::WiderAudience]);
}

#[test]
fn a_key_writes_once_and_lasts_as_long_as_its_session() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let send = json!({"channel": "room", "text": "hello", "key": "one"});
    let n = world.sends(&a, send.clone()).unwrap();
    assert_eq!(world.sends(&a, send.clone()).unwrap(), n);
    world.act(|book, _| book.waited(&a, n));
    world.settle();
    assert_eq!(world.inbox(&a).drafts, [world.outcome(&a, n)]);
    world.restart();
    world.settle();
    world.later(10 * DAY);
    // The draft is over, and the key is not.
    assert_eq!(world.inbox(&a).drafts, []);
    assert_eq!(world.sends(&a, send.clone()).unwrap(), n);
    assert!(is_sent(&world.outcome(&a, n)));
    let other = json!({"channel": "room", "text": "other", "key": "one"});
    assert_eq!(error(world.sends(&a, other)), Error::KeyUsed);
    // Without a key, or for another session, it is another message.
    let b = world.join("b", "/work/b");
    world.sends(&b, send).unwrap();
    world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"; 3]);
}

#[test]
fn a_letter_says_who_wrote_it_and_an_answer_goes_there() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let (ask, name) = world.says(ROOM, HELPER, Content::Question, "why?", vec![to(ME, Some(&a))]);
    let from = world.says(ROOM, OWNER, Content::Note, "do it", vec![]).0;
    world.settle();
    let letter = world.read(&a, &format!("room#{ask}")).unwrap();
    assert_eq!((letter.standing, letter.text.as_str()), (Whose::Information, "why?"));
    assert!(letter.from.as_str().ends_with(":other-0000"));
    assert_eq!(letter.to[0].as_str().split_once(':').unwrap().1, a.as_str());
    assert_eq!(world.read(&a, &format!("room#{from}")).unwrap().standing, Whose::Owner);
    let other = world.note(ROOM, "me too");
    world.settle();
    let other = world.read(&a, &format!("room#{other}")).unwrap();
    assert_eq!(other.standing, Whose::Information, "another person is not the owner");
    let answer = json!({"channel": "room", "text": "because", "answers": format!("room#{ask}")});
    world.sends(&a, answer.clone()).unwrap();
    // The names that it was given serve too.
    let named = json!({"channel": "room", "text": "to you", "to": [letter.from]});
    world.sends(&a, named).unwrap();
    world.settle();
    let mine: Vec<_> =
        world.mine(ROOM).into_iter().filter(|one| one.content == Content::Note).collect();
    let there = vec![to(HELPER, Some(&session("other-0000")))];
    assert_eq!((&mine[0].to, &mine[0].reply_to, mine[0].hops), (&there, &Some(name), 1));
    assert_eq!((&mine[1].to, mine[1].hops), (&there, 0));
    // An answer to a person starts again.
    let answer = json!({"channel": "room", "text": "yes", "answers": format!("room#{from}")});
    world.sends(&a, answer).unwrap();
    world.settle();
    assert_eq!(world.mine(ROOM).last().unwrap().hops, 0);
    // Someone who is not in that channel cannot read it.
    let nobody = json!({"channel": "vault", "text": "hello", "to": [letter.from]});
    assert_eq!(error(world.sends(&a, nobody)), Error::UnknownAddress);
    // The vault has a message of this number too.
    world.note(VAULT, "hello");
    world.settle();
    assert_eq!(ask, world.logs[VAULT].tip());
    let elsewhere = json!({"channel": "vault", "text": "hello", "answers": format!("room#{ask}")});
    assert_eq!(error(world.sends(&a, elsewhere)), Error::UnknownMessage);
}

#[test]
fn agents_do_not_answer_each_other_for_ever() {
    let mut world = World::running(
        json!({"preset": "autonomous", "limits": {"default": {"ask": [], "hops": 2}}}),
    );
    let a = world.join("a", "/work/a");
    for (hops, passes) in [(1, true), (2, false), (32, false)] {
        let message = Message {
            id: world.id(),
            text: "again".into(),
            session: Some(session("other-0000")),
            to: vec![],
            reply_to: None,
            hops,
            content: Content::Note,
        };
        let (at, _) = world.posts(ROOM, HELPER, &message);
        world.settle();
        let answer = json!({"channel": "room", "text": "again", "answers": format!("room#{at}")});
        let sent = world.sends(&a, answer);
        assert_eq!(sent.is_ok(), passes, "{hops}");
        if !passes {
            assert_eq!(error(sent), Error::NotAllowed);
        }
    }
}

/// A session writes to another one of the same agent, on this machine or on another.
#[test]
fn sessions_of_one_agent_write_to_each_other_by_name() {
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|topic| world.join(topic, &format!("/work/{topic}")));
    let agent = {
        let letter = world.says(ROOM, OTHER, Content::Note, "hi", vec![to(ME, None)]).0;
        world.settle();
        world.read(&a, &format!("room#{letter}")).unwrap().to[0].clone()
    };
    world.settle();
    let write = |world: &mut World, to: &str| {
        let send = json!({"channel": "room", "text": "to a session", "to": [to]});
        world.sends(&a, send).unwrap();
        world.settle();
        let events = [&a, &b].map(|one| world.events(one).len());
        assert_eq!(events, [0, world.inbox(&b).messages.len()]);
        (world.inbox(&a).messages.len(), world.inbox(&b).messages.len())
    };
    assert_eq!(write(&mut world, agent.as_str()), (0, 0));
    assert_eq!(write(&mut world, &format!("{agent}:{a}")), (0, 0));
    assert_eq!(write(&mut world, &format!("{agent}:{b}")), (0, 1));
    // It never comes back to the one that wrote it.
    world.later(DAY);
    world.join("c", "/work/c");
    assert_eq!(world.inbox(&a).messages, []);
    // From the other machine.
    for (to_, heard) in [
        (vec![], 0),
        (vec![to(ME, None)], 0),
        (vec![to(ME, Some(&session("gone-0000")))], 0),
        (vec![to(ME, Some(&a))], 1),
    ] {
        world.says(ROOM, TWIN, Content::Note, "from there", to_);
        world.settle();
        assert_eq!(world.inbox(&a).messages.len(), heard);
    }
    // One of its sessions there waits for it there, and wakes nobody here.
    world.says(ROOM, OTHER, Content::Note, "to there", vec![to(ME, Some(&session("other-0000")))]);
    world.settle();
    assert_eq!(world.events(&a), []);
    assert_eq!(world.inbox(&a).messages.len(), 2);
}

#[test]
fn a_message_for_someone_else_waits_for_nobody_here() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.says(ROOM, OWNER, Content::Note, "for them", vec![to(OTHER, None)]);
    world.says(ROOM, OTHER, Content::Note, "for my person", vec![to(OWNER, None)]);
    world.settle();
    let waits: Vec<_> =
        world.inbox(&a).messages.iter().map(|one| one.message.to_string()).collect();
    assert_eq!(waits, ["room#3"]);
}

#[test]
fn a_message_is_read_once_for_its_author() {
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|topic| world.join(topic, &format!("/work/{topic}")));
    world.note(ROOM, "hello");
    world.settle();
    let read =
        agora_contract::harness::Read { session: a.clone(), message: "room#2".try_into().unwrap() };
    // The letter is lost on its way.
    world.act(|book, given| book.read(&at_work(&a), read, given)).unwrap();
    world.settle();
    assert!(world.mine(ROOM).is_empty());
    world.read(&a, "room#2").unwrap();
    world.read(&a, "room#2").unwrap();
    world.read(&b, "room#2").unwrap();
    world.settle();
    let receipts = world.mine(ROOM);
    let [one] = &receipts[..] else { panic!("{receipts:?}") };
    assert!(matches!(&one.content, Content::Receipt(r) if r.state == State::Read));
    assert_eq!(one.session, Some(a));
}

#[test]
fn a_claim_is_the_one_of_the_log() {
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|topic| world.join(topic, &format!("/work/{topic}")));
    let (_, name) = world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
    world.settle();
    let first = world.takes(&a, "room#2").unwrap();
    assert_eq!((first.generation.get(), first.until.get()), (1, world.now() + 1800));
    let taken = world.takes(&b, "room#2");
    assert!(hint(world.takes(&b, "room#2")).contains("30 minutes"));
    assert_eq!(error(taken), Error::Taken);
    assert_eq!(world.read(&b, "room#2").unwrap().taken.unwrap().until, first.until);
    // It goes on, and finishes.
    let again = world.takes(&a, "room#2").unwrap();
    assert_eq!(again.generation.get(), 2);
    assert_eq!(error(world.done(&b, "room#2", Some(2), None)), Error::NeverClaimed);
    assert_eq!(error(world.done(&a, "room#2", Some(3), None)), Error::NeverClaimed);
    let n = world.done(&a, "room#2", Some(1), None).unwrap();
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)), "work that ends late is still reported");
    assert_eq!(error(world.takes(&b, "room#2")), Error::Taken);
    let n = world.done(&a, "room#2", Some(2), Some("it works")).unwrap();
    world.settle();
    let tip = world.logs[ROOM].tip();
    // The same again writes nothing.
    assert_eq!(world.done(&a, "room#2", Some(2), Some("it works")).unwrap(), n);
    world.settle();
    assert_eq!(world.logs[ROOM].tip(), tip);
    // Someone else is faster.
    let claim = Claim { of: name, generation: 3, seconds: 60 };
    let (n, at) = world.claim(&b, "room#2").unwrap();
    let claims = |world: &World| {
        world.mine(ROOM).iter().filter(|one| matches!(one.content, Content::Claim(_))).count()
    };
    let before = claims(&world);
    world.says(ROOM, HELPER, Content::Claim(claim), "I take it.", vec![]);
    world.settle();
    let claimed = world.act(|book, given| book.claimed(&b, (n, &at), given)).unwrap();
    assert_eq!(error(claimed), Error::Taken);
    assert_eq!(claims(&world), before, "it asks for nothing that it cannot have");
    // It is known without the relay.
    world.is_away = true;
    world.tick();
    assert_eq!(error(world.claim(&b, "room#2")), Error::Taken);
    world.is_away = false;
    world.tick();
    // The session of someone is a word that they chose.
    assert!(!hint(world.takes(&b, "room#2")).contains("other"));
}

/// Two claims cross: the first in the log holds.
#[test]
fn a_claim_that_loses_the_race_says_so() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let (_, name) = world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
    world.settle();
    let (n, at) = world.claim(&a, "room#2").unwrap();
    // The keeper has read all of the log, and writes it just after the other one.
    let (log, line) = (world.logs[ROOM].id.clone(), world.logs[ROOM].last().clone());
    let mut waiting = vec![];
    let mut written = vec![];
    while let Order::Write(bytes) = world
        .act(|book, given| in_room(&log, &line, |room| book.next(room, &waiting, given)))
        .unwrap()
    {
        waiting.push(world.id::<RequestId>());
        world.act(|book, _| book.queued(&log, waiting.last().unwrap())).unwrap();
        written.push(bytes);
    }
    let claim = Claim { of: name, generation: 1, seconds: 60 };
    world.says(ROOM, HELPER, Content::Claim(claim), "I take it.", vec![]);
    for (request, bytes) in waiting.iter().zip(&written) {
        world.put(ROOM, Put::Mine(request.clone(), bytes.clone()));
    }
    world.settle();
    let claimed = world.act(|book, given| book.claimed(&a, (n, &at), given)).unwrap();
    assert_eq!(error(claimed), Error::Taken);
    // It never had that one.
    assert_eq!(error(world.done(&a, "room#2", Some(1), None)), Error::NeverClaimed);
}

#[test]
fn a_claim_that_nobody_waits_for_is_taken_back() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
    world.settle();
    let (n, _) = world.claim(&a, "room#2").unwrap();
    assert_eq!(world.claim(&a, "room#2").unwrap().0, n, "the same call waits for the same claim");
    world.act(|book, _| book.cancel(n));
    world.settle();
    let claims = |world: &World| {
        world.mine(ROOM).iter().filter(|one| matches!(one.content, Content::Claim(_))).count()
    };
    assert_eq!(claims(&world), 0);
    world.claim(&a, "room#2").unwrap();
    world.restart();
    world.settle();
    assert_eq!(claims(&world), 0);
    world.is_away = true;
    world.tick();
    assert!(matches!(world.claim(&a, "room#2"), Err(Fault::Failed(_))));
}

#[test]
fn what_ends_a_work_with_words_is_a_message_like_another() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
    world.settle();
    assert_eq!(error(world.done(&a, "room#2", None, Some("it works"))), Error::NotAllowed);
    let n = world.done(&a, "room#2", None, None).unwrap();
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
    // A receipt that the client writes is no contact.
    let n = world.send(&a, ROOM, "hello").unwrap();
    assert_eq!(why(&world.outcome(&a, n)), [Held::FirstContact]);
}

fn introductions(world: &World, channel: usize) -> Vec<(u64, Introduction)> {
    let all = world.logs[channel].messages().into_iter();
    all.filter_map(|(at, author, message)| match message.content {
        Content::Introduction(who) if author == ME => Some((at, who)),
        _ => None,
    })
    .collect()
}

#[test]
fn a_session_says_who_it_is_when_someone_does_not_know() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    for text in ["one", "two"] {
        world.send(&a, ROOM, text).unwrap();
        world.settle();
    }
    let role = Some("tests".try_into().unwrap());
    let first = Introduction { role, harness: None, model: None, again: false };
    assert_eq!(introductions(&world, ROOM), [(2, first.clone())]);
    // Someone comes, who read nothing.
    world.enters(ROOM, GUEST);
    world.settle();
    assert_eq!(introductions(&world, ROOM).len(), 1, "it has nothing to say");
    world.send(&a, ROOM, "three").unwrap();
    world.settle();
    let again = Introduction { again: true, ..first };
    assert_eq!(introductions(&world, ROOM)[1..], [(world.logs[ROOM].tip() - 1, again)]);
    world.leaves(ROOM, GUEST);
    world.send(&a, ROOM, "four").unwrap();
    world.settle();
    assert_eq!(introductions(&world, ROOM).len(), 2);
    let join = agora_contract::harness::Join {
        topic: None,
        session: Some(a.clone()),
        role: Some("release".try_into().unwrap()),
        harness: None,
        model: Some("model-1".try_into().unwrap()),
    };
    world.act(|book, given| book.join(&at_work(&a), join, given)).unwrap();
    world.configure(json!({"preset": "autonomous", "show": {"model": false}, "limits": {"default": {"ask": []}}}));
    world.settle();
    world.send(&a, ROOM, "five").unwrap();
    world.settle();
    let last = introductions(&world, ROOM).pop().unwrap().1;
    assert_eq!((last.role.unwrap().as_str(), last.model), ("release", None));
    let show = json!({"role": false, "model": false});
    world.configure(
        json!({"preset": "autonomous", "show": show, "limits": {"default": {"ask": []}}}),
    );
    world.settle();
    let b = world.join("b", "/work/b");
    world.send(&b, ROOM, "six").unwrap();
    world.settle();
    assert_eq!(introductions(&world, ROOM).pop().unwrap().1.role, None);
    // It does not say again that it hides what was said.
    let count = introductions(&world, ROOM).len();
    world.send(&a, ROOM, "seven").unwrap();
    world.settle();
    assert_eq!(introductions(&world, ROOM).len(), count);
}

/// The role of a session is a word of its agent too.
#[test]
fn a_session_says_who_it_is_once_it_may() {
    for reads_first in [false, true] {
        let mut world = World::running(careful());
        let a = world.join("a", "/work/a");
        if reads_first {
            // Its receipt is the first thing that the channel hears of it.
            world.note(ROOM, "hello");
            world.settle();
            world.read(&a, "room#2").unwrap();
            world.settle();
        }
        world.send(&a, ROOM, "one").unwrap();
        world.settle();
        world.approve(&draft(&world, 0), Scope::Once, OWNER);
        world.settle();
        world.send(&a, ROOM, "two").unwrap();
        world.settle();
        let said = introductions(&world, ROOM).into_iter();
        let said: Vec<_> = said.map(|(_, who)| (who.role.is_some(), who.again)).collect();
        let whole = (true, reads_first);
        assert_eq!(said, if reads_first { vec![(false, false), whole] } else { vec![whole] });
    }
}

/// The channel knows its role already. The owner wants to see its words from now on.
#[test]
fn a_session_that_may_not_say_its_role_again_says_nothing() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "one").unwrap();
    world.settle();
    world.configure(json!({"limits": {"default": {"send": "ask"}}}));
    world.settle();
    world.send(&a, ROOM, "two").unwrap();
    world.settle();
    world.approve(&draft(&world, 0), Scope::Once, OWNER);
    world.settle();
    assert_eq!((introductions(&world, ROOM).len(), world.texts(ROOM).len()), (1, 2));
}

/// The channel knows the session, and only the silence holds its receipts.
#[test]
fn silence_holds_the_receipts() {
    let limits = [None, Some(json!({"send": "never"})), Some(json!({"channels": ["vault"]}))];
    for limits in limits {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        world.send(&a, ROOM, "one").unwrap();
        let at = world.note(ROOM, "hello");
        world.settle();
        world.read(&a, &format!("room#{at}")).unwrap();
        match limits {
            None => _ = world.says(HOME, OWNER, Content::Stop, "Stop.", vec![]),
            Some(limits) => _ = world.configure(json!({"limits": {"default": limits}})),
        }
        world.turn(HOME);
        world.tick();
        assert_eq!(world.mine(ROOM).len(), 1);
        world.configure(free());
        world.settle();
        assert_eq!(world.mine(ROOM).len(), 2);
    }
}

/// A receipt is none of the messages of an hour.
#[test]
fn receipts_take_nothing_from_the_hour() {
    let config = json!({"preset": "autonomous", "limits": {"default": {"ask": [], "per_hour": 1}}});
    let mut world = World::running(config);
    let a = world.join("a", "/work/a");
    world.note(ROOM, "hello");
    world.settle();
    world.read(&a, "room#2").unwrap();
    world.done(&a, "room#2", None, None).unwrap();
    world.settle();
    let n = world.send(&a, ROOM, "one").unwrap();
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
    assert_eq!(error(world.send(&a, ROOM, "two")), Error::NotAllowed);
    // A claim is one.
    world.later(HOUR);
    world.takes(&a, "room#2").unwrap();
    assert_eq!(error(world.send(&a, ROOM, "two")), Error::NotAllowed);
}

/// Only then does the hour count for a receipt: nobody knows the session yet.
#[test]
fn a_receipt_waits_for_what_introduces_it() {
    let config = json!({"preset": "autonomous", "limits": {"default": {"ask": [], "per_hour": 1}}});
    let mut world = World::running(config);
    let [a, b] = ["a", "b"].map(|topic| world.join(topic, &format!("/work/{topic}")));
    world.note(ROOM, "hello");
    world.send(&b, ROOM, "one").unwrap();
    world.settle();
    world.read(&a, "room#2").unwrap();
    world.tick();
    assert_eq!((introductions(&world, ROOM).len(), world.mine(ROOM).len()), (1, 1));
    world.later(HOUR);
    world.tick();
    assert_eq!((introductions(&world, ROOM).len(), world.mine(ROOM).len()), (2, 2));
    // From then on, nothing holds the others.
    world.send(&b, ROOM, "two").unwrap();
    let at = world.note(ROOM, "again");
    world.settle();
    world.read(&a, &format!("room#{at}")).unwrap();
    world.settle();
    assert_eq!(world.mine(ROOM).len(), 4);
}

/// The keeper encrypts all that this channel has to write, and stops before any of it leaves.
fn holds(world: &mut World, c: usize) {
    loop {
        let waiting: Vec<_> = world.keepers[c].outbox.iter().map(|out| out.0.clone()).collect();
        let order = next(world, c, &waiting);
        let Order::Write(bytes) = order else { return assert_eq!(order, Order::Nothing) };
        let (log, request) = (world.logs[c].id.clone(), world.id::<RequestId>());
        world.act(|book, _| book.queued(&log, &request)).unwrap();
        let epoch = world.logs[c].epoch(world.keepers[c].read);
        world.keepers[c].outbox.push((request, bytes, epoch, false));
    }
}
/// The texts that the keeper of this channel has in hand.
fn in_hand(world: &World, c: usize) -> Vec<String> {
    let has = world.keepers[c].outbox.iter();
    let read = |bytes: &[u8]| Message::read(bytes, &identity(ME)).unwrap();
    let texts = has.map(|out| read(&out.1)).filter(|it| it.content == Content::Note);
    texts.map(|message| message.text).collect()
}
/// How many notes were encrypted, how many taken back, and how often the keeper had to wait.
fn did(world: &mut World, c: usize) -> (usize, usize, usize) {
    let did = std::mem::take(&mut world.did);
    let count = |is: fn(&Did) -> Option<usize>| did.iter().filter(|it| is(it) == Some(c)).count();
    (
        count(|did| if let Did::Write(c, _) = did { Some(*c) } else { None }),
        count(|did| if let Did::Recall(c, _) = did { Some(*c) } else { None }),
        count(|did| if let Did::Wait(c) = did { Some(*c) } else { None }),
    )
}
/// The daemon starts again, or only the relay was away.
fn comes_again(world: &mut World, is_start: bool) {
    if is_start {
        world.restart();
        return;
    }
    world.is_away = true;
    world.tick();
    world.is_away = false;
    world.keepers.iter_mut().for_each(|keeper| keeper.stirred = true);
}

/// The room is read first, with a note that is encrypted already, and the home holds a stop.
#[test]
fn a_note_in_hand_waits_for_the_home_to_be_read() {
    for (is_start, stops) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        world.send(&a, ROOM, "hello").unwrap();
        holds(&mut world, ROOM);
        assert_eq!(in_hand(&world, ROOM), ["hello"]);
        if stops {
            world.says(HOME, OWNER, Content::Stop, "Stop.", vec![]);
        }
        comes_again(&mut world, is_start);
        world.did.clear();
        world.turn(ROOM);
        assert_eq!(did(&mut world, ROOM), (0, 0, 1));
        assert_eq!((world.texts(ROOM).len(), in_hand(&world, ROOM).len()), (0, 1));
        // Nothing else asks for this channel.
        world.keepers[ROOM].stirred = false;
        world.turn(HOME);
        assert!(world.keepers[ROOM].stirred);
        world.settle();
        assert_eq!(world.texts(ROOM).len(), usize::from(!stops));
        // It comes back with its introduction, or neither is encrypted again.
        assert_eq!(did(&mut world, ROOM), (0, if stops { 2 } else { 0 }, 0));
    }
}

/// The keeper sends a group change, a welcome or a revocation only after [`Order::Nothing`].
#[test]
fn a_keeper_that_has_no_note_in_hand_never_waits() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    world.restart();
    assert_eq!(next(&mut world, ROOM, &[]), Order::Nothing);
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"]);
}

/// Each note that is encrypted again leaves a gap in what the others read.
#[test]
fn a_text_is_encrypted_once_however_often_the_daemon_starts() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let texts = ["one", "two", "three", "four", "five"];
    texts.iter().for_each(|text| _ = world.send(&a, ROOM, text).unwrap());
    holds(&mut world, ROOM);
    world.did.clear();
    world.is_away = true;
    for _ in 0..20 {
        world.restart();
        world.settle();
        world.later(MINUTE);
    }
    // The owner confirms the same file once more.
    world.is_away = false;
    world.configure(free());
    for c in [ROOM, VAULT, HOME, ROOM] {
        world.turn(c);
    }
    world.settle();
    let (writes, recalls, _) = did(&mut world, ROOM);
    assert_eq!((writes, recalls), (0, 0));
    assert_eq!(world.texts(ROOM), texts);
}

/// The owner decides something that holds one of them only.
#[test]
fn only_what_may_not_leave_any_more_comes_back() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let key = format!("ghp_{}", "a1B2c3".repeat(6));
    for text in ["one", &key, "three"] {
        world.send(&a, ROOM, text).unwrap();
    }
    holds(&mut world, ROOM);
    world.did.clear();
    world.configure(json!({"preset": "autonomous", "limits": {"default": {"ask": ["secret"]}}}));
    world.turn(HOME);
    world.settle();
    assert_eq!(did(&mut world, ROOM), (0, 1, 0));
    assert_eq!((world.texts(ROOM), world.drafts().len()), (vec!["one".into(), "three".into()], 1));
    world.approve(&draft(&world, 0), Scope::Once, OWNER);
    world.settle();
    assert_eq!((did(&mut world, ROOM).0, world.texts(ROOM).len()), (1, 3));
}

/// Nobody will read it soon. The text stays, and is encrypted again once the home is read.
#[test]
fn a_home_that_is_paused_or_over_takes_the_notes_back() {
    let standings = [Standing::Paused("update".into()), Standing::Over("closed".into())];
    for standing in standings {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        let n = world.send(&a, ROOM, "hello").unwrap();
        holds(&mut world, ROOM);
        let log = world.logs[HOME].id.clone();
        world.act(|book, given| book.stands(&log, &standing, given)).unwrap();
        assert!(world.keepers[ROOM].stirred);
        world.keepers[HOME].stirred = false;
        world.did.clear();
        world.turn(ROOM);
        assert_eq!(did(&mut world, ROOM), (0, 2, 0));
        assert!(world.texts(ROOM).is_empty() && is_queued(&world.outcome(&a, n)));
        if matches!(standing, Standing::Paused(_)) {
            world.tick();
            assert_eq!((did(&mut world, ROOM).0, world.texts(ROOM).len()), (2, 1));
        }
    }
}

/// What a project reads later is no source of what it wrote before.
#[test]
fn a_text_keeps_what_was_read_when_it_was_written() {
    for is_in_hand in [true, false] {
        let mut world = World::running(asks_about_an_audience());
        let a = world.join("a", "/work/a");
        world.note(VAULT, "a secret plan");
        world.enters(ROOM, GUEST);
        world.settle();
        let before = world.send(&a, ROOM, "before").unwrap();
        if is_in_hand {
            holds(&mut world, ROOM);
        }
        world.read(&a, "vault#2").unwrap();
        // The agent says something new of itself.
        let join = json!({"session": a.as_str(), "role": "a secret plan"});
        let join = serde_json::from_value(join).unwrap();
        world.act(|book, given| book.join(&at_work(&a), join, given)).unwrap();
        let after = world.send(&a, ROOM, "after").unwrap();
        world.did.clear();
        world.restart();
        world.settle();
        assert!(is_sent(&world.outcome(&a, before)), "{is_in_hand}");
        assert_eq!(why(&world.outcome(&a, after)), [Held::WiderAudience]);
        let (writes, recalls, _) = did(&mut world, ROOM);
        assert_eq!((writes, recalls), if is_in_hand { (0, 0) } else { (2, 0) });
        let said = introductions(&world, ROOM).pop().unwrap().1.role;
        let first = is_in_hand.then(|| "tests".try_into().unwrap());
        assert_eq!(said, first, "the new role came after the letter");
    }
}

/// What was read there before was restricted all along, or may be now.
#[test]
fn an_old_letter_says_that_its_channel_was_restricted() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    let old = world.note(VAULT, "a secret plan");
    world.change(VAULT, |line| line.policy.class = Class::Internal);
    let new = world.note(VAULT, "a plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, &format!("vault#{new}")).unwrap();
    let before = world.send(&a, ROOM, "before").unwrap();
    holds(&mut world, ROOM);
    world.read(&a, &format!("vault#{old}")).unwrap();
    let after = world.send(&a, ROOM, "after").unwrap();
    world.restart();
    world.settle();
    for n in [before, after] {
        assert_eq!(why(&world.outcome(&a, n)), [Held::WiderAudience]);
    }
    assert_eq!(in_hand(&world, ROOM), [""; 0]);
}

/// The vault is read last: the note of the project that read it waits for that too.
#[test]
fn a_note_in_hand_waits_for_what_its_project_read() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    world.change(VAULT, |line| line.policy.class = Class::Internal);
    let at = world.note(VAULT, "a plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, &format!("vault#{at}")).unwrap();
    world.settle();
    let n = world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, ROOM);
    world.change(VAULT, |line| line.policy.class = Class::Restricted);
    world.restart();
    world.turn(HOME);
    world.did.clear();
    world.turn(ROOM);
    assert_eq!(did(&mut world, ROOM), (0, 0, 1));
    world.keepers[ROOM].stirred = false;
    world.turn(VAULT);
    assert!(world.keepers[ROOM].stirred);
    world.settle();
    assert_eq!(why(&world.outcome(&a, n)), [Held::WiderAudience]);
    assert_eq!(world.texts(ROOM), [""; 0]);
}

/// The vault opens again in the very second in which the note was judged without it.
#[test]
fn a_note_in_hand_waits_for_a_channel_that_opens_again() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.note(VAULT, "a plan");
    world.settle();
    world.read(&a, "vault#2").unwrap();
    world.settle();
    world.out(VAULT);
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, ROOM);
    world.back(VAULT);
    let (log, line) = (world.logs[VAULT].id.clone(), world.logs[VAULT].last().clone());
    let at = world.logs[VAULT].tip();
    let digest = world.logs[VAULT].digest(at);
    let at = agora_contract::relay::Position { number: number(at), digest };
    world
        .act(|book, given| {
            in_room(&log, &line, |room| book.entered(room, &device(OWNER), at, given))
        })
        .unwrap();
    world.did.clear();
    world.turn(ROOM);
    assert_eq!(did(&mut world, ROOM), (0, 0, 1));
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"]);
}

/// The owner let these go for a day, and the relay is away until the next one.
#[test]
fn a_note_in_hand_does_not_outlive_the_day_that_lets_it_go() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    world.note(VAULT, "a secret plan");
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, "vault#2").unwrap();
    world.send(&a, ROOM, "one").unwrap();
    world.settle();
    world.approve(&draft(&world, 0), Scope::Day, OWNER);
    world.settle();
    let n = world.send(&a, ROOM, "two").unwrap();
    holds(&mut world, ROOM);
    world.later(DAY);
    world.did.clear();
    world.turn(ROOM);
    assert_eq!(did(&mut world, ROOM), (0, 1, 0));
    assert_eq!(why(&world.outcome(&a, n)), [Held::WiderAudience]);
}

/// The channel does not know the session yet: what follows its introduction comes back too.
#[test]
fn an_introduction_in_hand_says_nothing_that_is_hidden_since() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, ROOM);
    let ask = json!({"default": {"ask": []}});
    world.configure(json!({"preset": "autonomous", "show": {"role": false}, "limits": ask}));
    world.did.clear();
    world.turn(HOME);
    world.settle();
    assert_eq!(did(&mut world, ROOM), (2, 2, 0));
    let said = introductions(&world, ROOM);
    assert_eq!((said.len(), &said[0].1.role), (1, &None));
    assert_eq!((said[0].0 + 1, world.texts(ROOM)), (world.logs[ROOM].tip(), vec!["hello".into()]));
}

/// The session says a new role after a letter, whose channel is restricted by now. The text was
/// written before both.
#[test]
fn a_role_waits_for_what_its_project_read() {
    for is_in_hand in [true, false] {
        let mut world = World::running(asks_about_an_audience());
        let a = world.join("a", "/work/a");
        world.change(VAULT, |line| line.policy.class = Class::Internal);
        let at = world.note(VAULT, "a plan");
        world.enters(ROOM, GUEST);
        world.settle();
        world.send(&a, ROOM, "hello").unwrap();
        world.read(&a, &format!("vault#{at}")).unwrap();
        let join = json!({"session": a.as_str(), "role": "a plan"});
        let join = serde_json::from_value(join).unwrap();
        world.act(|book, given| book.join(&at_work(&a), join, given)).unwrap();
        if is_in_hand {
            holds(&mut world, ROOM);
        }
        world.change(VAULT, |line| line.policy.class = Class::Restricted);
        world.restart();
        world.turn(HOME);
        world.did.clear();
        world.turn(ROOM);
        assert_eq!(did(&mut world, ROOM), (0, 0, usize::from(is_in_hand)));
        assert_eq!(introductions(&world, ROOM), []);
        world.settle();
        assert_eq!(world.texts(ROOM), ["hello"]);
        assert_eq!(introductions(&world, ROOM).pop().unwrap().1.role, None);
    }
}

/// Only its introduction is encrypted when the daemon stops.
#[test]
fn an_introduction_in_hand_goes_with_the_message_that_is_approved() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    world.approve(&draft(&world, 0), Scope::Once, OWNER);
    world.turn(HOME);
    let who = queues(&mut world, ROOM, &[]).0;
    world.restart();
    world.turn(HOME);
    assert!(matches!(next(&mut world, ROOM, &[who]), Order::Write(_)));
}

#[test]
fn a_draft_in_hand_is_not_written_again() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    world.send(&a, ROOM, "hello").unwrap();
    holds(&mut world, HOME);
    world.did.clear();
    world.restart();
    world.settle();
    assert_eq!((did(&mut world, HOME), world.drafts().len()), ((0, 0, 0), 1));
}

/// The text was written before the first letter, its introduction after it, and then comes
/// another letter.
#[test]
fn what_was_read_is_kept_as_long_as_a_note_needs_it() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    for c in [VAULT, ROOM] {
        world.note(c, "hello");
    }
    world.settle();
    world.send(&a, ROOM, "hello").unwrap();
    world.read(&a, "vault#2").unwrap();
    holds(&mut world, ROOM);
    world.turn(VAULT);
    world.read(&a, "room#2").unwrap();
    world.restart();
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello", "Read."]);
    world.inbox(&a);
    let kept = serde_json::to_value(&world.book).unwrap()["readings"].as_object().unwrap().len();
    assert_eq!(kept, 1, "that of today");
}

/// It was internal when the letter came, and nobody had read it before it changed.
#[test]
fn a_letter_has_the_class_of_today_when_it_is_stricter() {
    let mut world = World::running(asks_about_an_audience());
    let a = world.join("a", "/work/a");
    world.change(VAULT, |line| line.policy.class = Class::Internal);
    let at = world.note(VAULT, "a plan");
    world.change(VAULT, |line| line.policy.class = Class::Restricted);
    world.enters(ROOM, GUEST);
    world.settle();
    world.read(&a, &format!("vault#{at}")).unwrap();
    let n = world.send(&a, ROOM, "hello").unwrap();
    assert_eq!(why(&world.outcome(&a, n)), [Held::WiderAudience]);
}

#[test]
fn some_messages_cannot_be_claimed() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let (_, of) = world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
    // A claim asks nothing.
    let claim = Content::Claim(Claim { of, generation: 1, seconds: 600 });
    let (at, _) = world.says(ROOM, OTHER, claim, "I take it.", vec![]);
    world.settle();
    assert_eq!(error(world.claim(&a, &format!("room#{at}"))), Error::UnknownMessage);
    // Nor what came before this device was out: someone may have ended it.
    let at = world.note(ROOM, "do that");
    world.settle();
    world.out(ROOM);
    world.back(ROOM);
    world.settle();
    assert_eq!(error(world.claim(&a, &format!("room#{at}"))), Error::UnknownMessage);
}

#[test]
fn a_stopped_agent_ends_no_work() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
    world.says(HOME, OWNER, Content::Stop, "Stop.", vec![]);
    world.settle();
    assert_eq!(error(world.done(&a, "room#2", None, None)), Error::Stopped);
}

/// Each has its place among those that were written before it.
#[test]
fn an_hour_that_becomes_shorter_takes_the_last_notes_back() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    for text in ["one", "two", "three", "four"] {
        world.send(&a, ROOM, text).unwrap();
    }
    holds(&mut world, ROOM);
    let hour = json!({"default": {"ask": [], "per_hour": 2}});
    world.configure(json!({"preset": "autonomous", "limits": hour}));
    world.did.clear();
    world.turn(HOME);
    world.settle();
    assert_eq!(did(&mut world, ROOM), (0, 2, 0));
    assert_eq!(world.texts(ROOM), ["one", "two"]);
    world.later(HOUR);
    world.tick();
    assert_eq!(world.texts(ROOM), ["one", "two", "three", "four"]);
}

/// This device is out of a channel: whoever is there when it comes back may have come meanwhile.
#[test]
fn a_channel_that_was_left_asks_again_for_its_drafts() {
    // The keeper may only learn of it when this device comes back.
    for is_told in [true, false] {
        let mut world = World::running(careful());
        let a = world.join("a", "/work/a");
        let n = world.send(&a, ROOM, "hello").unwrap();
        world.settle();
        if is_told {
            world.out(ROOM);
        }
        world.back(ROOM);
        world.approve(&draft(&world, 0), Scope::Once, OWNER);
        world.settle();
        assert_eq!((world.drafts().len(), world.texts(ROOM).len()), (2, 0));
        assert_eq!(why(&world.outcome(&a, n)), [Held::FirstContact]);
    }
}

#[test]
fn a_limit_refuses_and_says_whose_it_is() {
    let config = json!({"preset": "autonomous", "limits": {
        "default": {"ask": [], "per_hour": 2},
        "channels": {"vault": {"send": "never"}},
        "projects": {"/work/a": {"channels": ["room"]}, "/work/c": {"deliver_to": ["codex"]}}}});
    let mut world = World::running(config);
    let [a, b, c] = ["a", "b", "c"].map(|topic| world.join(topic, &format!("/work/{topic}")));
    world.note(ROOM, "hello");
    world.note(VAULT, "hello");
    world.settle();
    assert_eq!(error(world.send(&a, SQUARE, "hello")), Error::UnknownChannel);
    assert_eq!(error(world.send(&b, VAULT, "hello")), Error::NotAllowed);
    // It does not exist for that project, and no message reaches that program there.
    assert_eq!(error(world.read(&a, "vault#2")), Error::UnknownMessage);
    assert_eq!(error(world.read(&c, "room#2")), Error::NotAllowed);
    let waits = |world: &mut World, one: &Session| world.inbox(one).messages.len();
    assert_eq!((waits(&mut world, &a), waits(&mut world, &b), waits(&mut world, &c)), (1, 2, 0));
    let shown = |world: &mut World, one: &Session| {
        let join = serde_json::from_value(json!({"session": one.as_str()})).unwrap();
        let joined = world.act(|book, given| book.join(&at_work(one), join, given)).unwrap();
        joined.channels.iter().map(|one| one.channel.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(shown(&mut world, &a), ["room"]);
    assert_eq!(shown(&mut world, &b), NAMES);
    // A program that says nothing of itself is not in the list.
    let unknown = agora::server::Caller { program: None, ..at_work(&c) };
    let inbox = agora_contract::harness::Inbox { session: c.clone() };
    let waiting = world.act(|book, given| book.inbox(&unknown, inbox, given)).unwrap();
    assert_eq!(waiting.messages, []);
    // `never` holds the receipts too.
    world.read(&b, "vault#2").unwrap();
    world.tick();
    assert!(world.mine(VAULT).is_empty());
    for text in ["one", "two"] {
        world.send(&b, ROOM, text).unwrap();
    }
    assert!(hint(world.send(&b, ROOM, "three")).contains("hour"));
    world.settle();
    world.later(HOUR);
    world.send(&b, ROOM, "three").unwrap();
    // The file of a project: it names the channels as the client does.
    let project = |limits: Value| {
        let bytes = json!({"version": "agora.config/0", "limits": limits}).to_string();
        Ok(Some(("/work/b".into(), Project::read(bytes.as_bytes()).unwrap())))
    };
    world
        .here
        .files
        .lock()
        .unwrap()
        .insert("/work/b".into(), project(json!({"channels": ["room"]})));
    assert_eq!(error(world.send(&b, SQUARE, "hello")), Error::UnknownChannel);
    assert!(hint(world.send(&b, SQUARE, "hello")).contains(".agora.yaml"));
    assert!(!hint(world.send(&a, SQUARE, "hello")).contains(".agora.yaml"));
    world.send(&b, ROOM, "four").unwrap();
    world.here.files.lock().unwrap().insert("/work/b".into(), Err(Unreadable));
    assert_eq!(error(world.send(&b, ROOM, "five")), Error::NotAllowed);
    // An empty answer would say that nothing waits.
    let inbox = agora_contract::harness::Inbox { session: b.clone() };
    let inbox = world.act(|book, given| book.inbox(&at_work(&b), inbox, given));
    assert_eq!(error(inbox), Error::NotAllowed);
    // What waits from that folder waits for the file to be mended.
    world.settle();
    assert!(!world.texts(ROOM).contains(&"four".to_owned()));
    world.here.files.lock().unwrap().clear();
    world.tick();
    assert!(world.texts(ROOM).contains(&"four".to_owned()));
}

/// The file of a project says how the client calls the channel today.
#[test]
fn a_project_names_a_channel_that_was_renamed() {
    let mut world = World::running(json!({"preset": "autonomous", "limits": {
        "default": {"ask": []}, "channels": {"room": {"hops": 4}}}}));
    let a = world.join("a", "/work/a");
    world.change(ROOM, |line| line.policy.name = "renamed".try_into().unwrap());
    world.settle();
    let file = json!({"version": "agora.config/0", "limits": {"channels": ["renamed"]}});
    let project = Project::read(file.to_string().as_bytes()).unwrap();
    let carried = Ok(Some(("/work/a".into(), project)));
    world.here.files.lock().unwrap().insert("/work/a".into(), carried);
    world.sends(&a, json!({"channel": "renamed", "text": "hello"})).unwrap();
    assert_eq!(error(world.send(&a, SQUARE, "hello")), Error::UnknownChannel);
}

/// The settings follow the channel, and not its name.
#[test]
fn a_channel_that_takes_a_name_gets_none_of_its_settings() {
    let config = json!({"preset": "autonomous", "limits": {
        "default": {"ask": []}, "channels": {"room": {"send": "never"}}}});
    let mut world = World::running(config);
    let a = world.join("a", "/work/a");
    world.change(ROOM, |line| line.policy.name = "renamed".try_into().unwrap());
    world.change(SQUARE, |line| line.policy.name = "room".try_into().unwrap());
    world.settle();
    let send = |channel: &str| json!({"channel": channel, "text": "hello"});
    // The old label still names the same channel.
    for label in ["room", "renamed"] {
        assert_eq!(error(world.sends(&a, send(label))), Error::NotAllowed, "{label}");
    }
    let label = format!("room.{}", &world.logs[SQUARE].id.as_str()[..4]);
    world.sends(&a, send(&label)).unwrap_or_else(|e| panic!("{label}: {e:?}"));
}

/// A new machine read the channel before the file that gives its name to another one.
#[test]
fn a_name_of_the_file_means_the_channel_of_the_file() {
    let mut world = World::new(1);
    world.logs[ROOM].lines[0].policy.name = "renamed".try_into().unwrap();
    world.logs[SQUARE].lines[0].policy.name = "room".try_into().unwrap();
    world.settle();
    world.configure(json!({"preset": "autonomous", "limits": {
        "default": {"ask": []}, "channels": {"room": {"send": "never"}}}}));
    world.settle();
    let a = world.join("a", "/work/a");
    let send = |channel: &str| json!({"channel": channel, "text": "hello"});
    assert!(world.sends(&a, send("room")).is_ok());
    assert_eq!(error(world.sends(&a, send("renamed"))), Error::NotAllowed);
}

#[test]
fn nobody_writes_where_the_policy_forbids_it() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.change(ROOM, |line| line.policy.writers = Writers::People);
    world.settle();
    assert!(is_queued(&world.outcome(&a, n)));
    assert_eq!(world.mine(ROOM), []);
    assert_eq!(error(world.send(&a, ROOM, "again")), Error::NotAllowed);
    world.change(ROOM, |line| line.policy.writers = Writers::Everyone);
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"]);
}

#[test]
fn a_channel_that_stopped_says_so() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let log = world.logs[ROOM].id.clone();
    let stands = |world: &mut World, standing| {
        world.act(|book, given| book.stands(&log, &standing, given)).unwrap();
    };
    let n = world.send(&a, ROOM, "hello").unwrap();
    stands(&mut world, Standing::Paused("update this program".into()));
    assert_eq!(error(world.send(&a, ROOM, "again")), Error::ChannelPaused);
    stands(&mut world, Standing::Over("closed".into()));
    assert_eq!(error(world.send(&a, ROOM, "again")), Error::UnknownChannel);
    let join = serde_json::from_value(json!({"session": a.as_str()})).unwrap();
    let joined = world.act(|book, given| book.join(&at_work(&a), join, given)).unwrap();
    let labels: Vec<_> = joined.channels.iter().map(|one| one.channel.to_string()).collect();
    assert_eq!(labels, ["home", "vault", "square"]);
    // Until this device comes back, by another change.
    let follows = world.act(|book, given| book.stands(&log, &Standing::Follows, given));
    assert!(follows.is_err());
    world.change(ROOM, |_| {});
    let (line, at) = (world.logs[ROOM].last().clone(), world.logs[ROOM].tip());
    let position =
        agora_contract::relay::Position { number: number(at), digest: world.logs[ROOM].digest(at) };
    world
        .act(|book, given| {
            in_room(&log, &line, |room| book.entered(room, &device(OWNER), position, given))
        })
        .unwrap();
    world.keepers[ROOM].read = at as usize;
    world.settle();
    assert!(is_sent(&world.outcome(&a, n)));
}

/// This device was out: what it was told then may be false, and answers may be lost.
#[test]
fn a_home_found_again_asks_again() {
    let mut world = World::running(careful());
    let a = world.join("a", "/work/a");
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    let log = world.logs[HOME].id.clone();
    let enters = |world: &mut World, at: u64| {
        let line = world.logs[HOME].last().clone();
        let position = agora_contract::relay::Position {
            number: number(at),
            digest: world.logs[HOME].digest(at),
        };
        world
            .act(|book, given| {
                in_room(&log, &line, |room| book.entered(room, &device(OWNER), position, given))
            })
            .unwrap();
    };
    // The same change said twice changes nothing.
    enters(&mut world, 1);
    assert!(!world.book.is_stopped());
    world.approve(&draft(&world, 0), Scope::Once, OWNER);
    world.change(HOME, |_| {});
    let tip = world.logs[HOME].tip();
    enters(&mut world, tip);
    world.keepers[HOME].read = tip as usize;
    assert!(world.book.is_stopped());
    world.configure(careful());
    world.settle();
    assert_eq!((world.drafts().len(), why(&world.outcome(&a, n))), (2, vec![Held::FirstContact]));
    world.approve(&draft(&world, 1), Scope::Once, OWNER);
    world.settle();
    assert_eq!(world.texts(ROOM), ["hello"]);
}

/// The agent was stopped here, and its home was found again before it could say so.
#[test]
fn a_stop_on_this_machine_is_said_in_the_home_that_is_found_again() {
    let mut world = World::running(free());
    world.act(|book, given| book.halt(given));
    world.back(HOME);
    world.settle();
    assert_eq!(world.mine(HOME).len(), 1);
    world.configure(free());
    world.settle();
    assert!(!world.book.is_stopped());
}

/// The home is read first, whatever comes first.
#[test]
fn nothing_leaves_before_the_home_is_read() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.is_away = true;
    let n = world.send(&a, ROOM, "hello").unwrap();
    world.settle();
    world.says(HOME, OWNER, Content::Stop, "Stop.", vec![]);
    world.restart();
    world.is_away = false;
    world.turn(ROOM);
    assert_eq!(world.texts(ROOM), [""; 0]);
    world.settle();
    assert!(world.texts(ROOM).is_empty() && is_queued(&world.outcome(&a, n)));
}

/// A project read the vault. Until its log is read, nobody knows what became of it.
#[test]
fn nothing_leaves_before_what_the_project_read_is_read_again() {
    let mut world = World::running(free());
    let [a, b] = ["a", "b"].map(|topic| world.join(topic, &format!("/work/{topic}")));
    world.note(VAULT, "hello");
    world.settle();
    world.read(&a, "vault#2").unwrap();
    world.settle();
    world.is_away = true;
    let [of_a, of_b] = [&a, &b].map(|one| world.send(one, ROOM, "hello").unwrap());
    world.restart();
    world.is_away = false;
    world.turn(HOME);
    world.turn(ROOM);
    assert!(is_queued(&world.outcome(&a, of_a)) && is_sent(&world.outcome(&b, of_b)));
    world.keepers[ROOM].stirred = false;
    let before = world.book.clone();
    let vault = world.logs[VAULT].id.clone();
    world.act(|book, given| book.stands(&vault, &Standing::Follows, given)).unwrap();
    assert!(world.keepers[ROOM].stirred, "what waited for the vault can go on");
    // The keeper of the vault says the same when it asks what comes next.
    (world.book, world.keepers[ROOM].stirred) = (before, false);
    assert!(!matches!(next(&mut world, VAULT, &[]), Order::Recall(_)));
    assert!(world.keepers[ROOM].stirred);
    world.turn(VAULT);
    world.settle();
    assert!(is_sent(&world.outcome(&a, of_a)));
}

#[test]
fn the_owner_changes_their_mind_about_what_wakes() {
    let mut world = World::new(1);
    let a = world.join("a", "/work/a");
    world.turn(ROOM);
    world.says(ROOM, OTHER, Content::Note, "hello", vec![to(ME, None)]);
    world.turn(ROOM);
    assert_eq!(world.events(&a).len(), 1);
    world.says(ROOM, OTHER, Content::Note, "again", vec![to(ME, None)]);
    world.turn(ROOM);
    // The home comes last, and says how to call them.
    let people = json!({"robin": {"person": id::<PersonId>(2, OTHER as u64)}});
    let config = json!({"people": people, "wake": [{"from": "robin", "do": "keep"}]});
    world.turn(HOME);
    world.configure(config);
    world.turn(HOME);
    assert!(world.events(&a).iter().all(|event| !matches!(event, Event::Message { .. })));
    let waiting = world.inbox(&a);
    assert!(waiting.messages.iter().all(|one| one.from.as_str() == "robin"));
    assert_eq!(waiting.messages.len(), 2);
    let send = json!({"channel": "room", "text": "hello", "to": ["robin"]});
    world.settle();
    world.sends(&a, send).unwrap();
}

#[test]
fn an_entry_comes_once_and_in_its_place() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.note(ROOM, "hello");
    world.settle();
    let before = world.book.clone();
    world.keepers[ROOM].read = 1;
    world.turn(ROOM);
    assert_eq!(world.inbox(&a).messages.len(), 1);
    assert_eq!(world.book.followed(), before.followed());
    // A hole is an error, and changes nothing.
    world.put(ROOM, Put::Nothing);
    world.note(ROOM, "after the hole");
    let line = world.logs[ROOM].last().clone();
    let (log, digest) = (world.logs[ROOM].id.clone(), world.logs[ROOM].digest(4));
    let before = world.book.clone();
    let came = world.act(|book, given| {
        in_room(&log, &line, |room| {
            in_what(&line.put, |what| {
                let came =
                    agora::room::Came { number: entry(4), digest, time: number(START), what };
                book.came(room, came, given)
            })
        })
    });
    assert!(came.is_err() && world.book == before);
}

/// An author uses an identifier twice, and writes what no reader takes.
#[test]
fn what_counts_for_nothing_is_not_shown() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    let message = |text: &str| Message {
        id: id(8, 1),
        text: text.into(),
        session: None,
        to: vec![],
        reply_to: None,
        hops: 0,
        content: Content::Note,
    };
    world.put(ROOM, Put::Note(OTHER, b"{}".to_vec()));
    world.posts(ROOM, OTHER, &message("first"));
    world.posts(ROOM, OTHER, &message("second"));
    world.settle();
    let waits = world.inbox(&a).messages;
    assert_eq!(waits.len(), 1);
    assert_eq!(world.read(&a, waits[0].message.as_str()).unwrap().text, "first");
    assert_eq!(error(world.claim(&a, "room#4")), Error::UnknownMessage);
}

#[test]
fn what_the_book_holds_is_bounded() {
    // The groups of a channel: two that become one had less access than each.
    for was_there in [true, false] {
        let mut world = World::running(asks_about_an_audience());
        let a = world.join("a", "/work/a");
        world.enters(ROOM, GUEST);
        if was_there {
            world.enters(VAULT, GUEST);
        }
        let at = world.note(VAULT, "old");
        // However internal it is now, it was restricted then.
        world.change(VAULT, |line| line.policy.class = Class::Internal);
        for _ in 0..GROUPS {
            if was_there {
                world.leaves(VAULT, GUEST);
            }
            world.enters(VAULT, GUEST);
            if !was_there {
                world.leaves(VAULT, GUEST);
            }
        }
        world.settle();
        world.read(&a, &format!("vault#{at}")).unwrap();
        let n = world.send(&a, ROOM, "hello").unwrap();
        assert_eq!(why(&world.outcome(&a, n)), [Held::WiderAudience], "{was_there}");
    }
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    // The messages of a channel.
    let first = world.logs[ROOM].tip() + 1;
    for _ in 0..=KNOWN {
        // It asks this agent nothing, and can be taken all the same.
        world.says(ROOM, OTHER, Content::Note, "one more", vec![to(HELPER, None)]);
    }
    world.turn(ROOM);
    assert_eq!(error(world.claim(&a, &format!("room#{first}"))), Error::UnknownMessage);
    assert!(world.claim(&a, &format!("room#{}", first + 1)).is_ok());
    // What waits.
    world.is_away = true;
    world.configure(
        json!({"preset": "autonomous", "limits": {"default": {"ask": [], "per_hour": 3600}}}),
    );
    world.is_away = false;
    world.settle();
    world.is_away = true;
    world.tick();
    let mut wrote = 0;
    while world.send(&a, ROOM, "waits").is_ok() {
        wrote += 1;
        assert!(wrote <= TEXTS);
    }
    assert!((TEXTS - 1..=TEXTS).contains(&wrote));
    assert!(hint(world.send(&a, ROOM, "waits")).contains("wait"));
}

#[test]
fn a_session_writes_so_many_keys() {
    let mut world = World::running(
        json!({"preset": "autonomous", "limits": {"default": {"ask": [], "per_hour": 3600}}}),
    );
    let a = world.join("a", "/work/a");
    for n in 0..KEYS {
        let send = json!({"channel": "room", "text": "hello", "key": format!("k{n}")});
        world.sends(&a, send).unwrap_or_else(|e| panic!("{n}: {e:?}"));
        if n % 500 == 499 {
            world.settle();
        }
    }
    let send = |key: &str| json!({"channel": "room", "text": "hello", "key": key});
    assert_eq!(error(world.sends(&a, send("other"))), Error::NotAllowed);
    assert!(world.sends(&a, send("k0")).is_ok());
}

#[test]
fn so_many_channels_are_followed() {
    let mut world = World::running(free());
    for n in world.logs.len()..CHANNELS {
        world.open(&format!("room-{n}"), Class::Internal, &[OWNER, ME]);
    }
    while let Some(c) = world.keepers.iter().position(|keeper| keeper.stirred) {
        world.turn(c);
    }
    let enter = |world: &mut World, c: usize| {
        let (log, line) = (world.logs[c].id.clone(), world.logs[c].last().clone());
        let at =
            agora_contract::relay::Position { number: number(1), digest: world.logs[c].digest(1) };
        world.act(|book, given| {
            in_room(&log, &line, |room| book.entered(room, &device(OWNER), at, given))
        })
    };
    let more = world.open("one-more", Class::Internal, &[OWNER, ME]);
    assert!(enter(&mut world, more).is_err());
    let over: LogId = world.logs[ROOM].id.clone();
    world.act(|book, given| book.stands(&over, &Standing::Over("closed".into()), given)).unwrap();
    enter(&mut world, more).unwrap();
    assert!(world.book.followed().iter().all(|one| one.log != over));
}

/// The days that the owner agreed to: the first one goes with one too many.
#[test]
fn so_many_days_are_remembered() {
    let limits = json!({"default": {"ask": ["wider_audience"], "per_hour": 3600}});
    for more in [DAYS - 1, DAYS] {
        let mut world = World::running(json!({"preset": "autonomous", "limits": limits}));
        let a = world.join("a", "/work/a");
        world.note(VAULT, "a secret plan");
        world.enters(ROOM, GUEST);
        world.settle();
        world.read(&a, "vault#2").unwrap();
        world.send(&a, SQUARE, "first").unwrap();
        (0..more).for_each(|_| _ = world.send(&a, ROOM, "another").unwrap());
        world.settle();
        for i in 0..=more {
            world.approve(&draft(&world, i), Scope::Day, OWNER);
            if i == 0 {
                world.settle();
            }
        }
        world.settle();
        let [square, room] = [SQUARE, ROOM].map(|c| world.send(&a, c, "again").unwrap());
        world.settle();
        assert_eq!(is_sent(&world.outcome(&a, square)), more < DAYS);
        assert!(is_sent(&world.outcome(&a, room)));
    }
}

#[test]
fn so_many_projects_read() {
    let mut world = World::running(free());
    world.note(ROOM, "hello");
    world.settle();
    let join = |world: &mut World, n: usize| world.join(&format!("p{n}"), &format!("/work/p{n}"));
    for n in 0..PROJECTS {
        let session = join(&mut world, n);
        world.read(&session, "room#2").unwrap();
    }
    let more = join(&mut world, PROJECTS);
    assert_eq!(error(world.read(&more, "room#2")), Error::NotAllowed);
    // A project that read something goes on.
    let known = join(&mut world, 0);
    assert!(world.read(&known, "room#2").is_ok());
}

/// The receipts that wait: the oldest is let go.
#[test]
fn so_many_receipts_wait() {
    let mut world = World::running(free());
    let a = world.join("a", "/work/a");
    world.says(HOME, OWNER, Content::Stop, "Stop.", vec![]);
    world.settle();
    let first = world.logs[ROOM].tip() + 1;
    for _ in 0..=RECEIPTS {
        let at = world.note(ROOM, "one more");
        world.turn(ROOM);
        world.read(&a, &format!("room#{at}")).unwrap();
    }
    world.configure(free());
    world.settle();
    let mine = world.mine(ROOM);
    let of = |at: u64| {
        let Put::Note(_, bytes) = &world.logs[ROOM].lines[at as usize - 1].put else { panic!() };
        Message::read(bytes, &identity(OTHER)).unwrap().id
    };
    let is_of = |one: &Message, id: &MessageId| matches!(&one.content, Content::Receipt(receipt) if receipt.of.id == *id);
    assert_eq!(mine.len(), RECEIPTS);
    let has = |at: u64| mine.iter().any(|one| is_of(one, &of(at)));
    assert!(!has(first) && has(first + 1));
}

/// The claims that a session can still finish.
#[test]
fn so_many_claims_are_remembered() {
    let limits = json!({"default": {"ask": [], "per_hour": 3600}});
    let mut world = World::running(json!({"preset": "autonomous", "limits": limits}));
    let a = world.join("a", "/work/a");
    world.says(ROOM, OTHER, Content::Action, "do it", vec![]);
    world.settle();
    for n in 1..=HAD as u32 + 1 {
        assert_eq!(world.takes(&a, "room#2").unwrap().generation.get(), n);
    }
    assert_eq!(error(world.done(&a, "room#2", Some(1), None)), Error::NeverClaimed);
    assert!(world.done(&a, "room#2", Some(2), None).is_ok());
}

/// The notes that were let go: the log can still show the last ones.
#[test]
fn so_many_notes_that_were_let_go_are_known() {
    for (times, copies) in [(GONE, 1), (GONE + 1, 2)] {
        let mut world = World::running(free());
        let a = world.join("a", "/work/a");
        world.send(&a, ROOM, "hello").unwrap();
        let who = queues(&mut world, ROOM, &[]);
        let mut gone = vec![];
        for _ in 0..times {
            let what = queues(&mut world, ROOM, std::slice::from_ref(&who.0));
            drops(&mut world, ROOM, &what.0);
            gone.push(what);
        }
        for (request, bytes) in [who, gone.remove(0)] {
            world.put(ROOM, Put::Mine(request, bytes));
        }
        world.settle();
        assert_eq!(world.texts(ROOM).len(), copies);
    }
}
