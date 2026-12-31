//! What leaves: each text from the call that wrote it to its place in the log.
//! `docs/core.md`, "Before a message leaves", says the order.

use super::{
    Book, End, Had, Said, Speaker, TEXTS,
    channel::{Channel, Lost, Part, Stands, Written},
    draft,
    home::Door,
    number,
    rules::{Given, rules_of},
};
use crate::{
    mail::{At, Seat},
    room::{Dropped, Order, Room},
};
use agora_contract::{
    claims::{Effect, Holder},
    config::{Limits, Sending},
    directory::Owner,
    harness::{Event, Reasons, Unsent},
    ids::{ChannelLabel, EntryNumber, LogId, MessageId, Number, RequestId, Session},
    message::{
        Address, Approval, CLAIM, Claim, Content, DONE, Draft, Identity, Introduction, Language,
        Message, Reference,
    },
};
use agora_core::outgoing::{Approved, Contacts, Day, Here, Refused, Sources, There, Verdict};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    cell::RefCell,
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
};

const HOUR: u64 = 3600;
/// How many days agreed to by the owner are remembered.
pub const DAYS: usize = 100;
/// How many notes of one channel the keeper can have in hand. When all of them come back, the
/// others miss that many, and can miss 1,000.
pub const IN_HAND: usize = 100;
/// How many times a text can come back before it is given up. Those that cost the others nothing
/// do not count.
pub const RETURNS: u8 = 20;

/// Where a text was written, and where it goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Place {
    pub channel: LogId,
    /// Its limits are those of this folder.
    pub folder: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum What {
    /// A message of the agent, whose session wants to know what becomes of it.
    Said {
        session: Session,
        bytes: String,
        /// The entry that it answers. What it replies to can name another one too.
        answers: Option<EntryNumber>,
    },
    /// Its generation is the next one when it leaves.
    Claim { session: Session, of: Reference, seconds: u32 },
    /// Work that is finished, with words of the agent or without.
    Done { session: Session, bytes: String, words: bool },
    /// A session has the letter.
    Read { bytes: String },
}

/// How far a text went. The keeper may hold it meanwhile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Stage {
    /// It is judged when it is about to leave.
    Ready,
    /// The owner has to see it first.
    Asks {
        door: Door,
        id: MessageId,
        /// The message that carries the draft.
        bytes: String,
        there: There,
        why: Reasons,
        /// Where the home has it.
        number: Option<u64>,
    },
    /// The owner let this draft go.
    Agreed {
        door: Door,
        bytes: String,
        there: There,
        approval: Approval,
        at: Number,
        /// What it says of the day is in hand.
        applied: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Item {
    pub id: MessageId,
    pub place: Place,
    pub what: What,
    pub stage: Stage,
    /// What it can draw on: a number of the readings.
    pub reading: Option<u64>,
    /// How many times the text came back from the keeper, then what introduces it.
    pub returned: [u8; 2],
    /// The last draft of it that the home shows.
    pub shown: Option<MessageId>,
}

/// What is found of a text, whether the keeper has it or not.
enum Found {
    /// The home, or what its project read, is not read yet.
    Unknown,
    /// It does not leave, and nobody is asked.
    Held,
    /// The message to send. The approval of its owner may come with a day.
    Judged(Box<(Message, Verdict, Option<Day>)>),
}

/// What the client writes alone in a receipt.
pub(super) const READ: &str = "Read.";

/// Whether this holds words of an agent, as far as the log shows. The answer of an agent has hops.
pub(super) fn has_words(message: &Message) -> bool {
    match message.content {
        Content::Note | Content::Question | Content::Action => true,
        Content::Receipt(_) => message.hops > 0 || ![READ, DONE].contains(&&*message.text),
        _ => false,
    }
}

/// Whether it is one of the messages of an hour, once the log shows it.
pub(super) fn counts(message: &Message) -> bool {
    has_words(message) || matches!(message.content, Content::Claim(_))
}

impl What {
    /// The words are those of an agent, and make a contact.
    fn has_words(&self) -> bool {
        matches!(self, Self::Said { .. } | Self::Done { words: true, .. })
    }
    /// It is one of the messages of an hour. A receipt that the client writes alone is none.
    fn counts(&self) -> bool {
        self.has_words() || matches!(self, Self::Claim { .. })
    }
}

impl Item {
    /// What the guard asks about this text, with what only the book knows of it.
    fn asks(&self, body: Draft) -> Draft {
        let answers = if let What::Said { answers, .. } = self.what { answers } else { None };
        Draft { replaces: self.shown.clone(), answers, ..body }
    }
    /// A draft that the home does not show can still change.
    fn unasked(&mut self) {
        if matches!(self.stage, Stage::Asks { number: None, .. }) {
            self.stage = Stage::Ready;
        }
    }
}

/// What a message is judged by, but for what the book holds.
#[derive(Clone, Copy)]
pub(super) struct Look<'a> {
    /// The number of the text, when it has one.
    pub n: Option<u64>,
    /// It has its place already: only what was written before it counts in its hour.
    pub is_placed: bool,
    pub place: &'a Place,
    pub limits: &'a Limits,
    pub sources: &'a Sources,
    pub contacts: &'a Contacts,
    pub given: &'a Given<'a>,
}

/// What comes of looking at one text.
enum Leaves {
    Write(Part, String),
    /// It is not where it was: look again.
    Moved,
    Stays,
}

