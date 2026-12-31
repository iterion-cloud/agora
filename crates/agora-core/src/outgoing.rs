//! What may leave: the guard that every message of an agent passes before it is
//! encrypted. See `docs/config.md` and `docs/home.md`.
//!
//! It reads no clock, no store and no directory. The caller gives what is true at
//! the moment of sending, in [`Here`], and keeps what the guard remembers.

use std::collections::{BTreeMap, BTreeSet};

use agora_contract::{
    config::{Ask, Home, Limits, Preset, Rejected, Sending},
    directory::{Device, Owner},
    harness::{self, Held, Reasons, Sent},
    ids::{ChannelLabel, LogId, Number, PersonId},
    message::{self, Address, Approval, Content, Draft, Introduction, Message, Scope},
    policy::Class,
};
use serde::{Deserialize, Serialize};

use crate::secrets;

/// In seconds, like the time of an entry.
const HOUR: u64 = 3600;
const DAY: u64 = 86_400;

/// Most channels that [`Sources`] tells apart. A draft can name them all.
pub const CHANNELS: usize = message::SOURCES;

/// Most people that [`Sources`] remembers for one channel. The others count as
/// people who had no access.
pub const PEOPLE: usize = 4096;

/// Who a group reaches: a person, by one of their devices or of their agents.
fn people(owners: &[Owner]) -> BTreeSet<PersonId> {
    owners.iter().map(Owner::person).cloned().collect()
}

/// What one agent has read, in one project on one machine: for each channel, the
/// people who had access to all that was read of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sources(BTreeMap<LogId, Source>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Source {
    /// Its class was `restricted` once. Otherwise it is `internal`.
    restricted: bool,
    people: BTreeSet<PersonId>,
}

impl Sources {
    /// One message is given to the agent. `had` is the group that it was encrypted
    /// for, and `class` the stricter of the classes that the channel had then and has
    /// now. Tells whether this call changed something to save, in the transaction that marks
    /// the message as read. A `reclassify` just before may have changed something too.
    pub fn read(&mut self, channel: &LogId, class: Class, had: &[Owner]) -> bool {
        let had = people(had);
        if let Some(source) = self.0.get_mut(channel) {
            let before = source.people.len();
            source.people.retain(|person| had.contains(person));
            let fewer = source.people.len() < before;
            return self.reclassify(channel, class) || fewer;
        }
        // The whole organisation can read it, and a channel never leaves this class.
        if class == Class::Public {
            return false;
        }
        let before = self.clone();
        let people = had.into_iter().take(PEOPLE).collect();
        self.0.insert(channel.clone(), Source { restricted: class == Class::Restricted, people });
        self.fold();
        *self != before
    }

    /// All that was read here and there: one agent speaks for both.
    pub fn with(mut self, other: &Self) -> Self {
        for (channel, there) in &other.0 {
            let source = self.0.entry(channel.clone()).or_insert_with(|| there.clone());
            source.restricted |= there.restricted;
            source.people.retain(|person| there.people.contains(person));
        }
        self.fold();
        self
    }

    /// Past [`CHANNELS`], the last ones count with the first one: `restricted`, and read by those
    /// alone who had access to each. The owner is asked more often, and never less.
    fn fold(&mut self) {
        while self.0.len() > CHANNELS {
            let (_, last) = self.0.pop_last().expect("there are some");
            let mut first = self.0.first_entry().expect("there are others");
            let first = first.get_mut();
            first.restricted = true;
            first.people.retain(|person| last.people.contains(person));
        }
    }

    /// The policy of a channel changed. What was read there follows the strictest
    /// class that it had. Tells whether there is something to save.
    pub fn reclassify(&mut self, channel: &LogId, class: Class) -> bool {
        match self.0.get_mut(channel) {
            Some(source) if class == Class::Restricted && !source.restricted => {
                source.restricted = true;
                true
            }
            _ => false,
        }
    }

    /// The channels that make a wider audience of these people. A public channel
    /// keeps nobody out, so there every source counts.
    fn wider(&self, class: Class, present: &BTreeSet<PersonId>) -> BTreeSet<LogId> {
        let wider =
            |s: &Source| class == Class::Public || (s.restricted && !present.is_subset(&s.people));
        self.0.iter().filter(|(_, s)| wider(s)).map(|(channel, _)| channel.clone()).collect()
    }

