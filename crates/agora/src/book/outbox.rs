//! What leaves: each text from the call that wrote it to its place in the log.
//! `docs/core.md`, "Before a message leaves", says the order.

use super::{
    Book, End, Said, Speaker, TEXTS,
    channel::{Part, Stands, Written},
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
        Address, Approval, CLAIM, Claim, Content, Identity, Introduction, Language, Message,
        Reference,
    },
};
use agora_core::outgoing::{Approved, Contacts, Here, Refused, Sources, There, Verdict};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap, io, path::PathBuf};

const HOUR: u64 = 3600;
/// How many days agreed to by the owner are remembered.
const DAYS: usize = 100;

/// Where a text was written, and where it goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Place {
    pub channel: LogId,
    /// Its limits are those of this folder.
    pub folder: PathBuf,
    /// What was read there is what it can hold.
    pub project: PathBuf,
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
    /// A draft that the home does not show is worth nothing.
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
    pub place: &'a Place,
    pub limits: &'a Limits,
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

    /// The home and what this project read are up to date, as far as they can be.
    pub(super) fn is_current(&self, project: &std::path::Path) -> bool {
        let is_away = |log: &LogId| {
            self.channels.get(log).is_some_and(|channel| channel.stands == Stands::Away)
        };
        let read = self.projects.get(project).map(|project| &project.read);
        self.home().is_some_and(|(_, home, _)| home.stands == Stands::Follows)
            && !read.into_iter().flatten().any(is_away)
    }

    /// Whether a message may leave now for this place.
    pub(super) fn judge(
        &self,
        look: &Look,
        message: &Message,
        agreed: Option<(&Approved, &There)>,
    ) -> Verdict {
        let Look { n, place, limits, contacts, given } = *look;
        let Some((_, _, house)) = self.home().filter(|(_, _, house)| !house.is_stopped()) else {
            return Verdict::Refused(Refused::Stopped);
        };
        let channel = &self.channels[&place.channel];
        let none = Sources::default();
        let others = channel.wrote.iter().filter(|(one, _)| Some(**one) != n);
        let here = Here {
            home: &house.home,
            limits,
            channel: &place.channel,
            label: &self.rules(given).setting(&place.channel),
            class: channel.policy.class,
            present: &channel.owners(),
            sources: self.projects.get(&place.project).map_or(&none, |project| &project.sources),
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

        let channel = self.channel(log)?;
        let stays =
            |request: &&RequestId| channel.out.get(*request).is_some_and(|written| !written.recall);
        if let Some(request) = waiting.iter().find(|request| !stays(request)) {
            return Ok(Order::Recall(request.clone()));
        }
        loop {
            match self.first(log, given) {
                Leaves::Write(part, bytes) => {
                    let written = Written { part, bytes: bytes.clone(), recall: false };
                    self.channel(log)?.writing = Some(written);
                    return Ok(Order::Write(bytes.into_bytes()));
                }
                Leaves::Moved => {}
                Leaves::Stays => return Ok(Order::Nothing),
            }
        }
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
        let lost: Vec<_> =
            channel.out.keys().filter(|one| !waiting.contains(one)).cloned().collect();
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
        if !channel.policy.lets_write(&Owner::Agent(self.me.agent.clone(), self.me.owner.clone())) {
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
        if let Stage::Asks { bytes, .. } = item.stage {
            // The client writes it on its own. A stop holds it back all the same.
            return if self.is_stopped() {
                Leaves::Stays
            } else {
                Leaves::Write(Part::Draft(n), bytes)
            };
        }
        let place = &item.place;
        let Ok(limits) = self.rules(given).limits(&place.channel, &place.folder) else {
            return Leaves::Stays;
        };
        if !self.is_current(&place.project) {
            return Leaves::Stays;
        }
        let contacts = self.contacts.clone();
        let look = Look { n: Some(n), place, limits: &limits, contacts: &contacts, given };
        let (message, verdict) = match (&item.what, &item.stage) {
            (What::Read { bytes } | What::Done { bytes, words: false, .. }, _) => {
                let verdict = self.is_silent(&place.channel, &limits, given);
                (self.read_back(bytes), verdict.map_or(Verdict::Go, Verdict::Refused))
            }
            (What::Claim { session, of, seconds }, _) => {
                let Some(message) = self.taking(&item, session, of, *seconds, given) else {
                    // Someone else holds it. The call that waits looks at who does.
                    self.forget(n);
                    return Leaves::Moved;
                };
                let verdict = self.judge(&look, &message, None);
                (message, verdict)
            }
            (_, Stage::Agreed { bytes, there, approval, at, applied, .. }) => {
                let Some(approved) = self.agreed(bytes, approval, *at) else {
                    return Leaves::Stays;
                };
                let message = approved.message().clone();
                let agreed = Some((&approved, there));
                let verdict = self.judge(&look, &message, agreed);
                if !applied && !matches!(verdict, Verdict::Hold { .. }) {
                    self.days.extend(approved.day(there));
                    let more = self.days.len().saturating_sub(DAYS);
                    self.days.drain(..more);
                    if let Some(Item { stage: Stage::Agreed { applied, .. }, .. }) =
                        self.items.get_mut(&n)
                    {
                        *applied = true;
                    }
                }
                (message, verdict)
            }
            (What::Said { bytes, .. } | What::Done { bytes, .. }, _) => {
                let message = self.read_back(bytes);
                let verdict = self.judge(&look, &message, None);
                (message, verdict)
            }
        };
        match verdict {
            Verdict::Go => {}
            Verdict::Refused(_) => return Leaves::Stays,
            verdict => {
                self.hold(n, verdict, &message, given);
                return Leaves::Moved;
            }
        }
        let mut noted = contacts.clone();
        if item.what.has_words() {
            noted.wrote(&place.channel, &message, &self.channels[&place.channel].owners());
        }
        // Who the session is makes no contact that the message does not make.
        if let Some(leaves) = self.introduces(&message, &Look { contacts: &noted, ..look }) {
            return leaves;
        }
        self.contacts = noted;
        if item.what.counts() {
            let channel = self.channels.get_mut(&place.channel).expect("it is known");
            channel.wrote.insert(n, given.now);
        }
        Leaves::Write(Part::Message(n), self.written(&message))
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
    fn introduces(&mut self, message: &Message, look: &Look) -> Option<Leaves> {
        let Look { place, given, .. } = *look;
        let session = message.session.as_ref()?;
        let Speaker { role, harness, model, said, .. } = self.speakers.get(session)?;
        let before = said.get(&place.channel).cloned();
        let show = self.rules(given).config().show.unwrap_or_default();
        let shown = |is: Option<bool>| is != Some(false);
        let whole = Introduction {
            role: role.clone().filter(|_| shown(show.role)),
            harness: harness.clone().filter(|_| shown(show.harness)),
            model: model.clone().filter(|_| shown(show.model)),
            again: before.is_some(),
        };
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
        let may = |who: &Introduction| self.judge(look, &says(who), None);
        let who = match may(&whole) {
            Verdict::Go => whole,
            Verdict::Refused(Refused::Kind) if may(&bare) == Verdict::Go => bare.clone(),
            // A receipt may leave when the hour is full: it waits for what introduces it.
            _ => return Some(Leaves::Stays),
        };
        let channel = &self.channels[&place.channel];
        let same = |said: &Said| {
            (&said.role, &said.harness, &said.model) == (&who.role, &who.harness, &who.model)
        };
        let is_known = before
            .as_ref()
            .is_some_and(|said| said.at >= channel.newcomer && (same(said) || who == bare));
        if is_known {
            return None;
        }
        let bytes = self.written(&says(&who));
        let said =
            Said { role: who.role, harness: who.harness, model: who.model, at: channel.last };
        let session = session.clone();
        let speaker = self.speakers.get_mut(&session).expect("it was found");
        speaker.said.insert(place.channel.clone(), said);
        Some(Leaves::Write(Part::Introduction(session, before), bytes))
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
            Part::Introduction(session, before) => {
                let Some(speaker) = self.speakers.get_mut(session) else { return };
                match before {
                    Some(before) => _ = speaker.said.insert(log.clone(), before.clone()),
                    None => _ = speaker.said.remove(log),
                }
            }
            Part::Draft(n) => self.items.get_mut(n).into_iter().for_each(Item::unasked),
            Part::Message(_) | Part::Stop => {}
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
            Part::Introduction(..) => {}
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
            Part::Message(n) => self.arrived(log, at, n, &message, effect, given),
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
                if is_released && self.mail.seat(session).is_some() {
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

    /// Every note that waits comes back to be judged, and every draft that the home does not
    /// show is written again.
    pub(super) fn judge_again(&mut self) {
        self.channels.values_mut().for_each(|channel| channel.recall(|_| true));
        // One that the keeper has may be in the log already: it is over once it comes back.
        let held: Vec<_> = self.channels.values().map(|channel| channel.busy().1).collect();
        for (n, item) in &mut self.items {
            if !held.iter().any(|drafts| drafts.contains(n)) {
                item.unasked();
            }
        }
        self.stirred.extend(self.channels.keys().cloned());
    }

    /// What this project read is not what it was: its texts are judged again.
    pub(super) fn again(&mut self, project: &std::path::Path) {
        let items = &self.items;
        let is_its = |part: &Part| match part {
            Part::Message(n) => items.get(n).is_some_and(|item| item.place.project == *project),
            _ => false,
        };
        for (log, channel) in &mut self.channels {
            channel.recall(is_its);
            if channel.out.values().chain(&channel.writing).any(|written| written.recall) {
                self.stirred.insert(log.clone());
            }
        }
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