impl Book {
    pub(super) fn myself(&self) -> Identity {
        Identity::Agent(self.me.agent.clone())
    }

    pub(super) fn sources(&self, reading: Option<u64>) -> &Sources {
        &self.projects.get(reading).sources
    }

    /// Whether what this text can draw on is up to date, as far as it can be. Nothing when nobody
    /// knows yet. Nobody will read soon a channel that is paused.
    fn is_read(&self, reading: Option<u64>) -> Option<bool> {
        let mut is_read = Some(true);
        for log in &self.projects.get(reading).channels {
            match self.channels.get(log).map(|channel| channel.stands) {
                Some(Stands::Paused) => return Some(false),
                Some(Stands::Away) => is_read = None,
                _ => {}
            }
        }
        is_read
    }

    /// The same, and the home too.
    pub(super) fn is_current(&self, reading: Option<u64>) -> bool {
        self.home().is_some_and(|(_, home, _)| home.stands == Stands::Follows)
            && self.is_read(reading) == Some(true)
    }

    /// Whether anything that draws on this may leave now for this channel. Nothing when nobody
    /// knows yet. Nobody will read soon a home that is paused or over. The home waits for no other
    /// channel: its owner reads it, whatever a text draws on.
    fn is_ready(&self, log: &LogId, reading: Option<u64>) -> Option<bool> {
        let Some((home, channel, house)) = self.home() else { return Some(false) };
        match channel.stands {
            Stands::Away => None,
            Stands::Follows if house.is_stopped() => Some(false),
            Stands::Follows if home == log => Some(true),
            Stands::Follows => self.is_read(reading),
            Stands::Paused | Stands::Over => Some(false),
        }
    }

    /// Whether a message may leave now for this place.
    pub(super) fn judge(
        &self,
        look: &Look,
        message: &Message,
        agreed: Option<(&Approved, &There)>,
    ) -> Verdict {
        let Look { n, is_placed, place, limits, sources, contacts, given } = *look;
        let Some((home, _, house)) = self.home().filter(|(_, _, house)| !house.is_stopped()) else {
            return Verdict::Refused(Refused::Stopped);
        };
        let channel = &self.channels[&place.channel];
        let own = n.and_then(|n| channel.wrote.get(&n).map(|at| (*at, n)));
        let others = channel.wrote.iter().filter(|(one, at)| {
            if is_placed { own.is_some_and(|own| (**at, **one) < own) } else { Some(**one) != n }
        });
        // What is in hand leaves at the same time as this one.
        let (in_hand, _) = channel.busy();
        let time = |(one, at): (&u64, &u64)| if in_hand.contains(one) { given.now } else { *at };
        let here = Here {
            home: &house.home,
            limits,
            channel: &place.channel,
            label: &self.rules(given).setting(&place.channel),
            class: channel.policy.class,
            present: &channel.owners(),
            sources,
            contacts,
            days: &self.days,
            wrote: &others.map(|one| number(time(one))).collect::<Vec<_>>(),
            now: number(given.now),
        };
        let verdict = match agreed {
            Some((approved, there)) => here.release(approved, there),
            None => here.judge(message),
        };
        // The owner reads the home: a draft would show them there what the text says. What another
        // session of this agent hears there does not leave.
        match verdict {
            Verdict::Hold { .. } | Verdict::Refused(Refused::Kind) if *home == place.channel => {
                let is_heard = self.is_heard_by_us(message);
                if is_heard { Verdict::Refused(Refused::Kind) } else { Verdict::Go }
            }
            verdict => verdict,
        }
    }

    /// Another session of this agent hears this message, on this machine or on another one.
    fn is_heard_by_us(&self, message: &Message) -> bool {
        let is_ours =
            |to: &Address| matches!(to, Address::Agent(agent, Some(_)) if *agent == self.me.agent);
        // What came of a piece of work is for the session that asked for it.
        let asked = match &message.content {
            Content::Receipt(receipt) => receipt.of.author == self.myself(),
            _ => false,
        };
        asked || message.to.iter().any(is_ours)
    }

    /// A receipt without words of the agent asks nothing: only silence holds it.
    pub(super) fn is_silent(&self, log: &LogId, limits: &Limits, given: &Given) -> Option<Refused> {
        if self.is_stopped() {
            Some(Refused::Stopped)
        } else if !super::rules::is_there(limits, &self.rules(given).setting(log)) {
            Some(Refused::Channel)
        } else {
            (limits.send == Some(Sending::Never)).then_some(Refused::Never)
        }
    }

    /// Keeps a text until it leaves.
    pub(super) fn keep(&mut self, item: Item, given: &Given) -> u64 {
        self.last += 1;
        if item.what.counts() {
            let channel = self.channels.get_mut(&item.place.channel).expect("it was found");
            channel.wrote.insert(self.last, given.now);
        }
        self.stirred.insert(item.place.channel.clone());
        self.items.insert(self.last, item);
        self.last
    }

    /// Whether what the agents wrote and that has not left takes all the room.
    pub(super) fn is_full(&self) -> bool {
        let theirs = |item: &&Item| !matches!(item.what, What::Read { .. });
        self.items.values().filter(theirs).count() >= TEXTS
    }

    /// The oldest text that waits for a channel that is over leaves its place, if there is one.
    pub(super) fn makes_place(&mut self, given: &Given) -> bool {
        let is_over = |item: &Item| self.channels[&item.place.channel].is_over();
        let Some((&n, _)) = self.items.iter().find(|(_, item)| is_over(item)) else {
            return false;
        };
        self.give_up(n, Unsent::GivenUp, given);
        true
    }

