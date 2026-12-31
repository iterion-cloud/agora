//! What an owner asks of a channel: open it, let devices in, take one out, change its rules.
#![cfg(feature = "daemon")]
mod bench;
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
#[path = "../../agora-client/tests/crowd/mod.rs"]
mod crowd;
#[path = "../../agora-client/tests/pair/mod.rs"]
mod pair;
use agora::{
    keeper::{Next, REREAD, Undone, Wish},
    room::Standing,
    up::Control,
};
use agora_awslc::AwsLc;
use agora_client::{Error, logs};
use agora_contract::{
    directory::Target,
    ids::{DeviceId, LogId},
    policy::{Class, InForce, Policy, Rejected, Writers},
    relay::{Chain, Kind, Page, Slot},
};
use agora_core::{directory::By, group, ids};
use bench::{
    Book, Death, Home, Player, homes, inside,
    whole::{Desks, Machine, enrol, stock, stores, until},
};
use common::{Grown, request};
use crowd::{AGENT, CAROL, Crowd, HELPER};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    sync::{
        Arc,
        atomic::Ordering::Relaxed,
        mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel},
    },
    time::{Duration, Instant},
};

type Answered<T> = Receiver<Result<T, Undone>>;

fn seal(g: &Grown, policy: &Policy) -> Vec<u8> {
    g.admin.authority().policy(&AwsLc, &policy.write().unwrap()).unwrap()
}
/// The first policy of a channel that Alice opens.
fn first(g: &Grown, log: &LogId, how: impl FnOnce(&mut Policy)) -> Vec<u8> {
    let mut policy = Policy {
        channel: log.clone(),
        name: "team".to_owned().try_into().unwrap(),
        home: None,
        class: Class::Internal,
        writers: Writers::Everyone,
        admins: vec![g.admin_person.clone()],
        by: g.admin.id.clone(),
        replaces: None,
    };
    how(&mut policy);
    seal(g, &policy)
}
/// The one that Alice puts in the place of this one.
fn next(g: &Grown, rules: &InForce, how: impl FnOnce(&mut Policy)) -> Vec<u8> {
    let mut policy = rules.policy.clone();
    how(&mut policy);
    (policy.by, policy.replaces) = (g.admin.id.clone(), Some(rules.digest));
    seal(g, &policy)
}
fn rename(policy: &mut Policy) {
    policy.name = "renamed".to_owned().try_into().unwrap();
}
fn kinds(g: &Grown, log: &LogId) -> Vec<Kind> {
    g.world.page(&g.admin.id, log, 0).unwrap().iter().map(|entry| entry.kind).collect()
}
fn revoke(g: &Grown, target: &DeviceId) {
    let mut ledger = g.reader(&g.admin.id);
    let by = By::Organisation(&g.organisation);
    let line = ledger.revoke(&AwsLc, &g.admin.id, by, Target::Device(target.clone()));
    common::kept(line, &g.world, &mut ledger, &g.admin.id);
}

/// Alice and Bob are in, and the others wait outside.
struct Four {
    crowd: Crowd,
    homes: [Home; 4],
    log: LogId,
    /// How long the log is at first.
    before: usize,
}
impl Four {
    fn new() -> Self {
        let crowd = Crowd::new();
        let [a, b] = homes(&crowd);
        let log = a.place.log.clone();
        let homes = [a, b, Home::new(&crowd, AGENT, &log), Home::new(&crowd, CAROL, &log)];
        let before = kinds(&crowd.g, &log).len();
        Self { crowd, homes, log, before }
    }
    fn inside(&self) -> [Player<'_>; 2] {
        [0, 1].map(|who| {
            let mut player = inside(&self.crowd.g, &self.homes[who]);
            player.settle();
            player
        })
    }
    fn outside(&self, who: usize) -> Player<'_> {
        Player::outside(&self.crowd.g, &self.homes[who])
    }
    /// What came in the log since the start.
    fn new_ones(&self) -> Vec<Kind> {
        kinds(&self.crowd.g, &self.log).split_off(self.before)
    }
}
fn ask(player: &mut Player, wish: Wish) -> Answered<()> {
    let (answer, answered) = channel();
    player.keeper.as_mut().unwrap().ask(wish, answer);
    answered
}
fn invite(player: &mut Player, to: &[&Player]) -> Answered<()> {
    ask(player, Wish::Invite(to.iter().map(|to| to.device().clone()).collect()))
}
fn rules(player: &mut Player) -> InForce {
    player.keeper.as_mut().unwrap().rules().unwrap()
}
/// The answer, when there is one.
fn told(answered: &Answered<()>) -> Option<Result<(), Undone>> {
    match answered.try_recv() {
        Ok(answer) => Some(answer),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => panic!("it was forgotten"),
    }
}
fn granted(answered: &Answered<()>) {
    assert!(matches!(told(answered), Some(Ok(()))));
}
fn refused(answered: &Answered<()>) -> Undone {
    told(answered).expect("an answer").expect_err("a refusal")
}
#[track_caller]
fn assert_rule(why: Undone, rule: Rejected) {
    match why {
        Undone::Client(Error::Group(group::Error::Rejected(why))) if why == rule => (),
        other => panic!("{other:?} is not {rule:?}"),
    }
}

