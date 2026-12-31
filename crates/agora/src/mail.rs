//! What an agent has in hand on this machine: its sessions, the messages that came for
//! them, and what their watches hear. `docs/daemon.md` and `docs/config.md` say the rules.
//!
//! It reads no clock and no file, and knows nothing of the channels. The daemon gives it
//! the time, in seconds since 1970, and saves it whole in one transaction with the entry
//! that changed it.

use crate::server::{Caller, Heard, Process};
use agora_contract::{
    harness::{Asked, Envelope, Event, Letter, Outcome, Standing},
    ids::{ChannelLabel, EntryNumber, LogId, MessageName, Number, Program, Session},
    message::{Address, Identity},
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
/// How many times a session hears of one message, whatever happens between.
const TOLD: u8 = 3;
/// No store gives a position beyond this one. A watch that says it has nothing to go on from.
const FAR: u64 = 1 << 52;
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
    /// Where its last call came from. The limits look at it.
    pub folder: PathBuf,
    pub program: Option<Program>,
    /// The process that started the tools of that call.
    by: Option<Process>,
    /// Where it joined.
    joined: Place,
    /// Its last call.
    called: u64,
    /// The place of this call among all of them. A clock can be set back.
    turn: u64,
    /// The last time that a watch asked, and kept it open.
    heard: Option<u64>,
    /// The watch of its own. Nothing once one that only shares its folder hears it.
    own: Option<Own>,
    /// It was told that the owner stopped every agent, and not that they let them go on.
    stopped: bool,
    /// The call by which it wrote last in each channel.
    wrote: BTreeMap<LogId, u64>,
}

/// Where a session joined.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    folder: PathBuf,
    program: Option<Program>,
    /// The process that started its tools, and that starts its watch.
    by: Option<Process>,
}

/// A watch that is there for one session, or for those of one program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Own {
    /// The last time that it asked.
    at: u64,
    /// The process of this program. Nothing when every watch that asked named the session.
    by: Option<Process>,
}

impl From<&Caller> for Place {
    fn from(Caller { folder, program, above }: &Caller) -> Self {
        Self { folder: folder.clone(), program: program.clone(), by: above.first().copied() }
    }
}

/// Whether a watch asked so little ago that it still runs.
fn is_heard(asked: Option<u64>, now: u64) -> bool {
    // A clock that was set back makes nothing last longer.
    asked.is_some_and(|asked| now.abs_diff(asked) < HEARD)
}

impl Seat {
    /// Whether a watch of its own hears it.
    fn is_owned(&self, now: u64) -> bool {
        is_heard(self.own.map(|own| own.at), now)
    }
    fn is_watched(&self, now: u64) -> bool {
        is_heard(self.heard, now) && now.abs_diff(self.called) < KEPT
    }
    fn is_open(&self, now: u64) -> bool {
        now.abs_diff(self.called) < OPEN || self.is_watched(now)
    }
}

/// Who wrote a message, and to whom. What the owner calls them changes, and this does not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signed {
    pub author: Identity,
    pub session: Option<Session>,
    pub to: Vec<Address>,
}

/// A message as it comes from a channel, with what the settings of the owner say of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrived {
    pub at: At,
    pub letter: Letter,
    pub signed: Signed,
    /// The sessions of this agent, on this machine, that its author named. Each of them gets it.
    pub to: Vec<Session>,
    /// The session of this agent that wrote it, on this machine: it never waits for that one.
    pub by: Option<Session>,
    /// It is for a session of this agent on another machine, and wakes there.
    pub elsewhere: bool,
    /// The rule says `deliver`, and not `keep`.
    pub wakes: bool,
    /// The programs to try first.
    pub prefer: Vec<Program>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Held {
    #[serde(flatten)]
    came: Arrived,
    /// One for each session that it names here. One alone when it names none.
    shares: Vec<Share>,
    /// What each session heard of it, since it wakes.
    heard: BTreeMap<Session, Said>,
}