    /// The owner has to see this text: the draft leaves for the home.
    pub(super) fn hold(&mut self, n: u64, verdict: Verdict, message: &Message, given: &Given) {
        let Verdict::Hold { body, there } = verdict else { unreachable!("only what is held") };
        let body = self.items[&n].asks(*body);
        let door = self.door().expect("nothing is held without a home");
        let why = body.why.clone();
        let draft = Message { id: given.id(), content: Content::Draft(body), ..message.clone() };
        let bytes = self.written(&draft);
        self.stirred.insert(door.log.clone());
        let item = self.items.get_mut(&n).expect("it is kept");
        item.stage = Stage::Asks { door, id: draft.id, bytes, there, why, number: None };
        let What::Said { session, .. } = &item.what else { unreachable!("no other is held") };
        if let Some(wrote) = self.speakers.get_mut(session).and_then(|one| one.wrote.get_mut(&n)) {
            (wrote.waited, wrote.held) = (true, true);
        }
    }

    /// The bytes of what this client writes.
    pub(super) fn written(&self, message: &Message) -> String {
        let bytes = message.write(&self.myself()).expect("every reader takes it");
        String::from_utf8(bytes).expect("JSON")
    }

    pub(super) fn read_back(&self, bytes: &str) -> Message {
        Message::read(bytes.as_bytes(), &self.myself()).expect("it was written here")
    }

    /// The keeper of this channel has read it to its end.
    pub fn next(
        &mut self,
        room: Room<'_>,
        waiting: &[RequestId],
        given: &Given,
    ) -> io::Result<Order> {
        let log = room.log;
        self.live(log)?;
        self.see(room, None, given);
        let channel = self.channel(log)?;
        let was = std::mem::replace(&mut channel.stands, Stands::Follows);
        if was != Stands::Follows {
            // A warning is still true, and its keeper says it once.
            channel.why.take_if(|_| was == Stands::Paused);
            self.stirred.extend(self.channels.keys().filter(|one| *one != log).cloned());
        }
        self.reconcile(log, waiting, given)?;
        self.decide(given.now);

        let looked = self.looks_at(log, waiting, given);
        self.channel(log)?.waits = looked == Some(Order::Wait);
        if let Some(order) = looked {
            return Ok(order);
        }
        loop {
            match self.first(log, given) {
                Leaves::Write(part, bytes) => {
                    let judged = Some(given.now);
                    let channel = self.channel(log)?;
                    let last = channel.out.values().map(|written| written.place).max();
                    let place = last.map_or(0, |last| last + 1);
                    channel.writing = Some(Written {
                        part,
                        bytes: bytes.clone(),
                        judged,
                        place,
                        is_orphan: false,
                    });
                    return Ok(Order::Write(bytes.into_bytes()));
                }
                Leaves::Moved => {}
                Leaves::Stays => return Ok(Order::Nothing),
            }
        }
    }

    /// Whether [`Book::next`] has something new to say. A channel that is not followed has to be
    /// read first. That call is made on this copy of the book, which is worth nothing afterwards.
    pub fn has_work(&mut self, log: &LogId, given: &Given) -> io::Result<bool> {
        let channel = self.live(log)?;
        if channel.stands != Stands::Follows {
            return Ok(true);
        }
        let (waits, waiting) = (channel.waits, channel.waiting());
        let (policy, members) = (channel.policy.clone(), channel.members.clone());
        let order = self.next(Room { log, policy: &policy, members: &members }, &waiting, given)?;
        Ok(match order {
            Order::Write(_) | Order::Recall(_) => true,
            Order::Wait => false,
            Order::Nothing => waits,
        })
    }

    /// Whether this note may still leave, by all that is known now.
    pub fn may_leave(&self, log: &LogId, request: &RequestId, given: &Given) -> bool {
        let channel = self.channels.get(log).filter(|one| one.stands == Stands::Follows);
        let written = channel.and_then(|channel| channel.out.get(request));
        written.is_some_and(|written| self.still(log, written, given) == Some(true))
    }

    /// Judges what the keeper has in hand, the oldest first: all of it leaves after this call.
    /// Answers what has to be done first, if anything.
    fn looks_at(&mut self, log: &LogId, waiting: &[RequestId], given: &Given) -> Option<Order> {
        for request in waiting {
            let Some(written) = self.channels[log].out.get(request) else {
                return Some(Order::Recall(request.clone()));
            };
            // The time alone changes a verdict too.
            if written.judged == Some(given.now) {
                continue;
            }
            match self.still(log, written, given) {
                Some(true) => {
                    let channel = self.channels.get_mut(log).expect("it is known");
                    let written = channel.out.get_mut(request).expect("it was found");
                    written.judged = Some(given.now);
                }
                Some(false) => return Some(Order::Recall(request.clone())),
                None => return Some(Order::Wait),
            }
        }
        None
    }

