//! What leaves: each text from the call that wrote it to its place in the log.
//! `docs/core.md`, "Before a message leaves", says the order.

use super::{
    Book, End, Said, Speaker, TEXTS,
    channel::{Channel, Part, Stands, Written},
    draft,
    home::Door,
    number,
    rules::{Given, rules_of},
};
use crate::{
    mail::Seat,
    room::{Order, Room},
};
use agora_contract::{
    claims::Effect,
    config::{Limits, Sending},
    directory::Owner,
    harness::{Event, Reasons},
    ids::{ChannelLabel, EntryNumber, LogId, MessageId, Number, RequestId, Session},
    message::{
        Address, Approval, CLAIM, Claim, Content, Draft, Identity, Introduction, Language, Message,
        Reference,
    },
};
use agora_core::outgoing::{Approved, Contacts, Day, Here, Refused, Sources, There, Verdict};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
    sync::LazyLock,
};

const HOUR: u64 = 3600;
/// How many days agreed to by the owner are remembered.
pub const DAYS: usize = 100;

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
    Said { session: Session, bytes: String },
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
}

/// What is found of a text, whether the keeper has it or not.
enum Found {
    /// The home, or what its project read, is not read yet.
    Unknown,
    /// It does not leave, and nobody is asked.
    Held,
    /// Someone else has the work.
    Taken,
    /// The message to send. The approval of its owner may come with a day.
    Judged(Box<(Message, Verdict, Option<Day>)>),
}

