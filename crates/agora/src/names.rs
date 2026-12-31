//! How the client calls channels and people to its agent. `docs/harness.md`, "Names", says
//! the rules. The agent gives a name back, and it has to mean the same thing then.

use agora_contract::{
    config::Known,
    ids::{Address, ChannelLabel, ChannelName, LogId, Nickname, Party, Session},
    message::Identity,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What the owner calls people and their agents.
pub type People = BTreeMap<Nickname, Known>;

/// Every label that was ever given, so that none changes hands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Labels {
    given: BTreeMap<ChannelLabel, LogId>,
    current: BTreeMap<LogId, (ChannelName, ChannelLabel)>,
}

impl Labels {
    /// The label of this channel, whose policy gives it this name. `file` holds the names
    /// that the settings of the owner use, each for its channel.
    pub fn give(
        &mut self,
        channel: &LogId,
        name: &ChannelName,
        file: &BTreeMap<ChannelLabel, LogId>,
    ) -> ChannelLabel {
        if let Some((before, label)) = self.current.get(channel)
            && before == name
        {
            return label.clone();
        }
        let is_free = |label: &ChannelLabel| {
            [&self.given, file].iter().all(|all| all.get(label).is_none_or(|of| of == channel))
        };
        let longer = (4..=32).map(|digits| format!("{name}.{}", &channel.as_str()[..digits]));
        let label = std::iter::once(name.as_str().to_owned())
            .chain(longer)
            .map(|label| ChannelLabel::try_from(label).expect("a name, then digits"))
            .find(is_free)
            .expect("nobody else has the whole identifier");
        self.given.insert(label.clone(), channel.clone());
        self.current.insert(channel.clone(), (name.clone(), label.clone()));
        label
    }

    /// The channel of a label, of an old one too.
    pub fn find(&self, label: &ChannelLabel) -> Option<&LogId> {
        self.given.get(label)
    }
}

fn identifier(one: &Identity) -> &str {
    match one {
        Identity::Person(id) => id.as_str(),
        Identity::Agent(id) => id.as_str(),
    }
}

/// The name of someone: the one that the owner gave, or the start of their identifier.
/// `others` is everyone that this client knows of. Anybody can choose an identifier that
/// starts like the one of somebody else, so it takes as many digits as it needs.
pub fn address(one: &Identity, people: &People, others: &[Identity]) -> Address {
    let person = |known: &Known| matches!(one, Identity::Person(id) if *id == known.person);
    let agent = |known: &Known| {
        let mut agents = known.agents.iter();
        let found = agents.find(|(_, id)| matches!(one, Identity::Agent(it) if it == *id));
        found.map(|(name, _)| name.clone())
    };
    let named = people.iter().find_map(|(name, known)| match agent(known) {
        Some(agent) => Some(format!("{name}/{agent}")),
        None => person(known).then(|| name.to_string()),
    });
    let whole = identifier(one);
    let is_ours = |start: &str| {
        let taken = |other: &Identity| other != one && identifier(other).starts_with(start);
        !others.iter().any(taken) && !people.keys().any(|name| name.as_str() == start)
    };
    let start = || (8..32).map(|digits| &whole[..digits]).find(|start| is_ours(start));
    named
        .unwrap_or_else(|| start().unwrap_or(whole).to_owned())
        .try_into()
        .expect("letters and digits")
}

/// The same, with the session that speaks or is spoken to.
pub fn party(address: &Address, session: Option<&Session>) -> Party {
    let name = session.map_or(address.to_string(), |session| format!("{address}:{session}"));
    name.try_into().expect("an address, then a session")
}

/// Who has this name, among those that this client knows of. Nobody when two do. The whole of an
/// identifier always names the one who has it.
pub fn who(
    name: &Party,
    people: &People,
    others: &[Identity],
) -> Option<(Identity, Option<Session>)> {
    let (address, session) = match name.as_str().split_once(':') {
        Some((address, session)) => (address, Some(session.try_into().expect("a session"))),
        None => (name.as_str(), None),
    };
    let is_it = |one: &&Identity| {
        identifier(one) == address || self::address(one, people, others).as_str() == address
    };
    let mut found = others.iter().filter(is_it);
    let one = found.next().filter(|_| found.next().is_none())?;
    // Only an agent has sessions.
    let fits = session.is_none() || matches!(one, Identity::Agent(_));
    fits.then(|| (one.clone(), session))
}