    /// Whether a note that the keeper has may still leave. Nothing when nobody knows yet.
    fn still(&self, log: &LogId, written: &Written, given: &Given) -> Option<bool> {
        if written.is_orphan {
            return Some(false);
        }
        let message = self.read_back(&written.bytes);
        let n = match &written.part {
            Part::Stop => return Some(true),
            Part::Introduction { n, folder, reading, .. } => {
                let Content::Introduction(who) = &message.content else {
                    unreachable!("it carries an introduction")
                };
                if !self.is_ready(log, *reading)? || !self.lets_write(log) {
                    return Some(false);
                }
                let Ok(limits) = self.rules(given).limits(log, folder) else {
                    return Some(false);
                };
                // The message after it makes the contact, if it leaves.
                let mut contacts = self.contacts(log, Some(written.place));
                if let Some(item) = self.items.get(n) {
                    match self.weighs(*n, item, true, given) {
                        Found::Unknown => return None,
                        Found::Judged(judged) if judged.1 == Verdict::Go => {
                            contacts = Cow::Owned(self.noted(*n, item));
                        }
                        _ => {}
                    }
                }
                let place = Place { channel: log.clone(), folder: folder.clone() };
                let look = Look {
                    n: Some(*n),
                    is_placed: true,
                    place: &place,
                    limits: &limits,
                    sources: self.sources(*reading),
                    contacts: &contacts,
                    given,
                };
                let is_shown = self.shown(who, given) == *who;
                return Some(is_shown && self.judge(&look, &message, None) == Verdict::Go);
            }
            Part::Message(n) | Part::Draft(n) => *n,
        };
        // It was given up, or the log has the same text already.
        let Some(item) = self.items.get(&n) else { return Some(false) };
        match &message.content {
            Content::Draft(asks) => {
                let is_its = matches!(&item.stage, Stage::Asks { id, .. } if *id == message.id);
                // As long as a channel cannot be read, its question is the last one that was known.
                // Once its owner approves it, the text is judged again.
                let Some(now) = self.question(n, item, given) else { return Some(is_its) };
                Some(is_its && now.is_some_and(|(body, _)| body == *asks))
            }
            _ => match self.weighs(n, item, true, given) {
                Found::Unknown => None,
                Found::Held => Some(false),
                Found::Judged(judged) => Some(judged.1 == Verdict::Go),
            },
        }
    }

    fn lets_write(&self, log: &LogId) -> bool {
        let me = Owner::Agent(self.me.agent.clone(), self.me.owner.clone());
        self.channels[log].policy.lets_write(&me)
    }

    /// What the owner has to be asked about this text now, if anything. Nothing at all when
    /// nobody knows yet.
    fn question(&self, n: u64, item: &Item, given: &Given) -> Option<Option<(Draft, There)>> {
        let ready = Item { stage: Stage::Ready, ..item.clone() };
        match self.weighs(n, &ready, true, given) {
            Found::Unknown => None,
            Found::Judged(judged) => match judged.1 {
                Verdict::Hold { body, there } => Some(Some((item.asks(*body), there))),
                _ => Some(None),
            },
            Found::Held => Some(None),
        }
    }

