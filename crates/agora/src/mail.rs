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
    /// When it wrote last in each channel.
    wrote: BTreeMap<LogId, u64>,
}

impl Seat {
    fn is_open(&self, now: u64) -> bool {
        let called = now.saturating_sub(self.called);
        let watched = |heard| now.saturating_sub(heard) < HEARD && called < KEPT;
        called < OPEN || self.heard.is_some_and(watched)
    }
}

/// A message as it comes from a channel, with what the settings of the owner say of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrived {
    pub at: At,
    pub letter: Letter,
    /// The session of this agent that its author named.
    pub to: Option<Session>,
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
    /// This session was woken for it.
    told: Option<Session>,
}

impl Held {
    fn label(&self) -> ChannelLabel {
        let name = self.came.letter.message.as_str();
        let label = name.split_once('#').expect("a name holds a label and a number").0;
        label.try_into().expect("the label of a name is one")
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

/// This client never gave this identifier, or forgot it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unknown;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mail {
    seats: BTreeMap<Session, Seat>,
    /// In the order they came.
    letters: VecDeque<Held>,
    /// What a watch still has to hear, in the order of their positions.
    events: VecDeque<Stored>,
    /// The last position that was given to an event.
    last: u64,
}

impl Mail {
    /// `clock` is in milliseconds: the positions are above those of a store that was lost.
    pub fn new(clock: u64) -> Self {
        Self {
            seats: BTreeMap::new(),
            letters: VecDeque::new(),
            events: VecDeque::new(),
            last: clock,
        }
    }

    pub fn seat(&self, session: &Session) -> Option<&Seat> {
        self.seats.get(session)
    }

    /// `agora_join`, for a new session or for one that comes back.
    pub fn join(&mut self, session: &Session, caller: &Caller, now: u64) {
        let Caller { folder, program } = caller.clone();
        let before = self.seats.remove(session);
        let (heard, wrote) = before.map_or_else(Default::default, |seat| (seat.heard, seat.wrote));
        let seat = Seat { folder, program, called: now, heard, wrote };
        self.seats.insert(session.clone(), seat);
        self.forget(session);
    }

    /// Any other call.
    pub fn call(&mut self, session: &Session, caller: &Caller, now: u64) -> Result<(), Unknown> {
        let seat = self.seats.get_mut(session).ok_or(Unknown)?;
        (seat.folder, seat.program) = (caller.folder.clone(), caller.program.clone());
        seat.called = now;
        self.forget(session);
        Ok(())
    }