#[test]
fn an_invitation_is_done_when_its_welcome_is_in_the_log() {
    let four = Four::new();
    let [mut alice, _] = four.inside();
    let mut carol = four.outside(3);
    let answered = invite(&mut alice, &[&carol]);
    while four.new_ones().is_empty() {
        alice.turn();
    }
    let entries = format!("POST /v0/logs/{}/entries", four.log);
    alice.way.refuse(entries.leak(), 429, "rate_exceeded");
    (0..5).for_each(|_| _ = alice.later());
    assert_eq!(four.new_ones(), [Kind::Change]);
    assert!(told(&answered).is_none(), "she cannot read yet");
    alice.way.heal();
    alice.settle();
    granted(&answered);
    assert_eq!(four.new_ones(), [Kind::Change, Kind::Welcome]);
    carol.knock();
    assert!(carol.keeper.is_some());
    // The same again asks for nothing.
    let again = invite(&mut alice, &[&carol, &carol]);
    assert_eq!(alice.settle(), Next::Wait(REREAD));
    granted(&again);
    assert_eq!(four.new_ones().len(), 2);
}

#[test]
fn several_wishes_at_once_make_one_change_each() {
    let four = Four::new();
    let [mut alice, mut bob] = four.inside();
    let carol = four.outside(3);
    let renamed = next(&four.crowd.g, &rules(&mut alice), rename);
    let all = [
        invite(&mut alice, &[&carol]),
        ask(&mut alice, Wish::Rules(renamed.clone())),
        ask(&mut alice, Wish::Remove(bob.device().clone())),
        ask(&mut alice, Wish::Remove(bob.device().clone())),
        ask(&mut alice, Wish::Rules(renamed)),
    ];
    alice.settle();
    all.iter().for_each(granted);
    assert_eq!(four.new_ones(), [Kind::Change, Kind::Welcome, Kind::Change, Kind::Change]);
    let both = [alice.device().clone(), carol.device().clone()];
    assert_eq!(alice.desk.book().members, both.into());
    assert_eq!(alice.desk.book().name, "renamed");
    assert_eq!(bob.settle(), Next::Stop);
}

#[test]
fn a_change_that_comes_second_is_made_again() {
    let four = Four::new();
    let [mut alice, mut bob] = four.inside();
    let carol = four.outside(3);
    let renamed = next(&four.crowd.g, &rules(&mut alice), rename);
    let hers = ask(&mut alice, Wish::Rules(renamed));
    let entries = format!("POST /v0/logs/{}/entries", four.log);
    alice.way.refuse(entries.leak(), 429, "rate_exceeded");
    // Long enough for the owner to hear that the relay does not answer.
    (0..3).for_each(|_| _ = alice.settle());
    // It is signed and waits: nobody can say that nothing was changed.
    assert!(told(&hers).is_none());
    let his = invite(&mut bob, &[&carol]);
    bob.settle();
    granted(&his);
    alice.way.heal();
    alice.settle();
    granted(&hers);
    assert_eq!(four.new_ones(), [Kind::Change, Kind::Welcome, Kind::Change]);
    assert_eq!(alice.desk.book().name, "renamed");
}

#[test]
fn wishes_are_granted_in_their_order_and_once() {
    let four = Four::new();
    let g = &four.crowd.g;
    let [mut alice, mut bob] = four.inside();
    let carol = four.outside(3);
    let to = [carol.device().clone()];
    // One that a restart forgot, and that still waits.
    alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
    let out = |alice: &mut Player| ask(alice, Wish::Remove(to[0].clone()));
    let all = [out(&mut alice), invite(&mut alice, &[&carol]), out(&mut alice)];
    alice.settle();
    all.iter().for_each(granted);
    let round = [Kind::Change, Kind::Welcome, Kind::Change];
    assert_eq!(four.new_ones(), [round, round].concat());
    let both = |policy: &mut Policy| policy.admins.push(g.member_person.clone());
    let both = next(g, &rules(&mut alice), both);
    let all = [invite(&mut alice, &[&carol]), ask(&mut alice, Wish::Rules(both))];
    alice.settle();
    all.iter().for_each(granted);

    // Bob lets her in again before Alice has read that she is out.
    let answered = out(&mut alice);
    alice.turn();
    bob.settle();
    let his = invite(&mut bob, &[&carol]);
    bob.settle();
    granted(&his);
    let before = four.new_ones().len();
    alice.settle();
    granted(&answered);
    assert_eq!(four.new_ones().len(), before);
    // He takes her out, and is out himself before he has read it.
    let answered = ask(&mut bob, Wish::Remove(to[0].clone()));
    bob.turn();
    let hers = ask(&mut alice, Wish::Remove(bob.device().clone()));
    alice.settle();
    granted(&hers);
    assert_eq!(bob.settle(), Next::Stop);
    granted(&answered);
}