    fn restricted(&self, among: &BTreeSet<LogId>) -> BTreeSet<LogId> {
        let is = |channel: &&LogId| self.0.get(channel).is_some_and(|s| s.restricted);
        among.iter().filter(is).cloned().collect()
    }
}

/// Where one agent wrote, and to whom, from all its projects.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contacts {
    channels: BTreeSet<LogId>,
    people: BTreeSet<PersonId>,
}

impl Contacts {
    /// This message left for these people. Saved in the transaction that puts it in
    /// the outbox. One without a word of the agent is no contact.
    pub fn wrote(&mut self, channel: &LogId, message: &Message, present: &[Owner]) {
        // An introduction is written to nobody.
        if is_wordless(message) || matches!(message.content, Content::Introduction(_)) {
            return;
        }
        self.channels.insert(channel.clone());
        self.people.extend(addressees(message, present).into_iter().flatten().cloned());
    }

    fn first(&self, channel: &LogId, message: &Message, present: &[Owner]) -> bool {
        // An introduction has no addressee: the channel alone counts.
        let to_nobody = matches!(message.content, Content::Introduction(_));
        let stranger = |person: &Option<&PersonId>| person.is_none_or(|p| !self.people.contains(p));
        !self.channels.contains(channel)
            || (!to_nobody && addressees(message, present).iter().any(stranger))
    }
}

/// Who a message is written to: everyone there when it names nobody. Nothing stands
/// for an agent that is not there, since nobody can say whose it is.
fn addressees<'a>(message: &'a Message, present: &'a [Owner]) -> Vec<Option<&'a PersonId>> {
    if message.to.is_empty() {
        return present.iter().map(|owner| Some(owner.person())).collect();
    }
    let of = |agent| {
        let mut people = present.iter().filter_map(move |owner| match owner {
            Owner::Agent(a, person) if a == agent => Some(person),
            _ => None,
        });
        people.next()
    };
    let one = |to: &'a Address| match to {
        Address::Person(person) => Some(person),
        Address::Agent(agent, _) => of(agent),
    };
    message.to.iter().map(one).collect()
}

/// Whether this message holds no word of the agent, and nothing to show to its owner.
fn is_wordless(message: &Message) -> bool {
    match &message.content {
        Content::Claim(_) => message.text == message::CLAIM,
        // Its text is the line that its fields give, or nobody reads it.
        Content::Introduction(Introduction { role, harness, model, .. }) => {
            role.is_none() && harness.is_none() && model.is_none()
        }
        _ => false,
    }
}

/// What is true when a message is about to leave.
#[derive(Clone, Copy, Debug)]
pub struct Here<'a> {
    pub home: &'a Home,
    /// Those of [`agora_contract::config::Config::limits`] for this channel and this
    /// session.
    pub limits: &'a Limits,
    pub channel: &'a LogId,
    /// Its name in the settings of the owner.
    pub label: &'a ChannelLabel,
    pub class: Class,
    /// The group that the message will be encrypted for.
    pub present: &'a [Owner],
    pub sources: &'a Sources,
    pub contacts: &'a Contacts,
    pub days: &'a [Day],
    /// When the agent wrote to this channel, from all its sessions and projects: each
    /// message once, what still waits in the outbox and the drafts included. What is older
    /// than an hour changes nothing.
    pub wrote: &'a [Number],
    pub now: Number,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It leaves.
    Go,
    /// The owner sees it first. The body goes in the home, in a message that takes
    /// everything else from the one to send, but for an `id` of its own. The client alone
    /// knows the draft that it `replaces`. `there`
    /// stays on this machine, beside the draft.
    Hold { body: Box<Draft>, there: There },
    /// It does not leave, and nobody is asked.
    Refused(Refused),
}

/// What the owner cannot lift by an approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The agent is stopped. What waits goes on with it.
    Stopped,
    /// The channel does not exist here.
    Channel,
    /// `send: never`.
    Never,
    Hops,
    /// Too many messages in an hour. It passes with time.
    PerHour,
    /// The owner should see it first, and a draft cannot carry this kind.
    Kind,
}

impl Refused {
    /// What the agent is told.
    pub fn error(self) -> harness::Error {
        match self {
            Self::Stopped => harness::Error::Stopped,
            Self::Channel => harness::Error::UnknownChannel,
            Self::Never | Self::Hops | Self::PerHour | Self::Kind => harness::Error::NotAllowed,
        }
    }
}

