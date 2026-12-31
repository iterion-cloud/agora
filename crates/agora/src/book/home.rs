//! The home of the agent: what its owner decides there. `docs/home.md` says the rules.

use super::{
    Book, HISTORY, Me,
    channel::Channel,
    outbox::{Stage, What},
    rules::Given,
};
use crate::room::By;
use agora_contract::{
    config::Home,
    harness::Event,
    ids::{Digest, EntryNumber, LogId, MessageId, Number},
    message::{Approval, Content, Identity, Message, Reference},
};
use agora_core::outgoing::Approved;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The home as this device came in it. One that it comes in again is another one: it missed
/// what was decided meanwhile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Door {
    pub log: LogId,
    pub start: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct House {
    pub home: Home,
    /// What a configuration can cite.
    digests: BTreeMap<u64, Digest>,
    /// The agent was stopped on this machine, and the log has not shown it yet.
    pub halt: Option<MessageId>,
    /// The relay will never take this stop: the owner sees it here.
    pub is_mute: bool,
}

impl House {
    pub fn new(me: &Me, at: Number, digest: Digest) -> Self {
        Self {
            home: Home::new(me.agent.clone(), me.owner.clone(), at),
            digests: [(at.get(), digest)].into(),
            halt: None,
            is_mute: false,
        }
    }

    pub fn read(&mut self, number: EntryNumber, digest: Digest) {
        self.digests.insert(number.get(), digest);
        let from = self.home.last().get().max(number.get().saturating_sub(HISTORY));
        self.digests = self.digests.split_off(&from);
    }

    pub fn is_stopped(&self) -> bool {
        self.halt.is_some() || self.home.stopped()
    }
}

/// What the home says. When it changes, nothing that waits may leave as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Decided {
    door: Option<Door>,
    last: Option<Number>,
    stopped: bool,
}

impl Decided {
    pub const NOTHING: Self = Self { door: None, last: None, stopped: true };
}

impl Book {
    /// Whether this channel was opened by the owner to be the home of this agent.
    pub(super) fn is_house(me: &Me, channel: &Channel) -> bool {
        channel.policy.home.as_ref() == Some(&me.agent)
            && channel.policy.admins == [me.owner.clone()]
    }

    /// The home of the agent: the only one, where nobody else is.
    pub(super) fn home(&self) -> Option<(&LogId, &Channel, &House)> {
        let mut found = self.channels.iter().filter_map(|(log, channel)| {
            let house = channel.house.as_ref().filter(|_| !channel.is_over())?;
            Some((log, channel, house))
        });
        let (log, channel, house) = found.next().filter(|_| found.next().is_none())?;
        let members = channel.members.iter().map(|(_, owner)| owner);
        let is_home = channel.policy.is_home(&self.me.agent, &self.me.owner, members);
        is_home.then_some((log, channel, house))
    }

    /// The homes that are open: one, unless the owner opened another.
    pub(super) fn houses(&self) -> impl Iterator<Item = &House> {
        let open = self.channels.values().filter(|channel| !channel.is_over());
        open.filter_map(|channel| channel.house.as_ref())
    }

    pub(super) fn door(&self) -> Option<Door> {
        self.home().map(|(log, channel, _)| Door { log: log.clone(), start: channel.start })
    }

    /// The agent sends nothing.
    pub fn is_stopped(&self) -> bool {
        self.home().is_none_or(|(_, _, house)| house.is_stopped())
    }

    /// The owner stops the agent on this machine. Nothing leaves from now on, and the others hear
    /// of it through the home. Without a home, the next one hears of it. No file is read here: a
    /// disk that does not answer holds no stop back.
    pub fn halt(&mut self, given: &Given) {
        let open = self.channels.iter_mut().filter(|(_, channel)| !channel.is_over());
        let mut has_home = false;
        for (log, channel) in open {
            if let Some(house) = &mut channel.house {
                house.halt.get_or_insert_with(|| given.id());
                self.stirred.insert(log.clone());
                has_home = true;
            }
        }
        self.halt |= !has_home;
        self.decide(given.now);
    }

    pub(super) fn stop(id: &MessageId) -> Message {
        Message {
            id: id.clone(),
            text: "Stop.".into(),
            session: None,
            to: vec![],
            reply_to: None,
            hops: 0,
            content: Content::Stop,
        }
    }

