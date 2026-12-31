//! Which session wakes, what it finds, and what its watch hears.

use agora::{
    mail::{Arrived, At, Hears, LETTERS, LISTED, Mail, SEATS, Seat, Signed, Unknown},
    server::{Caller, Process},
};
use agora_contract::{
    harness::{Event, Letter, Outcome, Standing},
    ids::{ChannelLabel, Number, Program, Session},
    message::Identity,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
const START: u64 = 1_798_000_000;

fn session(name: &str) -> Session {
    format!("{name}-0000").try_into().unwrap()
}
fn program(name: &str) -> Program {
    name.try_into().unwrap()
}
fn caller(folder: &str, of: &str) -> Caller {
    Caller { folder: folder.into(), program: Some(program(of)), above: vec![] }
}
/// The same, that these processes started, the nearest first.
fn under(above: &[u32], folder: &str) -> Caller {
    let above = above.iter().map(|id| Process { id: *id, start: START }).collect();
    Caller { above, ..caller(folder, "claude-code") }
}
fn at(channel: u32, number: u64) -> At {
    let channel = format!("{channel:032x}").try_into().unwrap();
    At { channel, number: number.try_into().unwrap() }
}
fn came(number: u64, to: Option<&str>, wakes: bool) -> Arrived {
    let letter = json!({"message": format!("room#{number}"), "kind": "note", "from": "camille",
        "standing": "owner", "to": [], "text": format!("text {number}")});
    let letter: Letter = serde_json::from_value(letter).unwrap();
    let author = Identity::Person(format!("{:032x}", 2).try_into().unwrap());
    Arrived {
        at: at(1, number),
        letter,
        signed: Signed { author, session: None, to: vec![] },
        to: to.into_iter().map(session).collect(),
        by: None,
        elsewhere: false,
        wakes,
        prefer: vec![],
    }
}
fn from(standing: Standing, came: Arrived) -> Arrived {
    let letter = Letter { standing, ..came.letter };
    Arrived { letter, ..came }
}
/// The same, that names these sessions.
fn names(number: u64, to: &[&str]) -> Arrived {
    Arrived { to: to.iter().map(|one| session(one)).collect(), ..came(number, None, true) }
}
fn all(_: &Seat, _: &ChannelLabel) -> bool {
    true
}
/// The limits keep the channel out of these folders.
fn but(shut: &BTreeSet<&'static str>) -> impl Fn(&Seat, &ChannelLabel) -> bool {
    move |seat, _| !shut.contains(seat.folder.to_str().unwrap())
}
fn declined(one: &str, draft: u64) -> Event {
    Event::Declined { session: session(one), draft: draft.try_into().unwrap() }
}

/// An agent whose sessions all work under the same program, each in its folder.
#[derive(Clone)]
struct Agent {
    mail: Mail,
    now: u64,
    shut: BTreeSet<&'static str>,
}
impl Agent {
    fn new(sessions: &[&str]) -> Self {
        let mut agent = Self { mail: Mail::new(START * 1000), now: START, shut: BTreeSet::new() };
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
    /// Whether this message is still here.
    fn has(&self, number: u64) -> bool {
        self.mail.letter(&format!("room#{number}").try_into().unwrap()).is_some()
    }
    /// What waits for it, looked at from outside.
    fn finds(&self, one: &str) -> Vec<u64> {
        let may = but(&self.shut);
        let (list, _) = self.mail.clone().inbox(&session(one), may, self.now).unwrap();
        list.iter().map(|envelope| number(envelope.message.as_str())).collect()
    }
    /// All that a watch hears from this position on, and where it is then. It begins, or goes on with
    /// the session that it keeps.
    fn hears(&mut self, hears: &Hears, after: Option<Number>) -> (Vec<(Number, Event)>, Number) {
        self.takes(hears, after, hears.keeps.as_ref())
    }
    /// The same, for one that kept this other session there.
    fn takes(
        &mut self,
        hears: &Hears,
        mut after: Option<Number>,
        kept: Option<&Session>,
    ) -> (Vec<(Number, Event)>, Number) {
        let (mut kept, mut heard) = (kept, vec![]);
        loop {
            let next = self.mail.next(hears, after, kept);
            assert!(after.is_none_or(|after| next.position >= after));
            (after, kept) = (Some(next.position), hears.keeps.as_ref());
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
    /// `agora watch`, that names nobody.
    fn asks(&mut self, watch: &Caller) -> Hears {
        let hears = self.mail.watch(watch, None, self.now).unwrap();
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
    let kept = both.keeps;
    let both = agent.mail.watch(&place, None, agent.now).unwrap();
    assert_eq!(both.keeps, Some(session("old")));
    let (heard, _) = agent.takes(&both, Some(position), kept.as_ref());
    assert!(heard.iter().any(|(_, event)| *event == declined("old", 1)));
    assert_eq!(agent.mail.watch(&place, Some(&session("gone")), 1), Err(Unknown));
    let nobody = Hears { all: vec![], keeps: None };
    assert_eq!(agent.mail.watch(&caller("nowhere", "codex"), None, 1), Ok(nobody.clone()));
    assert_eq!(agent.mail.next(&nobody, None, None).event, None);
}

/// Two conversations of one folder, each in a program of its own. A shell started one watch.
#[test]
fn a_watch_hears_the_sessions_of_the_program_that_started_it() {
    let mut agent = Agent::new(&[]);
    let (first, second) = (under(&[1], "same"), under(&[2], "same"));
    agent.mail.join(&session("a"), &first, agent.now);
    agent.mail.join(&session("b"), &second, agent.now);
    // It is another one, that had this number before.
    let mut before = first.clone();
    before.above[0].start -= DAY;
    agent.mail.join(&session("c"), &before, agent.now);
    for _ in 0..(HOUR / 20) {
        assert_eq!(agent.asks(&under(&[7, 1, 6], "elsewhere")), only("a"));
        assert_eq!(agent.asks(&second), only("b"));
        agent.later(20);
        agent.mail.call(&session("b"), &second, agent.now).unwrap();
    }
    agent.comes(1, Some("a"));
    assert_eq!((agent.told("a"), agent.told("b")), (vec![1], vec![]));
    // The agent of the second one started a third one.
    let third = under(&[3, 6, 2], "same");
    agent.mail.join(&session("d"), &third, agent.now);
    assert_eq!(agent.asks(&third), only("d"));
    // Another kind of program that it started has no session.
    let codex = Caller { program: Some(program("codex")), ..third };
    assert_eq!(agent.asks(&codex), Hears { all: vec![], keeps: None });
}

/// A person opens a program there for something else, and it has the same watch.
#[test]
fn a_program_that_joined_nothing_takes_no_line_of_the_others() {
    let mut agent = Agent::new(&[]);
    let (first, second, third) = (under(&[1], "same"), under(&[2], "same"), under(&[3], "same"));
    agent.mail.join(&session("a"), &first, agent.now);
    agent.mail.join(&session("b"), &second, agent.now + 1);
    let nobody = Hears { all: vec![], keeps: None };
    let mut after = [None; 2];
    let mut said = vec![];
    for turn in 0..9 {
        for (watch, after) in [&first, &second].into_iter().zip(&mut after) {
            let hears = agent.asks(watch);
            let (heard, position) = agent.hears(&hears, *after);
            heard.iter().for_each(|(position, _)| agent.mail.heard(&hears, *position));
            said.extend(heard.into_iter().map(|(_, event)| event));
            *after = Some(position);
        }
        agent.later(10);
        if turn == 2 {
            agent.arrives(names(1, &["a", "b"]));
        }
        if turn == 6 {
            // It comes back first when the daemon starts again.
            agent.now += DAY;
            agent.mail.start(agent.now);
        }
        assert_eq!(agent.asks(&third), nobody);
        agent.later(10);
    }
    assert_eq!(messages(&said), [1, 1], "each of them says it once");
}

/// Two conversations go on in new programs. The agent has nothing that says so, and may not call
/// `agora_join` again.
#[test]
fn a_conversation_that_is_resumed_is_heard_there() {
    for joins in [false, true] {
        let mut agent = Agent::new(&[]);
        for (one, before) in [("a", under(&[1], "same")), ("b", under(&[2], "same"))] {
            agent.mail.join(&session(one), &before, agent.now);
            assert_eq!(agent.asks(&before), only(one));
        }
        // Both programs end here, before this message.
        agent.later(20);
        agent.comes(1, Some("a"));
        let (first, second) = (under(&[3], "same"), under(&[4], "same"));
        let hears = agent.asks(&first);
        let position = agent.hears(&hears, None).1;
        agent.now += 1;
        for (one, place) in [("a", &first), ("b", &second)] {
            match joins {
                true => _ = agent.mail.join(&session(one), place, agent.now),
                false => agent.mail.call(&session(one), place, agent.now).unwrap(),
            }
        }
        agent.later(if joins { 1 } else { MINUTE });
        // This watch was already further, and says what came between the two.
        assert_eq!(agent.asks(&first), only("a"));
        let (heard, position) = agent.takes(&only("a"), Some(position), None);
        assert_eq!(heard.len(), 1, "{joins}");
        assert_eq!(agent.asks(&first), only("a"));
        assert_eq!(agent.hears(&only("a"), Some(position)).0, []);
        // One waits, and the other one works.
        for _ in 0..(HOUR / 20) {
            assert_eq!((agent.asks(&first), agent.asks(&second)), (only("a"), only("b")));
            agent.later(20);
            agent.mail.call(&session("b"), &second, agent.now).unwrap();
        }
        agent.comes(2, Some("a"));
        assert_eq!((agent.told("a"), agent.told("b")), (vec![1, 2], vec![]));
    }
}

/// A conversation that has just ended is the one that was busy last.
#[test]
fn a_message_wakes_a_session_that_a_watch_hears() {
    let mut agent = Agent::new(&["alive", "ended"]);
    agent.mail.wrote(&session("ended"), &at(1, 1).channel);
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
            (0..3).for_each(|_| assert_eq!(messages(&agent.prints("a", true)), [1]));
        }
        agent.mail.review(|came| came.wakes = false);
        agent.mail.wake(all, agent.now);
        assert!(agent.told("a").is_empty() && agent.prints("a", true).is_empty());
        assert_eq!(agent.finds("a"), [1]);
        agent.mail.review(|came| came.wakes = true);
        agent.mail.wake(all, agent.now);
        assert_eq!(messages(&agent.prints("a", true)), [1]);
    }
}

/// Each line gives a turn to the program, and nothing keeps its session open during this turn.
#[test]
fn a_session_hears_of_a_message_three_times_whatever_happens_between() {
    for (turn, speaks, looks) in [
        (30, true, false),
        (150, false, false),
        (150, true, false),
        (31 * MINUTE, true, false),
        (70 * MINUTE, false, true),
    ] {
        let mut agent = Agent::new(&["a"]);
        agent.watch("a", true);
        // Its last call is far away: only a watch keeps it open.
        agent.watches("a", true, 40 * MINUTE);
        agent.comes(1, None);
        let mut said = 0;
        for number in 2..40 {
            said += messages(&agent.prints("a", true)).iter().filter(|one| **one == 1).count();
            if looks {
                agent.inbox("a");
            }
            agent.later(turn);
            if speaks {
                agent.arrives(came(number, None, false));
            }
        }
        assert_eq!(said, 3, "{turn} {speaks} {looks}");
        // It is there all the same, and another session can still hear of it.
        assert!(agent.finds("a").contains(&1));
        agent.later(DAY);
        agent.join("b");
        assert_eq!(agent.told("b"), [1]);
    }
}

/// One that heard enough of it is the last one to choose, and gives it to the next one that opens.
#[test]
fn a_message_goes_to_a_session_that_can_still_hear_of_it() {
    for opens in [["a", "b"], ["b", "a"]] {
        let mut agent = Agent::new(&["a", "b"]);
        agent.comes(1, None);
        agent.watch("b", true);
        (0..3).for_each(|_| assert_eq!(messages(&agent.prints("b", true)), [1]));
        agent.later(DAY);
        for one in opens {
            agent.join(one);
            agent.watch("b", true);
        }
        assert_eq!((agent.told("a"), agent.told("b")), (vec![1], vec![]), "{opens:?}");
    }
}

#[test]
fn each_session_that_a_message_names_gets_it() {
    let mut agent = Agent::new(&["a", "b", "c"]);
    agent.arrives(names(1, &["a", "b"]));
    let told = |agent: &Agent| ["a", "b", "c"].map(|one| agent.told(one));
    let finds = |agent: &Agent| ["a", "b", "c"].map(|one| agent.finds(one));
    assert_eq!(told(&agent), [vec![1], vec![1], vec![]]);
    assert_eq!(finds(&agent), [vec![1], vec![1], vec![]]);
    // Each author hears of each of them once.
    assert!(!agent.read("c", 1) && agent.read("a", 1) && !agent.read("a", 1));
    assert_eq!(
        (told(&agent), finds(&agent)),
        ([vec![], vec![1], vec![]], [vec![], vec![1], vec![]])
    );
    assert!(agent.read("b", 1) && !agent.read("b", 1));
    assert_eq!((told(&agent), finds(&agent)), ([vec![], vec![], vec![]], [vec![], vec![], vec![]]));
}

/// Another one gets the share of each session that is over, and hears of the message once.
#[test]
fn the_shares_of_two_sessions_make_one_line() {
    let mut agent = Agent::new(&["a", "b"]);
    agent.later(DAY);
    agent.arrives(names(1, &["a", "b"]));
    agent.join("c");
    let heard = agent.owes("c");
    assert_eq!(messages(&heard), [1]);
    assert_eq!(messages(&agent.prints("c", true)), [1]);
    // The first one is back, and the other one is not told by the third a second time.
    agent.call("a");
    assert_eq!((agent.told("a"), agent.told("b"), agent.told("c")), (vec![1], vec![1], vec![1]));
    (0..9).for_each(|_| _ = agent.prints("c", true));
    assert!(agent.told("c").is_empty());
    // What waits for the second one still waits for the third one, and not for the first one.
    assert!(agent.read("a", 1));
    assert_eq!((agent.finds("a"), agent.finds("b"), agent.finds("c")), (vec![], vec![1], vec![1]));
    assert!(agent.read("c", 1));
    assert_eq!((agent.finds("b"), agent.told("b")), (vec![], vec![]));

    // The first one is back before the watch of the third one asks: it still has the other share.
    let mut agent = Agent::new(&["a", "b"]);
    agent.later(DAY);
    agent.join("c");
    let hears = agent.watch("c", true);
    let (_, position) = agent.hears(&hears, None);
    agent.arrives(names(1, &["a", "b"]));
    agent.call("a");
    assert_eq!(agent.hears(&hears, Some(position)).0.len(), 1);

    // The second one closes later. The third one hears of it again only when it was done with it.
    for has_read in [false, true] {
        let mut agent = Agent::new(&["a"]);
        agent.later(DAY);
        ["b", "c"].iter().for_each(|one| agent.join(one));
        agent.arrives(names(1, &["a", "b"]));
        let hears = agent.watch("c", true);
        let (heard, position) = agent.hears(&hears, None);
        heard.iter().for_each(|(position, _)| agent.mail.heard(&hears, *position));
        assert_eq!((heard.len(), agent.finds("b")), (1, vec![1]));
        assert!(!has_read || agent.read("c", 1));
        agent.watches("c", true, 31 * MINUTE);
        assert_eq!(agent.hears(&hears, Some(position)).0.len(), usize::from(has_read));
        assert!(agent.read("c", 1) && agent.finds("b").is_empty());
    }
}

/// Anyone can write to everyone in a channel, and their notes wait without a sound.
#[test]
fn what_is_only_kept_hides_nothing_that_matters() {
    let mut agent = Agent::new(&["a"]);
    for number in 1..=60 {
        agent.arrives(from(Standing::Information, came(number, None, false)));
    }
    for number in 61..=61 + LISTED as u64 {
        agent.arrives(from(Standing::Information, came(number, None, true)));
    }
    // What has just woken it comes before what it has seen, and what its owner says between them.
    let list = agent.inbox("a");
    assert_eq!((list.len(), list[0], list[49]), (LISTED, 61, 110));
    let list = agent.inbox("a");
    assert_eq!((list.len(), list[0], list[49]), (LISTED, 61, 111));
    agent.arrives(from(Standing::Owner, came(200, None, false)));
    agent.arrives(from(Standing::Information, came(201, None, false)));
    let list = agent.inbox("a");
    assert_eq!((list.len(), list[0], list[49]), (LISTED, 61, 200), "the oldest one is first");
    // The owner writes to a whole channel too, and its watch says to look at the last one.
    for number in 301..=350 {
        agent.arrives(from(Standing::Owner, came(number, None, false)));
    }
    agent.arrives(from(Standing::Information, came(400, None, true)));
    assert_eq!(agent.told("a"), [400]);
    let list = agent.inbox("a");
    assert_eq!((list.len(), list[0], list[49]), (LISTED, 200, 400));
    let list = agent.inbox("a");
    assert_eq!((list.len(), list[0], list[49]), (LISTED, 200, 349));
}

/// They can write as many as they want, too.
#[test]
fn what_matters_least_is_forgotten_first() {
    use Standing::{Information, Owner};
    let first = [(Owner, true), (Owner, false), (Information, true), (Information, false)];
    for (many, gone) in [
        ((Information, false), [4, 5, 6]),
        ((Information, true), [3, 4, 5]),
        ((Owner, true), [2, 3, 4]),
    ] {
        let mut agent = Agent::new(&["a"]);
        let each = first.into_iter().chain(std::iter::repeat(many));
        for (number, (standing, wakes)) in (1..=LETTERS as u64 + 3).zip(each) {
            agent.mail.arrive(from(standing, came(number, None, wakes)), agent.now);
        }
        let is_gone = |number: &u64| !agent.has(*number);
        assert_eq!((1..=10).filter(is_gone).collect::<Vec<_>>(), gone, "{many:?}");
    }
}

/// Anyone in a channel that the owner closed to this session can name it.
#[test]
fn a_session_that_is_over_hears_nothing_that_the_limits_keep_out() {
    let mut agent = Agent::new(&["a"]);
    agent.later(DAY);
    let none = |_: &Seat, _: &ChannelLabel| false;
    agent.mail.arrive(came(1, Some("a"), true), agent.now);
    agent.mail.wake(none, agent.now);
    assert!(agent.told("a").is_empty());
    // Nor what came before the owner said so.
    agent.comes(2, Some("a"));
    assert_eq!(agent.told("a"), [2]);
    agent.mail.wake(none, agent.now);
    assert!(agent.told("a").is_empty());
}

#[test]
fn a_channel_that_is_forgotten_takes_its_messages_away() {
    let mut agent = Agent::new(&["a"]);
    agent.comes(1, None);
    agent.arrives(Arrived { at: at(2, 2), ..came(2, None, true) });
    agent.mail.forget(&at(1, 1).channel);
    assert_eq!((agent.finds("a"), agent.told("a")), (vec![2], vec![2]));
    assert!(agent.mail.letter(&"room#1".try_into().unwrap()).is_none());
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
        assert!(agent.mail.next(&hears, None, None).event.is_some());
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
            let next = mail.clone().next(&only(one), None, None).event;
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
        woken(Arrived { to: vec![session("a")], ..prefer(4, &["claude-code"]) }, &|_| true),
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
        mail.wrote(&session("a"), &at(1, 1).channel);
        if watched {
            mail.watch(&caller("a", "codex"), Some(&session("a")), START).unwrap();
        }
        let prefer = vec![program("claude-code")];
        mail.arrive(Arrived { prefer, ..came(1, None, true) }, START);
        mail.wake(all, START);
        let woken = |one: &str| mail.clone().next(&only(one), None, None).event.is_some();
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
    agent.mail.wrote(&session("a"), &at(1, 1).channel);
    agent.mail.wrote(&session("c"), &at(2, 1).channel);
    agent.comes(1, None);
    assert_eq!(agent.told("a"), [1]);
    // The clock is set back between two of them.
    agent.now -= HOUR / 4;
    agent.call("b");
    agent.mail.wrote(&session("b"), &at(1, 1).channel);
    agent.now += HOUR / 4;
    agent.call("c");
    agent.comes(2, None);
    assert_eq!(agent.told("b"), [2]);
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
        assert_eq!(agent.mail.next(&only("a"), None, None).event, Some(declined("a", 3)));
        agent.join("a");
    }
    assert_eq!(agent.prints("a", true), [declined("a", 3)]);
    assert_eq!(agent.owes("a"), []);
    // The same is in the answer of `agora_inbox`.
    let draft = 3.try_into().unwrap();
    assert_eq!(agent.mail.ended(&session("b")), [Outcome::Declined { draft }]);
    agent.inbox("b");
    assert_eq!((agent.owes("b"), agent.mail.ended(&session("b"))), (vec![], vec![]));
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

/// Any program of this account can say it on the socket.
#[test]
fn a_position_that_no_store_gave_counts_for_nothing() {
    let mut agent = Agent::new(&["a"]);
    agent.comes(1, None);
    let hears = only("a");
    for far in [Number::MAX, Number::MAX - 1, 1 << 52] {
        let far = far.try_into().unwrap();
        let heard = agent.mail.next(&hears, Some(far), hears.keeps.as_ref());
        assert_eq!(messages(heard.event.as_slice()), [1]);
        assert!(heard.position.get() < START * 1001);
    }
    agent.comes(2, None);
    assert_eq!(agent.told("a"), [1, 2]);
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
    // The last one that called is the last one all the same.
    let mut agent = Agent::new(&["c"]);
    let place = caller("c", "claude-code");
    agent.now -= HOUR / 4;
    agent.mail.join(&session("b"), &place, agent.now);
    agent.comes(1, None);
    assert_eq!((agent.told("b"), agent.told("c")), (vec![1], vec![]));
    assert_eq!(agent.asks(&place).keeps, Some(session("b")));
}

/// Any program can call under the name of a session, that everyone in the channel sees. The limits
/// of the one that calls count, and the watch still hears it where it joined.
#[test]
fn a_session_is_heard_where_it_joined() {
    let mut agent = Agent::new(&["a"]);
    let nobody = Hears { all: vec![], keeps: None };
    let (before, place) = (caller("a", "claude-code"), caller("elsewhere", "codex"));
    agent.now += 1;
    agent.mail.call(&session("a"), &place, agent.now).unwrap();
    let seat = agent.mail.seat(&session("a")).unwrap();
    assert_eq!((&seat.folder, &seat.program), (&place.folder, &place.program));
    assert_eq!((agent.asks(&place), agent.asks(&before)), (nobody.clone(), only("a")));
    // A program goes on with the same conversation there, and says so.
    agent.mail.join(&session("a"), &place, agent.now);
    assert_eq!((agent.asks(&before), agent.asks(&place)), (nobody.clone(), only("a")));

    // The watch of its program has it, whoever calls.
    let mut agent = Agent::new(&[]);
    let (its, other) = (under(&[1], "a"), under(&[2], "elsewhere"));
    agent.mail.join(&session("a"), &its, agent.now);
    assert_eq!(agent.asks(&its), only("a"));
    agent.mail.call(&session("a"), &other, agent.now).unwrap();
    assert_eq!((agent.asks(&other), agent.asks(&its)), (nobody.clone(), only("a")));
    // This one stops between two turns, and keeps its right. What the other one printed meanwhile did
    // not reach its agent.
    let position = agent.hears(&only("a"), None).1;
    agent.later(MINUTE);
    agent.comes(1, Some("a"));
    for (watch, after) in [(&other, None), (&its, Some(position))] {
        assert_eq!(agent.asks(watch), only("a"));
        let heard = agent.hears(&only("a"), after).0;
        let [(position, Event::Message { .. })] = heard[..] else { panic!("{heard:?}") };
        agent.mail.heard(&only("a"), position);
    }
    assert_eq!(agent.asks(&other), nobody);
}

/// It goes on for a while where nobody waits for an event, then in its first program again.
#[test]
fn a_conversation_that_comes_back_hears_what_came_while_it_was_away() {
    let mut agent = Agent::new(&[]);
    let (its, other) = (under(&[1], "same"), under(&[2], "same"));
    let joins = |agent: &mut Agent, one: &str, place: &Caller| {
        agent.now += 1;
        agent.mail.join(&session(one), place, agent.now);
    };
    joins(&mut agent, "b", &its);
    joins(&mut agent, "a", &its);
    let hears = agent.asks(&its);
    let (_, position) = agent.hears(&hears, None);
    assert_eq!(hears.keeps, Some(session("a")));
    joins(&mut agent, "a", &other);
    agent.comes(1, Some("a"));
    // Its watch goes on with the other one, and past this message.
    let kept = hears.keeps;
    let hears = agent.asks(&its);
    assert_eq!(hears, only("b"));
    let (heard, position) = agent.takes(&hears, Some(position), kept.as_ref());
    assert_eq!(heard, []);
    joins(&mut agent, "a", &its);
    let kept = hears.keeps;
    let hears = agent.asks(&its);
    let heard = agent.takes(&hears, Some(position), kept.as_ref()).0;
    let heard: Vec<_> = heard.into_iter().map(|(_, event)| event).collect();
    assert_eq!((hears.keeps, messages(&heard)), (Some(session("a")), vec![1]));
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
        let (mut after, mut kept) = (agent.hears(&hears, None).1, hears.keeps);
        calls(&mut agent, "b");
        agent.mail.tell(declined("a", 1));
        if by_name {
            // The program of this one ends with the line in its hands.
            agent.mail.watch(&place, Some(&session("a")), agent.now).unwrap();
            agent.now += MINUTE;
        }
        let mut heard = vec![];
        for one in ["b", "a", "a"] {
            if one == "a" {
                calls(&mut agent, "a");
            }
            let hears = agent.mail.watch(&place, None, agent.now).unwrap();
            assert_eq!(hears.keeps, Some(session(one)));
            let (events, position) = agent.takes(&hears, Some(after), kept.as_ref());
            events.iter().for_each(|(position, _)| agent.mail.heard(&hears, *position));
            heard.push(events.len());
            (after, kept) = (position, hears.keeps);
        }
        assert_eq!(heard, [1, 1, 0]);
    }
}

/// The other conversation of this program goes on first. Its three lines come after this one.
#[test]
fn a_line_that_another_conversation_had_does_not_count() {
    let mut agent = Agent::new(&[]);
    let place = under(&[1], "same");
    for one in ["a", "b"] {
        agent.now += 1;
        agent.mail.join(&session(one), &place, agent.now);
    }
    let hears = agent.asks(&place);
    let mut after = Some(agent.hears(&hears, None).1);
    agent.comes(1, Some("a"));
    let mut said = vec![];
    for turn in 0..6 {
        if turn == 1 {
            agent.now += 1;
            agent.mail.call(&session("a"), &place, agent.now).unwrap();
        }
        let hears = agent.asks(&place);
        let (heard, _) = agent.hears(&hears, after);
        heard.iter().for_each(|(position, _)| agent.mail.heard(&hears, *position));
        said.push((hears.keeps.unwrap(), heard.len()));
        // The program stops its watch at each line.
        after = None;
    }
    let to = |one, times| (session(one), times);
    let once = [to("b", 1), to("a", 1), to("a", 1), to("a", 1), to("a", 0), to("a", 0)];
    assert_eq!(said, once);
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
    let next = agent.mail.next(&hears, Some(after), hears.keeps.as_ref()).event.unwrap();
    assert_eq!(messages(&[next]), [LISTED as u64 + 1]);
    // What was read goes first, then the oldest.
    agent.read("a", 7);
    agent.comes(LETTERS as u64 + 1, None);
    assert!(!agent.has(7) && agent.has(1));
    agent.comes(LETTERS as u64 + 2, None);
    assert!(!agent.has(1) && agent.has(2));
    // Nothing says any more that one waits when it is gone.
    let next = LISTED as u64 + 1;
    assert!(agent.told("a").contains(&next));
    (3..100).for_each(|n| agent.comes(LETTERS as u64 + n, None));
    assert!(!agent.has(next) && !agent.told("a").contains(&next));
    // As the store keeps it.
    let whole = serde_json::to_vec(&agent.mail).unwrap();
    assert_eq!(serde_json::from_slice::<Mail>(&whole).unwrap(), agent.mail);

    // The session that called the longest ago makes room, unless it is open.
    let mut agent = Agent::new(&["old", "kept", "next"]);
    agent.watch("old", true);
    agent.comes(1, None);
    assert_eq!(messages(&agent.prints("old", true)), [1]);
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
    assert!(!serde_json::to_string(&agent.mail).unwrap().contains("old-0000"));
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
    /// The process from which each session joined, and called last, when the kernel said it.
    joined: BTreeMap<&'static str, u32>,
    called_by: BTreeMap<&'static str, u32>,
    /// The last time that each session had a watch of its own, and the process of that watch.
    own: BTreeMap<&'static str, (u64, Option<u32>)>,
    /// The messages, and who has to get each: the sessions that it names, or nobody in particular.
    waits: BTreeMap<u64, Sent>,
    /// The messages that a session was told of, or saw in its inbox, since it was over or since
    /// the limits kept them out.
    knows: BTreeSet<(&'static str, u64)>,
    /// How many times a watch printed it for this session, since it wakes.
    times: BTreeMap<(&'static str, u64), usize>,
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
struct Sent {
    names: Vec<&'static str>,
    /// Those that did not get it yet.
    left: BTreeSet<Option<&'static str>>,
}
const NAMES: [&str; 4] = ["a", "b", "c", "d"];
/// The processes above a watch: nobody knows them, a program, a shell of another program, or a program
/// that an agent of the first one started.
const ABOVE: [&[u32]; 4] = [&[], &[1], &[9, 2], &[2, 1]];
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
    /// The sessions that are open, and that the limits let a message reach.
    fn reached(&self, agent: &Agent) -> BTreeSet<&'static str> {
        let is_reached =
            |one: &&str| self.is_open(one, agent.now) && !agent.shut.contains(folder(one));
        NAMES.into_iter().filter(is_reached).collect()
    }
    /// The sessions of a watch that names none, in this folder and below these processes, and the
    /// one of these processes that has them.
    fn hears(&self, place: &str, above: &[u32], now: u64) -> (Vec<&'static str>, Option<u32>) {
        // The other watch that has it by now.
        let other = |who: &str, by: Option<u32>| {
            self.own.get(who).is_some_and(|(at, of)| now - at < 60 && (by.is_none() || *of != by))
        };
        let all = self.called.keys().copied();
        for by in above {
            let goes_on = |who: &str| self.called_by.get(who) == Some(by) && !other(who, Some(*by));
            let is_its = |who: &&'static str| self.joined.get(who) == Some(by) || goes_on(who);
            let its: Vec<_> = all.clone().filter(is_its).collect();
            if !its.is_empty() {
                return (its, Some(*by));
            }
        }
        let is_left = |who: &&'static str| folder(who) == place && !other(who, None);
        (all.filter(is_left).collect(), None)
    }
    fn check(&mut self, agent: &Agent, story: &[String]) {
        let now = agent.now;
        // One that the limits keep the messages out of counts as one that is over.
        let open = self.reached(agent);
        self.knows.retain(|(one, _)| open.contains(one));
        let owes: BTreeMap<_, _> = NAMES.map(|one| (one, agent.owes(one))).into();
        let told: BTreeMap<_, _> = NAMES.map(|one| (one, messages(&owes[one]))).into();
        assert!(!self.quiet || told.values().all(Vec::is_empty), "{}", story.join("\n"));
        let is_out = |one: &&str| agent.shut.contains(folder(one));
        let hears = NAMES.into_iter().filter(is_out).any(|one| !told[one].is_empty());
        assert!(!hears, "the limits keep it out\n{}", story.join("\n"));
        for (number, sent) in &self.waits {
            let (by, names) = (self.wrote.get(number), &sent.names);
            let is_other = |one: &&&'static str| !names.contains(*one) && by != Some(*one);
            let others: BTreeSet<_> = open.iter().filter(is_other).copied().collect();
            let why = format!("{number} for {names:?}, open: {open:?}\n{}", story.join("\n"));
            let is_told = |one: &&'static str| told[one].contains(number);
            let has_seen = |one: &&'static str| self.knows.contains(&(*one, *number));
            let knows = |one: &&'static str| is_told(one) || has_seen(one);
            // It heard of it three times, and hears no more.
            let is_tired =
                |one: &&'static str| self.times.get(&(*one, *number)).is_some_and(|n| *n == 3);
            for to in sent.left.iter().filter(|_| !self.quiet) {
                if let Some(named) = to.filter(|one| open.contains(one)) {
                    assert!(knows(&named) || is_tired(&named), "{why}");
                    continue;
                }
                assert!(others.iter().any(knows) || others.iter().all(is_tired), "{why}");
                // Nobody knows of it yet: it is for one that can hear it.
                let hears = |one: &&&'static str| self.is_watched(one, now) && !is_tired(one);
                if !others.iter().any(has_seen) && others.iter().any(|one| hears(&one)) {
                    assert!(others.iter().filter(hears).any(is_told), "{why}");
                }
            }
            for one in self.called.keys() {
                let is_over = |to: &Option<&'static str>| to.is_none_or(|to| !open.contains(to));
                let finds = match names.contains(one) {
                    _ if is_out(one) => false,
                    true => sent.left.contains(&Some(*one)),
                    false => by != Some(one) && sent.left.iter().any(is_over),
                };
                assert_eq!(agent.finds(one).contains(number), finds, "{one}: {why}");
                // Nothing that was read comes back.
                let is_its = |to: &Option<&'static str>| *to == Some(*one) || !names.contains(one);
                assert!(!is_told(one) || sent.left.iter().any(is_its), "{one}: {why}");
            }
        }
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
    fn calls(&mut self, one: &'static str, by: Option<u32>, now: u64) {
        self.called.insert(one, now);
        self.called_by.remove(one);
        self.called_by.extend(by.map(|by| (one, by)));
    }
    /// The agent of this session has this line before it.
    fn learns(&mut self, one: &'static str, event: &Event) {
        match event {
            Event::Message { message, .. } => {
                let it = (one, number(message.as_str()));
                self.knows.insert(it);
                *self.times.entry(it).or_default() += 1;
                assert!(self.times[&it] <= 3, "{one} hears too much of {}", it.1);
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

/// A watch that goes on, below these processes, and what it has printed.
struct Goes {
    named: bool,
    above: &'static [u32],
    after: Option<Number>,
    kept: Option<Session>,
    printed: Vec<Event>,
}

/// Tells this many stories, or more of them with `STORIES=2000`.
fn stories(most: u64, tell: fn(u64)) {
    let next = AtomicU64::new(1);
    let last: u64 = std::env::var("STORIES").map_or(most, |n| n.parse().unwrap());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let draw = || Some(next.fetch_add(1, Relaxed)).filter(|seed| *seed <= last);
                std::iter::from_fn(draw).for_each(tell);
            });
        }
    });
}

#[test]
fn any_story_follows_the_pages() {
    stories(400, follow);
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
        // Two programs, and one that the kernel tells nothing of.
        let by = Some(dice.roll(3) as u32).filter(|by| *by > 0);
        let place = under(by.as_slice(), folder(one));
        let known = pages.called.contains_key(one);
        agent.now += 1;
        let what = match dice.roll(14) {
            0 => {
                agent.mail.join(&session(one), &place, agent.now);
                pages.calls(one, by, agent.now);
                pages.joined.remove(one);
                pages.joined.extend(by.map(|by| (one, by)));
                if pages.stopped {
                    pages.silent.insert(one);
                }
                format!("joins from {by:?}")
            }
            1 | 2 if known => {
                agent.mail.call(&session(one), &place, agent.now).unwrap();
                pages.calls(one, by, agent.now);
                agent.mail.wake(but(&agent.shut), agent.now);
                if pages.stopped {
                    pages.silent.insert(one);
                }
                if pages.stopped && dice.chance(2) {
                    "is told that agents are stopped".to_owned()
                } else if dice.chance(2) {
                    let may = but(&agent.shut);
                    let (list, _) = agent.mail.inbox(&session(one), may, agent.now).unwrap();
                    for envelope in list {
                        pages.knows.insert((one, number(envelope.message.as_str())));
                    }
                    pages.owed.retain(|(of, _)| *of != one);
                    "looks at its inbox".to_owned()
                } else if let Some(number) = agent.finds(one).first() {
                    let may = but(&agent.shut);
                    assert!(agent.mail.got(&session(one), &at(1, *number), may, agent.now));
                    let open = pages.reached(&agent);
                    let sent = pages.waits.get_mut(number).unwrap();
                    let is_named = sent.names.contains(&one);
                    // Its own share, or those of the sessions that are over.
                    sent.left.retain(|to| match is_named {
                        true => *to != Some(one),
                        false => to.is_some_and(|to| open.contains(to)),
                    });
                    format!("reads {number}")
                } else {
                    "calls".to_owned()
                }
            }
            3 | 4 => {
                last += 1;
                let to: Vec<_> = NAMES.into_iter().filter(|_| dice.chance(3)).collect();
                let by = NAMES[dice.roll(4) as usize];
                let by = Some(by).filter(|by| !to.contains(by) && !to.is_empty() && dice.chance(2));
                pages.wrote.extend(by.map(|by| (last, by)));
                let (by_it, wakes) = (by.map(session), !pages.quiet);
                agent.mail.arrive(Arrived { by: by_it, wakes, ..names(last, &to) }, agent.now);
                let said = format!("may read {last}, that names {to:?} and that {by:?} wrote");
                let nobody = to.is_empty().then_some(None);
                let left = to.iter().copied().map(Some).chain(nobody).collect();
                pages.waits.insert(last, Sent { names: to, left });
                said
            }
            5 if known => {
                last += 1;
                agent.mail.tell(declined(one, last));
                pages.owed.insert((one, last));
                format!("has its draft {last} declined")
            }
            6..=8 if known => {
                let begins = || Goes {
                    named: dice.chance(2),
                    above: ABOVE[dice.roll(4) as usize],
                    after: None,
                    kept: None,
                    printed: vec![],
                };
                let watch = watches.entry(one).or_insert_with(begins);
                let (named, above) = (watch.named, watch.above);
                let asks = named.then(|| session(one));
                let place = under(above, folder(one));
                let hears = agent.mail.watch(&place, asks.as_ref(), agent.now).unwrap();
                let (its, by) = match named {
                    true => (vec![one], None),
                    false => pages.hears(folder(one), above, agent.now),
                };
                let keeps = its.iter().copied().max_by_key(|one| pages.called[one]);
                let all = its.iter().map(|one| session(one)).collect();
                assert_eq!(hears, Hears { all, keeps: keeps.map(session) }, "{}", story.join("\n"));
                for one in its {
                    // One that names it hears it beside the one of its program.
                    let of = by.or(pages.own.remove(one).and_then(|(_, of)| of));
                    pages.own.extend((named || by.is_some()).then_some((one, (agent.now, of))));
                }
                pages.kept.extend(keeps.map(|one| (one, agent.now)));
                agent.mail.wake(but(&agent.shut), agent.now);
                let (heard, position) = agent.takes(&hears, watch.after, watch.kept.as_ref());
                (watch.after, watch.kept) = (Some(position), hears.keeps.clone());
                let mut lines = BTreeSet::new();
                for (position, event) in heard {
                    if let [number] = messages(std::slice::from_ref(&event))[..] {
                        // One for each session that it names, at most.
                        let several = pages.waits[&number].names.len() > 1;
                        let line = (number, several.then(|| name(session_of(&event))));
                        assert!(lines.insert(line), "two lines\n{}", story.join("\n"));
                    }
                    // The program may end with the line in its hands.
                    if !dice.chance(4) {
                        agent.mail.heard(&hears, position);
                        let one = name(session_of(&event));
                        if keeps == Some(one) {
                            pages.learns(one, &event);
                        }
                    }
                    watch.printed.push(event);
                }
                // It missed nothing of what its agent does not know.
                let has_seen = |n| keeps.is_some_and(|one| pages.knows.contains(&(one, n)));
                for event in keeps.map_or(vec![], |one| agent.owes(one)) {
                    let number = messages(std::slice::from_ref(&event)).pop();
                    let is_said = number.is_some_and(has_seen) || watch.printed.contains(&event);
                    assert!(is_said, "{event:?}\n{}", story.join("\n"));
                }
                if dice.chance(3) {
                    watches.remove(one);
                }
                format!("is watched, named: {named}, below {above:?}, keeps {keeps:?}")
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
                pages.times.clear();
                format!("is told that messages wake nobody: {}", pages.quiet)
            }
            12 if dice.chance(2) => {
                let place = folder(one);
                if !agent.shut.remove(place) {
                    agent.shut.insert(place);
                }
                format!("may hear nothing in its folder: {}", agent.shut.contains(place))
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
                let own = pages.own.values_mut().filter(|(at, _)| then - at < 60);
                own.for_each(|(at, _)| *at = agent.now);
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
        agent.mail.wake(but(&agent.shut), agent.now);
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

/// A program that runs an agent, and starts a watch that names nobody.
#[derive(Default)]
struct Terminal {
    /// Its process, while it runs.
    runs: Option<u32>,
    /// The conversation that is there, or that it can go on with.
    lives: Option<String>,
    after: Option<Number>,
    kept: Option<Session>,
}

/// Three programs work in one folder, for any time, and some never join.
#[test]
fn a_message_is_said_once_and_where_its_conversation_lives() {
    stories(100, live);
}
fn live(seed: u64) {
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed) | 1);
    let (mut agent, mut story) = (Agent::new(&[]), vec![format!("seed {seed}")]);
    let mut terminals: [Terminal; 3] = Default::default();
    let (mut processes, mut sessions, mut last) = (0, 0, 0);
    for _ in 0..60 {
        agent.now += 1;
        let who = dice.roll(3) as usize;
        let Terminal { runs, lives, after, .. } = &mut terminals[who];
        // A minute and a half: a watch takes up what a program that closed has left.
        let (mut rounds, mut sent) = (5, None);
        let what = match (*runs, dice.roll(7)) {
            (None, _) => {
                processes += 1;
                (*runs, *after) = (Some(processes), None);
                if dice.chance(2) {
                    *lives = None;
                }
                let place = under(&[processes], "same");
                let joins = dice.chance(2);
                match lives {
                    Some(one) if joins => _ = agent.mail.join(&session(one), &place, agent.now),
                    Some(one) => agent.mail.call(&session(one), &place, agent.now).unwrap(),
                    None => {}
                }
                format!("opens, with {lives:?}, and joins: {joins}")
            }
            (Some(_), 0) => {
                *runs = None;
                "closes".to_owned()
            }
            (Some(by), 1) => {
                sessions += 1;
                let one = format!("s{sessions}");
                agent.mail.join(&session(&one), &under(&[by], "same"), agent.now);
                *lives = Some(one);
                format!("begins {lives:?}")
            }
            (Some(by), 2) if lives.is_some() => {
                let one = session(lives.as_ref().unwrap());
                agent.mail.call(&one, &under(&[by], "same"), agent.now).unwrap();
                "calls".to_owned()
            }
            (Some(_), 3) => {
                rounds = [95, 540][dice.roll(2) as usize];
                format!("is there for {} minutes", rounds / 3)
            }
            (Some(_), 4) => {
                let stored = serde_json::to_vec(&agent.mail).unwrap();
                agent.mail = serde_json::from_slice(&stored).unwrap();
                agent.mail.start(agent.now);
                "sees the daemon start again".to_owned()
            }
            (Some(_), _) => {
                last += 1;
                agent.comes(last, lives.as_deref());
                sent = Some(lives.clone());
                format!("is there when {last} comes for {lives:?}")
            }
        };
        story.push(format!("{} {who} {what}", agent.now - START));
        let mut lines = vec![];
        for _ in 0..rounds {
            let first = dice.roll(3) as usize;
            for i in [first, (first + 1) % 3, (first + 2) % 3] {
                let Terminal { runs, after, kept, .. } = &mut terminals[i];
                let Some(by) = *runs else { continue };
                let hears = agent.asks(&under(&[by], "same"));
                let (heard, position) = agent.takes(&hears, *after, kept.as_ref());
                (*after, *kept) = (Some(position), hears.keeps.clone());
                for (position, event) in heard {
                    agent.mail.heard(&hears, position);
                    let number = messages(std::slice::from_ref(&event)).pop().unwrap();
                    story.push(format!("  {i} says {number} to {}", session_of(&event)));
                    lines.push((number, (i, session_of(&event).clone())));
                }
            }
            agent.later(20);
        }
        let Some(to) = sent else { continue };
        lines.retain(|(number, _)| *number == last);
        let there = terminals.iter().enumerate().filter(|(_, one)| one.runs.is_some());
        let there = there.filter_map(|(i, one)| Some((i, session(one.lives.as_ref()?))));
        let there: Vec<_> = there.collect();
        let is_well_said = match (&to, &lines[..]) {
            (Some(one), [(_, said)]) => *said == (who, session(one)),
            // Any conversation that is there can have it.
            (None, [(_, said)]) => there.is_empty() || there.contains(said),
            (None, []) => there.is_empty(),
            _ => false,
        };
        assert!(is_well_said, "{}", story.join("\n"));
    }
}
