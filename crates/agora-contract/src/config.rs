//! `agora.config/0`: what an owner wants from their agents in Agora. See
//! `docs/config.md`.
//!
//! The signature is checked by the caller, who holds the cryptography.

use crate::{
    Fields, Malformed,
    directory::{self, Owner},
    encode,
    frame::SIGNATURE_BYTES,
    harness::Asked,
    ids::{
        Address, AgentId, ChannelLabel, DeviceId, Digest, Folder, LogId, Nickname, Number,
        PersonId, Program,
    },
    json,
    message::{Approval, HOPS},
    present,
    relay::Position,
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::max,
    collections::{BTreeMap, BTreeSet},
};

pub const FORMAT: &str = "agora.config/0";

/// The first field of what the owner signs.
const ACTIVE: &str = "agora.config/0 active";

/// Most messages an hour that a limit can allow.
pub const PER_HOUR: u16 = 3600;

/// The text every document of this format starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Version {
    #[serde(rename = "agora.config/0")]
    V0,
}

/// The personal file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: Version,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub preset: Option<Preset>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub show: Option<Show>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub people: BTreeMap<Nickname, Known>,
    /// The first rule that fits a message applies, then those of the preset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wake: Vec<Rule>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub limits: Option<Levels>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    /// Asks before anything unusual leaves.
    #[default]
    Careful,
    /// Asks only about what looks like a secret.
    Autonomous,
    /// Like `careful`, and wakes nobody.
    Quiet,
}

/// What the introduction of a session says: all of it, unless `false`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Show {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub role: Option<bool>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub harness: Option<bool>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub model: Option<bool>,
}

/// Someone the owner gave a name to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Known {
    pub person: PersonId,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<Nickname, AgentId>,
}

/// What a message that fits does. A condition that is absent fits everything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub kind: Option<Asked>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub channel: Option<ChannelLabel>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    /// A name of `people`, or `name/agent`. A person is not their agents.
    pub from: Option<Address>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub to: Option<To>,
    #[serde(rename = "do")]
    pub act: Act,
    /// Which program first. The others that the limits allow come after.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub prefer: Option<Each<Program>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum To {
    /// The agent of this client, or one of its sessions.
    Agent,
    /// Its owner.
    Me,
    /// The whole channel.
    Everyone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Act {
    /// Wakes a session.
    Deliver,
    /// Notifies the owner.
    Notify,
    /// Leaves it in the inbox.
    Keep,
}

/// A message, as far as the rules look at it. One for the agent and its owner
/// both is looked at once for each.
#[derive(Clone, Copy, Debug)]
pub struct Arriving<'a> {
    pub kind: Asked,
    pub channel: &'a ChannelLabel,
    /// The name that `people` gives to its author. A stranger has none.
    pub from: Option<&'a Address>,
    pub to: To,
}

impl Rule {
    const fn to(to: To, act: Act) -> Self {
        Self { kind: None, channel: None, from: None, to: Some(to), act, prefer: None }
    }

    fn fits(&self, m: &Arriving) -> bool {
        self.kind.is_none_or(|k| k == m.kind)
            && self.channel.as_ref().is_none_or(|c| c == m.channel)
            && self.from.as_ref().is_none_or(|f| Some(f) == m.from)
            && self.to.is_none_or(|t| t == m.to)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Levels {
    /// Takes the place of the preset, one setting at a time.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub default: Option<Limits>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<ChannelLabel, Limits>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<Folder, Limits>,
}

/// What may come in and go out. A setting that is absent has no opinion, and an
/// empty list allows nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub send: Option<Sending>,
    /// What makes the client ask first.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub ask: Option<Each<Ask>>,
    /// The programs that messages may reach.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub deliver_to: Option<Each<Program>>,
    /// The channels that exist here.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub channels: Option<Each<ChannelLabel>>,
    /// Messages to one channel in an hour, from all the sessions of the agent.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub per_hour: Option<Most<PER_HOUR>>,
    /// The agent answers nothing that would have more hops.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub hops: Option<Most<{ HOPS as u16 }>>,
}

/// From the loosest to the strictest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sending {
    Freely,
    Ask,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// Someone there had no access to what the agent has read.
    WiderAudience,
    FirstContact,
    Secret,
}

/// A list where nothing comes twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    try_from = "Vec<T>",
    into = "Vec<T>",
    bound(deserialize = "T: PartialEq + Deserialize<'de>")
)]
#[serde(bound(serialize = "T: Clone + Serialize"))]
pub struct Each<T>(Vec<T>);

impl<T> Each<T> {
    pub fn as_slice(&self) -> &[T] {
        &self.0
    }
}