/// The relay dates each change of hers before the package that it brings.
#[test]
fn a_change_that_never_counts_is_given_up() {
    let four = Four::new();
    let [mut alice, _] = four.inside();
    let carol = four.outside(3);
    let before = four.before as u64;
    let early = move |page: &mut Page| {
        for slot in &mut page.entries {
            if let Slot::Entry(entry) = slot
                && entry.number.get() > before
            {
                entry.time = 1_u64.try_into().unwrap();
            }
        }
    };
    *alice.way.pages.borrow_mut() = Some((four.log.clone(), Box::new(early)));
    let answered = invite(&mut alice, &[&carol]);
    assert_eq!(alice.settle(), Next::Wait(REREAD));
    assert!(matches!(refused(&answered), Undone::Overtaken));
    assert_eq!(four.new_ones(), [Kind::Change; 8]);
}

#[test]
fn a_refusal_names_the_device_or_the_rule() {
    let four = Four::new();
    let g = &four.crowd.g;
    let [mut alice, mut bob] = four.inside();
    // Carol has published nothing, and nobody of the list comes in.
    let agent = four.outside(2);
    let carol = four.homes[3].machine.id.clone();
    let both = vec![agent.device().clone(), carol.clone()];
    let nothing = ask(&mut alice, Wish::Invite(both));
    let stranger = ids::device(&AwsLc).unwrap();
    let unknown = ask(&mut alice, Wish::Invite(vec![stranger.clone()]));
    let herself = ask(&mut alice, Wish::Remove(four.homes[0].machine.id.clone()));
    let mut old = rules(&mut alice);
    old.digest = [0; 48].into();
    let old = ask(&mut alice, Wish::Rules(next(g, &old, rename)));
    let restricted = next(g, &rules(&mut alice), |policy| policy.class = Class::Restricted);
    // None of them holds back the next one.
    let last = ask(&mut alice, Wish::Rules(restricted));
    alice.settle();
    assert!(matches!(refused(&nothing), Undone::Unreachable(who) if who == carol));
    let why = refused(&unknown);
    let Undone::Device(who, Error::Group(group::Error::Identity)) = why else { panic!("{why:?}") };
    assert_eq!(who, stranger);
    assert_rule(refused(&herself), Rejected::Removes);
    assert_rule(refused(&old), Rejected::Replaces);
    granted(&last);
    assert_eq!(four.new_ones(), [Kind::Change]);

    bob.settle();
    let hers = next(g, &rules(&mut bob), rename);
    let all = [
        ask(&mut bob, Wish::Remove(alice.device().clone())),
        ask(&mut bob, Wish::Rules(hers)),
        invite(&mut bob, &[&agent]),
    ];
    bob.settle();
    assert_rule(refused(&all[0]), Rejected::Removes);
    assert_rule(refused(&all[1]), Rejected::Rights);
    let why = refused(&all[2]);
    let adds = group::Error::Rejected(Rejected::Adds);
    assert!(
        matches!(&why, Undone::Device(who, Error::Group(e)) if who == agent.device() && *e == adds)
    );
    assert_eq!(four.new_ones().len(), 1);
}

/// The welcome of the only one was for nobody.
#[test]
fn a_device_revoked_on_its_way_in_is_not_said_to_be_in() {
    let four = Four::new();
    let [mut alice, _] = four.inside();
    let agent = four.outside(2);
    let answered = invite(&mut alice, &[&agent]);
    alice.turn();
    revoke(&four.crowd.g, agent.device());
    (0..6).for_each(|_| _ = alice.later());
    let why = refused(&answered);
    assert!(matches!(&why, Undone::Device(who, _) if who == agent.device()), "{why:?}");
}

/// A stop cuts the turn short, as a relay that does not answer.
#[test]
fn a_wish_that_a_stop_cuts_short_has_no_answer() {
    let four = Four::new();
    let [mut alice, _] = four.inside();
    let carol = four.outside(3);
    alice.way.refuse("/", 503, "draining");
    let answered = invite(&mut alice, &[&carol]);
    alice.turn();
    alice.keeper = None;
    assert!(matches!(answered.try_recv(), Err(TryRecvError::Disconnected)));
    // The same question, after a start.
    alice.way.heal();
    alice.start();
    let again = invite(&mut alice, &[&carol]);
    alice.settle();
    granted(&again);
}

