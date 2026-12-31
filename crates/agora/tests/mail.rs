//! Which session wakes, what it finds, and what its watch hears.

use agora::{
    mail::{Arrived, At, Hears, LETTERS, LISTED, Mail, SEATS, Seat, Unknown},
    server::Caller,
};
use agora_contract::{
    harness::{Event, Letter},
    ids::{ChannelLabel, Number, Program, Session},
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

const MINUTE: u64 = 60;
const DAY: u64 = 86_400;
const START: u64 = 1_798_000_000;

fn session(name: &str) -> Session {
    format!("{name}-0000").try_into().unwrap()
}
fn program(name: &str) -> Program {
    name.try_into().unwrap()
}
fn caller(folder: &str, of: &str) -> Caller {
    Caller { folder: folder.into(), program: Some(program(of)) }
}
fn at(channel: u32, number: u64) -> At {
    let channel = format!("{channel:032x}").try_into().unwrap();
    At { channel, number: number.try_into().unwrap() }
}
fn came(number: u64, to: Option<&str>, wakes: bool) -> Arrived {
    let letter = json!({"message": format!("room#{number}"), "kind": "note", "from": "camille",
        "standing": "owner", "to": [], "text": format!("text {number}")});
    let letter: Letter = serde_json::from_value(letter).unwrap();
    Arrived { at: at(1, number), letter, to: to.map(session), by: None, wakes, prefer: vec![] }
}
fn all(_: &Seat, _: &ChannelLabel) -> bool {
    true
}
fn declined(one: &str, draft: u64) -> Event {
    Event::Declined { session: session(one), draft: draft.try_into().unwrap() }
}

/// An agent whose sessions all work under the same program, each in its folder.
#[derive(Clone)]
struct Agent {
    mail: Mail,
    now: u64,
}
impl Agent {
    fn new(sessions: &[&str]) -> Self {
        let mut agent = Self { mail: Mail::new(START * 1000), now: START };
        sessions.iter().for_each(|one| agent.join(one));
        agent
    }
    fn later(&mut self, seconds: u64) {
        self.now += seconds;
        self.mail.wake(all, self.now);
    }
    fn join(&mut self, one: &str) {
        self.now += 1;
        self.mail.join(&session(one), &caller(one, "claude-code"), self.now);
        self.mail.wake(all, self.now);
    }
    fn call(&mut self, one: &str) {
        self.now += 1;
        self.mail.call(&session(one), &caller(one, "claude-code"), self.now).unwrap();
        self.mail.wake(all, self.now);
    }
    fn comes(&mut self, number: u64, to: Option<&str>) {
        self.arrives(came(number, to, true));
    }
    fn arrives(&mut self, came: Arrived) {
        self.mail.arrive(came, self.now);
        self.mail.wake(all, self.now);
    }
    /// A whole call of `agora_read`. Whether its receipt leaves.
    fn read(&mut self, one: &str, number: u64) -> bool {
        self.call(one);
        self.mail.got(&session(one), &at(1, number), all, self.now)
    }
    fn inbox(&mut self, one: &str) -> Vec<u64> {
        self.call(one);
        let (list, _) = self.mail.inbox(&session(one), all, self.now).unwrap();
        list.iter().map(|envelope| number(envelope.message.as_str())).collect()
    }
    /// What waits for it, looked at from outside.
    fn finds(&self, one: &str) -> Vec<u64> {
        let (list, _) = self.mail.clone().inbox(&session(one), all, self.now).unwrap();
        list.iter().map(|envelope| number(envelope.message.as_str())).collect()
    }
    /// All that a watch hears from this position on, and where it is then.
    fn hears(
        &mut self,
        hears: &Hears,
        mut after: Option<Number>,
    ) -> (Vec<(Number, Event)>, Number) {
        let mut heard = vec![];
        loop {
            let next = self.mail.next(hears, after);
            assert!(after.is_none_or(|after| next.position >= after));
            after = Some(next.position);
            match next.event {
                Some(event) => heard.push((next.position, event)),
                None => return (heard, next.position),
            }
        }
    }
    /// What a watch that begins now would print for this session, looked at from outside.
    fn owes(&self, one: &str) -> Vec<Event> {
        let (heard, _) = self.clone().hears(&only(one), None);
        heard.into_iter().map(|(_, event)| event).collect()
    }
    fn told(&self, one: &str) -> Vec<u64> {
        messages(&self.owes(one))
    }
    /// `agora watch`, in the folder of this session.
    fn watch(&mut self, one: &str, named: bool) -> Hears {
        let named = named.then(|| session(one));
        let hears = self.mail.watch(&caller(one, "claude-code"), named.as_ref(), self.now).unwrap();
        self.mail.wake(all, self.now);
        hears
    }
    /// The same, that asks every 20 seconds.
    fn watches(&mut self, one: &str, named: bool, seconds: u64) {
        for _ in 0..seconds / 20 {
            self.watch(one, named);
            self.later(20);
        }
    }
    /// A watch that begins, prints all that it is given, and ends.
    fn prints(&mut self, one: &str, named: bool) -> Vec<Event> {
        let hears = self.watch(one, named);
        let (heard, _) = self.hears(&hears, None);
        heard.iter().for_each(|(position, _)| self.mail.heard(&hears, *position));
        heard.into_iter().map(|(_, event)| event).collect()
    }
}
fn only(one: &str) -> Hears {
    Hears { all: vec![session(one)], keeps: Some(session(one)) }
}
fn number(name: &str) -> u64 {
    name.split_once('#').unwrap().1.parse().unwrap()
}
fn messages(events: &[Event]) -> Vec<u64> {
    let message = |event: &Event| match event {
        Event::Message { message, .. } => Some(number(message.as_str())),
        _ => None,
    };
    events.iter().filter_map(message).collect()
}

#[test]
fn a_letter_is_read_once_a_program_has_it() {
    let mut agent = Agent::new(&["a", "b"]);
    agent.comes(1, None);
    assert_eq!((agent.told("a"), agent.told("b")), (vec![], vec![1]));
    // It asked for it, and the letter was lost on its way.
    agent.call("b");
    assert_eq!((agent.told("b"), agent.finds("a"), agent.finds("b")), (vec![1], vec![1], vec![1]));
    assert!(agent.read("b", 1));
    assert!(agent.told("b").is_empty() && agent.finds("a").is_empty());
    assert!(agent.finds("b").is_empty());
    // It can be read again, and its author learns it once.
    let name = "room#1".try_into().unwrap();
    assert_eq!(agent.mail.letter(&name).unwrap().1.text, "text 1");
    assert!(!agent.read("a", 1));
    assert!(!agent.read("a", 2));
    // However long the work takes, it goes to nobody else.
    agent.later(DAY);
    agent.join("c");
    assert!(agent.told("c").is_empty() && agent.finds("c").is_empty());
}

/// Any session can read any message by its name.
#[test]
fn what_another_session_reads_still_waits_for_the_one_that_it_names() {
    let mut agent = Agent::new(&["a", "b"]);
    agent.comes(1, Some("a"));
    assert!(!agent.read("b", 1));
    assert_eq!((agent.finds("a"), agent.told("a")), (vec![1], vec![1]));
    assert!(agent.read("a", 1));
    assert!(agent.finds("a").is_empty() && agent.told("a").is_empty());
}

/// It asked its owner, and works in silence until the answer comes.
#[test]
fn an_answer_waits_for_the_session_that_a_watch_keeps_open() {
    for (named, silence, kept) in [
        (None, 29 * MINUTE, true),
        (None, 31 * MINUTE, false),
        (Some(false), 5 * 60 * MINUTE, true),
        (Some(true), 5 * 60 * MINUTE, true),
        (Some(true), 8 * DAY, false),
    ] {
        let mut agent = Agent::new(&["a"]);
        match named {
            Some(named) => agent.watches("a", named, silence),
            None => agent.later(silence),
        }
        agent.join("b");
        agent.comes(1, Some("a"));
        // Its watch hears of it in any case.
        assert_eq!(agent.told("a"), [1], "{named:?} {silence}");
        assert_eq!(agent.told("b").is_empty(), kept, "{named:?} {silence}");
        assert_eq!(agent.finds("b").is_empty(), kept, "{named:?} {silence}");
    }
}

/// Between two questions of its watch, a session stays open.
#[test]
fn a_watch_may_take_its_time() {
    let mut agent = Agent::new(&["a"]);
    agent.watches("a", true, 40 * MINUTE);
    agent.join("b");
    agent.later(38);
    agent.comes(1, Some("a"));
    assert!(agent.told("b").is_empty());
    // The watch ended, and nothing keeps the session open.
    agent.later(2);
    assert_eq!(agent.told("b"), [1]);
}

/// Two conversations of one program in one folder, and one watch that names neither.
#[test]
fn a_watch_without_a_session_keeps_open_the_last_one_that_called() {
    let mut agent = Agent::new(&[]);
    let place = caller("same", "claude-code");
    for one in ["old", "new"] {
        agent.now += 1;
        agent.mail.join(&session(one), &place, agent.now);
    }
    let elsewhere = [caller("other", "claude-code"), caller("same", "codex")];
    for (i, other) in elsewhere.iter().enumerate() {
        agent.mail.join(&session(&format!("other{i}")), other, agent.now + 1);
    }
    // What the other one had to hear before this watch began is not for its agent.
    agent.mail.tell(declined("old", 1));
    let mut last = None;
    let both = Hears { all: vec![session("new"), session("old")], keeps: Some(session("new")) };
    for _ in 0..200 {
        assert_eq!(agent.mail.watch(&place, None, agent.now).unwrap(), both);
        let (heard, position) = agent.hears(&both, last);
        assert_eq!(heard, []);
        last = Some(position);
        agent.later(20);
    }
    // A message for the one that is over goes to the other, and makes one line.
    agent.comes(1, Some("old"));
    agent.comes(2, Some("new"));
    assert_eq!((agent.told("new"), agent.told("old")), (vec![1, 2], vec![1]));
    let (heard, position) = agent.hears(&both, last);
    assert_eq!(heard.len(), 2);
    assert!(heard.iter().all(|(_, event)| agent.owes("new").contains(event)));
    // The other one comes back in this conversation. It hears what it had to.
    agent.mail.call(&session("old"), &place, agent.now + 1).unwrap();
    agent.now += 1;
    let both = agent.mail.watch(&place, None, agent.now).unwrap();
    assert_eq!(both.keeps, Some(session("old")));
    let (heard, _) = agent.hears(&both, Some(position));
    assert!(heard.iter().any(|(_, event)| *event == declined("old", 1)));
    assert_eq!(agent.mail.watch(&place, Some(&session("gone")), 1), Err(Unknown));
    let nobody = Hears { all: vec![], keeps: None };
    assert_eq!(agent.mail.watch(&caller("nowhere", "codex"), None, 1), Ok(nobody.clone()));
    assert_eq!(agent.mail.next(&nobody, None).event, None);
}

/// A conversation that has just ended is the one that was busy last.
#[test]
fn a_message_wakes_a_session_that_a_watch_hears() {
    let mut agent = Agent::new(&["alive", "ended"]);
    agent.mail.wrote(&session("ended"), &at(1, 1).channel, agent.now);
    agent.watch("alive", true);
    agent.comes(1, None);
    assert_eq!((agent.told("alive"), agent.told("ended")), (vec![1], vec![]));
    // It came while nobody listened: it goes to the first one that does.
    agent.later(2 * MINUTE);
    agent.call("ended");
    agent.comes(2, None);
    assert_eq!((agent.told("alive"), agent.told("ended")), (vec![1], vec![2]));
    agent.watch("alive", true);
    assert_eq!((agent.told("alive"), agent.told("ended")), (vec![1, 2], vec![]));
}

#[test]
fn a_message_goes_on_to_another_session_when_the_first_one_closes() {
    for inbox in [false, true] {
        let mut agent = Agent::new(&["a", "b"]);
        agent.call("a");
        agent.comes(1, None);
        // It knows of it, and works on something else.
        if inbox {
            assert_eq!(agent.inbox("a"), [1]);
        } else {
            assert_eq!(messages(&agent.prints("a", true)), [1]);
        }
        agent.watches("b", true, 29 * MINUTE);
        assert!(agent.told("b").is_empty());
        agent.watches("b", true, 2 * MINUTE);
        assert_eq!((agent.told("b"), agent.finds("b")), (vec![1], vec![1]));
        assert!(agent.told("a").is_empty());
        // The first of them that reads it settles it.
        assert!(agent.read("b", 1));
        assert!(agent.told("a").is_empty() && agent.inbox("a").is_empty());
    }
}

/// Its watch has the line, or is about to.
#[test]
fn a_message_stays_with_the_session_whose_watch_hears_it() {
    let mut agent = Agent::new(&["a"]);
    agent.watch("a", true);
    agent.comes(1, None);
    agent.join("b");
    agent.watch("b", true);
    assert_eq!((agent.told("a"), agent.told("b")), (vec![1], vec![]));
}

/// It goes to another one, and the watch of the first may still run.
#[test]
fn a_session_that_is_named_and_closes_still_hears_of_its_message() {
    let mut agent = Agent::new(&["a"]);
    agent.comes(1, Some("a"));
    agent.later(31 * MINUTE);
    agent.join("b");
    assert_eq!((agent.told("a"), agent.told("b")), (vec![1], vec![1]));
}

#[test]
fn what_came_while_nobody_was_there_wakes_the_next_one() {
    for named in [false, true] {
        let mut agent = Agent::new(&["a"]);
        let hears = agent.watch("a", named);
        let (_, position) = agent.hears(&hears, None);
        agent.later(DAY);
        agent.comes(1, None);
        assert!(agent.told("a").is_empty());
        agent.call("a");
        let heard = agent.hears(&hears, Some(position)).0;
        let [(position, Event::Message { .. })] = heard[..] else { panic!("{heard:?}") };
        agent.mail.heard(&hears, position);
        // The daemon was away, and read the log before the watch came back.
        agent.later(DAY);
        agent.comes(2, None);
        assert!(agent.hears(&hears, Some(position)).0.is_empty());
        agent.watch("a", named);
        let heard = agent.hears(&hears, Some(position)).0;
        let heard: Vec<_> = heard.into_iter().map(|(_, event)| event).collect();
        // The session was over: what it had not read counts as new.
        assert_eq!(messages(&heard), [1, 2]);
    }
}

/// The daemon was away for longer than a watch keeps its session open.
#[test]
fn a_session_that_a_watch_hears_is_open_when_the_daemon_starts_again() {
    let mut agent = Agent::new(&["a", "b", "c"]);
    agent.watches("a", true, 40 * MINUTE);
    agent.now += 4 * MINUTE;
    agent.mail.start(agent.now);
    agent.join("c");
    agent.comes(1, Some("a"));
    assert_eq!((agent.told("a"), agent.told("c")), (vec![1], vec![]));
    // Nothing brought that watch back.
    agent.later(MINUTE);
    assert_eq!(agent.told("c"), [1]);
    // One that was over already is not opened.
    agent.comes(2, Some("b"));
    assert_eq!(agent.told("c"), [1, 2]);
}

#[test]
fn a_message_that_is_kept_wakes_nobody() {
    let mut agent = Agent::new(&["a"]);
    agent.later(DAY);
    // The one that it names is over.
    agent.arrives(came(1, Some("a"), false));
    assert!(agent.told("a").is_empty());
    agent.arrives(came(2, None, false));
    agent.join("a");
    assert!(agent.told("a").is_empty());
    assert_eq!(agent.inbox("a"), [1, 2]);
}

/// The owner changed their mind about it, before and after a watch printed it.
#[test]
fn a_message_follows_the_settings_that_come_after_it() {
    for printed in [false, true] {
        let mut agent = Agent::new(&["a"]);
        agent.comes(1, None);
        if printed {
            assert_eq!(messages(&agent.prints("a", true)), [1]);
        }
        agent.mail.review(|came| came.wakes = false);
        agent.mail.wake(all, agent.now);
        assert!(agent.told("a").is_empty() && agent.prints("a", false).is_empty());
        assert_eq!(agent.finds("a"), [1]);
        agent.mail.review(|came| came.wakes = true);
        agent.mail.wake(all, agent.now);
        assert_eq!(messages(&agent.prints("a", true)), [1]);
    }
}

/// A program that one line wakes stops its watch there, and starts another one after its
/// turn. Its agent may leave a message for later, or never look.
#[test]
fn a_message_left_for_later_does_not_wake_for_ever() {
    let mut agent = Agent::new(&["a"]);
    agent.comes(1, None);
    let said = (0..10).filter(|_| messages(&agent.prints("a", false)) == [1]).count();
    assert_eq!(said, 3);
    // Its inbox showed it.
    agent.comes(2, None);
    assert_eq!(messages(&agent.prints("a", false)), [2]);
    assert_eq!(agent.inbox("a"), [1, 2]);
    assert!(agent.prints("a", false).is_empty());
    agent.join("a");
    assert!(agent.prints("a", false).is_empty());
    // It saw it there before any watch printed it.
    agent.comes(4, None);
    assert_eq!(agent.inbox("a"), [1, 2, 4]);
    assert!(agent.told("a").is_empty());
    // A program that ends before it can print loses nothing.
    agent.comes(3, None);
    for _ in 0..10 {
        let hears = agent.watch("a", false);
        assert!(agent.mail.next(&hears, None).event.is_some());
    }
}

#[test]
fn the_limits_and_the_preferences_choose() {
    let mut mail = Mail::new(0);
    for (i, (one, of)) in [("a", "codex"), ("b", "claude-code"), ("c", "sepia"), ("d", "codex")]
        .into_iter()
        .enumerate()
    {
        mail.join(&session(one), &caller(one, of), START + i as u64);
    }
    let mut woken = |came: Arrived, may: &dyn Fn(&Seat) -> bool| {
        let name = came.letter.message.clone();
        let may = |seat: &Seat, label: &ChannelLabel| label.as_str() == "room" && may(seat);
        mail.arrive(came, START + 9);
        assert!(mail.wake(may, START + 9));
        let mut heard = ["a", "b", "c", "d"].into_iter().filter(|one| {
            let next = mail.clone().next(&only(one), None).event;
            matches!(next, Some(Event::Message { message, .. }) if message == name)
        });
        let one = heard.next().unwrap();
        assert_eq!(heard.next(), None);
        // It is there when it looks, and it can take it.
        assert_eq!(mail.inbox(&session(one), may, START + 9).unwrap().0.len(), 1);
        assert!(mail.got(&session(one), &at(1, number(name.as_str())), may, START + 9));
        one
    };
    let not = |of: &'static str| move |seat: &Seat| seat.program != Some(program(of));
    // The one that was busy last, then the program that the owner prefers.
    assert_eq!(woken(came(1, None, true), &|_| true), "d");
    let prefer = |number, of: &[&str]| {
        let prefer = of.iter().map(|of| program(of)).collect();
        Arrived { prefer, ..came(number, None, true) }
    };
    assert_eq!(woken(prefer(2, &["sepia", "claude-code"]), &|_| true), "c");
    assert_eq!(woken(prefer(3, &["claude-code"]), &not("claude-code")), "d");
    // The one that the message names comes first, unless a limit keeps it out.
    assert_eq!(
        woken(Arrived { to: Some(session("a")), ..prefer(4, &["claude-code"]) }, &|_| true),
        "a"
    );
    assert_eq!(woken(came(5, Some("b"), true), &not("claude-code")), "d");
}

/// Being heard counts more than the program, and the program more than who wrote last.
#[test]
fn what_chooses_a_session_has_an_order() {
    for watched in [false, true] {
        let mut mail = Mail::new(0);
        for (one, of) in [("a", "codex"), ("b", "claude-code")] {
            mail.join(&session(one), &caller(one, of), START);
        }
        mail.wrote(&session("a"), &at(1, 1).channel, START);
        if watched {
            mail.watch(&caller("a", "codex"), Some(&session("a")), START).unwrap();
        }
        let prefer = vec![program("claude-code")];
        mail.arrive(Arrived { prefer, ..came(1, None, true) }, START);
        mail.wake(all, START);
        let woken = |one: &str| mail.clone().next(&only(one), None).event.is_some();
        assert_eq!((woken("a"), woken("b")), (watched, !watched));
    }
}

#[test]
fn a_session_that_the_limits_keep_out_sees_nothing_of_a_message() {
    let mut agent = Agent::new(&["a"]);
    agent.comes(1, None);
    let none = |_: &Seat, _: &ChannelLabel| false;
    assert!(!agent.mail.got(&session("a"), &at(1, 1), none, agent.now));
    assert!(agent.mail.inbox(&session("a"), none, agent.now).unwrap().0.is_empty());
    // The owner has just said so: what it was going to hear is taken back.
    agent.mail.wake(none, agent.now);
    assert!(agent.told("a").is_empty());
    assert!(agent.mail.wake(all, agent.now));
    assert_eq!(agent.told("a"), [1]);
}

#[test]
fn the_one_that_wrote_last_in_a_channel_wakes_first() {
    let mut agent = Agent::new(&["a", "b", "c"]);
    agent.mail.wrote(&session("a"), &at(1, 1).channel, agent.now + 1);
    agent.mail.wrote(&session("c"), &at(2, 1).channel, agent.now + 2);
    agent.comes(1, None);
    assert_eq!(agent.told("a"), [1]);
}

#[test]
fn a_session_that_is_forgotten_is_told_nothing() {
    let mut agent = Agent::new(&["a"]);
    let before = agent.mail.clone();
    agent.mail.tell(declined("gone", 3));
    assert_eq!(agent.mail, before);
}

#[test]
fn what_became_of_a_draft_is_said_until_its_session_hears_it() {
    let mut agent = Agent::new(&["a", "b", "c"]);
    ["a", "b", "c"].iter().for_each(|one| agent.mail.tell(declined(one, 3)));
    // It ended before it could say that it printed it, then called for something else.
    for _ in 0..2 {
        assert_eq!(agent.mail.next(&only("a"), None).event, Some(declined("a", 3)));
        agent.join("a");
    }
    assert_eq!(agent.prints("a", true), [declined("a", 3)]);
    assert_eq!(agent.owes("a"), []);
    // The same is in the answer of `agora_inbox`.
    agent.inbox("b");
    assert_eq!(agent.owes("b"), []);
    // Printed in another conversation of its folder, it reached nobody.
    let place = caller("c", "claude-code");
    agent.now += 1;
    agent.mail.join(&session("d"), &place, agent.now);
    let hears = agent.mail.watch(&place, None, agent.now).unwrap();
    let position = agent.hears(&hears, None).1;
    agent.mail.tell(declined("c", 4));
    let (heard, _) = agent.hears(&hears, Some(position));
    assert_eq!(heard.len(), 1);
    agent.mail.heard(&hears, heard[0].0);
    assert_eq!(agent.owes("c"), [declined("c", 3), declined("c", 4)]);
}

/// Otherwise an agent that was told to send nothing keeps silent for ever.
#[test]
fn whoever_knew_of_a_stop_hears_of_its_end() {
    let mut agent = Agent::new(&["over"]);
    agent.later(DAY);
    ["heard", "called", "neither"].iter().for_each(|one| agent.join(one));
    let stopped = |one: &str| Event::Stopped { session: session(one) };
    let resumed = |one: &str| Event::Resumed { session: session(one) };
    let stop = |agent: &mut Agent, stopped: bool| agent.mail.stop(stopped, agent.now);
    stop(&mut agent, true);
    stop(&mut agent, true);
    assert_eq!(agent.prints("heard", true), [stopped("heard")]);
    // The same word again is no news.
    stop(&mut agent, true);
    assert_eq!(agent.owes("heard"), []);
    assert_eq!(agent.owes("over"), []);
    agent.call("called");
    agent.join("new");
    agent.later(DAY);
    stop(&mut agent, false);
    // It comes back long after, and the owner had changed their mind once more.
    stop(&mut agent, true);
    assert_eq!(agent.owes("heard"), []);
    stop(&mut agent, false);
    for one in ["heard", "called", "neither", "new"] {
        assert_eq!(agent.owes(one), [resumed(one)]);
    }
    assert_eq!(agent.owes("over"), []);
    // Once is enough.
    assert_eq!(agent.prints("heard", true), [resumed("heard")]);
    agent.inbox("called");
    assert_eq!(agent.prints("called", true), [resumed("called")]);
    agent.later(DAY);
    stop(&mut agent, true);
    stop(&mut agent, false);
    assert_eq!((agent.owes("heard"), agent.owes("called")), (vec![], vec![]));
    assert_eq!(agent.owes("new"), [resumed("new")]);
}

/// The store was lost, and the clock went back. A watch only goes forward.
#[test]
fn a_position_from_another_store_begins_again() {
    let mut agent = Agent::new(&["a"]);
    agent.comes(1, None);
    agent.comes(2, None);
    let far = (START * 2000).try_into().unwrap();
    let said = |agent: &mut Agent, after| {
        let (heard, position) = agent.hears(&only("a"), Some(after));
        let heard: Vec<_> = heard.into_iter().map(|(_, event)| event).collect();
        (messages(&heard), position)
    };
    let (heard, position) = said(&mut agent, far);
    assert_eq!(heard, [1, 2]);
    assert!(position > far);
    assert!(said(&mut agent, position).0.is_empty());
    agent.comes(3, None);
    assert_eq!(said(&mut agent, position).0, [3]);
}

#[test]
fn a_clock_that_is_set_back_keeps_nothing_open() {
    let mut agent = Agent::new(&["a"]);
    agent.watch("a", true);
    agent.now -= DAY;
    agent.join("b");
    agent.comes(1, Some("a"));
    assert_eq!(agent.told("b"), [1]);
    // Its watch still asks, and its last call is more than a week away.
    let mut agent = Agent::new(&["a"]);
    agent.now -= 8 * DAY;
    agent.join("b");
    agent.watch("a", true);
    agent.comes(1, Some("a"));
    assert_eq!(agent.told("b"), [1]);
}

/// A program goes on with the same conversation in another folder.
#[test]
fn a_session_is_where_it_called_last() {
    let mut agent = Agent::new(&["a"]);
    let place = caller("elsewhere", "codex");
    agent.now += 1;
    agent.mail.call(&session("a"), &place, agent.now).unwrap();
    assert_eq!(agent.mail.watch(&place, None, agent.now), Ok(only("a")));
    let before = agent.mail.watch(&caller("a", "claude-code"), None, agent.now).unwrap();
    assert_eq!(before.keeps, None);
}

/// One watch for two conversations of a folder. What it prints reaches the one that called last.
#[test]
fn a_conversation_that_comes_back_hears_what_was_printed_in_the_other() {
    for by_name in [false, true] {
        let place = caller("same", "claude-code");
        let mut agent = Agent::new(&[]);
        let calls = |agent: &mut Agent, one: &str| {
            agent.now += 1;
            agent.mail.join(&session(one), &place, agent.now);
        };
        calls(&mut agent, "a");
        let hears = agent.mail.watch(&place, None, agent.now).unwrap();
        let mut after = agent.hears(&hears, None).1;
        calls(&mut agent, "b");
        agent.mail.tell(declined("a", 1));
        if by_name {
            // The program of this one ends with the line in its hands.
            agent.mail.watch(&place, Some(&session("a")), agent.now).unwrap();
        }
        let mut heard = vec![];
        for one in ["b", "a", "a"] {
            if one == "a" {
                calls(&mut agent, "a");
            }
            let hears = agent.mail.watch(&place, None, agent.now).unwrap();
            assert_eq!(hears.keeps, Some(session(one)));
            let (events, position) = agent.hears(&hears, Some(after));
            events.iter().for_each(|(position, _)| agent.mail.heard(&hears, *position));
            heard.push(events.len());
            after = position;
        }
        assert_eq!(heard, [1, 1, 0]);
    }
}

/// It asks every 20 seconds, and its agent may look at its inbox much later.
#[test]
fn a_watch_that_goes_on_prints_a_message_once() {
    for named in [false, true] {
        let mut agent = Agent::new(&["a"]);
        let hears = agent.watch("a", named);
        let mut after = agent.hears(&hears, None).1;
        agent.comes(1, None);
        let mut said = vec![];
        for _ in 0..5 {
            let hears = agent.watch("a", named);
            let (heard, position) = agent.hears(&hears, Some(after));
            heard.iter().for_each(|(position, _)| agent.mail.heard(&hears, *position));
            said.extend(heard);
            after = position;
            agent.later(20);
            // Nor does a daemon that starts again.
            agent.mail.start(agent.now);
        }
        assert_eq!(said.len(), 1);
    }
}

#[test]
fn what_is_remembered_is_bounded() {
    let mut agent = Agent::new(&["a"]);
    let hears = agent.watch("a", true);
    let after = agent.hears(&hears, None).1;
    for number in 1..=LETTERS as u64 {
        agent.mail.arrive(came(number, None, true), agent.now);
    }
    agent.comes(1, None);
    let (list, more) = agent.mail.inbox(&session("a"), all, agent.now).unwrap();
    assert_eq!((list.len(), more), (LISTED, true));
    assert_eq!(number(list[0].message.as_str()), 1);
    // It does not know of the others.
    let next = agent.told("a").into_iter().min();
    assert_eq!(next, Some(LISTED as u64 + 1));
    // Nor does a watch that goes on lose them.
    let next = agent.mail.next(&hears, Some(after)).event.unwrap();
    assert_eq!(messages(&[next]), [LISTED as u64 + 1]);
    // What was read goes first, then the oldest.
    agent.read("a", 7);
    agent.comes(LETTERS as u64 + 1, None);
    let is_there =
        |agent: &Agent, n| agent.mail.letter(&format!("room#{n}").try_into().unwrap()).is_some();
    assert!(!is_there(&agent, 7) && is_there(&agent, 1));
    agent.comes(LETTERS as u64 + 2, None);
    assert!(!is_there(&agent, 1) && is_there(&agent, 2));
    // Nothing says any more that one waits when it is gone.
    let next = LISTED as u64 + 1;
    assert!(agent.told("a").contains(&next));
    (3..100).for_each(|n| agent.comes(LETTERS as u64 + n, None));
    assert!(!is_there(&agent, next) && !agent.told("a").contains(&next));
    // As the store keeps it.
    let whole = serde_json::to_vec(&agent.mail).unwrap();
    assert_eq!(serde_json::from_slice::<Mail>(&whole).unwrap(), agent.mail);

    // The session that called the longest ago makes room, unless it is open.
    let mut agent = Agent::new(&["old", "kept", "next"]);
    agent.mail.tell(declined("old", 1));
    agent.call("old");
    agent.watches("kept", true, 31 * MINUTE);
    let place = caller("many", "codex");
    let more = |agent: &mut Agent, i: usize| {
        agent.watch("kept", true);
        agent.mail.join(&format!("many-{i:04}").try_into().unwrap(), &place, agent.now)
    };
    for i in 3..SEATS {
        assert_eq!(more(&mut agent, i), None);
    }
    assert_eq!(more(&mut agent, SEATS), Some(session("next")));
    assert_eq!(more(&mut agent, SEATS + 1), Some(session("old")));
    assert_eq!(agent.owes("old"), []);
    assert!(agent.mail.seat(&session("kept")).is_some());
}

struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
    fn chance(&mut self, of: u64) -> bool {
        self.roll(of) == 0
    }
}