impl<T: PartialEq> TryFrom<Vec<T>> for Each<T> {
    type Error = &'static str;
    fn try_from(all: Vec<T>) -> Result<Self, Self::Error> {
        let twice = all.iter().enumerate().any(|(i, one)| all[..i].contains(one));
        if twice { Err("expected each one once") } else { Ok(Self(all)) }
    }
}

impl<T> From<Each<T>> for Vec<T> {
    fn from(each: Each<T>) -> Self {
        each.0
    }
}

/// A number up to `MAX`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Most<const MAX: u16>(u16);

impl<const MAX: u16> TryFrom<u16> for Most<MAX> {
    type Error = &'static str;
    fn try_from(n: u16) -> Result<Self, Self::Error> {
        if n <= MAX { Ok(Self(n)) } else { Err("more than a limit can allow") }
    }
}

impl<const MAX: u16> From<Most<MAX>> for u16 {
    fn from(n: Most<MAX>) -> Self {
        n.0
    }
}

impl Limits {
    /// Both at once: the strictest of each setting. The order does not matter,
    /// and nothing that one forbids comes back.
    pub fn tighten(self, other: Self) -> Self {
        fn both<T>(a: Option<T>, b: Option<T>, join: impl Fn(T, T) -> T) -> Option<T> {
            match (a, b) {
                (Some(a), Some(b)) => Some(join(a, b)),
                (a, b) => a.or(b),
            }
        }
        fn common<T: PartialEq>(a: Each<T>, b: Each<T>) -> Each<T> {
            Each(a.0.into_iter().filter(|one| b.0.contains(one)).collect())
        }
        Self {
            send: both(self.send, other.send, max),
            ask: both(self.ask, other.ask, |mut a, b| {
                a.0.extend(b.0.into_iter().filter(|one| !a.0.contains(one)).collect::<Vec<_>>());
                a
            }),
            deliver_to: both(self.deliver_to, other.deliver_to, common),
            channels: both(self.channels, other.channels, common),
            per_hour: both(self.per_hour, other.per_hour, std::cmp::min),
            hops: both(self.hops, other.hops, std::cmp::min),
        }
    }

    /// These settings, and those of `base` where they say nothing.
    fn over(self, base: Self) -> Self {
        Self {
            send: self.send.or(base.send),
            ask: self.ask.or(base.ask),
            deliver_to: self.deliver_to.or(base.deliver_to),
            channels: self.channels.or(base.channels),
            per_hour: self.per_hour.or(base.per_hour),
            hops: self.hops.or(base.hops),
        }
    }
}

impl Preset {
    pub fn limits(self) -> Limits {
        let (ask, per_hour, hops) = match self {
            Self::Careful | Self::Quiet => {
                (vec![Ask::WiderAudience, Ask::FirstContact, Ask::Secret], 30, 8)
            }
            Self::Autonomous => (vec![Ask::Secret], 120, 16),
        };
        Limits {
            send: Some(Sending::Freely),
            ask: Some(Each(ask)),
            deliver_to: None,
            channels: None,
            per_hour: Some(Most(per_hour)),
            hops: Some(Most(hops)),
        }
    }

    fn wake(self) -> &'static [Rule] {
        static CAREFUL: [Rule; 2] =
            [Rule::to(To::Agent, Act::Deliver), Rule::to(To::Me, Act::Notify)];
        static AUTONOMOUS: [Rule; 3] = [
            Rule::to(To::Agent, Act::Deliver),
            Rule::to(To::Me, Act::Notify),
            Rule::to(To::Everyone, Act::Deliver),
        ];
        match self {
            Self::Careful => &CAREFUL,
            Self::Autonomous => &AUTONOMOUS,
            Self::Quiet => &[],
        }
    }
}

impl Config {
    pub fn read(bytes: &[u8]) -> Result<Self, Malformed> {
        let config: Self = json::typed(&json::document(bytes)?)?;
        config.check()?;
        Ok(config)
    }

    /// A rule about someone that `people` does not name would never apply. With
    /// two names for the same one, which rule fits would depend on the name that
    /// the client picks.
    fn check(&self) -> Result<(), Malformed> {
        let people: BTreeSet<_> = self.people.values().map(|known| &known.person).collect();
        let agents = || self.people.values().flat_map(|known| known.agents.values());
        let each: BTreeSet<_> = agents().collect();
        if people.len() != self.people.len() || each.len() != agents().count() {
            return Err(Malformed("`people` gives two names to the same one".into()));
        }
        let named = |from: &Address| {
            let (person, agent) =
                from.as_str().split_once('/').map_or((from.as_str(), None), |(p, a)| (p, Some(a)));
            let known = self.people.iter().find(|(name, _)| name.as_str() == person);
            known.is_some_and(|(_, known)| {
                agent.is_none_or(|a| known.agents.keys().any(|name| name.as_str() == a))
            })
        };
        match self.wake.iter().filter_map(|rule| rule.from.as_ref()).find(|from| !named(from)) {
            Some(from) => Err(Malformed(format!("`people` names nobody `{from}`"))),
            None => Ok(()),
        }
    }

