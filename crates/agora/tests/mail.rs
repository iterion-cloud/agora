//! Which session wakes, what it finds, and what its watch hears.

use agora::{
    mail::{Arrived, At, LETTERS, LISTED, Mail, Seat, Unknown},
    server::Caller,
};
use agora_contract::{
    harness::{Event, Letter},
    ids::{ChannelLabel, Number, Program, Session},
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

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
    Arrived { at: at(1, number), letter, to: to.map(session), wakes, prefer: vec![] }
}
fn all(_: &Seat, _: &ChannelLabel) -> bool {
    true
}

/// An agent whose sessions all work under the same program, each in its folder.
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
        self.mail.got(&at(1, number))
    }
    fn inbox(&mut self, one: &str) -> Vec<u64> {
        self.call(one);
        self.finds(one)
    }
    fn finds(&self, one: &str) -> Vec<u64> {
        let (list, _) = self.mail.inbox(&session(one), all, self.now).unwrap();
        list.iter().map(|envelope| number(envelope.message.as_str())).collect()
    }
    /// All that a watch hears from this position on, and where it is then.
    fn hears(&mut self, sessions: &[Session], mut after: Option<Number>) -> (Vec<Event>, Number) {
        let mut heard = vec![];
        loop {
            let next = self.mail.next(sessions, after);
            assert!(after.is_none_or(|after| next.position >= after));
            after = Some(next.position);
            match next.event {
                Some(event) => heard.push(event),
                None => return (heard, next.position),
            }
        }
    }
    /// The messages that a watch that begins now tells this session of.
    fn told(&mut self, one: &str) -> Vec<u64> {
        messages(&self.hears(&[session(one)], None).0)
    }
    /// `agora watch`, in the folder of this session.
    fn watch(&mut self, one: &str, named: bool) -> Vec<Session> {
        let named = named.then(|| session(one));
        self.mail.watch(&caller(one, "claude-code"), named.as_ref(), self.now).unwrap()
    }
    /// The same, that asks every 20 seconds.
    fn watches(&mut self, one: &str, named: bool, seconds: u64) {
        for _ in 0..seconds / 20 {
            self.watch(one, named);
            self.later(20);
        }
    }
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
    assert!(!agent.mail.got(&at(1, 2)));
    // However long the work takes, it goes to nobody else.
    agent.later(DAY);
    agent.join("c");
    assert!(agent.told("c").is_empty() && agent.finds("c").is_empty());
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
    for _ in 0..200 {
        let heard = agent.mail.watch(&place, None, agent.now).unwrap();
        assert_eq!(heard, [session("new"), session("old")]);
        agent.later(20);
    }
    agent.comes(1, Some("old"));
    agent.comes(2, Some("new"));
    assert_eq!(agent.told("new"), [1, 2]);
    // The session that is named still hears of it.
    assert_eq!(agent.told("old"), [1]);
    assert_eq!(agent.mail.watch(&place, Some(&session("gone")), 1), Err(Unknown));
    assert_eq!(agent.mail.watch(&caller("nowhere", "codex"), None, 1), Ok(vec![]));
}

#[test]
fn a_message_goes_on_to_another_session_when_the_first_one_closes() {
    let mut agent = Agent::new(&["a", "b"]);
    agent.call("a");
    agent.comes(1, None);
    assert_eq!(agent.told("a"), [1]);
    agent.watches("b", true, 31 * MINUTE);
    assert_eq!((agent.told("b"), agent.finds("b")), (vec![1], vec![1]));
    // The first of them that reads it settles it.
    assert!(agent.read("b", 1));
    assert!(agent.told("a").is_empty() && agent.inbox("a").is_empty());
}

#[test]
fn what_came_while_nobody_was_there_wakes_the_next_one() {
    let mut agent = Agent::new(&["a"]);
    let (_, position) = agent.hears(&[session("a")], None);
    agent.later(DAY);
    agent.comes(1, None);
    assert!(agent.told("a").is_empty());
    agent.call("a");
    let (heard, position) = agent.hears(&[session("a")], Some(position));
    assert_eq!(messages(&heard), [1]);
    // The daemon was away, and read the log before the watch came back.
    agent.later(DAY);
    agent.comes(2, None);
    assert!(agent.hears(&[session("a")], Some(position)).0.is_empty());
    agent.watch("a", true);
    agent.later(1);
    assert_eq!(messages(&agent.hears(&[session("a")], Some(position)).0), [2]);
}