    /// It learns the rest from the answers of the tools.
    fn forget(&mut self, session: &Session) {
        self.events.retain(|stored| {
            let is_message = matches!(stored.event, Event::Message { .. });
            is_message || self::session(&stored.event) != session
        });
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

    /// Something else for a session: what became of a draft, a stop, or its end.
    pub fn tell(&mut self, event: Event) {
        self.store(event);
    }

    fn store(&mut self, event: Event) {
        self.last += 1;
        self.events.push_back(Stored { position: self.last, event });
    }

    /// Looks again at every message that waits, and wakes one session for each. Call it
    /// when a message came, after each call or question of a watch, and as time passes: a
    /// session opened, or another one closed. `may` says whether the limits let this
    /// channel reach a session. Tells whether a watch has something to hear.
    pub fn wake(&mut self, may: impl Fn(&Seat, &ChannelLabel) -> bool, now: u64) -> bool {
        let open: Vec<_> = self.seats.iter().filter(|(_, seat)| seat.is_open(now)).collect();
        let is_open = |one: &Session| open.iter().any(|(session, _)| *session == one);
        let mut woken = vec![];
        for (i, held) in self.letters.iter().enumerate() {
            let came = &held.came;
            let has = |one: &Option<Session>| one.as_ref().is_some_and(is_open);
            let is_done = has(&held.told) && (held.told == came.to || !has(&came.to));
            if !held.waits || !came.wakes || is_done {
                continue;
            }
            let label = held.label();
            let named = |session: &Session| came.to.as_ref() == Some(session);
            let rank = |seat: &Seat| {
                let is = |program: &Program| Some(program) == seat.program.as_ref();
                came.prefer.iter().position(is).unwrap_or(came.prefer.len())
            };
            let reached = open.iter().filter(|(_, seat)| may(seat, &label));
            let best = reached.max_by_key(|(session, seat)| {
                let wrote = seat.wrote.get(&came.at.channel);
                (named(session), Reverse(rank(seat)), wrote, seat.called)
            });
            // Once woken, an open session keeps it, unless the one that is named opens.
            if let Some((session, _)) = best
                && held.told.as_ref() != Some(session)
                && (named(session) || !has(&held.told))
            {
                woken.push((i, (*session).clone()));
            }
        }
        let some = !woken.is_empty();
        for (i, session) in woken {
            let held = &mut self.letters[i];
            held.told = Some(session.clone());
            let event = tells(&held.came.letter, session);
            self.store(event);
        }
        some
    }

    /// Whether this session finds this message in its inbox.
    fn finds(&self, held: &Held, session: &Session, now: u64) -> bool {
        let other = held.came.to.as_ref().filter(|to| *to != session);
        let seat = other.and_then(|to| self.seats.get(to));
        held.waits && !seat.is_some_and(|seat| seat.is_open(now))
    }

    /// The oldest messages that wait for this session, and whether others do.
    pub fn inbox(
        &self,
        session: &Session,
        may: impl Fn(&Seat, &ChannelLabel) -> bool,
        now: u64,
    ) -> Result<(Vec<Envelope>, bool), Unknown> {
        let seat = self.seats.get(session).ok_or(Unknown)?;
        let found = |held: &&Held| self.finds(held, session, now) && may(seat, &held.label());
        let mut list: Vec<_> = self.letters.iter().filter(found).take(LISTED + 1).collect();
        let more = list.len() > LISTED;
        list.truncate(LISTED);
        let envelope = |held: &Held| {
            let Letter { message, kind, from, standing, .. } = held.came.letter.clone();
            Envelope { message, kind, from, standing }
        };
        Ok((list.into_iter().map(envelope).collect(), more))
    }

    /// Where the message of this name is, and its letter. It stays there once read.
    pub fn letter(&self, name: &MessageName) -> Option<(&At, &Letter)> {
        let held = self.letters.iter().find(|held| held.came.letter.message == *name)?;
        Some((&held.came.at, &held.came.letter))
    }

    /// A program has this letter: it is read. Tells whether its receipt has to leave: the
    /// first session that has it settles it.
    pub fn got(&mut self, at: &At) -> bool {
        let Some(held) = self.letters.iter_mut().find(|held| held.came.at == *at && held.waits)
        else {
            return false;
        };
        held.waits = false;
        self.settle();
        true
    }

    /// Nothing says any more that a message waits when it does not.
    fn settle(&mut self) {
        let waits = self.letters.iter().filter(|held| held.waits);
        let waits: BTreeSet<_> = waits.map(|held| &held.came.letter.message).collect();
        self.events.retain(|stored| match &stored.event {
            Event::Message { message, .. } => waits.contains(message),
            _ => true,
        });
    }

    /// A watch asks: the sessions that it hears, one of them kept open.
    pub fn watch(
        &mut self,
        caller: &Caller,
        session: Option<&Session>,
        now: u64,
    ) -> Result<Vec<Session>, Unknown> {
        let hears = |(one, seat): &(&Session, &mut Seat)| match session {
            Some(session) => *one == session,
            None => seat.folder == caller.folder && seat.program == caller.program,
        };
        let mut heard: Vec<_> = self.seats.iter_mut().filter(hears).collect();
        if session.is_some() && heard.is_empty() {
            return Err(Unknown);
        }
        // Nothing tells the others from conversations that are over.
        if let Some((_, seat)) = heard.iter_mut().max_by_key(|(_, seat)| seat.called) {
            seat.heard = Some(now);
        }
        Ok(heard.into_iter().map(|(one, _)| one.clone()).collect())
    }

    /// The first event after this position for one of these sessions. Without a position,
    /// what they still have to hear: a watch that asks again from a position has printed
    /// what came before.
    pub fn next(&mut self, hears: &[Session], after: Option<Number>) -> Heard {
        let after = after.map_or(0, Number::get);
        if after > self.last {
            // It comes from a store that was lost, and only goes forward.
            self.last = after;
            for stored in &mut self.events {
                self.last += 1;
                stored.position = self.last;
            }
        }
        // It printed what comes before: only a message is worth saying again.
        self.events.retain(|stored| {
            let event = &stored.event;
            let is_message = matches!(event, Event::Message { .. });
            stored.position > after || is_message || !hears.contains(session(event))
        });
        let found = self.events.iter().find(|stored| {
            let event = &stored.event;
            stored.position > after && hears.contains(session(event))
        });
        let number = |n: u64| n.try_into().expect("positions stay below 2^53");
        match found {
            Some(stored) => {
                Heard { position: number(stored.position), event: Some(stored.event.clone()) }
            }
            None => Heard { position: number(self.last), event: None },
        }
    }
}

fn tells(letter: &Letter, session: Session) -> Event {
    let kind: Asked = letter.kind;
    Event::Message { session, message: letter.message.clone(), kind }
}