/// A copy of a message, which one session has to get.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Share {
    to: Option<Session>,
    /// No session has it, as far as anyone knows.
    waits: bool,
    /// The session that was woken for it.
    told: Option<Session>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Said {
    /// How many times its watch has printed it.
    times: u8,
    /// One of them was since it was woken.
    printed: bool,
    /// Its inbox has shown it since it was woken.
    listed: bool,
}

impl Held {
    fn label(&self) -> ChannelLabel {
        label(&self.came.letter.message)
    }
    fn names(&self, session: &Session) -> bool {
        self.came.to.contains(session)
    }
    fn is_of(&self, session: &Session) -> bool {
        self.came.by.as_ref() == Some(session)
    }
    fn is_of_the_owner(&self) -> bool {
        self.came.letter.standing == Standing::Owner
    }
    fn waits(&self) -> bool {
        self.shares.iter().any(|share| share.waits)
    }
    fn is_told(&self, session: &Session) -> bool {
        self.shares.iter().any(|share| share.waits && share.told.as_ref() == Some(session))
    }
    fn said(&self, session: &Session) -> Said {
        self.heard.get(session).copied().unwrap_or_default()
    }
    fn can_hear(&self, session: &Session) -> bool {
        self.said(session).times < TOLD
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stored {
    position: u64,
    event: Event,
}

fn label(name: &MessageName) -> ChannelLabel {
    let label = name.as_str().split_once('#').expect("a name holds a label and a number").0;
    label.try_into().expect("the label of a name is one")
}
fn session(event: &Event) -> &Session {
    match event {
        Event::Message { session, .. }
        | Event::Sent { session, .. }
        | Event::Declined { session, .. }
        | Event::Refused { session, .. }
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
    /// How many times a session called.
    turns: u64,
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
            turns: 0,
            stopped: false,
            now: 0,
        }
    }

    /// The daemon starts again. A watch comes back within a few seconds: until then, what
    /// it kept open when the daemon ended stays open.
    pub fn start(&mut self, now: u64) {
        let then = self.now;
        for seat in self.seats.values_mut() {
            if seat.is_watched(then) {
                seat.heard = Some(now);
            }
            if seat.is_owned(then) {
                seat.own = seat.own.map(|own| Own { at: now, ..own });
            }
        }
    }

    pub fn seat(&self, session: &Session) -> Option<&Seat> {
        self.seats.get(session)
    }

    /// `agora_join`, for a new session or for one that comes back. Answers the session that
    /// is forgotten to make room for it: its keys and its drafts go too.
    pub fn join(&mut self, session: &Session, caller: &Caller, now: u64) -> Option<Session> {
        let joined = Place::from(caller);
        if self.call(session, caller, now).is_ok() {
            self.seats.get_mut(session).expect("it has just called").joined = joined;
            return None;
        }
        self.turns += 1;
        let seat = Seat {
            folder: caller.folder.clone(),
            program: caller.program.clone(),
            by: joined.by,
            joined,
            called: now,
            turn: self.turns,
            heard: None,
            own: None,
            stopped: self.stopped,
            wrote: BTreeMap::new(),
        };
        let forgotten = (self.seats.len() >= SEATS).then(|| {
            let by_age = |(_, seat): &(&Session, &Seat)| (seat.is_open(now), seat.turn);
            self.seats.iter().min_by_key(by_age).expect("there are some").0.clone()
        });
        self.seats.insert(session.clone(), seat);
        if let Some(old) = &forgotten {
            self.seats.remove(old);
            self.events.retain(|stored| self::session(&stored.event) != old);
            self.letters.iter_mut().for_each(|held| _ = held.heard.remove(old));
        }
        forgotten
    }

    /// Any other call.
    pub fn call(&mut self, session: &Session, caller: &Caller, now: u64) -> Result<(), Unknown> {
        let seat = self.seats.get_mut(session).ok_or(Unknown)?;
        (seat.folder, seat.program) = (caller.folder.clone(), caller.program.clone());
        seat.by = caller.above.first().copied();
        self.turns += 1;
        (seat.called, seat.turn) = (now, self.turns);
        // The answer says so.
        seat.stopped |= self.stopped;
        Ok(())
    }

    /// Its last call writes in this channel: the next message there wakes it first.
    pub fn wrote(&mut self, session: &Session, channel: &LogId) {
        if let Some(seat) = self.seats.get_mut(session) {
            seat.wrote.insert(channel.clone(), seat.turn);
        }
    }

    /// A message came. Call [`Mail::wake`] next. The same entry again changes nothing.
    pub fn arrive(&mut self, came: Arrived, now: u64) {
        if self.letters.iter().any(|held| held.came.at == came.at) {
            return;
        }
        // A watch may still hear a session that passes for closed.
        let is_over = |to: &&Session| self.seats.get(*to).is_some_and(|seat| !seat.is_open(now));
        let over = came.to.iter().filter(|_| came.wakes).filter(is_over);
        let over: Vec<_> = over.map(|to| tells(&came.letter, to.clone())).collect();
        over.into_iter().for_each(|event| self.store(event));
        let named = came.to.iter().cloned().map(Some);
        let nobody = came.to.is_empty().then_some(None);
        let shares = named.chain(nobody).map(|to| Share { to, waits: true, told: None }).collect();
        self.letters.push_back(Held { came, shares, heard: BTreeMap::new() });
        while self.letters.len() > LETTERS {
            // What was read goes first, then what is only kept, and the words of the owner last.
            let rank =
                |held: &Held| held.waits().then(|| (held.is_of_the_owner(), held.came.wakes));
            let ranks = self.letters.iter().map(rank).enumerate();
            let (first, _) = ranks.min_by_key(|(_, rank)| *rank).expect("there are some");
            self.letters.remove(first);
            self.settle();
        }
    }

    /// What is said of the messages changed: `see` writes it again for each. Call [`Mail::wake`]
    /// next. One that wakes nobody any more is not told either, and wakes later as new.
    pub fn review(&mut self, mut see: impl FnMut(&mut Arrived)) {
        for held in &mut self.letters {
            see(&mut held.came);
            if !held.came.wakes {
                held.shares.iter_mut().for_each(|share| share.told = None);
                held.heard.clear();
            }
        }
        let kept = self.letters.iter().filter(|held| !held.came.wakes);
        let kept: BTreeSet<_> = kept.map(|held| &held.came.letter.message).collect();
        self.events.retain(|stored| message(&stored.event).is_none_or(|name| !kept.contains(name)));
    }

    /// This channel is forgotten, and its messages with it.
    pub fn forget(&mut self, channel: &LogId) {
        self.letters.retain(|held| held.came.at.channel != *channel);
        self.settle();
    }

    /// What became of a draft of a session. One that is forgotten hears nothing.
    pub fn tell(&mut self, event: Event) {
        if self.seats.contains_key(session(&event)) {
            self.store(event);
        }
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

    /// Looks again at every message that waits, and wakes one session for each of its shares. Call
    /// it when a message came, after each call or question of a watch, and as time passes: a
    /// session opened, or another one closed. `may` says whether the limits let this
    /// channel reach a session. Tells whether a watch has something new to hear.
    pub fn wake(&mut self, may: impl Fn(&Seat, &ChannelLabel) -> bool, now: u64) -> bool {
        self.now = now;
        let open: Vec<_> = self.seats.iter().filter(|(_, seat)| seat.is_open(now)).collect();
        let mut moves = vec![];
        for (i, held) in self.letters.iter().enumerate() {
            let came = &held.came;
            if !held.waits() || !came.wakes {
                continue;
            }
            let label = held.label();
            let reached: Vec<_> = open.iter().filter(|(_, seat)| may(seat, &label)).collect();
            let find = |one: &Session| reached.iter().find(|(session, _)| *session == one);
            let rank = |seat: &Seat| {
                let is = |program: &Program| Some(program) == seat.program.as_ref();
                came.prefer.iter().position(is).unwrap_or(came.prefer.len())
            };
            // Those that it names have a share of their own.
            let others =
                reached.iter().filter(|(session, _)| !held.names(session) && !held.is_of(session));
            // Nothing wakes a session that no watch hears. One that has no watch of its own may be
            // over, with a line that reaches another conversation.
            let other = others.max_by_key(|(session, seat)| {
                let (watched, own) = (seat.is_watched(now), seat.is_owned(now));
                let wrote = seat.wrote.get(&came.at.channel);
                (held.can_hear(session), watched, Reverse(rank(seat)), own, wrote, seat.turn)
            });
            for (j, share) in held.shares.iter().enumerate().filter(|(_, share)| share.waits) {
                let named = share.to.as_ref().and_then(find);
                let best = named.or(other);
                let told = share.told.as_ref().and_then(find);
                let stays = match (told, best) {
                    (None, None) => share.told.is_none(),
                    (None, Some(_)) => false,
                    // It keeps what it knows of, unless the one that is named opens. What it could
                    // only hear later goes to one that a watch hears now, and what it hears no
                    // more goes to any other.
                    (Some((told, seat)), Some((best, to))) => {
                        let Said { printed, listed, .. } = held.said(told);
                        let hears =
                            held.can_hear(told) && (seat.is_watched(now) || !to.is_watched(now));
                        told == best || named.is_none() && (printed || listed || hears)
                    }
                    (Some(_), None) => unreachable!("the best is at least that one"),
                };
                if !stays {
                    moves.push((i, j, best.map(|(session, _)| (*session).clone())));
                }
            }
        }
        let mut some = false;
        for (i, j, to) in moves {
            let held = &mut self.letters[i];
            let is_new = to.as_ref().is_some_and(|to| !held.is_told(to));
            let before = std::mem::replace(&mut held.shares[j].told, to.clone());
            // One that is named may still hear of it, and one that has another share of it does.
            let before = before.filter(|one| !held.names(one) && !held.is_told(one));
            let gone = before.map(|one| tells(&held.came.letter, one));
            let mut news = None;
            if let Some(to) = to.filter(|_| is_new) {
                if let Some(said) = held.heard.get_mut(&to) {
                    (said.printed, said.listed) = (false, false);
                }
                news = held.can_hear(&to).then(|| tells(&held.came.letter, to));
            }
            if let Some(gone) = gone {
                self.events.retain(|stored| stored.event != gone);
            }
            if let Some(news) = news {
                self.store(news);
                some = true;
            }
        }
        // Nobody looked at the limits of one that is over, and those of the others change.
        self.events.retain(|stored| {
            let Some(name) = message(&stored.event) else { return true };
            let seat = self.seats.get(session(&stored.event));
            seat.is_some_and(|seat| may(seat, &label(name)))
        });
        some
    }

    /// The shares of this message that wait for this session: its own when the message names it.
    /// Otherwise every one but those of the sessions that are open and that the limits let it
    /// reach, which have them for themselves.
    fn waits(
        &self,
        held: &Held,
        session: &Session,
        may: impl Fn(&Seat, &ChannelLabel) -> bool,
        now: u64,
    ) -> Vec<usize> {
        let label = held.label();
        let reached = |one: &Session| self.seats.get(one).filter(|seat| may(seat, &label));
        if held.is_of(session) || reached(session).is_none() {
            return vec![];
        }
        let is_its = |share: &Share| match &share.to {
            Some(to) if held.names(session) => to == session,
            Some(to) => !reached(to).is_some_and(|seat| seat.is_open(now)),
            None => true,
        };
        let its = held.shares.iter().enumerate().filter(|(_, share)| share.waits && is_its(share));
        its.map(|(j, _)| j).collect()
    }

    /// Whether any message waits for this session.
    pub fn has_some(
        &self,
        session: &Session,
        may: impl Fn(&Seat, &ChannelLabel) -> bool,
        now: u64,
    ) -> bool {
        self.letters.iter().any(|held| !self.waits(held, session, &may, now).is_empty())
    }

    /// The messages that wait for this session, the oldest first, and whether others do. It knows
    /// of them from there on, and of what became of its drafts, which the same answer holds.
    pub fn inbox(
        &mut self,
        session: &Session,
        may: impl Fn(&Seat, &ChannelLabel) -> bool,
        now: u64,
    ) -> Result<(Vec<Envelope>, bool), Unknown> {
        self.seats.get(session).ok_or(Unknown)?;
        let found = |(_, held): &(usize, &Held)| !self.waits(held, session, &may, now).is_empty();
        let found = self.letters.iter().enumerate().filter(found).map(|(i, _)| i);
        let mut list: Vec<_> = found.collect();
        let more = list.len() > LISTED;
        // What has just woken it comes first: its watch says to look here. Then the words of its
        // owner, then what wakes: the messages that are only kept hide none of these.
        list.sort_by_key(|i| {
            let held = &self.letters[*i];
            let is_news = held.is_told(session) && !held.said(session).listed;
            (!is_news, !held.is_of_the_owner(), !held.came.wakes)
        });
        list.truncate(LISTED);
        list.sort_unstable();
        let mut envelopes = vec![];
        for i in list {
            let held = &mut self.letters[i];
            if held.is_told(session) {
                held.heard.entry(session.clone()).or_default().listed = true;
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
                Event::Sent { .. } | Event::Declined { .. } | Event::Refused { .. } => true,
                Event::Stopped { .. } | Event::Resumed { .. } => false,
            };
            self::session(&stored.event) != session || !is_said
        });
        Ok((envelopes, more))
    }

    /// What became of the drafts of this session, as far as it has not heard.
    pub fn ended(&self, of: &Session) -> Vec<Outcome> {
        let its = self.events.iter().filter(|stored| session(&stored.event) == of);
        let ended = its.filter_map(|stored| match stored.event.clone() {
            Event::Sent { draft, message, .. } => {
                Some(Outcome::Sent { message, draft: Some(draft) })
            }
            Event::Declined { draft, .. } => Some(Outcome::Declined { draft }),
            Event::Refused { draft, why, .. } => Some(Outcome::Refused { draft, why }),
            Event::Message { .. } | Event::Stopped { .. } | Event::Resumed { .. } => None,
        });
        ended.collect()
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
        let its = self.waits(&self.letters[i], session, may, now);
        its.iter().for_each(|j| self.letters[i].shares[*j].waits = false);
        self.settle();
        !its.is_empty()
    }

    /// Nothing says any more that a message waits when it does not.
    fn settle(&mut self) {
        let mut waits = BTreeSet::new();
        for held in &self.letters {
            for share in held.shares.iter().filter(|share| share.waits) {
                let each = share.to.iter().chain(&share.told);
                waits.extend(each.map(|one| (&held.came.letter.message, one)));
            }
        }
        self.events.retain(|stored| {
            let is_it = |name| waits.contains(&(name, session(&stored.event)));
            message(&stored.event).is_none_or(is_it)
        });
    }

    /// A watch asks: the sessions that it hears, one of them kept open.
    pub fn watch(
        &mut self,
        caller: &Caller,
        session: Option<&Session>,
        now: u64,
    ) -> Result<Hears, Unknown> {
        // The sessions of a program are those that joined there. A conversation that is resumed goes
        // on in another one: its session is there too, unless the watch of another program has it.
        let is_of = |seat: &Seat, by: Process| {
            let joined = (&seat.joined.program, seat.joined.by) == (&caller.program, Some(by));
            let used = (&seat.program, seat.by) == (&caller.program, Some(by));
            let is_free = !seat.is_owned(now) || seat.own.is_some_and(|own| own.by == Some(by));
            joined || used && is_free
        };
        // A program starts its watch through a shell or two. An agent can start another such
        // program: the nearest one that has a session counts.
        let has_some = |by: &Process| self.seats.values().any(|seat| is_of(seat, *by));
        let by = caller.above.iter().copied().find(has_some);
        let hears = |(one, seat): &(&Session, &mut Seat)| match (session, by) {
            (Some(session), _) => *one == session,
            (None, Some(by)) => is_of(seat, by),
            // Nothing says which program started this watch, or it has not called yet.
            (None, None) => {
                let Place { folder, program, .. } = &seat.joined;
                (folder, program) == (&caller.folder, &caller.program) && !seat.is_owned(now)
            }
        };
        let mut heard: Vec<_> = self.seats.iter_mut().filter(hears).collect();
        if session.is_some() && heard.is_empty() {
            return Err(Unknown);
        }
        // Nothing tells the others from conversations that are over.
        let last = heard.iter().map(|(_, seat)| seat.turn).enumerate().max_by_key(|one| one.1);
        let last = last.map(|(i, _)| i);
        let mut kept = None;
        for (i, (one, seat)) in heard.iter_mut().enumerate() {
            let before = seat.own.map(|own| own.by);
            seat.own = match session {
                // The watch of its program goes on beside it.
                Some(_) => Some(Own { at: now, by: before.flatten() }),
                None => by.map(|by| Own { at: now, by: Some(by) }),
            };
            if last == Some(i) {
                seat.heard = Some(now);
                // What was printed for another program did not reach this one.
                let goes_on = session.is_some() || before == seat.own.map(|own| own.by);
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
        let is_lost =
            |held: &&Held| held.is_told(one) && held.can_hear(one) && !held.said(one).listed;
        let lost = self.letters.iter().filter(is_lost);
        its.extend(lost.map(|held| tells(&held.came.letter, one.clone())));
        its.into_iter().for_each(|event| self.store(event));
    }

    /// The first event after this position for what this watch hears. `kept` is the session that it
    /// kept there: when it keeps another one by now, it went past what this one still has to hear,
    /// and is given that as new. Without a position, a watch begins: it is given only what the
    /// session that it keeps still has to hear, and goes on from the position that it is told,
    /// within the same question too.
    pub fn next(&mut self, hears: &Hears, after: Option<Number>, kept: Option<&Session>) -> Heard {
        let after = after.filter(|after| after.get() < FAR);
        let number = |n: u64| n.try_into().expect("positions stay below 2^53");
        let keeps = hears.keeps.as_ref();
        if let Some(one) = keeps.filter(|one| after.is_none() || kept != Some(*one)) {
            self.again(one);
        }
        let only: Vec<_> = hears.keeps.iter().cloned().collect();
        let (after, all) = match after {
            Some(after) => (after.get(), &hears.all),
            None => (0, &only),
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
            let Some(name) = message(event) else { return false };
            let held = self.letters.iter().find(|held| held.came.letter.message == *name);
            let mut shares = held.into_iter().flat_map(|held| &held.shares);
            let its = shares.find(|share| share.to.as_ref() == Some(session(event)));
            let told = its.and_then(|share| share.told.as_ref());
            told.is_some_and(|told| told != session(event) && all.contains(told))
        };
        let found = self.events.iter().find(|Stored { position, event }| {
            *position > after && all.contains(session(event)) && !is_said_twice(event)
        });
        let (position, event) = match found {
            Some(stored) => (stored.position, Some(stored.event.clone())),
            None => (self.last, None),
        };
        Heard { position: number(position), keeps: hears.keeps.clone(), event }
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
        if let Some(held) = held {
            let said = held.heard.entry(session(&event).clone()).or_default();
            said.times = said.times.saturating_add(1);
            said.printed = true;
        }
    }
}