    fn preset(&self) -> Preset {
        self.preset.unwrap_or_default()
    }

    /// What to do of a message, and the programs to try first.
    pub fn wake(&self, m: &Arriving) -> (Act, &[Program]) {
        let rule = self.wake.iter().chain(self.preset().wake()).find(|r| r.fits(m));
        rule.map_or((Act::Keep, &[]), |r| {
            (r.act, r.prefer.as_ref().map_or(&[], |each| each.as_slice()))
        })
    }

    /// What applies in a channel to one session. `inside` tells whether it works
    /// in this folder. `project` is the file that its project carries.
    pub fn limits(
        &self,
        channel: &ChannelLabel,
        inside: impl Fn(&Folder) -> bool,
        project: Option<&Project>,
    ) -> Limits {
        let none = Levels::default();
        let Levels { default, channels, projects } = self.limits.as_ref().unwrap_or(&none);
        let base = default.clone().unwrap_or_default().over(self.preset().limits());
        let here = projects.iter().filter(|(folder, _)| inside(folder)).map(|(_, limits)| limits);
        let levels = channels.get(channel).into_iter().chain(here);
        levels.chain(project.map(|p| &p.limits)).cloned().fold(base, Limits::tighten)
    }

    /// Every channel that this file names.
    fn names(&self) -> BTreeSet<&ChannelLabel> {
        let levels = self.limits.iter();
        let keys = levels.clone().flat_map(|l| l.channels.keys());
        let lists = levels
            .flat_map(|l| l.default.iter().chain(l.channels.values()).chain(l.projects.values()))
            .filter_map(|limits| limits.channels.as_ref())
            .flat_map(|each| each.as_slice());
        keys.chain(lists).chain(self.wake.iter().filter_map(|r| r.channel.as_ref())).collect()
    }
}

impl Folder {
    /// Its path, for the owner of this home.
    pub fn path(&self, home: &str) -> String {
        let path = self.as_str();
        let home = home.strip_suffix('/').unwrap_or(home);
        path.strip_prefix('~').map_or(path.to_owned(), |rest| format!("{home}{rest}"))
    }
}

/// Whether a path is this folder, or is under it. Both are without links. A
/// link can lead to `/`, which holds everything.
pub fn under(folder: &str, path: &str) -> bool {
    let folder = folder.strip_suffix('/').unwrap_or(folder);
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `.agora.yaml`, that a project carries. It can only tighten: a branch wakes
/// nobody, widens nothing and sends a message nowhere else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub version: Version,
    pub limits: Limits,
}

impl Project {
    pub fn read(bytes: &[u8]) -> Result<Self, Malformed> {
        json::typed(&json::document(bytes)?)
    }
}

/// What a client follows: the file as its owner confirmed it for one agent, and
/// which channel each name meant that day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Active {
    pub agent: AgentId,
    pub config: Config,
    /// Exactly the names that the file uses, each for another channel.
    pub channels: BTreeMap<ChannelLabel, LogId>,
    /// The device whose owner confirmed it.
    pub by: DeviceId,
    /// How far this device had read the home of the agent.
    pub after: Position,
}

impl Active {
    pub fn read(bytes: &[u8]) -> Result<Self, Rejected> {
        let read = json::document(bytes).and_then(|value| {
            let active: Self = json::typed(&value)?;
            active.config.check()?;
            Ok(active)
        });
        let active = read.map_err(|_| Rejected::Malformed)?;
        let each: BTreeSet<_> = active.channels.values().collect();
        let same = active.config.names().into_iter().eq(active.channels.keys());
        if same && each.len() == active.channels.len() {
            Ok(active)
        } else {
            Err(Rejected::Channels)
        }
    }

    /// What the owner signs.
    pub fn to_sign(active: &[u8]) -> Vec<u8> {
        Fields::new(ACTIVE).bytes(active).done()
    }

    /// The bytes that the home carries.
    pub fn seal(active: &[u8], signature: &[u8]) -> Vec<u8> {
        Fields::new(FORMAT).bytes(active).bytes(signature).done()
    }
}

/// The home of an agent, as far as a client has read it: who decides there, and
/// whether the agent may act. The entries come in the order of the log, without
/// those that count for nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Home {
    agent: AgentId,
    owner: PersonId,
    /// The last configuration that took effect, the last stop, or the last change
    /// that let a device in. At first, the change that let this client in.
    last: Number,
    stopped: bool,
}