/// The rules of the pages, written a second time from what happened, and looked at after
/// each step. Two sessions share a folder.
#[derive(Default)]
struct Pages {
    called: BTreeMap<&'static str, u64>,
    kept: BTreeMap<&'static str, u64>,
    /// Each message that nobody read, and the session it names.
    waits: BTreeMap<u64, Option<&'static str>>,
    /// The messages that a session was told of, or saw in its inbox, since it was over.
    knows: BTreeSet<(&'static str, u64)>,
    /// The drafts whose end a session does not know.
    owed: BTreeSet<(&'static str, u64)>,
    stopped: bool,
    /// Those that take agents for stopped.
    silent: BTreeSet<&'static str>,
    /// The owner wants no message to wake anyone.
    quiet: bool,
    /// The messages that a session wrote to another one.
    wrote: BTreeMap<u64, &'static str>,
}
const NAMES: [&str; 4] = ["a", "b", "c", "d"];
fn folder(one: &str) -> &str {
    if one == "b" { "a" } else { one }
}
fn name(of: &Session) -> &'static str {
    NAMES.into_iter().find(|one| session(one) == *of).unwrap()
}
impl Pages {
    fn is_watched(&self, one: &str, now: u64) -> bool {
        let Some(called) = self.called.get(one) else { return false };
        self.kept.get(one).is_some_and(|at| now - at < 60) && now - called < 7 * DAY
    }
    fn is_open(&self, one: &str, now: u64) -> bool {
        let called = self.called.get(one);
        called.is_some_and(|at| now - at < 30 * MINUTE) || self.is_watched(one, now)
    }
    /// The one that a watch that names none keeps.
    fn last(&self, place: &str) -> Option<&'static str> {
        let here = self.called.iter().filter(|(who, _)| folder(who) == place);
        here.max_by_key(|(_, at)| **at).map(|(who, _)| *who)
    }
    fn check(&mut self, agent: &Agent, story: &[String]) {
        let now = agent.now;
        let open: BTreeSet<_> = NAMES.into_iter().filter(|one| self.is_open(one, now)).collect();
        self.knows.retain(|(one, _)| open.contains(one));
        let owes: BTreeMap<_, _> = NAMES.map(|one| (one, agent.owes(one))).into();
        let told: BTreeMap<_, _> = NAMES.map(|one| (one, messages(&owes[one]))).into();
        assert!(!self.quiet || told.values().all(Vec::is_empty), "{}", story.join("\n"));
        for (number, to) in &self.waits {
            let open: BTreeSet<_> =
                open.iter().filter(|one| self.wrote.get(number) != Some(*one)).copied().collect();
            let knows = |one: &&'static str| {
                told[one].contains(number) || self.knows.contains(&(*one, *number))
            };
            let named = to.filter(|one| open.contains(one));
            let why = format!("message {number} for {to:?}, open: {open:?}\n{}", story.join("\n"));
            match named {
                _ if self.quiet => {}
                Some(named) => assert!(knows(&named), "{why}"),
                None => {
                    assert!(open.is_empty() || open.iter().any(knows), "{why}");
                    // Nobody knows of it yet: it is for one that can hear it.
                    let hears = |one: &&&str| self.is_watched(one, now);
                    let known = open.iter().any(|one| self.knows.contains(&(*one, *number)));
                    if !known && open.iter().any(|one| hears(&one)) {
                        assert!(open.iter().filter(hears).any(knows), "{why}");
                    }
                }
            }
            for one in self.called.keys() {
                let is_its = self.wrote.get(number) == Some(one);
                let hidden = named.is_some_and(|named| named != *one) || is_its;
                assert_eq!(agent.finds(one).contains(number), !hidden, "{one}: {why}");
            }
        }
        // Nothing that was read comes back.
        let waits: BTreeSet<_> = self.waits.keys().copied().collect();
        assert!(told.values().flatten().all(|number| waits.contains(number)));
        for one in NAMES {
            let drafts: BTreeSet<_> = owes[one].iter().filter_map(ended).collect();
            let owed = self.owed.iter().filter(|(of, _)| *of == one).map(|(_, draft)| *draft);
            assert_eq!(drafts, owed.collect(), "{one}\n{}", story.join("\n"));
            let resumed = Event::Resumed { session: session(one) };
            let is_told =
                self.stopped || !self.silent.contains(one) || owes[one].contains(&resumed);
            assert!(is_told, "{one} is silent for ever\n{}", story.join("\n"));
        }
    }
    /// The agent of this session has this line before it.
    fn learns(&mut self, one: &'static str, event: &Event) {
        match event {
            Event::Message { message, .. } => {
                _ = self.knows.insert((one, number(message.as_str())))
            }
            Event::Stopped { .. } => _ = self.silent.insert(one),
            Event::Resumed { .. } => _ = self.silent.remove(one),
            draft => _ = self.owed.remove(&(one, ended(draft).unwrap())),
        }
    }
}
fn ended(event: &Event) -> Option<u64> {
    match event {
        Event::Declined { draft, .. } => Some(draft.get()),
        _ => None,
    }
}

