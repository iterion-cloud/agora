//! One channel, as far as its keeper has read it.

use super::{Book, Me, home::House};
use crate::room::{Room, Standing, Words};
use agora_contract::{
    claims::{Claims, Effect},
    directory::Owner,
    harness::{Asked, MEMBERS, Unsent},
    ids::{ChannelLabel, DeviceId, EntryNumber, MessageName, Number, RequestId, Session},
    message::{Address, Content, DONE, Identity, Message, Receipt, Reference, State},
    policy::{Class, Policy},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
};

/// How many messages of one channel are known by their number: those that can be answered and
/// claimed, and whose holder is known. The receipts and the claims are the first to go.
pub const KNOWN: usize = 2000;
/// How many groups of one channel are remembered, to say who had access to a message.
pub const GROUPS: usize = 32;
/// How many notes that were let go are still recognised in the log of one channel.
pub const GONE: usize = 64;
/// How many texts that will never leave are shown to the owner, for one channel.
pub const LOST: usize = 16;

/// Who a device speaks for.
pub(super) fn identity(owner: &Owner) -> Identity {
    match owner {
        Owner::Person(person) => Identity::Person(person.clone()),
        Owner::Agent(agent, _) => Identity::Agent(agent.clone()),
    }
}

fn strict(class: Class) -> u8 {
    match class {
        Class::Public => 0,
        Class::Internal => 1,
        Class::Restricted => 2,
    }
}
pub(super) fn stricter(a: Class, b: Class) -> Class {
    if strict(a) >= strict(b) { a } else { b }
}

/// Who could read, from one entry to the next change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Group {
    pub class: Class,
    pub people: Vec<Owner>,
}

/// A message of the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Known {
    pub name: Reference,
    /// What the channel was called then: the agent has the name of the message.
    pub label: ChannelLabel,
    pub session: Option<Session>,
    /// What it is for an agent. Nothing when it never reaches one.
    pub kind: Option<Asked>,
    /// Those that it is for. What came of a piece of work is for the session that asked for it.
    pub to: Vec<Address>,
    /// The number of the message that it answers.
    pub answers: Option<EntryNumber>,
    pub hops: u8,
    /// This machine wrote it.
    pub ours: bool,
}

/// The message whose work this one ends, when it says what came of it. An agent can choose the word
/// of the client, and its answer has hops.
fn came_of(message: &Message) -> Option<&Reference> {
    let Content::Receipt(Receipt { of, state: State::Done, .. }) = &message.content else {
        return None;
    };
    (message.text != DONE || message.hops > 0).then_some(of)
}

impl Known {
    pub fn author(&self) -> &Identity {
        &self.name.author
    }
    /// Where an answer to it goes.
    pub fn sender(&self) -> Address {
        Book::address_of(self.author(), self.session.as_ref())
    }
    /// The sessions of this agent that it names, but for the one that wrote it.
    pub fn names<'a>(&'a self, me: &'a Me) -> impl Iterator<Item = &'a Session> {
        let is_its = move |one: &Session| {
            self.session.as_ref() == Some(one)
                && matches!(self.author(), Identity::Agent(agent) if *agent == me.agent)
        };
        self.to.iter().filter_map(move |to| match to {
            Address::Agent(agent, Some(one)) if *agent == me.agent && !is_its(one) => Some(one),
            _ => None,
        })
    }
}

/// What a note that the keeper was given holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Part {
    /// What a session wrote, or a receipt, by its number in the book.
    Message(u64),
    /// The question to the owner about it.
    Draft(u64),
    /// Who a session is, before the message `n`.
    Introduction {
        session: Session,
        n: u64,
        /// Where the session works: this note can outlive the message.
        folder: PathBuf,
        /// Its words may be more recent than those of the message.
        reading: Option<u64>,
        /// What the channel knew of the session until then.
        before: Option<Box<super::Said>>,
    },
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Written {
    pub part: Part,
    pub bytes: String,
    /// When it was last found that it may leave. Nothing when something was decided since.
    pub judged: Option<u64>,
    /// Its place among what the keeper has: they leave in this order.
    pub place: u64,
    /// What introduced its session came back: it cannot leave as it is.
    pub is_orphan: bool,
}

/// Something that will never leave.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lost {
    /// The text, by its session and its number. Nothing for the stop that was typed here.
    pub text: Option<(Session, u64)>,
    pub why: Unsent,
    /// In seconds since 1970.
    pub at: u64,
}

/// [`Standing`], as the store keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stands {
    Follows,
    Away,
    Paused,
    Over,
}