/// The page asks for the whole list, and leaves out whoever is named, until the answer is yes.
#[test]
fn the_others_come_in_once_the_one_that_is_named_is_left_out() {
    for missing in ["it never ran", "it is revoked on its way in"] {
        let four = Four::new();
        let [mut alice, _] = four.inside();
        let mut carol = four.outside(3);
        let agent = four.homes[2].machine.id.clone();
        let mut wanted = vec![agent.clone(), carol.device().clone()];
        if missing == "it is revoked on its way in" {
            four.outside(2);
        }
        let answered = ask(&mut alice, Wish::Invite(wanted.clone()));
        alice.turn();
        if missing == "it is revoked on its way in" {
            assert_eq!(four.new_ones(), [Kind::Change]);
            revoke(&four.crowd.g, &agent);
        }
        (0..6).for_each(|_| _ = alice.later());
        let (Undone::Unreachable(who) | Undone::Device(who, _)) = refused(&answered) else {
            panic!("nobody is named, when {missing}")
        };
        assert_eq!(who, agent);
        wanted.retain(|one| *one != who);
        let answered = ask(&mut alice, Wish::Invite(wanted));
        alice.settle();
        granted(&answered);
        carol.knock();
        assert!(carol.keeper.is_some(), "when {missing}");
    }
}

/// The page does not wait for the first answer before it asks for less.
#[test]
fn a_shorter_list_is_not_said_done_before_its_welcome() {
    let four = Four::new();
    let [mut alice, _] = four.inside();
    let [agent, mut carol] = [2, 3].map(|who| four.outside(who));
    let first = invite(&mut alice, &[&agent, &carol]);
    alice.turn();
    revoke(&four.crowd.g, agent.device());
    let second = invite(&mut alice, &[&carol]);
    (0..6).for_each(|_| _ = alice.later());
    assert!(matches!(refused(&first), Undone::Device(who, _) if who == *agent.device()));
    granted(&second);
    carol.knock();
    assert!(carol.keeper.is_some());
}

/// One of those let in is revoked before the welcome leaves, which is then for nobody.
#[test]
fn whoever_would_read_nothing_is_let_in_again_or_named() {
    for by in [0, 1] {
        let four = Four::new();
        let mut inside = four.inside();
        let [agent, mut carol] = [2, 3].map(|who| four.outside(who));
        let author = &mut inside[by];
        let answered = invite(author, &[&agent, &carol]);
        author.turn();
        assert_eq!(four.new_ones(), [Kind::Change]);
        revoke(&four.crowd.g, agent.device());
        (0..6).for_each(|_| _ = author.later());
        let why = refused(&answered);
        if by == 1 {
            // Bob may not take her out.
            assert!(matches!(&why, Undone::Mute(who) if who == carol.device()), "{why:?}");
            continue;
        }
        let is_revoked = matches!(&why, Undone::Device(who, _) if who == agent.device());
        assert!(is_revoked, "{why:?}");
        assert!(!author.desk.book().members.contains(carol.device()));
        let answered = invite(author, &[&carol]);
        author.settle();
        granted(&answered);
        carol.knock();
        assert!(carol.keeper.is_some());
    }
}

#[test]
fn a_wish_waits_for_the_change_that_the_group_needs() {
    let four = Four::new();
    let [mut alice, _] = four.inside();
    let [agent, carol] = [2, 3].map(|who| four.outside(who));
    // An invitation that a restart forgot. The welcome is for nobody, and Carol has to go out.
    let to = [agent.device().clone(), carol.device().clone()];
    alice.keeper.as_mut().unwrap().invite(&alice.way, &to).unwrap().unwrap();
    alice.turn();
    revoke(&four.crowd.g, agent.device());
    let renamed = next(&four.crowd.g, &rules(&mut alice), rename);
    let answered = ask(&mut alice, Wish::Rules(renamed));
    (0..6).for_each(|_| _ = alice.later());
    granted(&answered);
    let book = alice.desk.book();
    assert!(book.name == "renamed" && to.iter().all(|one| !book.members.contains(one)));
}

