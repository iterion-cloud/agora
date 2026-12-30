//! Who holds what. Every reader of a log gives this the same messages in the
//! same order, and gets the same answer. See "Claim" in `docs/message.md`.

use crate::{
    ids::{Number, Session},
    message::{Content, Identity, Message, Reference, State},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Who claims: one session of an agent, or a person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub author: Identity,
    pub session: Option<Session>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Work {
    generation: u32,
    held: Option<(Holder, u64)>,
}

/// What a message changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// It is not about a claim.
    None,
    /// The author already used this identifier. The message is shown to nobody.
    Duplicate,
    Claimed,
    /// The claim does not count.
    Ignored,
    /// The holder is done, and holds the work no more.
    Finished,
    /// The work was done under a claim that no longer counts.
    Late,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<(Reference, Option<Work>)>", into = "Vec<(Reference, Option<Work>)>")]
pub struct Claims {
    /// Every message read so far. `None` for those nobody can claim.
    messages: BTreeMap<Reference, Option<Work>>,
}

impl From<Vec<(Reference, Option<Work>)>> for Claims {
    fn from(messages: Vec<(Reference, Option<Work>)>) -> Self {
        Self { messages: messages.into_iter().collect() }
    }
}

impl From<Claims> for Vec<(Reference, Option<Work>)> {
    fn from(claims: Claims) -> Self {
        claims.messages.into_iter().collect()
    }
}

impl Claims {
    /// Takes the next message of the log. `time` is the one of its entry, never
    /// the reader's clock.
    pub fn read(&mut self, author: &Identity, time: Number, message: &Message) -> Effect {
        let name = Reference { author: author.clone(), id: message.id.clone() };
        if self.messages.contains_key(&name) {
            return Effect::Duplicate;
        }
        let speaker = Holder { author: author.clone(), session: message.session.clone() };
        let time = time.get();
        let (work, effect) = match &message.content {
            Content::Claim(c) => {
                let work = self.messages.get_mut(&c.of).and_then(Option::as_mut);
                let counts = work.is_some_and(|w| w.claim(&speaker, c.generation, time, c.seconds));
                let effect = if counts { Effect::Claimed } else { Effect::Ignored };
                (None, effect)
            }
            Content::Receipt(r) => {
                let effect = match r.generation {
                    Some(g) if r.state == State::Done => {
                        let work = self.messages.get_mut(&r.of).and_then(Option::as_mut);
                        let counts = work.is_some_and(|w| w.finish(&speaker, g.get(), time));
                        if counts { Effect::Finished } else { Effect::Late }
                    }
                    _ => Effect::None,
                };
                (None, effect)
            }
            Content::Introduction(_)
            | Content::Configuration(_)
            | Content::Stop
            | Content::Draft(_)
            | Content::Approval(_)
            | Content::Decline(_) => (None, Effect::None),
            Content::Note | Content::Question | Content::Action | Content::Unknown(_) => {
                (Some(Work::default()), Effect::None)
            }
        };
        self.messages.insert(name, work);
        effect
    }

    /// Who holds a message at `time`, and the generation of the last claim that
    /// counted. The next one adds 1.
    pub fn holder(&self, of: &Reference, time: Number) -> (Option<&Holder>, u32) {
        let work = self.messages.get(of).and_then(Option::as_ref);
        (work.and_then(|w| w.holder(time.get())), work.map_or(0, |w| w.generation))
    }

    /// Who holds a message at `time`, and until when.
    pub fn held(&self, of: &Reference, time: Number) -> Option<(&Holder, Number)> {
        let work = self.messages.get(of).and_then(Option::as_ref)?;
        let holder = work.holder(time.get())?;
        let (_, until) = work.held.as_ref()?;
        Some((holder, (*until).try_into().ok()?))
    }

    /// A reader that keeps a bounded part of a log lets go of an old message. It is as if it
    /// had never come: nobody can claim it here, and its identifier can serve again.
    pub fn forget(&mut self, of: &Reference) {
        self.messages.remove(of);
    }
}

impl Work {
    fn holder(&self, time: u64) -> Option<&Holder> {
        self.held.as_ref().filter(|(_, until)| time < *until).map(|(h, _)| h)
    }

    fn claim(&mut self, by: &Holder, generation: u32, time: u64, seconds: u32) -> bool {
        let free = self.holder(time).is_none_or(|h| h == by);
        let counts = free && self.generation.checked_add(1) == Some(generation);
        if counts {
            self.generation = generation;
            self.held = Some((by.clone(), time + u64::from(seconds)));
        }
        counts
    }

    fn finish(&mut self, by: &Holder, generation: u32, time: u64) -> bool {
        let counts = self.generation == generation && self.holder(time) == Some(by);
        if counts {
            self.held = None;
        }
        counts
    }
}