impl From<&Standing> for Stands {
    fn from(standing: &Standing) -> Self {
        match standing {
            Standing::Follows | Standing::Warns(_) => Self::Follows,
            Standing::Away => Self::Away,
            Standing::Paused(_) => Self::Paused,
            Standing::Over(_) => Self::Over,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Channel {
    pub label: ChannelLabel,
    pub policy: Policy,
    /// The device that let this one in.
    pub by: DeviceId,
    /// The change that did it.
    pub start: u64,
    /// The last entry that was read.
    pub last: u64,
    /// The time of the last message that was read, as the relay gives it.
    pub time: u64,
    pub members: Vec<(DeviceId, Owner)>,
    /// By the number of the entry that made each group.
    groups: BTreeMap<u64, Group>,
    /// The last change that let a device in.
    pub newcomer: u64,
    /// Who wrote, the last one first.
    pub spoke: Vec<Identity>,
    pub known: BTreeMap<u64, Known>,
    pub claims: Claims,
    pub stands: Stands,
    /// What the owner has to know: why it is paused or over, or a warning while it goes on.
    pub why: Option<Words>,
    /// The keeper was last told to wait.
    pub waits: bool,
    /// When it is the home of this agent, or was opened to be one.
    pub house: Option<House>,
    /// The last note that the keeper was given, and has not answered about.
    pub writing: Option<Written>,
    /// What waits with the keeper.
    pub out: BTreeMap<RequestId, Written>,
    /// What it let go of, the oldest first. The log can show it all the same.
    pub gone: VecDeque<(RequestId, Written)>,
    /// There were more: a note that nobody knows can be one of them.
    pub forgot: bool,
    pub lost: VecDeque<Lost>,
    /// When the agent wrote here in the last hour, each message once.
    pub wrote: BTreeMap<u64, u64>,
}

impl Channel {
    pub fn new(room: Room<'_>, label: ChannelLabel, by: &DeviceId, at: Number) -> Self {
        let mut channel = Self {
            label,
            policy: room.policy.clone(),
            by: by.clone(),
            start: at.get(),
            last: at.get(),
            time: 0,
            members: room.members.to_vec(),
            groups: BTreeMap::new(),
            newcomer: at.get(),
            spoke: vec![],
            known: BTreeMap::new(),
            claims: Claims::default(),
            stands: Stands::Away,
            why: None,
            waits: false,
            house: None,
            writing: None,
            out: BTreeMap::new(),
            gone: VecDeque::new(),
            forgot: false,
            lost: VecDeque::new(),
            wrote: BTreeMap::new(),
        };
        channel.regroup();
        channel
    }

    /// The same channel, after this device was out: what it could not read may have changed who
    /// holds what.
    pub fn again(&mut self, new: Self) {
        let old = std::mem::replace(self, new);
        self.known = old.known;
        self.claims = old.claims;
        self.claims.close();
        self.time = old.time;
        self.spoke = old.spoke;
        self.wrote = old.wrote;
        self.lost = old.lost;
        let mut groups = old.groups;
        groups.append(&mut self.groups);
        self.groups = groups;
        self.fold();
    }

    pub fn owners(&self) -> Vec<Owner> {
        let mut seen = BTreeSet::new();
        let owners = self.members.iter().map(|(_, owner)| owner);
        owners.filter(|owner| seen.insert(identity(owner))).cloned().collect()
    }

    /// The group, or its policy, has just changed.
    pub fn regroup(&mut self) {
        let group = Group { class: self.policy.class, people: self.owners() };
        self.groups.insert(self.last, group);
        self.fold();
    }

    /// The two oldest groups become one that had less access than each.
    fn fold(&mut self) {
        while self.groups.len() > GROUPS {
            let (_, old) = self.groups.pop_first().expect("there are some");
            let mut next = self.groups.first_entry().expect("there are others");
            let next = next.get_mut();
            next.class = stricter(next.class, old.class);
            let had: BTreeSet<_> = old.people.iter().map(Owner::person).collect();
            next.people.retain(|owner| had.contains(owner.person()));
        }
    }

    /// Who could read this entry, and what the channel was for then.
    pub fn group(&self, number: EntryNumber) -> &Group {
        let before = self.groups.range(..=number.get()).next_back();
        before.or_else(|| self.groups.first_key_value()).expect("there is always one").1
    }

    /// The strictest class that the channel had since this entry.
    pub fn class_since(&self, number: EntryNumber) -> Class {
        let since = self.groups.range(number.get()..).map(|(_, group)| group.class);
        since.fold(self.group(number).class, stricter)
    }

    /// A message counts, at this number of the log.
    pub fn hear(
        &mut self,
        (number, time): (EntryNumber, Number),
        author: &Identity,
        message: &Message,
        ours: bool,
    ) -> Effect {
        self.time = time.get();
        let effect = self.claims.read(number, author, time, message);
        if effect == Effect::Duplicate {
            return effect;
        }
        self.spoke.retain(|one| one != author);
        self.spoke.insert(0, author.clone());
        self.spoke.truncate(MEMBERS);
        let find = |name: &Reference| self.known.iter().find(|(_, known)| known.name == *name);
        let answered = message.reply_to.as_ref().and_then(find);
        // What came of a piece of work is for whoever asked for it.
        let asked = came_of(message).and_then(find).filter(|(_, asked)| {
            matches!(asked.author(), Identity::Agent(_)) && asked.kind.is_some()
        });
        let kind = match message.content {
            Content::Note => Some(Asked::Note),
            Content::Question => Some(Asked::Question),
            Content::Action => Some(Asked::Action),
            Content::Unknown(_) => Some(Asked::Other),
            _ => asked.map(|_| Asked::Note),
        };
        let to = asked.map(|(_, asked)| vec![asked.sender()]);
        let answers = answered.or(asked);
        let known = Known {
            name: Reference { author: author.clone(), id: message.id.clone() },
            label: self.label.clone(),
            session: message.session.clone(),
            kind,
            to: to.unwrap_or_else(|| message.to.clone()),
            answers: answers.map(|(number, _)| (*number).try_into().expect("it is one")),
            hops: message.hops,
            ours,
        };
        // An identifier that is used again names the last message that took it.
        self.known.retain(|_, before| before.name != known.name);
        self.known.insert(number.get(), known);
        while self.known.len() > KNOWN {
            let idle = self.known.iter().find(|(_, one)| one.kind.is_none());
            let first = idle.or_else(|| self.known.first_key_value()).map(|(number, _)| *number);
            let old = self.known.remove(&first.expect("there are some")).expect("it was found");
            self.claims.forget(&old.name);
        }
        effect
    }

    /// The numbers of the book that the keeper has in hand: messages, then drafts.
    pub fn busy(&self) -> (BTreeSet<u64>, BTreeSet<u64>) {
        let (mut messages, mut drafts) = (BTreeSet::new(), BTreeSet::new());
        for written in self.out.values().chain(&self.writing) {
            match written.part {
                Part::Message(n) => _ = messages.insert(n),
                Part::Draft(n) => _ = drafts.insert(n),
                Part::Introduction { .. } | Part::Stop => {}
            }
        }
        (messages, drafts)
    }

    /// The readings that judge the introductions that the keeper has in hand.
    pub fn introduced(&self) -> impl Iterator<Item = u64> {
        let written = self.out.values().chain(&self.writing);
        written.filter_map(|written| match &written.part {
            Part::Introduction { reading, .. } => *reading,
            _ => None,
        })
    }

    pub fn is_over(&self) -> bool {
        self.stands == Stands::Over
    }

    /// What the keeper has in hand is judged again before anything leaves.
    pub fn doubt(&mut self) {
        self.out.values_mut().chain(&mut self.writing).for_each(|written| written.judged = None);
    }

    pub fn is_stopping(&self) -> bool {
        self.out.values().chain(&self.writing).any(|written| written.part == Part::Stop)
    }

    /// The keeper let go of this note.
    pub fn lose(&mut self, request: RequestId, written: Written) {
        self.gone.push_back((request, written));
        if self.gone.len() > GONE {
            self.gone.pop_front();
            self.forgot = true;
        }
    }

    /// The keeper speaks of a note that nobody knows. It is the last one that it was given, whose
    /// answer a crash took away, unless it can be one that was let go too long ago.
    pub fn unanswered(&mut self) -> Option<Written> {
        if self.forgot { None } else { self.writing.take() }
    }

    /// What the keeper has of this text.
    pub fn hand(&self, n: u64) -> Option<&Written> {
        let mut all = self.out.values().chain(&self.writing);
        all.find(|written| written.part == Part::Message(n))
    }

    /// The requests that the keeper has, the first to leave first.
    pub fn waiting(&self) -> Vec<RequestId> {
        let mut all: Vec<_> = self.out.iter().collect();
        all.sort_by_key(|(_, written)| written.place);
        all.into_iter().map(|(request, _)| request.clone()).collect()
    }

    pub fn loses(&mut self, lost: Lost) {
        self.lost.push_back(lost);
        if self.lost.len() > LOST {
            self.lost.pop_front();
        }
    }

    /// The log shows this request.
    pub fn shown(&mut self, request: &RequestId) -> Option<Written> {
        if let Some(written) = self.out.remove(request) {
            return Some(written);
        }
        if let Some(i) = self.gone.iter().position(|(gone, _)| gone == request) {
            return self.gone.remove(i).map(|(_, written)| written);
        }
        self.unanswered()
    }

    /// How the agent calls this message.
    pub fn name(&self, number: EntryNumber) -> MessageName {
        let label = self.known.get(&number.get()).map_or(&self.label, |known| &known.label);
        format!("{label}#{}", number.get()).try_into().expect("a label and a number")
    }

    pub fn is_gone(&self, request: &RequestId) -> bool {
        self.gone.iter().any(|(gone, _)| gone == request)
    }
}