/// What the machine that wrote a draft knew then, and that the draft does not say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct There {
    /// The channel of the draft.
    channel: LogId,
    /// Those who were there then, and never left since.
    people: BTreeSet<PersonId>,
    /// The channels read by then. The text of a draft holds nothing of the others.
    read: BTreeSet<LogId>,
    /// The sources that were `restricted` then. One that became so since is another
    /// question.
    restricted: BTreeSet<LogId>,
    /// The last thing that decided for the agent. See [`Home::last`].
    decided: Number,
}

impl There {
    /// The group of the channel changed. Someone who comes back is a newcomer: the owner
    /// may have answered while they were out. Tells whether there is something to save.
    pub fn stay(&mut self, present: &[Owner]) -> bool {
        let (present, before) = (people(present), self.people.len());
        self.people.retain(|person| present.contains(person));
        self.people.len() < before
    }
}

/// A draft that its owner lets go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approved {
    message: Message,
    body: Draft,
    scope: Scope,
    /// The time of the entry that holds the approval.
    at: Number,
}

impl Approved {
    /// `draft` is the message that carries the draft, byte for byte, and `device`
    /// the author of the approval. The caller gives the first answer in the log that
    /// counts, with the time of its entry, for a draft of this machine that has not left
    /// yet.
    pub fn read(
        home: &Home,
        (approval, at): (&Approval, Number),
        device: Option<&Device>,
        draft: &[u8],
        holds: impl Fn(&[u8], &[u8], &[u8]) -> bool,
    ) -> Result<Self, Rejected> {
        home.approves(approval, draft, device, holds)?;
        let message = Message::read(draft, &approval.of.author).map_err(|_| Rejected::Malformed)?;
        let Content::Draft(body) = message.content.clone() else {
            return Err(Rejected::Malformed);
        };
        if message.id != approval.of.id {
            return Err(Rejected::Malformed);
        }
        let content = match body.kind {
            Sent::Note => Content::Note,
            Sent::Question => Content::Question,
            Sent::Action => Content::Action,
        };
        let message = Message { content, ..message };
        Ok(Self { message, body, scope: approval.scope, at })
    }

    /// The message to send, and nothing else. It keeps the `id` of the draft, so a
    /// machine that stops halfway sends the same one again.
    pub fn message(&self) -> &Message {
        &self.message
    }

    /// What the owner agreed to for a day, if they did. `there` is the one of this draft.
    pub fn day(&self, there: &There) -> Option<Day> {
        let day = self.scope == Scope::Day && !self.body.sources.is_empty();
        (day && there.channel == self.body.channel).then(|| Day {
            channel: self.body.channel.clone(),
            sources: self.body.sources.iter().cloned().collect(),
            there: there.clone(),
            from: self.at,
        })
    }

    /// The owner saw all of this, and nobody came in since.
    fn covers(
        &self,
        there: &There,
        here: &Here,
        present: &BTreeSet<PersonId>,
        why: &[Held],
        sources: &BTreeSet<LogId>,
    ) -> bool {
        present.is_subset(&there.people)
            && here.sources.restricted(sources).is_subset(&there.restricted)
            && why.iter().all(|reason| self.body.why.contains(reason))
            && sources.iter().all(|source| self.body.sources.contains(source))
    }
}

/// For a day, a wider audience is no reason to ask: for these sources or fewer, to
/// this channel, while nobody came in and nothing else was decided.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Day {
    channel: LogId,
    sources: BTreeSet<LogId>,
    there: There,
    from: Number,
}

impl Day {
    /// Past this time, it can be forgotten.
    pub fn until(&self) -> u64 {
        self.from.get() + DAY
    }

    /// The same as [`There::stay`], for a change of the group of `channel`.
    pub fn stay(&mut self, channel: &LogId, present: &[Owner]) -> bool {
        self.channel == *channel && self.there.stay(present)
    }

    fn covers(&self, here: &Here, present: &BTreeSet<PersonId>, sources: &BTreeSet<LogId>) -> bool {
        self.channel == *here.channel
            && (self.from.get()..self.until()).contains(&here.now.get())
            && self.there.decided == here.home.last()
            && present.is_subset(&self.there.people)
            && here.sources.restricted(sources).is_subset(&self.there.restricted)
            && sources.is_subset(&self.sources)
    }
}

