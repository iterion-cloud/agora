//! Which messages count, and who holds what. Every reader of a log gives this the same
//! messages in the same order, and gets the same answer. See "Claim" in `docs/message.md`.

use crate::{
    ids::{EntryNumber, Number, Session},
    message::{Content, Identity, Message, Reference, State},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// For how many entries of the log an identifier is taken, from the last time that its author
/// used it.
pub const TAKEN: u64 = 2000;

/// Whether this entry finds its identifier taken. `used` holds the identifiers of the entries before
/// it, also of those whose message is shown to nobody.
pub fn is_taken<'a>(
    used: impl IntoIterator<Item = (u64, &'a Reference)>,
    number: EntryNumber,
    name: &Reference,
) -> bool {
    used.into_iter().any(|(used, other)| is_near(used, number) && other == name)
}

fn is_near(used: u64, number: EntryNumber) -> bool {
    number.get().saturating_sub(used) <= TAKEN
}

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
    /// The author used this identifier in one of the last [`TAKEN`] entries. The message is
    /// shown to nobody.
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
#[serde(from = "Saved", into = "Saved")]
pub struct Claims {
    /// The last entries, by their numbers, each with the identifier that it used.
    used: BTreeMap<EntryNumber, Reference>,
    /// The messages that can be claimed.
    works: BTreeMap<Reference, Work>,
}

/// The keys of a document are text.
#[derive(Serialize, Deserialize)]
struct Saved {
    used: Vec<(EntryNumber, Reference)>,
    works: Vec<(Reference, Work)>,
}

impl From<Saved> for Claims {
    fn from(Saved { used, works }: Saved) -> Self {
        Self { used: used.into_iter().collect(), works: works.into_iter().collect() }
    }
}

impl From<Claims> for Saved {
    fn from(Claims { used, works }: Claims) -> Self {
        Self { used: used.into_iter().collect(), works: works.into_iter().collect() }
    }
}

impl Claims {
    /// Takes the next message of the log. `number` and `time` are those of its entry, never
    /// the reader's own count nor its clock.
    pub fn read(
        &mut self,
        number: EntryNumber,
        author: &Identity,
        time: Number,
        message: &Message,
    ) -> Effect {
        let name = Reference { author: author.clone(), id: message.id.clone() };
        self.used.retain(|used, _| is_near(used.get(), number));
        let is_taken = is_taken(self.used.iter().map(|(n, used)| (n.get(), used)), number, &name);
        // One that is shown to nobody counts too: a reader that began in between agrees.
        self.used.insert(number, name.clone());
        if is_taken {
            return Effect::Duplicate;
        }
        // It names this message from now on.
        self.works.remove(&name);
        let speaker = Holder { author: author.clone(), session: message.session.clone() };
        let time = time.get();
        match &message.content {
            Content::Claim(c) => {
                let work = self.works.get_mut(&c.of);
                let counts = work.is_some_and(|w| w.claim(&speaker, c.generation, time, c.seconds));
                if counts { Effect::Claimed } else { Effect::Ignored }
            }
            Content::Receipt(r) => match r.generation {
                Some(g) if r.state == State::Done => {
                    let work = self.works.get_mut(&r.of);
                    let counts = work.is_some_and(|w| w.finish(&speaker, g.get(), time));
                    if counts { Effect::Finished } else { Effect::Late }
                }
                _ => Effect::None,
            },
            Content::Introduction(_)
            | Content::Configuration(_)
            | Content::Stop
            | Content::Draft(_)
            | Content::Approval(_)
            | Content::Decline(_) => Effect::None,
            Content::Note | Content::Question | Content::Action | Content::Unknown(_) => {
                self.works.insert(name, Work::default());
                Effect::None
            }
        }
    }

    /// Whether this message can be claimed here.
    pub fn knows(&self, of: &Reference) -> bool {
        self.works.contains_key(of)
    }

    /// Who holds a message at `time`, and the generation of the last claim that
    /// counted. The next one adds 1.
    pub fn holder(&self, of: &Reference, time: Number) -> (Option<&Holder>, u32) {
        let work = self.works.get(of);
        (work.and_then(|w| w.holder(time.get())), work.map_or(0, |w| w.generation))
    }

    /// Who holds a message at `time`, and until when.
    pub fn held(&self, of: &Reference, time: Number) -> Option<(&Holder, Number)> {
        let work = self.works.get(of)?;
        let holder = work.holder(time.get())?;
        let (_, until) = work.held.as_ref()?;
        Some((holder, (*until).try_into().ok()?))
    }

    /// A reader that keeps a bounded part of a log lets go of an old message: nobody can claim it
    /// here any more. Its identifier stays taken as long as for every other reader.
    pub fn forget(&mut self, of: &Reference) {
        self.works.remove(of);
    }

    /// The same for all of them, when a part of the log was not read: who holds what may have
    /// changed there.
    pub fn close(&mut self) {
        self.works.clear();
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
