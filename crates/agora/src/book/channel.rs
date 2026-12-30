//! One channel, as far as its keeper has read it.

use super::{Me, home::House};
use crate::room::{Room, Standing};
use agora_contract::{
    claims::{Claims, Effect},
    directory::Owner,
    harness::{Asked, MEMBERS},
    ids::{ChannelLabel, DeviceId, EntryNumber, MessageName, Number, RequestId, Session},
    message::{Address, Content, Identity, Message, Reference},
    policy::{Class, Policy},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// How many messages of one channel are known by their number: those that can be answered and
/// claimed, and whose holder is known.
pub const KNOWN: usize = 2000;
/// How many groups of one channel are remembered, to say who had access to a message.
pub const GROUPS: usize = 32;
/// How many notes that were let go are still recognised in the log of one channel.
pub const GONE: usize = 64;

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
    /// What it asks for, when it can be taken.
    pub kind: Option<Asked>,
    pub to: Vec<Address>,
    /// The number of the message that it answers.
    pub answers: Option<EntryNumber>,
    pub hops: u8,
    /// This machine wrote it.
    pub ours: bool,
}

impl Known {
    pub fn author(&self) -> &Identity {
        &self.name.author
    }
    /// The first session of this agent that it names, but for the one that wrote it.
    pub fn names(&self, me: &Me) -> Option<&Session> {
        let is_its = |one: &Session| {
            self.session.as_ref() == Some(one)
                && matches!(self.author(), Identity::Agent(agent) if *agent == me.agent)
        };
        self.to.iter().find_map(|to| match to {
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
    /// Who a session is, and what the channel knew of it before.
    Introduction(Session, Option<super::Said>),
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Written {
    pub part: Part,
    pub bytes: String,
    /// It has to come back, unless the log has it already.
    pub recall: bool,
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
            Standing::Follows => Self::Follows,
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
    pub why: String,
    /// When it is the home of this agent, or was opened to be one.
    pub house: Option<House>,
    /// The last note that the keeper was given, and has not answered about.
    pub writing: Option<Written>,
    /// What waits with the keeper.
    pub out: BTreeMap<RequestId, Written>,
    /// What it let go of, the oldest first. The log can show it all the same.
    pub gone: VecDeque<(RequestId, Written)>,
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
            members: room.members.to_vec(),
            groups: BTreeMap::new(),
            newcomer: at.get(),
            spoke: vec![],
            known: BTreeMap::new(),
            claims: Claims::default(),
            stands: Stands::Away,
            why: String::new(),
            house: None,
            writing: None,
            out: BTreeMap::new(),
            gone: VecDeque::new(),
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
        self.known.values_mut().for_each(|known| known.kind = None);
        self.spoke = old.spoke;
        self.wrote = old.wrote;
        let mut groups = old.groups;
        groups.append(&mut self.groups);
        self.groups = groups;
        self.fold();
    }

    pub fn owners(&self) -> Vec<Owner> {
        let mut owners: Vec<Owner> = vec![];
        for (_, owner) in &self.members {
            if !owners.contains(owner) {
                owners.push(owner.clone());
            }
        }
        owners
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
            let had = |owner: &Owner| old.people.iter().any(|one| one.person() == owner.person());
            next.people.retain(had);
        }
    }

    /// Who could read this entry, and what the channel was for then.
    pub fn group(&self, number: EntryNumber) -> &Group {
        let before = self.groups.range(..=number.get()).next_back();
        before.or_else(|| self.groups.first_key_value()).expect("there is always one").1
    }

    /// A message counts, at this number of the log.
    pub fn hear(
        &mut self,
        (number, time): (EntryNumber, Number),
        author: &Identity,
        message: &Message,
        ours: bool,
    ) -> Effect {
        let effect = self.claims.read(author, time, message);
        if effect == Effect::Duplicate {
            return effect;
        }
        self.spoke.retain(|one| one != author);
        self.spoke.insert(0, author.clone());
        self.spoke.truncate(MEMBERS);
        let answered = message.reply_to.as_ref();
        let answers = answered.and_then(|to| self.known.iter().find(|(_, k)| k.name == *to));
        let known = Known {
            name: Reference { author: author.clone(), id: message.id.clone() },
            label: self.label.clone(),
            session: message.session.clone(),
            kind: match message.content {
                Content::Note => Some(Asked::Note),
                Content::Question => Some(Asked::Question),
                Content::Action => Some(Asked::Action),
                Content::Unknown(_) => Some(Asked::Other),
                _ => None,
            },
            to: message.to.clone(),
            answers: answers.map(|(number, _)| (*number).try_into().expect("it is one")),
            hops: message.hops,
            ours,
        };
        self.known.insert(number.get(), known);
        while self.known.len() > KNOWN {
            let (_, old) = self.known.pop_first().expect("there are some");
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
                Part::Introduction(..) | Part::Stop => {}
            }
        }
        (messages, drafts)
    }

    pub fn is_over(&self) -> bool {
        self.stands == Stands::Over
    }

    /// What has to come back from the keeper. A stop never does.
    pub fn recall(&mut self, which: impl Fn(&Part) -> bool) {
        for written in self.out.values_mut().chain(&mut self.writing) {
            written.recall |= written.part != Part::Stop && which(&written.part);
        }
    }

    pub fn is_stopping(&self) -> bool {
        self.out.values().chain(&self.writing).any(|written| written.part == Part::Stop)
    }

    /// The keeper let go of this note.
    pub fn lose(&mut self, request: RequestId, written: Written) {
        self.gone.push_back((request, written));
        if self.gone.len() > GONE {
            self.gone.pop_front();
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
        self.writing.take()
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