impl Here<'_> {
    /// Whether this message may leave now.
    pub fn judge(&self, message: &Message) -> Verdict {
        self.verdict(message, None)
    }

    /// The same for a draft that its owner lets go: the limits, the people there and
    /// the reasons are looked at again. It goes to its own channel only. `there` is the one
    /// that came with this very draft: with the one of a later draft of the same channel,
    /// whoever came in between would pass for someone that the owner knew of.
    pub fn release(&self, approved: &Approved, there: &There) -> Verdict {
        if approved.body.channel != *self.channel || there.channel != *self.channel {
            return Verdict::Refused(Refused::Channel);
        }
        self.verdict(&approved.message, Some((approved, there)))
    }

    fn verdict(&self, message: &Message, approved: Option<(&Approved, &There)>) -> Verdict {
        // A limit that nobody gave is the one of the preset that applies by default.
        let base = Preset::Careful.limits();
        let send = self.limits.send.or(base.send);
        if let Some(refused) = self.refuses(message, send, &base) {
            return Verdict::Refused(refused);
        }
        // The limits apply all the same.
        if is_wordless(message) {
            return Verdict::Go;
        }
        let ask = self.limits.ask.as_ref().or(base.ask.as_ref());
        let asks = |what| ask.is_some_and(|each| each.as_slice().contains(&what));
        let present = people(self.present);

        let mut sources = BTreeSet::new();
        if asks(Ask::WiderAudience) {
            sources = self.sources.wider(self.class, &present);
            if let Some((_, there)) = approved {
                sources.retain(|source| there.read.contains(source));
            }
            // The day that this very draft gave hides nothing of it: the owner would be asked
            // again for a source that a new draft leaves out.
            let own = approved.and_then(|(approved, there)| approved.day(there));
            let is_own = |day: &&Day| {
                own.as_ref().is_some_and(|own| (own.from, &own.sources) == (day.from, &day.sources))
            };
            let mut days = self.days.iter().filter(|day| !is_own(day));
            if days.any(|day| day.covers(self, &present, &sources)) {
                sources.clear();
            }
        }
        let reasons = [
            (Held::WiderAudience, !sources.is_empty()),
            (
                Held::FirstContact,
                asks(Ask::FirstContact) && self.contacts.first(self.channel, message, self.present),
            ),
            (Held::Secret, asks(Ask::Secret) && secrets::find(&message.text).is_some()),
            (Held::Always, send == Some(Sending::Ask)),
        ];
        let why: Vec<_> = reasons.into_iter().filter(|(_, is)| *is).map(|(why, _)| why).collect();
        if approved.is_some_and(|(a, there)| a.covers(there, self, &present, &why, &sources)) {
            return Verdict::Go;
        }
        let Ok(why) = Reasons::try_from(why) else { return Verdict::Go };

        let kind = match message.content {
            Content::Note => Sent::Note,
            Content::Question => Sent::Question,
            Content::Action => Sent::Action,
            _ => return Verdict::Refused(Refused::Kind),
        };
        let restricted = self.sources.restricted(&sources);
        let sources = sources.into_iter().collect();
        // The text is the one of the first draft: it knows nothing more.
        let read = match approved {
            Some((_, there)) => there.read.clone(),
            None => self.sources.0.keys().cloned().collect(),
        };
        Verdict::Hold {
            body: Box::new(Draft {
                channel: self.channel.clone(),
                kind,
                why,
                sources,
                // Only the caller knows these.
                replaces: None,
                answers: None,
            }),
            there: There {
                channel: self.channel.clone(),
                people: present,
                read,
                restricted,
                decided: self.home.last(),
            },
        }
    }

    fn refuses(&self, message: &Message, send: Option<Sending>, base: &Limits) -> Option<Refused> {
        let limits = self.limits;
        let elsewhere =
            limits.channels.as_ref().is_some_and(|each| !each.as_slice().contains(self.label));
        let hops = limits.hops.or(base.hops).map(u16::from);
        let most = limits.per_hour.or(base.per_hour).map(u16::from);
        // A clock can be set back: a time far ahead of it is no better known than an old one.
        let recent =
            self.wrote.iter().filter(|at| self.now.get().abs_diff(at.get()) < HOUR).count();
        [
            (self.home.stopped(), Refused::Stopped),
            (elsewhere, Refused::Channel),
            (send == Some(Sending::Never), Refused::Never),
            (hops.is_some_and(|most| u16::from(message.hops) > most), Refused::Hops),
            (most.is_some_and(|most| recent >= usize::from(most)), Refused::PerHour),
        ]
        .into_iter()
        .find_map(|(is, refused)| is.then_some(refused))
    }
}