#[test]
fn a_wish_is_told_when_the_channel_cannot_go_on() {
    let four = Four::new();
    let [mut alice, mut bob] = four.inside();
    let carol = four.outside(3);
    let stops = |answered: &Answered<()>| match refused(answered) {
        Undone::Stopped(why) => {
            bench::assert_two(&why);
            why.en
        }
        other => panic!("{other:?}"),
    };
    // Nothing was signed.
    alice.way.refuse("/", 429, "rate_exceeded");
    let answered = invite(&mut alice, &[&carol]);
    (0..2).for_each(|_| _ = alice.turn());
    assert!(told(&answered).is_none(), "it can pass");
    alice.turn();
    assert_eq!(stops(&answered), "the relay does not answer");
    alice.way.heal();
    // The relay will never take it: it was signed, and the log does not have it.
    let entries: &str = format!("POST /v0/logs/{}/entries", four.log).leak();
    let renamed = next(&four.crowd.g, &rules(&mut alice), rename);
    alice.way.refuse(entries, 413, "entry_too_large");
    let answered = ask(&mut alice, Wish::Rules(renamed.clone()));
    alice.settle();
    assert_eq!(stops(&answered), "the relay does not take an entry of that size");
    alice.way.heal();
    alice.settle();
    assert_eq!(four.new_ones(), []);
    // Bob is taken out while his change waits.
    bob.way.refuse(entries, 429, "rate_exceeded");
    let his = invite(&mut bob, &[&carol]);
    (0..3).for_each(|_| _ = bob.settle());
    assert!(told(&his).is_none());
    let hers = ask(&mut alice, Wish::Remove(bob.device().clone()));
    alice.settle();
    granted(&hers);
    bob.way.heal();
    assert_eq!(bob.settle(), Next::Stop);
    assert_eq!(stops(&his), "this device was removed from this channel");
    // Nobody grants what a device wanted before it was revoked, signed or not.
    alice.way.refuse(entries, 429, "rate_exceeded");
    let hers = invite(&mut alice, &[&carol]);
    alice.settle();
    assert!(told(&hers).is_none());
    revoke(&four.crowd.g, alice.device());
    assert_eq!(alice.settle(), Next::Stop);
    assert_eq!(stops(&hers), "this device was revoked");
}

/// What comes within the time that a test leaves.
fn wait<T>(answered: Answered<T>) -> Result<T, Undone> {
    answered.recv_timeout(Duration::from_secs(20)).expect("an answer")
}
fn follows(book: &Book) -> bool {
    book.standing() == Some(&Standing::Follows)
}

/// The path of one person with two agents, each on a machine: a home, then a channel.
#[test]
fn an_owner_opens_a_home_then_a_channel() {
    let crowd = Arc::new(Crowd::new());
    let g = &crowd.g;
    let states = [0; 3].map(|_| tempfile::tempdir().unwrap());
    let whole = |i: usize, who| {
        Machine::new(&crowd, enrol(&crowd, who, states[i].path()), Desks::default())
    };
    let (page, agent, helper) = (whole(0, 0), whole(1, AGENT), whole(2, HELPER));
    let [me, one, two] = [&page, &agent, &helper].map(|machine| machine.setup.device.clone());
    page.run(|c| {
        agent.run(|first_agent| {
            helper.run(|second_agent| {
                until("the packages", || [&agent, &helper].iter().all(|m| stock(m).last_resort));
                let asked = request();
                let home = wait(c.make(&asked, Class::Restricted)).unwrap();
                assert_eq!(wait(c.make(&asked, Class::Restricted)).unwrap(), home);
                let policy = first(g, &home, |policy| {
                    policy.class = Class::Restricted;
                    policy.home = Some(g.agent.clone());
                });
                let grant = |log: &LogId, wish| wait(c.ask(log, wish)).unwrap();
                grant(&home, Wish::Open(policy.clone()));
                page.desk.until(&home, "it is open", follows);
                // The owner sees who opened it, and nobody let this device in.
                assert_eq!(page.desk.of(&home).book().entered, std::slice::from_ref(&me));
                grant(&home, Wish::Open(policy));
                grant(&home, Wish::Invite(vec![one.clone()]));
                let comes = |control: &Control, machine: &Machine<Desks>, log: &LogId| {
                    until("it is in", || {
                        control.news(log);
                        follows(&machine.desk.of(log).book())
                    });
                };
                comes(first_agent, &agent, &home);
                assert_eq!(agent.desk.of(&home).book().entered, std::slice::from_ref(&me));
                let there = [me.clone(), one.clone()].into();
                assert_eq!(agent.desk.of(&home).book().members, there);
                let renamed = next(g, &wait(c.rules(&home)).unwrap(), rename);
                grant(&home, Wish::Rules(renamed.clone()));
                grant(&home, Wish::Rules(renamed));
                until("the new rules", || {
                    first_agent.news(&home);
                    agent.desk.of(&home).book().name == "renamed"
                });
                grant(&home, Wish::Remove(one.clone()));
                grant(&home, Wish::Remove(one.clone()));
                until("it is out", || {
                    first_agent.news(&home);
                    agent.desk.of(&home).book().is_over()
                });
                assert_eq!(kinds(g, &home), WHOLE);

                let log = wait(c.make(&request(), Class::Internal)).unwrap();
                assert_ne!(log, home);
                grant(&log, Wish::Open(first(g, &log, |_| ())));
                grant(&log, Wish::Invite(vec![one.clone(), two.clone()]));
                comes(first_agent, &agent, &log);
                comes(second_agent, &helper, &log);
                for (from, by, to) in
                    [(&agent, first_agent, &helper), (&helper, second_agent, &agent)]
                {
                    let text = format!("from {}", from.setup.device);
                    from.desk.of(&log).say(text.clone());
                    by.news(&log);
                    to.desk.until(&log, "a note", |book| book.notes() == [text.as_str()]);
                }
                assert_eq!(logs(&page.direct(), &me).unwrap().len(), 2);
            });
        });
    });
}