/// A watch that goes on, and what it has printed.
struct Goes {
    named: bool,
    after: Option<Number>,
    printed: Vec<Event>,
}

#[test]
fn any_story_follows_the_pages() {
    let next = AtomicU64::new(1);
    // More of them with `STORIES=2000`.
    let last: u64 = std::env::var("STORIES").map_or(400, |n| n.parse().unwrap());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let draw = || Some(next.fetch_add(1, Relaxed)).filter(|seed| *seed <= last);
                std::iter::from_fn(draw).for_each(follow);
            });
        }
    });
}
fn follow(seed: u64) {
    let (mut dice, mut pages, mut story) =
        (Dice(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed) | 1), Pages::default(), vec![]);
    let mut agent = Agent::new(&[]);
    let mut watches = BTreeMap::<&str, Goes>::new();
    let mut last = 0;
    story.push(format!("seed {seed}"));
    for _ in 0..80 {
        let one = NAMES[dice.roll(4) as usize];
        let place = caller(folder(one), "claude-code");
        let known = pages.called.contains_key(one);
        agent.now += 1;
        let what = match dice.roll(13) {
            0 => {
                agent.mail.join(&session(one), &place, agent.now);
                pages.called.insert(one, agent.now);
                if pages.stopped {
                    pages.silent.insert(one);
                }
                "joins".to_owned()
            }
            1 | 2 if known => {
                agent.mail.call(&session(one), &place, agent.now).unwrap();
                pages.called.insert(one, agent.now);
                agent.mail.wake(all, agent.now);
                if pages.stopped {
                    pages.silent.insert(one);
                }
                if pages.stopped && dice.chance(2) {
                    "is told that agents are stopped".to_owned()
                } else if dice.chance(2) {
                    let (list, _) = agent.mail.inbox(&session(one), all, agent.now).unwrap();
                    for envelope in list {
                        pages.knows.insert((one, number(envelope.message.as_str())));
                    }
                    pages.owed.retain(|(of, _)| *of != one);
                    "looks at its inbox".to_owned()
                } else if let Some(number) = agent.finds(one).first() {
                    assert!(agent.mail.got(&session(one), &at(1, *number), all, agent.now));
                    pages.waits.remove(number);
                    format!("reads {number}")
                } else {
                    "calls".to_owned()
                }
            }
            3 | 4 => {
                last += 1;
                let to = dice.chance(2).then_some(one);
                let by = NAMES[dice.roll(4) as usize];
                let by = Some(by).filter(|by| to.is_some_and(|to| to != *by) && dice.chance(2));
                pages.wrote.extend(by.map(|by| (last, by)));
                let came = Arrived { by: by.map(session), ..came(last, to, !pages.quiet) };
                agent.mail.arrive(came, agent.now);
                pages.waits.insert(last, to);
                format!("may read {last}, that names {to:?} and that {by:?} wrote")
            }
            5 if known => {
                last += 1;
                agent.mail.tell(declined(one, last));
                pages.owed.insert((one, last));
                format!("has its draft {last} declined")
            }
            6..=8 if known => {
                let named = watches.get(one).map_or_else(|| dice.chance(2), |watch| watch.named);
                let watch =
                    watches.entry(one).or_insert(Goes { named, after: None, printed: vec![] });
                let asks = named.then(|| session(one));
                let hears = agent.mail.watch(&place, asks.as_ref(), agent.now).unwrap();
                let keeps = if named { one } else { pages.last(folder(one)).unwrap() };
                assert_eq!(hears.keeps, Some(session(keeps)));
                pages.kept.insert(keeps, agent.now);
                agent.mail.wake(all, agent.now);
                let (heard, position) = agent.hears(&hears, watch.after);
                watch.after = Some(position);
                let mut lines = BTreeSet::new();
                for (position, event) in heard {
                    if let [number] = messages(std::slice::from_ref(&event))[..] {
                        assert!(lines.insert(number), "two lines\n{}", story.join("\n"));
                    }
                    // The program may end with the line in its hands.
                    if !dice.chance(4) {
                        agent.mail.heard(&hears, position);
                        if name(session_of(&event)) == keeps {
                            pages.learns(keeps, &event);
                        }
                    }
                    watch.printed.push(event);
                }
                // It missed nothing of what its agent does not know.
                for event in agent.owes(keeps) {
                    let number = messages(std::slice::from_ref(&event)).pop();
                    let is_known = number.is_some_and(|n| pages.knows.contains(&(keeps, n)));
                    let is_said = is_known || watch.printed.contains(&event);
                    assert!(is_said, "{event:?}\n{}", story.join("\n"));
                }
                if dice.chance(3) {
                    watches.remove(one);
                }
                format!("is watched, named: {named}, keeps {keeps}")
            }
            9 if dice.chance(3) => {
                pages.stopped = !pages.stopped;
                agent.mail.stop(pages.stopped, agent.now);
                format!("sees that agents are stopped: {}", pages.stopped)
            }
            11 if dice.chance(3) => {
                pages.quiet = !pages.quiet;
                agent.mail.review(|came| came.wakes = !pages.quiet);
                // What wakes again wakes as new.
                pages.knows.clear();
                format!("is told that messages wake nobody: {}", pages.quiet)
            }
            10 => {
                // The daemon was away, and starts from what it stored.
                let stored = serde_json::to_vec(&agent.mail).unwrap();
                let then = agent.now - 1;
                agent.now += [0, 50, 300][dice.roll(3) as usize];
                agent.mail = serde_json::from_slice(&stored).unwrap();
                agent.mail.start(agent.now);
                for one in
                    NAMES.into_iter().filter(|one| pages.is_watched(one, then)).collect::<Vec<_>>()
                {
                    pages.kept.insert(one, agent.now);
                }
                "has a daemon that starts again".to_owned()
            }
            _ => {
                let times = [20, 58, 61, 29 * MINUTE, 31 * MINUTE, DAY, 8 * DAY];
                let time = times[dice.roll(7) as usize];
                agent.now += time;
                format!("lets {time} s pass")
            }
        };
        story.push(format!("{} {one} {what}", agent.now - START));
        agent.mail.wake(all, agent.now);
        pages.check(&agent, &story);
    }
}
fn session_of(event: &Event) -> &Session {
    match event {
        Event::Message { session, .. }
        | Event::Sent { session, .. }
        | Event::Declined { session, .. }
        | Event::Refused { session, .. }
        | Event::Stopped { session }
        | Event::Resumed { session } => session,
    }
}