static NOTHING_READ: LazyLock<Sources> = LazyLock::new(Sources::default);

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
        reading.map_or(&NOTHING_READ, |reading| &self.readings[&reading].sources)
    }

    /// What this text can draw on is up to date, as far as it can be.
    fn is_read(&self, reading: Option<u64>) -> bool {
        let is_away = |log: &LogId| {
            self.channels.get(log).is_some_and(|channel| channel.stands == Stands::Away)
        };
        let read = reading.map(|reading| &self.readings[&reading].read);
        !read.into_iter().flatten().any(is_away)
    }

    /// The same, and the home too.
    pub(super) fn is_current(&self, reading: Option<u64>) -> bool {
        self.home().is_some_and(|(_, home, _)| home.stands == Stands::Follows)
            && self.is_read(reading)
    }

    /// Whether anything that draws on this may leave now. Nothing when nobody knows yet. Nobody
    /// will read soon a home that is paused or over.
    fn is_ready(&self, reading: Option<u64>) -> Option<bool> {
        let Some((_, home, house)) = self.home() else { return Some(false) };
        match home.stands {
            Stands::Away => None,
            Stands::Follows if !house.is_stopped() => self.is_read(reading).then_some(true),
            _ => Some(false),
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
        let Some((_, _, house)) = self.home().filter(|(_, _, house)| !house.is_stopped()) else {
            return Verdict::Refused(Refused::Stopped);
        };
        let channel = &self.channels[&place.channel];
        let own = n.and_then(|n| channel.wrote.get(&n).map(|at| (*at, n)));
        let others = channel.wrote.iter().filter(|(one, at)| {
            if is_placed { own.is_some_and(|own| (**at, **one) < own) } else { Some(**one) != n }
        });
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
            wrote: &others.map(|(_, at)| number(*at)).collect::<Vec<_>>(),
            now: number(given.now),
        };
        match agreed {
            Some((approved, there)) => here.release(approved, there),
            None => here.judge(message),
        }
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

    /// The owner has to see this text: the draft leaves for the home.
    pub(super) fn hold(&mut self, n: u64, verdict: Verdict, message: &Message, given: &Given) {
        let Verdict::Hold { body, there } = verdict else { unreachable!("only what is held") };
        let door = self.door().expect("nothing is held without a home");
        let why = body.why.clone();
        let draft = Message { id: given.id(), content: Content::Draft(body), ..message.clone() };
        let bytes = self.written(&draft);
        self.stirred.insert(door.log.clone());
        let item = self.items.get_mut(&n).expect("it is kept");
        item.stage = Stage::Asks { door, id: draft.id, bytes, there, why, number: None };
        let What::Said { session, .. } = &item.what else { unreachable!("no other is held") };
        if let Some(wrote) = self.speakers.get_mut(session).and_then(|one| one.wrote.get_mut(&n)) {
            wrote.waited = true;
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
        self.see(room, None);
        let channel = self.channel(log)?;
        let was = std::mem::replace(&mut channel.stands, Stands::Follows);
        if was != Stands::Follows {
            channel.why.clear();
            self.stirred.extend(self.channels.keys().filter(|one| *one != log).cloned());
        }
        self.reconcile(log, waiting)?;
        self.decide(given.now);

        if let Some(order) = self.looks_at(log, waiting, given) {
            return Ok(order);
        }
        loop {
            match self.first(log, given) {
                Leaves::Write(part, bytes) => {
                    let judged = Some(given.now);
                    let written = Written { part, bytes: bytes.clone(), judged };
                    self.channel(log)?.writing = Some(written);
                    return Ok(Order::Write(bytes.into_bytes()));
                }
                Leaves::Moved => {}
                Leaves::Stays => return Ok(Order::Nothing),
            }
        }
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
            match self.may_leave(log, written, given) {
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
    fn may_leave(&self, log: &LogId, written: &Written, given: &Given) -> Option<bool> {
        let n = match &written.part {
            Part::Stop => return Some(true),
            Part::Message(n) | Part::Draft(n) | Part::Introduction { n, .. } => *n,
        };
        // It was given up, or the log has the same text already.
        let Some(item) = self.items.get(&n) else { return Some(false) };
        let message = self.read_back(&written.bytes);
        match (&written.part, &message.content) {
            (_, Content::Draft(asks)) => {
                let is_its = matches!(&item.stage, Stage::Asks { id, .. } if *id == message.id);
                let now = self.question(n, item, given)?;
                Some(is_its && now.is_some_and(|(body, _)| body == *asks))
            }
            (Part::Introduction { reading, .. }, Content::Introduction(who)) => {
                if !self.is_ready(*reading)? || !self.lets_write(log) {
                    return Some(false);
                }
                let limits = self.rules(given).limits(log, &item.place.folder);
                let Ok(limits) = limits else { return Some(false) };
                let noted = self.noted(item);
                let look = self.look(n, item, true, &limits, &noted, given);
                let look = Look { sources: self.sources(*reading), ..look };
                let is_shown = self.shown(who, given) == *who;
                Some(is_shown && self.judge(&look, &message, None) == Verdict::Go)
            }
            _ => match self.weighs(n, item, Some(&message), true, given) {
                Found::Unknown => None,
                Found::Held | Found::Taken => Some(false),
                Found::Judged(judged) => {
                    let (now, verdict, _) = *judged;
                    let is_same = now.id == message.id && verdict == Verdict::Go;
                    Some(is_same && self.is_introduced(log, &message))
                }
            },
        }
    }

    fn lets_write(&self, log: &LogId) -> bool {
        let me = Owner::Agent(self.me.agent.clone(), self.me.owner.clone());
        self.channels[log].policy.lets_write(&me)
    }

    /// Whether everyone there was told which session speaks. One that is forgotten says no more.
    fn is_introduced(&self, log: &LogId, message: &Message) -> bool {
        let speaker = message.session.as_ref().and_then(|session| self.speakers.get(session));
        speaker.is_none_or(|speaker| {
            speaker.said.get(log).is_some_and(|said| said.at >= self.channels[log].newcomer)
        })
    }

    /// What the owner has to be asked about this text now, if anything. Nothing at all when
    /// nobody knows yet.
    fn question(&self, n: u64, item: &Item, given: &Given) -> Option<Option<(Draft, There)>> {
        let ready = Item { stage: Stage::Ready, ..item.clone() };
        match self.weighs(n, &ready, None, true, given) {
            Found::Unknown => None,
            Found::Judged(judged) => match judged.1 {
                Verdict::Hold { body, there } => Some(Some((body, there))),
                _ => Some(None),
            },
            Found::Held | Found::Taken => Some(None),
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

    /// The contacts, once this text has left.
    fn noted(&self, item: &Item) -> Contacts {
        let mut noted = self.contacts.clone();
        // A receipt that the client writes alone is no contact.
        if let What::Said { bytes, .. } | What::Done { bytes, words: true, .. } = &item.what {
            let (log, message) = (&item.place.channel, self.read_back(bytes));
            noted.wrote(log, &message, &self.channels[log].owners());
        }
        noted
    }

    /// The message of this text, and whether it may leave now. `queued` is the one that the
    /// keeper has.
    fn weighs(
        &self,
        n: u64,
        item: &Item,
        queued: Option<&Message>,
        is_placed: bool,
        given: &Given,
    ) -> Found {
        match self.is_ready(item.reading) {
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
        let look = self.look(n, item, is_placed, &limits, &self.contacts, given);
        let (message, verdict, day) = match (&item.what, &item.stage) {
            (_, Stage::Asks { .. }) => return Found::Held,
            (What::Read { bytes } | What::Done { bytes, words: false, .. }, _) => {
                let refused = self.is_silent(log, &limits, given);
                (self.read_back(bytes), refused.map_or(Verdict::Go, Verdict::Refused), None)
            }
            (What::Claim { session, of, seconds }, _) => {
                // The log says who has the work, once the claim is there.
                let taking = || self.taking(item, session, of, *seconds, given);
                let Some(message) = queued.cloned().or_else(taking) else { return Found::Taken };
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
    fn reconcile(&mut self, log: &LogId, waiting: &[RequestId]) -> io::Result<()> {
        let channel = self.channel(log)?;
        let is_new = |one: &&RequestId| !channel.out.contains_key(*one) && !channel.is_gone(one);
        let new = waiting.iter().find(is_new).cloned();
        if let Some(written) = channel.writing.take() {
            match new {
                Some(request) => _ = channel.out.insert(request, written),
                // It was never queued.
                None => self.back(log, &written.part),
            }
        }
        let channel = self.channel(log)?;
        let has: BTreeSet<_> = waiting.iter().collect();
        let lost: Vec<_> = channel.out.keys().filter(|one| !has.contains(one)).cloned().collect();
        lost.iter().try_for_each(|request| self.dropped(log, request))
    }

    /// The first thing to write in this channel, if any.
    fn first(&mut self, log: &LogId, given: &Given) -> Leaves {
        let channel = &self.channels[log];
        if let Some(id) = channel.house.as_ref().and_then(|house| house.halt.as_ref())
            && !channel.is_stopping()
        {
            return Leaves::Write(Part::Stop, self.written(&Self::stop(id)));
        }
        if !self.lets_write(log) {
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
                return Leaves::Moved;
            }
            // The client writes it on its own.
            return Leaves::Write(Part::Draft(n), bytes.clone());
        }
        let (message, verdict, day) = match self.weighs(n, &item, None, false, given) {
            Found::Unknown | Found::Held => return Leaves::Stays,
            Found::Taken => {
                // The call that waits looks at who has it.
                self.forget(n);
                return Leaves::Moved;
            }
            Found::Judged(judged) => *judged,
        };
        if !matches!(verdict, Verdict::Hold { .. }) {
            self.applies(n, day);
        }
        match verdict {
            Verdict::Go => {}
            Verdict::Refused(_) => return Leaves::Stays,
            verdict => {
                self.hold(n, verdict, &message, given);
                return Leaves::Moved;
            }
        }
        // Who the session is makes no contact that the message does not make.
        let noted = self.noted(&item);
        if let Some(leaves) = self.introduces(&message, n, &item, &noted, given) {
            return leaves;
        }
        self.contacts = noted;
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

    /// This text will not leave, and has not.
    pub(super) fn forget(&mut self, n: u64) {
        let Some(item) = self.items.remove(&n) else { return };
        if let Some(channel) = self.channels.get_mut(&item.place.channel) {
            channel.wrote.remove(&n);
        }
    }

    /// The claim to write now. Nothing when someone else holds the work.
    fn taking(
        &self,
        item: &Item,
        session: &Session,
        of: &Reference,
        seconds: u32,
        given: &Given,
    ) -> Option<Message> {
        let claims = &self.channels[&item.place.channel].claims;
        let (holder, generation) = claims.holder(of, number(given.now));
        let is_ours = |holder: &agora_contract::claims::Holder| {
            holder.author == self.myself() && holder.session.as_ref() == Some(session)
        };
        if !holder.is_none_or(is_ours) {
            return None;
        }
        let generation = generation.checked_add(1)?;
        Some(Message {
            id: item.id.clone(),
            text: CLAIM.into(),
            session: Some(session.clone()),
            to: vec![],
            reply_to: None,
            hops: 0,
            content: Content::Claim(Claim { of: of.clone(), generation, seconds }),
        })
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
        // The agent may have said its role after all that its project read.
        let reading = self.reading(session);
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
        if !self.is_read(reading) {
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
        Some(Leaves::Write(Part::Introduction { session, n, reading, before }, bytes))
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
    pub fn dropped(&mut self, log: &LogId, request: &RequestId) -> io::Result<()> {
        let channel = self.channel(log)?;
        if channel.is_gone(request) {
            return Ok(());
        }
        // One that nobody knows is the last one that was given, whose answer was lost.
        let written = channel.out.remove(request).or_else(|| channel.writing.take());
        if let Some(written) = written {
            self.back(log, &written.part);
            self.channel(log)?.lose(request.clone(), written);
        }
        Ok(())
    }

    /// A note did not leave. Its text is looked at again, as every one that nobody holds.
    fn back(&mut self, log: &LogId, part: &Part) {
        match part {
            Part::Introduction { session, before, .. } => {
                let Some(speaker) = self.speakers.get_mut(session) else { return };
                match before {
                    Some(before) => _ = speaker.said.insert(log.clone(), before.clone()),
                    None => _ = speaker.said.remove(log),
                }
            }
            Part::Message(_) | Part::Draft(_) | Part::Stop => {}
        }
    }

    /// The keeper of this channel will answer about nothing any more.
    pub(super) fn abandon(&mut self, log: &LogId) {
        let Some(channel) = self.channels.get_mut(log) else { return };
        let mut parts: Vec<_> =
            channel.writing.take().map(|written| written.part).into_iter().collect();
        for (request, written) in std::mem::take(&mut channel.out) {
            parts.push(written.part.clone());
            channel.lose(request, written);
        }
        parts.iter().for_each(|part| self.back(log, part));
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
                if let Some(Item { stage: Stage::Asks { id, number, .. }, .. }) =
                    self.items.get_mut(&n)
                    && *id == message.id
                {
                    *number = Some(at.get());
                }
            }
            Part::Message(n) => {
                // The keeper may have the same text a second time.
                channel.doubt();
                self.arrived(log, at, n, &message, effect, given);
            }
        }
        self.comes(log, at, &message, given);
    }

    /// A text of a session is in the log.
    fn arrived(
        &mut self,
        log: &LogId,
        at: EntryNumber,
        n: u64,
        message: &Message,
        effect: Effect,
        given: &Given,
    ) {
        let Some(session) = &message.session else { return };
        let item = self.items.remove(&n);
        match &message.content {
            Content::Claim(claim) => {
                let known = &self.channels[log].known;
                let of = known.iter().find(|(_, known)| known.name == claim.of);
                if let (Effect::Claimed, Some((of, _))) = (effect, of) {
                    let had = (log.clone(), *of, claim.generation);
                    if let Some(speaker) = self.speakers.get_mut(session) {
                        speaker.had(had);
                    }
                }
            }
            Content::Note | Content::Question | Content::Action | Content::Receipt(_) => {
                let Some(item) = item else { return };
                let name = self.channels[log].name(at);
                let is_released = message.id != item.id;
                self.end(session, n, End::Sent(name.clone()), given.now);
                if is_released {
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
        let used: BTreeSet<_> = used.chain(out).chain(self.projects.values().copied()).collect();
        self.readings.retain(|one, _| used.contains(one));
        for channel in self.channels.values_mut() {
            channel.wrote.retain(|_, at| now.saturating_sub(*at) < HOUR);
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
