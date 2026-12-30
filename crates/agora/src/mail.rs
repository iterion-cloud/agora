//! What an agent has in hand on this machine: its sessions, the messages that came for
//! them, and what their watches hear. `docs/daemon.md` and `docs/config.md` say the rules.
//!
//! It reads no clock and no file, and knows nothing of the channels. The daemon gives it
//! the time, in seconds since 1970, and saves it whole in one transaction with the entry
//! that changed it.

use crate::server::{Caller, Heard};
use agora_contract::{
    harness::{Asked, Envelope, Event, Letter},
    ids::{ChannelLabel, EntryNumber, LogId, MessageName, Number, Program, Session},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
};

/// How long a session stays open after its last call.
const OPEN: u64 = 30 * 60;
/// How long a watch keeps a session open after it asked. It asks again every 20 seconds.
const HEARD: u64 = 60;
/// The most that a watch keeps a session open after its last call.
const KEPT: u64 = 7 * 86_400;
/// How many times a session that does not look at its inbox hears of one message.
const TOLD: u8 = 3;
/// How many sessions are remembered. The one that called the longest ago goes first.
pub const SEATS: usize = 1000;
/// How many messages are remembered, those that were read included.
pub const LETTERS: usize = 2000;
/// How many messages one answer lists.
pub const LISTED: usize = 50;

/// Where a message is: its channel, and its number there.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct At {
    pub channel: LogId,
    pub number: EntryNumber,
}

/// One session of the agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
    pub folder: PathBuf,
    pub program: Option<Program>,
    /// Its last call.
    called: u64,
    /// The last time that a watch asked, and kept it open.
    heard: Option<u64>,
    /// The last time that a watch named it.
    named: Option<u64>,
    /// The watches of its folder that name nobody keep this one.
    here: bool,
    /// It was told that the owner stopped every agent, and not that they let them go on.
    stopped: bool,
    /// When it wrote last in each channel.
    wrote: BTreeMap<LogId, u64>,
}

impl Seat {
    // A clock that was set back makes nothing last longer.
    fn is_heard(&self, now: u64) -> bool {
        self.heard.is_some_and(|heard| now.abs_diff(heard) < HEARD)
    }
    fn is_named(&self, now: u64) -> bool {
        self.named.is_some_and(|named| now.abs_diff(named) < HEARD)
    }
    fn is_watched(&self, now: u64) -> bool {
        self.is_heard(now) && now.abs_diff(self.called) < KEPT
    }
    fn is_open(&self, now: u64) -> bool {
        now.abs_diff(self.called) < OPEN || self.is_watched(now)
    }
}

/// A message as it comes from a channel, with what the settings of the owner say of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrived {
    pub at: At,
    pub letter: Letter,
    /// The session of this agent that its author named.
    pub to: Option<Session>,
    /// The session of this agent that wrote it, on this machine: it never waits for that one.
    pub by: Option<Session>,
    /// The rule says `deliver`, and not `keep`.
    pub wakes: bool,
    /// The programs to try first.
    pub prefer: Vec<Program>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Held {
    #[serde(flatten)]
    came: Arrived,
    /// No session has the letter, as far as anyone knows.
    waits: bool,
    told: Option<Told>,
}

/// The session that was woken for a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Told {
    session: Session,
    /// How many times its watch has printed it.
    heard: u8,
    /// Its inbox showed it.
    listed: bool,
}