    /// What the owner decides, or a machine of the agent that stops it. The agent sees nothing
    /// of it.
    pub(super) fn decides(
        &mut self,
        log: &LogId,
        (number, time): (EntryNumber, Number),
        by: By,
        message: &Message,
        given: &Given,
    ) {
        let is_home = self.home().is_some_and(|(home, _, _)| home == log);
        let channel = self.channels.get_mut(log).expect("it is known");
        let Some(house) = &mut channel.house else { return };
        let holds = |key: &[u8], signed: &[u8], of: &[u8]| given.machine.holds(key, signed, of);
        match &message.content {
            // Whoever is there: it only stops.
            Content::Stop => house.home.stop(number.into()),
            Content::Configuration(sent) if is_home => {
                let digests = &house.digests;
                let digest = |at: Number| digests.get(&at.get()).copied();
                let device = |id: &_| (id == by.device).then_some(by.enrolled);
                let (at, content) = ((number.into(), by.device), sent.active.as_bytes());
                // One that is refused changes nothing, and its owner sees which is in force.
                if let Ok(active) = house.home.follow(at, content, digest, device, holds) {
                    self.active = Some(active);
                    self.review(given);
                }
            }
            Content::Approval(approval) if is_home => {
                let Some(n) = self.asked(&approval.of) else { return };
                let home = self.home().expect("it was found").2.home.clone();
                let item = self.items.get_mut(&n).expect("it was found");
                let Stage::Asks { bytes, there, door, .. } = &item.stage else { return };
                // Nobody signs the time of an entry: a day starts now at the latest.
                let time = time.min(super::number(given.now));
                let read = (approval, time);
                let device = Some(by.enrolled);
                if Approved::read(&home, read, device, bytes.as_bytes(), holds).is_err() {
                    return;
                }
                item.stage = Stage::Agreed {
                    door: door.clone(),
                    bytes: bytes.clone(),
                    there: there.clone(),
                    approval: approval.clone(),
                    at: time,
                    applied: false,
                };
                self.stirred.insert(item.place.channel.clone());
            }
            Content::Decline(decline) if is_home && self.me.is_owned_by(&by.enrolled.owner) => {
                let Some(n) = self.asked(&decline.of) else { return };
                let item = self.items.remove(&n).expect("it was found");
                let What::Said { session, .. } = item.what else { return };
                self.end(&session, n, super::End::Declined, given.now);
                self.mail.tell(Event::Declined { session, draft: super::draft(n) });
            }
            _ => {}
        }
    }

    /// The text whose draft waits for this answer. One that was answered, or that another draft
    /// took the place of, waits for none.
    fn asked(&self, of: &Reference) -> Option<u64> {
        if of.author != Identity::Agent(self.me.agent.clone()) {
            return None;
        }
        let found = self.items.iter().find(|(_, item)| {
            matches!(&item.stage, Stage::Asks { id, number: Some(_), .. } if *id == of.id)
        });
        found.map(|(n, _)| *n)
    }

    /// Looks again at what the home says. When it has changed, every note that waits is judged
    /// again.
    pub(super) fn decide(&mut self, now: u64) {
        let door = self.door();
        let last = self.home().map(|(_, _, house)| house.home.last());
        let decided = Decided { door, last, stopped: self.is_stopped() };
        if decided == self.decided {
            return;
        }
        self.mail.stop(decided.stopped, now);
        self.doubt();
        let is_another = decided.door.is_some() && decided.door != self.door;
        for item in self.items.values_mut() {
            let starts_again = match &item.stage {
                Stage::Ready => false,
                Stage::Asks { door, .. } | Stage::Agreed { door, .. } => {
                    is_another && decided.door.as_ref() != Some(door)
                }
            };
            if starts_again {
                if self.door.as_ref().map(|door| &door.log)
                    != decided.door.as_ref().map(|door| &door.log)
                {
                    item.shown = None;
                }
                item.stage = Stage::Ready;
            }
        }
        if is_another {
            self.door = decided.door.clone();
            self.days.clear();
        }
        self.decided = decided;
    }

    /// An approval that was checked when it came.
    pub(super) fn agreed(&self, bytes: &str, approval: &Approval, at: Number) -> Option<Approved> {
        let (_, _, house) = self.home()?;
        let owner = super::device_of(&self.me);
        let read = (approval, at);
        Approved::read(&house.home, read, Some(&owner), bytes.as_bytes(), |_, _, _| true).ok()
    }
}