/// Anyone of the organisation can write in the log of a public channel, before its first change.
#[test]
fn whoever_writes_first_in_a_new_channel_keeps_nobody_out() {
    let crowd = Arc::new(Crowd::new());
    let g = &crowd.g;
    let states = [0; 2].map(|_| tempfile::tempdir().unwrap());
    let [page, agent] = [(0, 0), (1, AGENT)].map(|(i, who)| {
        Machine::new(&crowd, enrol(&crowd, who, states[i].path()), Desks::default())
    });
    page.run(|c| {
        agent.run(|its| {
            until("the packages", || stock(&agent).last_resort);
            let log = wait(c.make(&request(), Class::Public)).unwrap();
            let first_place = Chain::start(&log).position();
            let words = br#"{"kind":"person"}"#.to_vec().try_into().unwrap();
            let join = g.world.append(Kind::Join, first_place, words);
            g.world.post(crowd.id(HELPER).device, &log, &join).unwrap();
            // The agent has looked at it, and found nothing.
            until("a look", || {
                its.news(&log);
                agent.line.reads(&log) > 0
            });
            let policy = first(g, &log, |policy| policy.class = Class::Public);
            wait(c.ask(&log, Wish::Open(policy))).unwrap();
            let to = vec![agent.setup.device.clone()];
            wait(c.ask(&log, Wish::Invite(to))).unwrap();
            until("it is in", || {
                its.news(&log);
                follows(&agent.desk.of(&log).book())
            });
            page.desk.of(&log).say("hello");
            c.news(&log);
            agent.desk.until(&log, "a note", |book| book.notes() == ["hello"]);
            assert_eq!(kinds(g, &log), [Kind::Join, Kind::Change, Kind::Welcome, Kind::Note]);
        });
    });
}