impl Held {
    fn label(&self) -> ChannelLabel {
        let name = self.came.letter.message.as_str();
        let label = name.split_once('#').expect("a name holds a label and a number").0;
        label.try_into().expect("the label of a name is one")
    }
    fn names(&self, session: &Session) -> bool {
        self.came.to.as_ref() == Some(session)
    }
    fn is_of(&self, session: &Session) -> bool {
        self.came.by.as_ref() == Some(session)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stored {
    position: u64,
    event: Event,
}

fn session(event: &Event) -> &Session {
    match event {
        Event::Message { session, .. }
        | Event::Sent { session, .. }
        | Event::Declined { session, .. }
        | Event::Stopped { session }
        | Event::Resumed { session } => session,
    }
}
fn message(event: &Event) -> Option<&MessageName> {
    match event {
        Event::Message { message, .. } => Some(message),
        _ => None,
    }
}
fn tells(letter: &Letter, session: Session) -> Event {
    let kind: Asked = letter.kind;
    Event::Message { session, message: letter.message.clone(), kind }
}

/// This client never gave this identifier, or forgot it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unknown;

/// What one watch is there for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hears {
    /// Every session whose events it prints.
    pub all: Vec<Session>,
    /// The one that it keeps open, whose agent reads what it prints.
    pub keeps: Option<Session>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mail {
    seats: BTreeMap<Session, Seat>,
    /// In the order they came.
    letters: VecDeque<Held>,
    /// What a watch still has to hear, in the order of their positions. A message is there
    /// once for each session at most.
    events: VecDeque<Stored>,
    /// The last position that was given to an event.
    last: u64,
    /// The owner stopped every agent.
    stopped: bool,
    /// The last time that it was given.
    now: u64,
}

impl Mail {
    /// `clock` is in milliseconds: the positions are above those of a store that was lost.
    pub fn new(clock: u64) -> Self {
        Self {
            seats: BTreeMap::new(),
            letters: VecDeque::new(),
            events: VecDeque::new(),
            last: clock,
            stopped: false,
            now: 0,
        }
    }

    /// The daemon starts again. A watch comes back within a few seconds: until then, what
    /// it kept open when the daemon ended stays open.
    pub fn start(&mut self, now: u64) {
        let then = self.now;
        self.seats.values_mut().filter(|seat| seat.is_watched(then)).for_each(|seat| {
            seat.heard = Some(now);
            seat.named = seat.named.and(seat.heard);
        });
    }

    pub fn seat(&self, session: &Session) -> Option<&Seat> {
        self.seats.get(session)
    }

    /// `agora_join`, for a new session or for one that comes back. Answers the session that
    /// is forgotten to make room for it: its keys and its drafts go too.
    pub fn join(&mut self, session: &Session, caller: &Caller, now: u64) -> Option<Session> {
        if self.call(session, caller, now).is_ok() {
            return None;
        }
        let Caller { folder, program } = caller.clone();
        let (stopped, wrote) = (self.stopped, BTreeMap::new());
        let seat = Seat {
            folder,
            program,
            called: now,
            heard: None,
            named: None,
            here: false,
            stopped,
            wrote,
        };
        let forgotten = (self.seats.len() >= SEATS).then(|| {
            let by_age = |(_, seat): &(&Session, &Seat)| (seat.is_open(now), seat.called);
            self.seats.iter().min_by_key(by_age).expect("there are some").0.clone()
        });
        self.seats.insert(session.clone(), seat);
        if let Some(old) = &forgotten {
            self.seats.remove(old);
            self.events.retain(|stored| self::session(&stored.event) != old);
        }
        forgotten
    }

    /// Any other call.
    pub fn call(&mut self, session: &Session, caller: &Caller, now: u64) -> Result<(), Unknown> {
        let seat = self.seats.get_mut(session).ok_or(Unknown)?;
        (seat.folder, seat.program) = (caller.folder.clone(), caller.program.clone());
        seat.called = now;
        // The answer says so.
        seat.stopped |= self.stopped;
        Ok(())
    }

    /// It wrote in this channel: the next message there wakes it first.
    pub fn wrote(&mut self, session: &Session, channel: &LogId, now: u64) {
        if let Some(seat) = self.seats.get_mut(session) {
            seat.wrote.insert(channel.clone(), now);
        }
    }

    /// A message came. Call [`Mail::wake`] next. The same entry again changes nothing.
    pub fn arrive(&mut self, came: Arrived, now: u64) {
        if self.letters.iter().any(|held| held.came.at == came.at) {
            return;
        }
        // A watch may still hear a session that passes for closed.
        if let Some(to) = came.to.clone().filter(|_| came.wakes)
            && self.seats.get(&to).is_some_and(|seat| !seat.is_open(now))
        {
            self.store(tells(&came.letter, to));
        }
        self.letters.push_back(Held { came, waits: true, told: None });
        while self.letters.len() > LETTERS {
            // What was read goes first.
            let read = self.letters.iter().position(|held| !held.waits);
            self.letters.remove(read.unwrap_or(0));
            self.settle();
        }
    }

    /// The settings of the owner changed: `see` writes again what they say of each message.
    /// Call [`Mail::wake`] next. One that wakes nobody any more is not told either.
    pub fn review(&mut self, mut see: impl FnMut(&mut Arrived)) {
        for held in &mut self.letters {
            see(&mut held.came);
            if !held.came.wakes {
                held.told = None;
                let name = &held.came.letter.message;
                self.events.retain(|stored| message(&stored.event) != Some(name));
            }
        }
    }

    /// What became of a draft of a session.
    pub fn tell(&mut self, event: Event) {
        self.store(event);
    }

    /// The owner stops every agent, or lets them go on. Every open session hears of a stop,
    /// and every one that knew of it hears of its end, however late it comes back.
    pub fn stop(&mut self, stopped: bool, now: u64) {
        if std::mem::replace(&mut self.stopped, stopped) == stopped {
            return;
        }
        for (_, seat) in self.seats.iter_mut().filter(|(_, seat)| seat.is_open(now)) {
            seat.stopped |= stopped;
        }
        // The last word of the owner takes the place of those that were not heard.
        self.events.retain(|stored| {
            !matches!(stored.event, Event::Stopped { .. } | Event::Resumed { .. })
        });
        let knows = |seat: &Seat| seat.stopped && (!stopped || seat.is_open(now));
        let told = self.seats.iter().filter(|(_, seat)| knows(seat));
        let told: Vec<_> = told.map(|(session, _)| session.clone()).collect();
        for session in told {
            self.store(if stopped {
                Event::Stopped { session }
            } else {
                Event::Resumed { session }
            });
        }
    }

    fn store(&mut self, event: Event) {
        if message(&event).is_some() {
            self.events.retain(|stored| {
                message(&stored.event) != message(&event)
                    || session(&stored.event) != session(&event)
            });
        }
        self.last += 1;
        self.events.push_back(Stored { position: self.last, event });
    }

    /// Looks again at every message that waits, and wakes one session for each. Call it
    /// when a message came, after each call or question of a watch, and as time passes: a
    /// session opened, or another one closed. `may` says whether the limits let this
    /// channel reach a session. Tells whether a watch has something to hear.
    pub fn wake(&mut self, may: impl Fn(&Seat, &ChannelLabel) -> bool, now: u64) -> bool {
        self.now = now;
        let open: Vec<_> = self.seats.iter().filter(|(_, seat)| seat.is_open(now)).collect();
        let mut moves = vec![];
        for (i, held) in self.letters.iter().enumerate() {
            let came = &held.came;
            if !held.waits || !came.wakes {
                continue;
            }
            let label = held.label();
            let rank = |seat: &Seat| {
                let is = |program: &Program| Some(program) == seat.program.as_ref();
                came.prefer.iter().position(is).unwrap_or(came.prefer.len())
            };
            let reached =
                || open.iter().filter(|(session, seat)| may(seat, &label) && !held.is_of(session));
            // Nothing wakes a session that no watch hears.
            let best = reached().max_by_key(|(session, seat)| {
                let wrote = seat.wrote.get(&came.at.channel);
                let watched = seat.is_watched(now);
                (held.names(session), watched, Reverse(rank(seat)), wrote, seat.called)
            });
            let told = held.told.as_ref();
            let told = told.and_then(|told| {
                let (_, seat) = reached().find(|(session, _)| **session == told.session)?;
                Some((told, seat.is_watched(now) || told.heard > 0 || told.listed))
            });
            let stays = match (told, best) {
                (None, None) => held.told.is_none(),
                (None, Some(_)) => false,
                // It keeps what it knows of, unless the one that is named opens.
                (Some((told, knows)), Some((best, seat))) => {
                    told.session == **best || !held.names(best) && (knows || !seat.is_watched(now))
                }
                (Some(_), None) => unreachable!("the best is at least that one"),
            };
            if !stays {
                moves.push((i, best.map(|(session, _)| (*session).clone())));
            }
        }
        let some = moves.iter().any(|(_, to)| to.is_some());
        for (i, to) in moves {
            let held = &mut self.letters[i];
            let told = to.clone().map(|session| Told { session, heard: 0, listed: false });
            let before = std::mem::replace(&mut held.told, told);
            let letter = held.came.letter.clone();
            // The one that is named may still hear of it.
            if let Some(before) = before.filter(|before| !held.names(&before.session)) {
                let event = tells(&letter, before.session);
                self.events.retain(|stored| stored.event != event);
            }
            if let Some(session) = to {
                self.store(tells(&letter, session));
            }
        }
        some
    }

    /// Whether this message waits for this session: another one that it names, that is open
    /// and that the limits let it reach, has it for itself.
    fn waits(
        &self,
        held: &Held,
        session: &Session,
        may: impl Fn(&Seat, &ChannelLabel) -> bool,
        now: u64,
    ) -> bool {
        let label = held.label();
        let reached = |one: &Session| self.seats.get(one).filter(|seat| may(seat, &label));
        let named = held.came.to.as_ref().filter(|to| *to != session).and_then(reached);
        held.waits
            && !held.is_of(session)
            && reached(session).is_some()
            && !named.is_some_and(|seat| seat.is_open(now))
    }

    /// The oldest messages that wait for this session, and whether others do. It knows of
    /// them from there on, and of what became of its drafts, which the same answer holds.
    pub fn inbox(
        &mut self,
        session: &Session,
        may: impl Fn(&Seat, &ChannelLabel) -> bool,
        now: u64,
    ) -> Result<(Vec<Envelope>, bool), Unknown> {
        self.seats.get(session).ok_or(Unknown)?;
        let found = |(_, held): &(usize, &Held)| self.waits(held, session, &may, now);
        let found = self.letters.iter().enumerate().filter(found).map(|(i, _)| i);
        let mut list: Vec<_> = found.collect();
        let more = list.len() > LISTED;
        list.truncate(LISTED);
        let mut envelopes = vec![];
        for i in list {
            let held = &mut self.letters[i];
            if let Some(told) = held.told.as_mut().filter(|told| told.session == *session) {
                told.listed = true;
            }
            let Letter { message, kind, from, standing, .. } = held.came.letter.clone();
            envelopes.push(Envelope { message, kind, from, standing });
        }
        self.events.retain(|stored| {
            let listed =
                |name: &MessageName| envelopes.iter().any(|envelope| envelope.message == *name);
            // This answer does not say that agents are stopped, or go on.
            let is_said = match &stored.event {
                Event::Message { message, .. } => listed(message),
                Event::Sent { .. } | Event::Declined { .. } => true,
                Event::Stopped { .. } | Event::Resumed { .. } => false,
            };
            self::session(&stored.event) != session || !is_said
        });
        Ok((envelopes, more))
    }

    /// Where the message of this name is, and its letter. It stays there once read.
    pub fn letter(&self, name: &MessageName) -> Option<(&At, &Letter)> {
        let held = self.letters.iter().find(|held| held.came.letter.message == *name)?;
        Some((&held.came.at, &held.came.letter))
    }

    /// The program of this session has this letter, or the session claims or ends the work
    /// that it asks for. Tells whether its `read` receipt has to leave: the first session
    /// that it waited for settles it, and nobody else.
    pub fn got(
        &mut self,
        session: &Session,
        at: &At,
        may: impl Fn(&Seat, &ChannelLabel) -> bool,
        now: u64,
    ) -> bool {
        let Some(i) = self.letters.iter().position(|held| held.came.at == *at) else {
            return false;
        };
        if !self.waits(&self.letters[i], session, may, now) {
            return false;
        }
        self.letters[i].waits = false;
        self.settle();
        true
    }

    /// Nothing says any more that a message waits when it does not.
    fn settle(&mut self) {
        let waits = self.letters.iter().filter(|held| held.waits);
        let waits: BTreeSet<_> = waits.map(|held| &held.came.letter.message).collect();
        self.events.retain(|stored| message(&stored.event).is_none_or(|name| waits.contains(name)));
    }

    /// A watch asks: the sessions that it hears, one of them kept open.
    pub fn watch(
        &mut self,
        caller: &Caller,
        session: Option<&Session>,
        now: u64,
    ) -> Result<Hears, Unknown> {
        let hears = |(one, seat): &(&Session, &mut Seat)| match session {
            Some(session) => *one == session,
            None => seat.folder == caller.folder && seat.program == caller.program,
        };
        let mut heard: Vec<_> = self.seats.iter_mut().filter(hears).collect();
        if session.is_some() && heard.is_empty() {
            return Err(Unknown);
        }
        // Nothing tells the others from conversations that are over.
        let last = heard.iter().map(|(_, seat)| seat.called).enumerate().max_by_key(|one| one.1);
        let last = last.map(|(i, _)| i);
        let mut kept = None;
        for (i, (one, seat)) in heard.iter_mut().enumerate() {
            let is_kept = last == Some(i);
            // What was printed for another conversation did not reach this one.
            let goes_on = match session {
                Some(_) => seat.is_named(now),
                None => std::mem::replace(&mut seat.here, is_kept) && seat.is_heard(now),
            };
            if is_kept {
                seat.heard = Some(now);
                seat.named = session.map(|_| now).or(seat.named);
                kept = Some(((*one).clone(), !goes_on));
            }
        }
        let all = heard.into_iter().map(|(one, _)| one.clone()).collect();
        if let Some((one, true)) = &kept {
            self.again(one);
        }
        Ok(Hears { all, keeps: kept.map(|(one, _)| one) })
    }

    /// A watch begins to keep this session. What it still has to hear is told as new, so
    /// that a watch that is already further finds it.
    fn again(&mut self, one: &Session) {
        let is_its = |stored: &Stored| session(&stored.event) == one;
        let (its, others) = std::mem::take(&mut self.events).into_iter().partition(is_its);
        self.events = others;
        let its: VecDeque<Stored> = its;
        let mut its: Vec<_> = its.into_iter().map(|stored| stored.event).collect();
        // The program may have ended with the line in its hands.
        let lost = |told: &Told| (1..TOLD).contains(&told.heard) && !told.listed;
        for held in self.letters.iter().filter(|held| held.waits) {
            if held.told.as_ref().is_some_and(|told| told.session == *one && lost(told)) {
                its.push(tells(&held.came.letter, one.clone()));
            }
        }
        its.into_iter().for_each(|event| self.store(event));
    }

    /// The first event after this position for what this watch hears. Without one, a watch
    /// begins: it is given what the session that it keeps still has to hear, and goes on
    /// from the position that it is told, within the same question too.
    pub fn next(&mut self, hears: &Hears, after: Option<Number>) -> Heard {
        let number = |n: u64| n.try_into().expect("positions stay below 2^53");
        let kept: Vec<_> = hears.keeps.iter().cloned().collect();
        let (after, all) = match after {
            Some(after) => (after.get(), &hears.all),
            None => {
                kept.iter().for_each(|one| self.again(one));
                (0, &kept)
            }
        };
        if after > self.last {
            // It comes from a store that was lost, and only goes forward.
            self.last = after;
            for stored in &mut self.events {
                self.last += 1;
                stored.position = self.last;
            }
        }
        // The one that is named and is over, and the one that was woken instead: one line.
        let is_said_twice = |event: &Event| {
            let held =
                self.letters.iter().find(|held| Some(&held.came.letter.message) == message(event));
            let told = held.and_then(|held| held.told.as_ref()).map(|told| &told.session);
            message(event).is_some()
                && told.is_some_and(|told| told != session(event) && all.contains(told))
        };
        let found = self.events.iter().find(|Stored { position, event }| {
            *position > after && all.contains(session(event)) && !is_said_twice(event)
        });
        match found {
            Some(stored) => {
                Heard { position: number(stored.position), event: Some(stored.event.clone()) }
            }
            None => Heard { position: number(self.last), event: None },
        }
    }

    /// This watch has printed the event of this position. It is not said again, unless it
    /// was printed in the conversation of another session.
    pub fn heard(&mut self, hears: &Hears, position: Number) {
        let is_it = |stored: &Stored| {
            stored.position == position.get()
                && hears.keeps.as_ref() == Some(session(&stored.event))
        };
        let Some(i) = self.events.iter().position(is_it) else { return };
        let event = self.events.remove(i).expect("it was found").event;
        if let Event::Resumed { session } = &event
            && let Some(seat) = self.seats.get_mut(session)
        {
            seat.stopped = false;
        }
        let held =
            self.letters.iter_mut().find(|held| Some(&held.came.letter.message) == message(&event));
        if let Some(told) = held.and_then(|held| held.told.as_mut())
            && told.session == *session(&event)
        {
            told.heard = told.heard.saturating_add(1);
        }
    }
}