#[test]
fn a_message_that_is_kept_wakes_nobody() {
    let mut agent = Agent::new(&["a"]);
    agent.arrives(came(1, Some("a"), false));
    agent.arrives(came(2, None, false));
    agent.join("a");
    assert!(agent.told("a").is_empty());
    assert_eq!(agent.inbox("a"), [1, 2]);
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
        mail.arrive(came, START + 9);
        assert!(mail.wake(|seat, label| label.as_str() == "room" && may(seat), START + 9));
        let sessions = ["a", "b", "c", "d"].map(session);
        let mut heard = sessions.into_iter().filter(|one| {
            let next = mail.next(std::slice::from_ref(one), None).event;
            matches!(next, Some(Event::Message { message, .. }) if message == name)
        });
        let one = heard.next().unwrap();
        assert_eq!(heard.next(), None);
        assert!(mail.got(&at(1, number(name.as_str()))));
        one.as_str()[..1].to_owned()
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

#[test]
fn the_one_that_wrote_last_in_a_channel_wakes_first() {
    let mut agent = Agent::new(&["a", "b", "c"]);
    agent.mail.wrote(&session("a"), &at(1, 1).channel, agent.now + 1);
    agent.mail.wrote(&session("c"), &at(2, 1).channel, agent.now + 2);
    agent.comes(1, None);
    assert_eq!(agent.told("a"), [1]);
}

#[test]
fn what_became_of_a_draft_is_told_once() {
    let mut agent = Agent::new(&["a", "b"]);
    for one in ["a", "b"] {
        let draft = 3.try_into().unwrap();
        agent.mail.tell(Event::Declined { session: session(one), draft });
    }
    // Its watch may have ended before it could print it.
    for _ in 0..2 {
        assert!(agent.mail.next(&[session("a")], None).event.is_some());
    }
    agent.call("a");
    assert_eq!(agent.hears(&[session("a")], None).0.len(), 0);
    // This one asks for more, so it printed it: the next watch does not say it again.
    assert_eq!(agent.hears(&[session("b")], None).0.len(), 1);
    assert_eq!(agent.hears(&[session("b")], None).0.len(), 0);
}

/// The store was lost, and the clock went back. A watch only goes forward.
#[test]
fn a_position_from_another_store_begins_again() {
    let mut agent = Agent::new(&["a"]);
    agent.comes(1, None);
    agent.comes(2, None);
    let far = (START * 2000).try_into().unwrap();
    let (heard, position) = agent.hears(&[session("a")], Some(far));
    assert_eq!(messages(&heard), [1, 2]);
    assert!(position > far);
    assert!(agent.hears(&[session("a")], Some(position)).0.is_empty());
    agent.comes(3, None);
    assert_eq!(messages(&agent.hears(&[session("a")], Some(position)).0), [3]);
}

#[test]
fn what_is_remembered_is_bounded() {
    let mut agent = Agent::new(&["a"]);
    for number in 1..=LETTERS as u64 {
        agent.comes(number, None);
    }
    agent.comes(1, None);
    let (list, more) = agent.mail.inbox(&session("a"), all, agent.now).unwrap();
    assert_eq!((list.len(), more), (LISTED, true));
    assert_eq!(number(list[0].message.as_str()), 1);
    // What was read goes first, then the oldest.
    agent.read("a", 7);
    agent.comes(LETTERS as u64 + 1, None);
    let is_there =
        |agent: &Agent, n| agent.mail.letter(&format!("room#{n}").try_into().unwrap()).is_some();
    assert!(!is_there(&agent, 7) && is_there(&agent, 1));
    agent.comes(LETTERS as u64 + 2, None);
    assert!(!is_there(&agent, 1) && is_there(&agent, 2));
    assert_eq!(agent.told("a").len(), LETTERS);
    // As the store keeps it.
    let whole = serde_json::to_vec(&agent.mail).unwrap();
    assert_eq!(serde_json::from_slice::<Mail>(&whole).unwrap(), agent.mail);
}

struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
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
}
const NAMES: [&str; 4] = ["a", "b", "c", "d"];
fn folder(one: &str) -> &str {
    if one == "b" { "a" } else { one }
}
impl Pages {
    fn is_open(&self, one: &str, now: u64) -> bool {
        let Some(called) = self.called.get(one) else { return false };
        let kept = self.kept.get(one).is_some_and(|at| now - at < 60);
        now - called < 30 * MINUTE || (kept && now - called < 7 * DAY)
    }
    fn check(&self, agent: &mut Agent, story: &[String]) {
        let now = agent.now;
        let open: BTreeSet<_> = NAMES.into_iter().filter(|one| self.is_open(one, now)).collect();
        let told: BTreeMap<_, _> = NAMES.map(|one| (one, agent.told(one))).into();
        for (number, to) in &self.waits {
            let hears = |one: &str| told[one].contains(number);
            let named = to.filter(|one| open.contains(one));
            let why = format!("message {number} for {to:?}, open: {open:?}\n{}", story.join("\n"));
            match named {
                Some(named) => assert!(hears(named), "{why}"),
                None => assert!(open.is_empty() || open.iter().any(|one| hears(one)), "{why}"),
            }
            for one in self.called.keys() {
                let hidden = named.is_some_and(|named| named != *one);
                assert_eq!(agent.finds(one).contains(number), !hidden, "{one}: {why}");
            }
        }
        // Nothing that was read comes back.
        let waits: BTreeSet<_> = self.waits.keys().copied().collect();
        assert!(told.values().flatten().all(|number| waits.contains(number)));
    }
}