    fn look<'a>(
        &'a self,
        n: u64,
        item: &'a Item,
        is_placed: bool,
        limits: &'a Limits,
        contacts: &'a Contacts,
        given: &'a Given,
    ) -> Look<'a> {
        let sources = self.sources(item.reading);
        Look { n: Some(n), is_placed, place: &item.place, limits, sources, contacts, given }
    }

    /// The contacts that the logs show, and those of what this channel has in hand before this
    /// place: it leaves first.
    pub(super) fn contacts(&self, log: &LogId, place: Option<u64>) -> Cow<'_, Contacts> {
        let channel = &self.channels[log];
        let mut contacts = Cow::Borrowed(&self.contacts);
        for written in channel.out.values().chain(&channel.writing) {
            let Part::Message(n) = written.part else { continue };
            let is_before = place.is_none_or(|place| written.place < place);
            if is_before && self.items.get(&n).is_some_and(|item| item.what.has_words()) {
                let message = self.read_back(&written.bytes);
                contacts.to_mut().wrote(log, &message, &channel.owners());
            }
        }
        contacts
    }

    /// The contacts before this text, whether the keeper has it or not.
    fn known(&self, n: u64, item: &Item) -> Cow<'_, Contacts> {
        let log = &item.place.channel;
        self.contacts(log, self.channels[log].hand(n).map(|written| written.place))
    }

    /// The same, once it has left.
    fn noted(&self, n: u64, item: &Item) -> Contacts {
        let mut noted = self.known(n, item).into_owned();
        // A receipt that the client writes alone is no contact.
        if let What::Said { bytes, .. } | What::Done { bytes, words: true, .. } = &item.what {
            let (log, message) = (&item.place.channel, self.read_back(bytes));
            noted.wrote(log, &message, &self.channels[log].owners());
        }
        noted
    }

    /// The message of this text, and whether it may leave now.
    fn weighs(&self, n: u64, item: &Item, is_placed: bool, given: &Given) -> Found {
        match self.is_ready(&item.place.channel, item.reading) {
            None => return Found::Unknown,
            Some(false) => return Found::Held,
            Some(true) => {}
        }
        let log = &item.place.channel;
        if !self.lets_write(log) {
            return Found::Held;
        }
        let Ok(limits) = self.rules(given).limits(log, &item.place.folder) else {
            return Found::Held;
        };
        let contacts = self.known(n, item);
        let look = self.look(n, item, is_placed, &limits, &contacts, given);
        let (message, verdict, day) = match (&item.what, &item.stage) {
            (_, Stage::Asks { .. }) => return Found::Held,
            (What::Read { bytes } | What::Done { bytes, words: false, .. }, _) => {
                let refused = self.is_silent(log, &limits, given);
                (self.read_back(bytes), refused.map_or(Verdict::Go, Verdict::Refused), None)
            }
            (What::Claim { session, of, seconds }, _) => {
                let queued = self.channels[log].hand(n);
                let message = match queued.map(|written| self.read_back(&written.bytes)) {
                    Some(message) => message,
                    None => self.taking(item, session, of, *seconds),
                };
                let verdict = self.judge(&look, &message, None);
                (message, verdict, None)
            }
            (_, Stage::Agreed { bytes, there, approval, at, .. }) => {
                let Some(approved) = self.agreed(bytes, approval, *at) else {
                    return Found::Held;
                };
                let message = approved.message().clone();
                let verdict = self.judge(&look, &message, Some((&approved, there)));
                (message, verdict, approved.day(there))
            }
            (What::Said { bytes, .. } | What::Done { bytes, .. }, _) => {
                let message = self.read_back(bytes);
                let verdict = self.judge(&look, &message, None);
                (message, verdict, None)
            }
        };
        Found::Judged(Box::new((message, verdict, day)))
    }

    /// What the keeper has in hand, after a crash that took some answers away.
    fn reconcile(&mut self, log: &LogId, waiting: &[RequestId], given: &Given) -> io::Result<()> {
        let channel = self.channel(log)?;
        let is_new = |one: &&RequestId| !channel.out.contains_key(*one) && !channel.is_gone(one);
        let new = waiting.iter().find(is_new).cloned();
        if let Some(written) = channel.writing.take() {
            match new {
                Some(request) if !channel.forgot => _ = channel.out.insert(request, written),
                // It was never queued, or nobody can say under which request.
                _ => self.back(log, &written, Dropped::Recalled, given),
            }
        }
        let channel = self.channel(log)?;
        let has: BTreeSet<_> = waiting.iter().collect();
        let lost: Vec<_> = channel.out.keys().filter(|one| !has.contains(one)).cloned().collect();
        lost.iter().try_for_each(|request| self.dropped(log, request, Dropped::Behind, given))
    }

    /// The first thing to write in this channel, if any.
    fn first(&mut self, log: &LogId, given: &Given) -> Leaves {
        let channel = &self.channels[log];
        let house = channel.house.as_ref().filter(|house| !house.is_mute);
        if let Some(id) = house.and_then(|house| house.halt.as_ref())
            && !channel.is_stopping()
        {
            return Leaves::Write(Part::Stop, self.written(&Self::stop(id)));
        }
        if !self.lets_write(log) || channel.out.len() >= IN_HAND {
            return Leaves::Stays;
        }
        let (messages, drafts) = channel.busy();
        let due = self.items.iter().filter(|(n, item)| match &item.stage {
            Stage::Asks { door, number: None, .. } => door.log == *log && !drafts.contains(n),
            Stage::Asks { .. } => false,
            _ => item.place.channel == *log && !messages.contains(n),
        });
        let due: Vec<_> = due.map(|(n, _)| *n).collect();
        for n in due {
            match self.leaves(n, given) {
                Leaves::Stays => {}
                leaves => return leaves,
            }
        }
        Leaves::Stays
    }

    fn leaves(&mut self, n: u64, given: &Given) -> Leaves {
        let item = self.items[&n].clone();
        if let Stage::Asks { bytes, there, .. } = &item.stage {
            let Some(now) = self.question(n, &item, given) else { return Leaves::Stays };
            let Content::Draft(body) = self.read_back(bytes).content else {
                unreachable!("it carries a draft")
            };
            // Something was decided since: the question is asked as it is now, or not at all.
            if now != Some((body, there.clone())) {
                self.items.get_mut(&n).expect("it is kept").unasked();
                self.stirred.insert(item.place.channel.clone());
                return Leaves::Moved;
            }
            // The client writes it on its own.
            return Leaves::Write(Part::Draft(n), bytes.clone());
        }
        let (message, verdict, day) = match self.weighs(n, &item, false, given) {
            Found::Unknown | Found::Held => return Leaves::Stays,
            Found::Judged(judged) => *judged,
        };
        match &verdict {
            // Another draft takes the place of this one, whose approval counts for nothing.
            Verdict::Hold { .. } => self.days.retain(|one| Some(one) != day.as_ref()),
            _ => self.applies(n, day),
        }
        match verdict {
            Verdict::Go => {}
            // Words that go with `agora_done` cannot wait for the owner.
            Verdict::Refused(Refused::Kind) => {
                self.give_up(n, Unsent::NeedsDraft, given);
                return Leaves::Moved;
            }
            Verdict::Refused(_) => return Leaves::Stays,
            verdict => {
                self.hold(n, verdict, &message, given);
                return Leaves::Moved;
            }
        }
        // Who the session is makes no contact that the message does not make.
        let noted = self.noted(n, &item);
        if let Some(leaves) = self.introduces(&message, n, &item, &noted, given) {
            return leaves;
        }
        if item.what.counts() {
            let channel = self.channels.get_mut(&item.place.channel).expect("it is known");
            channel.wrote.insert(n, given.now);
        }
        Leaves::Write(Part::Message(n), self.written(&message))
    }

    /// What an approval says of the day counts once, from the first time that it is used.
    fn applies(&mut self, n: u64, day: Option<Day>) {
        let item = self.items.get_mut(&n).expect("it is kept");
        let Stage::Agreed { applied, .. } = &mut item.stage else { return };
        if !std::mem::replace(applied, true) {
            self.days.extend(day);
            let more = self.days.len().saturating_sub(DAYS);
            self.days.drain(..more);
        }
    }

    /// Nobody gives this text to a keeper again. Its session and the owner hear of it. It stays
    /// one of its hour: the others can miss a note for it.
    fn give_up(&mut self, n: u64, why: Unsent, given: &Given) {
        let Some(item) = self.items.remove(&n) else { return };
        let (What::Said { session, .. } | What::Done { session, .. }) = item.what else { return };
        self.end(&session, n, End::Refused(why), given.now);
        if let Some(wrote) = self.speakers.get_mut(&session).and_then(|one| one.wrote.get_mut(&n)) {
            wrote.waited = true;
        }
        if let Some(channel) = self.channels.get_mut(&item.place.channel) {
            channel.loses(Lost { text: Some((session.clone(), n)), why, at: given.now });
        }
        self.mail.tell(Event::Refused { session, draft: draft(n), why });
    }

    /// This text will not leave, and has not.
    pub(super) fn forget(&mut self, n: u64) {
        let Some(item) = self.items.remove(&n) else { return };
        if let Some(channel) = self.channels.get_mut(&item.place.channel) {
            channel.wrote.remove(&n);
        }
    }

    /// The claim to write now. Whether someone holds the work depends on the time that the relay
    /// gives it: the log says who has it, once it is there.
    fn taking(&self, item: &Item, session: &Session, of: &Reference, seconds: u32) -> Message {
        let channel = &self.channels[&item.place.channel];
        let (_, generation) = channel.claims.holder(of, number(channel.time));
        let generation = generation.saturating_add(1);
        Message {
            id: item.id.clone(),
            text: CLAIM.into(),
            session: Some(session.clone()),
            to: vec![],
            reply_to: None,
            hops: 0,
            content: Content::Claim(Claim { of: of.clone(), generation, seconds }),
        }
    }

    /// Before a message of a session, who it is, for those who do not know it yet.
    fn introduces(
        &mut self,
        message: &Message,
        n: u64,
        item: &Item,
        noted: &Contacts,
        given: &Given,
    ) -> Option<Leaves> {
        let place = &item.place;
        let session = message.session.as_ref()?;
        // The agent may have said its role after all that its project read.
        let reading = self.reading(session);
        let Speaker { role, harness, model, said, .. } = self.speakers.get(session)?;
        let before = said.get(&place.channel).cloned();
        let whole = Introduction {
            role: role.clone(),
            harness: harness.clone(),
            model: model.clone(),
            again: before.is_some(),
        };
        let whole = self.shown(&whole, given);
        let bare = Introduction { role: None, harness: None, model: None, ..whole.clone() };
        let says = |who: &Introduction| Message {
            id: given.id(),
            text: who.line(Language::English, session),
            session: Some(session.clone()),
            to: vec![],
            reply_to: None,
            hops: 0,
            content: Content::Introduction(who.clone()),
        };
        let Ok(limits) = self.rules(given).limits(&place.channel, &place.folder) else {
            return Some(Leaves::Stays);
        };
        let look = self.look(n, item, false, &limits, noted, given);
        let look = Look { sources: self.sources(reading), ..look };
        let may = |who: &Introduction| self.judge(&look, &says(who), None);
        let channel = &self.channels[&place.channel];
        let same = |said: &Said| {
            (&said.role, &said.harness, &said.model) == (&whole.role, &whole.harness, &whole.model)
        };
        // Everyone there knows the session, if not all that it is.
        let known = before.as_ref().filter(|said| said.at >= channel.newcomer);
        if known.is_some_and(|said| same(said) || whole == bare) {
            return None;
        }
        if self.is_ready(&place.channel, reading) != Some(true) {
            return known.is_none().then_some(Leaves::Stays);
        }
        let who = match may(&whole) {
            Verdict::Go => whole,
            _ if known.is_some() => return None,
            Verdict::Refused(Refused::Kind) if may(&bare) == Verdict::Go => bare,
            // A receipt may leave when the hour is full: it waits for what introduces it.
            _ => return Some(Leaves::Stays),
        };
        let bytes = self.written(&says(&who));
        let said =
            Said { role: who.role, harness: who.harness, model: who.model, at: channel.last };
        let session = session.clone();
        let speaker = self.speakers.get_mut(&session).expect("it was found");
        speaker.said.insert(place.channel.clone(), said);
        let folder = place.folder.clone();
        Some(Leaves::Write(
            Part::Introduction { session, n, folder, reading, before: before.map(Box::new) },
            bytes,
        ))
    }

    /// The same, without what its owner hides.
    fn shown(&self, who: &Introduction, given: &Given) -> Introduction {
        let show = self.rules(given).config().show.unwrap_or_default();
        let shown = |is: Option<bool>| is != Some(false);
        Introduction {
            role: who.role.clone().filter(|_| shown(show.role)),
            harness: who.harness.clone().filter(|_| shown(show.harness)),
            model: who.model.clone().filter(|_| shown(show.model)),
            again: who.again,
        }
    }

    /// The keeper has it under this request.
    pub fn queued(&mut self, log: &LogId, request: &RequestId) -> io::Result<()> {
        let channel = self.channel(log)?;
        if let Some(written) = channel.writing.take() {
            channel.out.insert(request.clone(), written);
        }
        Ok(())
    }

    /// The keeper let go of it.
    pub fn dropped(
        &mut self,
        log: &LogId,
        request: &RequestId,
        why: Dropped,
        given: &Given,
    ) -> io::Result<()> {
        let channel = self.channel(log)?;
        if channel.is_gone(request) {
            return Ok(());
        }
        let Some(written) = channel.out.remove(request).or_else(|| channel.unanswered()) else {
            return Ok(());
        };
        // What follows it may have counted on it.
        channel.doubt();
        if why == Dropped::Refused {
            match &written.part {
                Part::Message(n) | Part::Draft(n) | Part::Introduction { n, .. } => {
                    self.give_up(*n, Unsent::TooLarge, given);
                }
                // Nothing leaves from here all the same.
                Part::Stop => {
                    channel.loses(Lost { text: None, why: Unsent::TooLarge, at: given.now });
                    if let Some(house) = &mut channel.house {
                        house.is_mute = true;
                    }
                }
            }
        }
        self.back(log, &written, why, given);
        self.channel(log)?.lose(request.clone(), written);
        Ok(())
    }

    /// A note did not leave. Its text is looked at again, as every one that nobody holds, but not
    /// for ever: each time, the others miss a note. They miss none when the group changed first.
    fn back(&mut self, log: &LogId, written: &Written, why: Dropped, given: &Given) {
        let (n, which) = match &written.part {
            Part::Message(n) | Part::Draft(n) => (*n, 0),
            Part::Introduction { n, session, before, .. } => {
                // An older one that came back said it already.
                if !written.is_orphan {
                    self.unsaid(log, written.place, session, before.as_deref());
                }
                (*n, 1)
            }
            Part::Stop => return,
        };
        let Some(item) = self.items.get_mut(&n).filter(|_| why != Dropped::Behind) else { return };
        item.returned[which] += 1;
        if item.returned[which] > RETURNS {
            self.give_up(n, Unsent::GivenUp, given);
        }
    }

    /// The channel does not hear this of the session: it knows what it knew before. What this
    /// session has in hand after it comes back too.
    fn unsaid(&mut self, log: &LogId, place: u64, session: &Session, before: Option<&Said>) {
        let me = self.myself();
        if let Some(channel) = self.channels.get_mut(log) {
            let after = channel.out.values_mut().chain(&mut channel.writing);
            for written in after.filter(|written| written.place > place) {
                let message = Message::read(written.bytes.as_bytes(), &me);
                let message = message.expect("it was written here");
                // A draft is introduced by nothing.
                let is_introduced = !matches!(message.content, Content::Draft(_));
                written.is_orphan |= is_introduced && message.session.as_ref() == Some(session);
            }
        }
        let Some(speaker) = self.speakers.get_mut(session) else { return };
        match before {
            Some(before) => _ = speaker.said.insert(log.clone(), before.clone()),
            None => _ = speaker.said.remove(log),
        }
    }

    /// The keeper of this channel will answer about nothing any more.
    pub(super) fn abandon(&mut self, log: &LogId, given: &Given) {
        let Some(channel) = self.channels.get_mut(log) else { return };
        let mut had: Vec<_> = channel.writing.take().into_iter().collect();
        for (request, written) in std::mem::take(&mut channel.out) {
            had.push(written.clone());
            channel.lose(request, written);
        }
        // The last one first: what the channel knew of a session is what it knew before them all.
        had.sort_by_key(|written| Reverse(written.place));
        had.iter().for_each(|written| self.back(log, written, Dropped::Behind, given));
    }

    /// The log shows a note of this device.
    pub(super) fn sent(
        &mut self,
        log: &LogId,
        (at, time): (EntryNumber, Number),
        request: &RequestId,
        given: &Given,
    ) {
        let me = self.myself();
        let channel = self.channels.get_mut(log).expect("it is known");
        let Some(written) = channel.shown(request) else { return };
        let message = Message::read(written.bytes.as_bytes(), &me).expect("it was written here");
        let effect = channel.hear((at, time), &me, &message, true);
        if effect == Effect::Duplicate {
            self.is_copied(log, &written, &message, given);
            return;
        }
        match written.part {
            Part::Introduction { .. } => {}
            Part::Stop => {
                if let Some(house) = &mut channel.house {
                    house.home.stop(at.into());
                    house.halt.take_if(|id| *id == message.id);
                }
            }
            Part::Draft(n) => {
                if let Some(item) = self.items.get_mut(&n) {
                    match &mut item.stage {
                        Stage::Asks { id, number, .. } if *id == message.id => {
                            *number = Some(at.get());
                        }
                        // It comes late, after the one that took its place.
                        Stage::Asks { number: Some(_), .. } => return,
                        _ => {}
                    }
                    item.shown = Some(message.id.clone());
                }
            }
            Part::Message(n) => {
                // It can come long after it was let go, and is one of this hour all the same.
                if counts(&message) {
                    channel.wrote.insert(n, given.now);
                }
                self.arrived(log, at, n, &message, given);
            }
        }
        self.comes(log, at, &message, given);
    }

    /// The readers show nothing of this note: another device wrote its identifier first. When it
    /// is a copy of this device, what it held is over already.
    fn is_copied(&mut self, log: &LogId, written: &Written, message: &Message, given: &Given) {
        match &written.part {
            Part::Message(n) => self.give_up(*n, Unsent::GivenUp, given),
            // It needs another identifier.
            Part::Draft(n) => {
                let is_due = self.items.get(n).is_some_and(|item| {
                    matches!(&item.stage, Stage::Asks { id, number: None, .. } if *id == message.id)
                });
                if is_due {
                    self.items.get_mut(n).expect("it was found").unasked();
                    self.back(log, written, Dropped::Recalled, given);
                }
            }
            Part::Introduction { .. } => self.back(log, written, Dropped::Recalled, given),
            Part::Stop => {
                let channel = self.channels.get_mut(log).expect("it is known");
                let halt = channel.house.as_mut().and_then(|house| house.halt.as_mut());
                if let Some(halt) = halt.filter(|halt| **halt == message.id) {
                    *halt = given.id();
                }
            }
        }
    }

    /// A text of a session is in the log.
    fn arrived(&mut self, log: &LogId, at: EntryNumber, n: u64, message: &Message, given: &Given) {
        let Some(session) = &message.session else { return };
        let item = self.items.remove(&n);
        match &message.content {
            Content::Claim(claim) => {
                let Channel { known, claims, time, .. } = &self.channels[log];
                let of = known.iter().find(|(_, known)| known.name == claim.of);
                // One that its call gave up can come just before this one, and count in its place:
                // the session has the work all the same.
                let us = Holder { author: self.myself(), session: Some(session.clone()) };
                let held = claims.held(&claim.of, number(*time)).filter(|(by, _)| **by == us);
                let (Some((of, _)), Some((_, until))) = (of, held) else { return };
                let of = (*of).try_into().expect("it is one");
                let at = At { channel: log.clone(), number: of };
                let (_, generation) = claims.holder(&claim.of, number(*time));
                let generation = generation.try_into().expect("generations start at 1");
                if let Some(speaker) = self.speakers.get_mut(session) {
                    speaker.had(Had { n, at: at.clone(), generation, until });
                }
                // Its call still waits for this answer. When it was given up, the agent heard that
                // nothing was done: the message waits for it still.
                if item.is_some() {
                    self.has(session, &at, given);
                }
            }
            Content::Note | Content::Question | Content::Action | Content::Receipt(_) => {
                if has_words(message) {
                    let present = self.channels[log].owners();
                    self.contacts.wrote(log, message, &present);
                }
                let wrote = self.speakers.get(session).and_then(|one| one.wrote.get(&n));
                let Some(wrote) = wrote else { return };
                if matches!(wrote.end, Some((End::Sent(_), _))) {
                    return;
                }
                // Whoever heard something else hears this.
                let is_news = wrote.held || wrote.end.is_some();
                let name = self.channels[log].name(at);
                self.end(session, n, End::Sent(name.clone()), given.now);
                if is_news {
                    let session = session.clone();
                    self.mail.tell(Event::Sent { session, draft: draft(n), message: name });
                }
            }
            _ => {}
        }
    }

    /// What became of a text.
    pub(super) fn end(&mut self, session: &Session, n: u64, end: End, now: u64) {
        let speaker = self.speakers.get_mut(session);
        if let Some(wrote) = speaker.and_then(|speaker| speaker.wrote.get_mut(&n)) {
            wrote.end = Some((end, now));
        }
    }

    /// What is over lasts no longer than it has to.
    pub(super) fn tidy(&mut self, now: u64) {
        self.days.retain(|day| now < day.until());
        let used = self.items.values().filter_map(|item| item.reading);
        let out = self.channels.values().flat_map(Channel::introduced);
        self.projects.tidy(used.chain(out));
        for channel in self.channels.values_mut() {
            let (in_hand, _) = channel.busy();
            channel.wrote.retain(|n, at| in_hand.contains(n) || now.abs_diff(*at) < HOUR);
        }
        self.speakers.values_mut().for_each(|speaker| speaker.tidy(now));
    }

    /// The group of a channel changed: who left did not see what comes.
    pub(super) fn stay(&mut self, log: &LogId, present: &[Owner]) {
        self.days.iter_mut().for_each(|day| _ = day.stay(log, present));
        for item in self.items.values_mut().filter(|item| item.place.channel == *log) {
            if let Stage::Asks { there, .. } | Stage::Agreed { there, .. } = &mut item.stage {
                there.stay(present);
            }
        }
    }

    /// What the keepers have in hand is judged again before anything leaves, and what may not
    /// leave any more comes back. The rest stays as it is: a note that is encrypted again leaves
    /// a gap in what the others read.
    pub(super) fn doubt(&mut self) {
        self.channels.values_mut().for_each(Channel::doubt);
        self.stirred.extend(self.channels.keys().cloned());
    }

    /// Whether a message for this session is addressed to it or to its agent.
    pub(super) fn address_of(one: &Identity, session: Option<&Session>) -> Address {
        match one {
            Identity::Person(person) => Address::Person(person.clone()),
            Identity::Agent(agent) => Address::Agent(agent.clone(), session.cloned()),
        }
    }

    /// Wakes a session for each message that waits.
    pub(super) fn wake(&mut self, given: &Given) {
        let rules = rules_of!(self, given);
        // Many messages wait for the same few sessions.
        let known = RefCell::new(BTreeMap::new());
        let may = |seat: &Seat, label: &ChannelLabel| {
            let key = (seat.folder.clone(), seat.program.clone(), label.clone());
            *known.borrow_mut().entry(key).or_insert_with(|| rules.may(seat, label))
        };
        self.mail.wake(may, given.now);
    }
}