#[test]
fn a_channel_opens_only_in_a_log_of_its_own() {
    let crowd = Arc::new(Crowd::new());
    let g = &crowd.g;
    // Alice has it on another disk.
    let [elsewhere, _] = homes(&crowd).map(|home| home.place.log);
    let state = tempfile::tempdir().unwrap();
    let page = Machine::new(&crowd, enrol(&crowd, 0, state.path()), Desks::default());
    page.run(|c| {
        let open = |log: &LogId, policy| wait(c.ask(log, Wish::Open(policy)));
        let exists = |done| matches!(done, Err(Undone::Client(Error::Exists)));
        assert!(exists(open(&elsewhere, first(g, &elsewhere, |_| ()))));
        assert_eq!(kinds(g, &elsewhere), [Kind::Change, Kind::Welcome]);

        let public = wait(c.make(&request(), Class::Public)).unwrap();
        let done = open(&public, first(g, &public, |_| ()));
        assert_rule(done.unwrap_err(), Rejected::Class);
        // What was signed for one log does not open another.
        let policy = first(g, &elsewhere, |policy| policy.class = Class::Public);
        assert_rule(open(&public, policy).unwrap_err(), Rejected::Channel);
        let outside = wait(c.ask(&public, Wish::Invite(vec![])));
        assert!(matches!(outside, Err(Undone::Outside)));
        assert!(matches!(wait(c.rules(&public)), Err(Undone::Outside)));
        assert_eq!(stores(state.path(), &public), 0);
        let policy = first(g, &public, |policy| policy.class = Class::Public);
        open(&public, policy.clone()).unwrap();
        // The relay could give this log again for another channel.
        let answer =
            format!(r#"{{"log":"{public}","audience":"organisation","last":0,"closed":false}}"#);
        let lies = |answer: &str| {
            let lie = ("POST", "/v0/logs".to_owned(), answer.to_owned());
            *page.line.instead.lock().unwrap() = Some(lie);
        };
        lies(&answer);
        assert_eq!(wait(c.make(&request(), Class::Public)).unwrap(), public);
        let other = first(g, &public, |policy| {
            policy.class = Class::Public;
            rename(policy);
        });
        assert!(exists(open(&public, other)));
        // Or one that others read.
        lies(&answer);
        let wrong = wait(c.make(&request(), Class::Internal));
        assert!(matches!(wrong, Err(Undone::Client(Error::Protocol))));
        // The same policy, signed again.
        let again = first(g, &public, |policy| policy.class = Class::Public);
        assert_ne!(again, policy);
        open(&public, again).unwrap();
        assert_eq!(kinds(g, &public), []);
    });
}

#[test]
fn a_channel_whose_keeper_cannot_start_answers_why() {
    let crowd = Arc::new(Crowd::new());
    let state = tempfile::tempdir().unwrap();
    let page = Machine::new(&crowd, enrol(&crowd, 0, state.path()), Desks::default());
    let to = Wish::Invite(vec![page.setup.device.clone()]);
    let (log, opens) = page.run(|c| {
        until("the packages", || stock(&page).last_resort);
        let asked = Instant::now();
        let once = request();
        let [log, _] = [(); 2].map(|()| wait(c.make(&once, Class::Internal)).unwrap());
        assert!(asked.elapsed() < Duration::from_secs(5), "it waits for no round");
        let opens = Wish::Open(first(&crowd.g, &log, |_| ()));
        wait(c.ask(&log, opens.clone())).unwrap();
        (log, opens)
    });
    let store = state.path().join("channels").join(log.as_str()).join("1");
    let set_mode = |mode| fs::set_permissions(&store, fs::Permissions::from_mode(mode)).unwrap();
    set_mode(0o750);
    let control = page.run(|c| {
        let nowhere = [&to, &opens].map(|wish| wait(c.ask(&log, wish.clone())));
        for done in nowhere.into_iter().chain([wait(c.rules(&log)).map(|_| ())]) {
            let Err(Undone::Stopped(why)) = done else { panic!("{done:?}") };
            assert!(why.en.starts_with("no keeper starts there: "), "{why:?}");
            bench::assert_two(&why);
        }
        // Whoever asks again does not wait for the next round.
        set_mode(0o700);
        assert_eq!(wait(c.rules(&log)).unwrap().policy.channel, log);
        wait(c.ask(&log, to.clone())).unwrap();
        c.clone()
    });
    // Nobody is there any more.
    let gone = |why| matches!(why, Some(RecvTimeoutError::Disconnected));
    let short = Duration::from_secs(1);
    assert!(gone(control.make(&request(), Class::Internal).recv_timeout(short).err()));
    assert!(gone(control.ask(&log, to).recv_timeout(short).err()));
}

/// It opened the channel, and another administrator takes it out, then lets it in.
#[test]
fn who_opened_a_channel_can_come_back_as_a_guest() {
    let crowd = Arc::new(Crowd::new());
    let g = &crowd.g;
    let state = tempfile::tempdir().unwrap();
    let page = Machine::new(&crowd, enrol(&crowd, 0, state.path()), Desks::default());
    let me = page.setup.device.clone();
    page.run(|c| {
        until("the packages", || stock(&page).last_resort);
        let log = wait(c.make(&request(), Class::Internal)).unwrap();
        let both = |policy: &mut Policy| policy.admins.push(g.member_person.clone());
        wait(c.ask(&log, Wish::Open(first(g, &log, both)))).unwrap();
        let home = Home::new(&crowd, 1, &log);
        let mut bob = Player::outside(g, &home);
        wait(c.ask(&log, Wish::Invite(vec![home.machine.id.clone()]))).unwrap();
        bob.knock();
        bob.settle();
        let out = ask(&mut bob, Wish::Remove(me.clone()));
        bob.settle();
        granted(&out);
        let desk = page.desk.of(&log);
        until("it is out", || {
            c.news(&log);
            desk.book().is_over()
        });
        // Its keeper has ended. Another one says how, whatever is asked.
        for wish in [Wish::Invite(vec![me.clone()]), Wish::Open(first(g, &log, both))] {
            let Err(Undone::Stopped(why)) = wait(c.ask(&log, wish)) else { panic!("it is out") };
            assert_eq!(why.en, "this device was removed from this channel");
            bench::assert_two(&why);
        }
        assert!(matches!(wait(c.rules(&log)), Err(Undone::Outside)));
        let back = ask(&mut bob, Wish::Invite(vec![me.clone()]));
        bob.settle();
        granted(&back);
        bob.desk.say("welcome back");
        bob.settle();
        until("it is in again", || {
            c.news(&log);
            desk.book().notes() == ["welcome back"]
        });
        assert_eq!(desk.book().entered, [me.clone(), home.machine.id.clone()]);
        assert_eq!(stores(state.path(), &log), 2);
    });
}

/// What the owner's program writes down: which step was answered, and what it has signed.
#[derive(Default)]
struct Notebook {
    log: Option<LogId>,
    step: usize,
    rules: Option<Vec<u8>>,
}
/// A channel that is opened, where devices are let in, that has new rules, then one device less.
const WHOLE: [Kind; 4] = [Kind::Change, Kind::Welcome, Kind::Change, Kind::Change];
/// Each write to the relay, before it has it and after: the log, two packages, two accounts,
/// then the change, the welcome, the rules and the removal.
const WRITES: u64 = 9;
#[test]
fn a_crash_at_any_write_loses_and_doubles_nothing() {
    pair::histories(2 * WRITES + 1, |seed| interrupted(seed - 1));
}
fn interrupted(n: u64) {
    let crowd = Arc::new(Crowd::new());
    let g = &crowd.g;
    let state = tempfile::tempdir().unwrap();
    let page = Machine::new(&crowd, enrol(&crowd, 0, state.path()), Desks::default());
    page.run(|_| until("the packages", || stock(&page).last_resort));
    let mut homes = [AGENT, CAROL].map(|who| Home::new(&crowd, who, &g.log));
    homes.iter().for_each(|home| drop(Player::outside(g, home)));
    let [agent, carol] = homes.each_ref().map(|home| home.machine.id.clone());

    let (asked, mut note) = (request(), Notebook::default());
    let dies = n < 2 * WRITES;
    *page.line.dies.lock().unwrap() =
        dies.then_some(Death { calls: (n / 2) as u32, done: n % 2 == 1 });
    let mut lives = 0;
    loop {
        lives += 1;
        let done = page.run(|c| all(&page, c, g, &asked, &mut note, [&agent, &carol]));
        // The next process finds the relay.
        page.line.away.store(false, Relaxed);
        // A guest writes as soon as it can, before the first change when it is on the list.
        if let Some(log) = &note.log {
            let first = Chain::start(log).position();
            let join = g.world.append(Kind::Join, first, b"{}".to_vec().try_into().unwrap());
            _ = g.world.post(&agent, log, &join);
        }
        if done.is_some() {
            break;
        }
        assert!(lives < 3, "it ends once");
    }
    assert_eq!(lives, 1 + usize::from(dies), "at {n}");
    let log = note.log.unwrap();
    let mut all = kinds(g, &log);
    all.retain(|kind| *kind != Kind::Join);
    assert_eq!(all, WHOLE, "at {n}");
    assert_eq!(logs(&page.direct(), &page.setup.device).unwrap().len(), 1);
    let me = &page.setup.device;
    assert!(page.desk.of(&log).book().entered.iter().all(|by| by == me));
    homes.iter_mut().for_each(|home| home.place.log = log.clone());
    let [mut agent, mut carol] = homes.each_ref().map(|home| Player::outside(g, home));
    for guest in [&mut agent, &mut carol] {
        guest.knock();
        assert!(guest.keeper.is_some(), "without a welcome at {n}");
        guest.settle();
    }
    assert!(carol.over && follows(&agent.desk.book()));
    assert_eq!(agent.desk.book().name, "renamed");
    assert_eq!(agent.desk.book().members, [me.clone(), agent.device().clone()].into());
}
/// All that the owner wants, from the step that was not answered. Nothing when the process
/// ends first.
fn all(
    page: &Machine<Desks>,
    c: &Control,
    g: &Grown,
    asked: &agora_contract::ids::RequestId,
    note: &mut Notebook,
    [agent, carol]: [&DeviceId; 2],
) -> Option<()> {
    if note.log.is_none() {
        note.log = Some(answer(page, &c.make(asked, Class::Internal))?);
    }
    let log = note.log.clone()?;
    while note.step < 4 {
        let wish = match note.step {
            // It was not written down: it is signed again.
            0 => Wish::Open(first(g, &log, |_| ())),
            1 => Wish::Invite(vec![agent.clone(), carol.clone()]),
            2 => {
                if note.rules.is_none() {
                    note.rules = Some(next(g, &answer(page, &c.rules(&log))?, rename));
                }
                Wish::Rules(note.rules.clone()?)
            }
            _ => Wish::Remove(carol.clone()),
        };
        answer(page, &c.ask(&log, wish))?;
        note.step += 1;
    }
    Some(())
}
fn answer<T>(page: &Machine<Desks>, answered: &Answered<T>) -> Option<T> {
    let start = Instant::now();
    loop {
        let ended = page.line.away.load(Relaxed);
        match answered.recv_timeout(Duration::from_millis(20)) {
            Ok(Ok(done)) => return Some(done),
            Ok(Err(why)) => {
                assert!(page.line.away.load(Relaxed), "{why:?}");
                return None;
            }
            Err(RecvTimeoutError::Timeout) if !ended => {
                assert!(start.elapsed() < Duration::from_secs(20), "no answer");
            }
            Err(_) => {
                assert!(ended, "it was forgotten");
                return None;
            }
        }
    }
}