impl Home {
    /// Without a configuration that its owner confirmed, an agent does not act.
    pub fn new(agent: AgentId, owner: PersonId, start: Number) -> Self {
        Self { agent, owner, last: start, stopped: true }
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// The last configuration that took effect, the last stop, or the last change
    /// that let a device in. While it stays the same, none of them came.
    pub fn last(&self) -> Number {
        self.last
    }

    /// Any member stops the agent.
    pub fn stop(&mut self, at: Number) {
        self.last = at;
        self.stopped = true;
    }

    /// The change `at` let a device in, which reads nothing before. An older
    /// `after` counts for nobody any more: that device could not judge it, and
    /// would follow another configuration than the others.
    pub fn lets_in(&mut self, at: Number) {
        self.last = at;
    }

    /// Follows the configuration of the entry `at`, that `author` wrote. `digest`
    /// gives the digest of this log at a number, and `device` a device of the
    /// directory. `holds` checks one signature: the key, what is signed, the
    /// signature.
    pub fn follow<'a>(
        &mut self,
        (at, author): (Number, &DeviceId),
        content: &[u8],
        digest: impl Fn(Number) -> Option<Digest>,
        device: impl Fn(&DeviceId) -> Option<&'a directory::Device>,
        holds: impl Fn(&[u8], &[u8], &[u8]) -> bool,
    ) -> Result<Active, Rejected> {
        let (format, rest) = encode::first(content).ok_or(Rejected::Framing)?;
        if format != FORMAT.as_bytes() {
            let ours = format.starts_with(b"agora.config/");
            return Err(if ours { Rejected::Format } else { Rejected::Framing });
        }
        let [bytes, signature] = encode::split(rest).ok_or(Rejected::Framing)?;
        let active = Active::read(bytes)?;
        if active.agent != self.agent {
            return Err(Rejected::Agent);
        }
        if active.by != *author {
            return Err(Rejected::Signer);
        }
        let key = self.authority(device(author))?;
        let Position { number, digest: read } = active.after;
        if !(self.last..at).contains(&number) || digest(number) != Some(read) {
            return Err(Rejected::After);
        }
        if signature.len() != SIGNATURE_BYTES || !holds(key, &Active::to_sign(bytes), signature) {
            return Err(Rejected::Signature);
        }
        self.last = at;
        self.stopped = false;
        Ok(active)
    }

    /// Whether the owner lets this draft go. `draft` is the message that carries
    /// it, byte for byte, and `device` the author of the approval.
    pub fn approves(
        &self,
        approval: &Approval,
        draft: &[u8],
        device: Option<&directory::Device>,
        holds: impl Fn(&[u8], &[u8], &[u8]) -> bool,
    ) -> Result<(), Rejected> {
        let key = self.authority(device)?;
        let signature = approval.signature.as_bytes();
        let signed = Approval::to_sign(&self.agent, approval.scope, draft);
        if signature.len() == SIGNATURE_BYTES && holds(key, &signed, signature) {
            Ok(())
        } else {
            Err(Rejected::Signature)
        }
    }

    /// The key that signs what the owner confirms, on one of their devices.
    fn authority<'a>(&self, device: Option<&'a directory::Device>) -> Result<&'a [u8], Rejected> {
        match device.map(|d| (&d.owner, &d.authority)) {
            Some((Owner::Person(p), Some(key))) if *p == self.owner => Ok(key),
            _ => Err(Rejected::Signer),
        }
    }
}

/// Why a configuration does not take effect. The one in force stays. Every
/// reader finds the same reason: the first one that applies, in the order of
/// `docs/config.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// Another version of the format.
    Format,
    /// Not the list that holds a configuration.
    Framing,
    /// Not strict JSON, or a field unknown, missing, null or not of its type.
    Malformed,
    /// The channels are not exactly those that the file names, each another one.
    Channels,
    /// Confirmed for another agent.
    Agent,
    /// Its author did not confirm it, or is not a device of the owner.
    Signer,
    /// Another configuration, a stop or a new device came after what the owner
    /// had read.
    After,
    /// A signature that does not hold.
    Signature,
}

impl Rejected {
    pub const ALL: [Self; 8] = [
        Self::Format,
        Self::Framing,
        Self::Malformed,
        Self::Channels,
        Self::Agent,
        Self::Signer,
        Self::After,
        Self::Signature,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Framing => "framing",
            Self::Format => "format",
            Self::Malformed => "malformed",
            Self::Channels => "channels",
            Self::Agent => "agent",
            Self::Signer => "signer",
            Self::After => "after",
            Self::Signature => "signature",
        }
    }
}