#[test]
fn any_story_follows_the_pages() {
    for seed in 1..=400 {
        let (mut dice, mut pages, mut story) =
            (Dice(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed) | 1), Pages::default(), vec![]);
        let mut agent = Agent::new(&[]);
        let mut last = 0;
        for _ in 0..60 {
            let one = NAMES[dice.roll(4) as usize];
            let place = caller(folder(one), "claude-code");
            let known = pages.called.contains_key(one);
            agent.now += 1;
            let what = match dice.roll(8) {
                0 => {
                    agent.mail.join(&session(one), &place, agent.now);
                    pages.called.insert(one, agent.now);
                    "joins"
                }
                1 | 2 if known => {
                    agent.mail.call(&session(one), &place, agent.now).unwrap();
                    pages.called.insert(one, agent.now);
                    let found = agent.finds(one);
                    match found.first().filter(|_| dice.roll(2) == 0) {
                        Some(number) => {
                            assert!(agent.mail.got(&at(1, *number)));
                            pages.waits.remove(number);
                            "reads"
                        }
                        None => "calls",
                    }
                }
                3 | 4 => {
                    last += 1;
                    let to = (dice.roll(2) == 0).then_some(one);
                    agent.mail.arrive(came(last, to, true), agent.now);
                    pages.waits.insert(last, to);
                    if to.is_some() { "is written to" } else { "hears a message for all" }
                }
                5 if known => {
                    agent.mail.watch(&place, Some(&session(one)), agent.now).unwrap();
                    pages.kept.insert(one, agent.now);
                    "is watched"
                }
                6 => {
                    agent.mail.watch(&place, None, agent.now).unwrap();
                    let here = pages.called.iter().filter(|(who, _)| folder(who) == folder(one));
                    if let Some((who, _)) = here.max_by_key(|(_, at)| **at) {
                        pages.kept.insert(*who, agent.now);
                    }
                    "has its folder watched"
                }
                _ => {
                    agent.now +=
                        [20, 58, 61, 29 * MINUTE, 31 * MINUTE, DAY, 8 * DAY][dice.roll(7) as usize];
                    "lets time pass"
                }
            };
            story.push(format!("{} {one} {what}", agent.now - START));
            agent.mail.wake(all, agent.now);
            story.push(format!("seed {seed}"));
            pages.check(&mut agent, &story);
            story.pop();
        }
    }
}
