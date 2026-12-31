//! `agora.policy/0`: what a channel allows, and which changes of its group
//! count. See `docs/policy.md`.
//!
//! The signature is checked by the caller, who holds the cryptography.

use crate::{
    Fields,
    directory::{Device, Owner},
    encode,
    frame::SIGNATURE_BYTES,
    ids::{AgentId, ChannelName, DeviceId, Digest, LogId, PersonId},
    json, present,
    relay::sha384,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// The first field of a policy.
pub const FORMAT: &str = "agora.policy/0";

/// The first field of what an administrator signs.
const POLICY: &str = "agora.policy/0 policy";

/// The type of the MLS group context extension that holds the policy, in the
/// range that RFC 9420 leaves to private use.
pub const EXTENSION: u16 = 0xfa60;

/// Most administrators of a channel.
pub const ADMINS: usize = 20;

/// Who a channel is meant for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    /// The whole organisation: any member lets anyone in.
    Public,
    /// Those that one of its people brings in.
    Internal,
    /// Those that an administrator brings in.
    Restricted,
}

/// Who may write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Writers {
    Everyone,
    /// No agent.
    People,
    Admins,
}

/// The policy as it is written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// Its log. A policy serves in that one, and nobody can carry it elsewhere.
    pub channel: LogId,
    pub name: ChannelName,
    /// The agent whose home this is. Such a policy is `restricted`, everyone
    /// writes, and its one administrator confirms it. See [`Policy::is_home`].
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub home: Option<AgentId>,
    pub class: Class,
    pub writers: Writers,
    /// From 1 to [`ADMINS`], each once.
    pub admins: Vec<PersonId>,
    /// The device whose owner confirmed this policy.
    pub by: DeviceId,
    /// The policy that this one takes the place of. Absent from the first.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Digest>,
}

impl Policy {
    pub fn read(bytes: &[u8]) -> Result<Self, Rejected> {
        let (policy, known) = Self::parse(bytes)?;
        if known { Ok(policy) } else { Err(Rejected::Unknown) }
    }

    /// The policy, and whether every field is one this version knows.
    fn parse(bytes: &[u8]) -> Result<(Self, bool), Rejected> {
        let malformed = |_| Rejected::Malformed;
        let document = json::document(bytes).map_err(malformed)?;
        let policy: Self = json::typed(&document).map_err(malformed)?;
        let each_once = policy.admins.iter().collect::<HashSet<_>>().len() == policy.admins.len();
        if !(1..=ADMINS).contains(&policy.admins.len()) || !each_once {
            return Err(Rejected::Malformed);
        }
        let closed = policy.class == Class::Restricted && policy.writers == Writers::Everyone;
        if policy.home.is_some() && !(closed && policy.admins.len() == 1) {
            return Err(Rejected::Malformed);
        }
        let fields = |v: &serde_json::Value| v.as_object().map(serde_json::Map::len);
        let known = fields(&document) == fields(&serde_json::to_value(&policy).expect("JSON"));
        Ok((policy, known))
    }

    /// The bytes to sign and to seal. `None` when no reader would take them.
    pub fn write(&self) -> Option<Vec<u8>> {
        let bytes = serde_json::to_vec(self).expect("a policy is always JSON");
        Self::read(&bytes).is_ok().then_some(bytes)
    }

    /// What the administrator signs. The policy names its channel, so nothing
    /// else has to.
    pub fn to_sign(policy: &[u8]) -> Vec<u8> {
        Fields::new(POLICY).bytes(policy).done()
    }

    /// The content of the extension.
    pub fn seal(policy: &[u8], signature: &[u8]) -> Vec<u8> {
        Fields::new(FORMAT).bytes(policy).bytes(signature).done()
    }

    /// Whether this device speaks for an administrator. An agent never does.
    fn administers(&self, owner: &Owner) -> bool {
        matches!(owner, Owner::Person(p) if self.admins.contains(p))
    }

    /// Whether the author may let this device in. The one of an administrator
    /// always comes back: the policy already says that they belong here.
    pub fn lets_in(&self, author: &Owner, newcomer: &Owner) -> bool {
        self.administers(author)
            || self.administers(newcomer)
            || match author {
                Owner::Person(p) => p == newcomer.person() || self.class != Class::Restricted,
                Owner::Agent(..) => self.class == Class::Public,
            }
    }

    /// Whether the author may remove this device, as long as nothing revoked it.
    pub fn lets_out(&self, author: &Owner, leaver: &Owner) -> bool {
        self.administers(author) || matches!(author, Owner::Person(p) if p == leaver.person())
    }

    pub fn lets_write(&self, author: &Owner) -> bool {
        match self.writers {
            Writers::Everyone => true,
            Writers::People => matches!(author, Owner::Person(_)),
            Writers::Admins => self.administers(author),
        }
    }

    /// Whether this person may confirm it. Nobody makes a home for someone else.
    fn may_be_confirmed_by(&self, person: &PersonId) -> bool {
        self.home.is_none() || self.admins.contains(person)
    }

    /// The agent whose home its owner opened this channel to be: they alone confirm there.
    pub fn house(&self, owner: &PersonId) -> Option<&AgentId> {
        self.home.as_ref().filter(|_| self.admins == [owner.clone()])
    }

    /// Whether a policy in force makes this the home of an agent: its owner
    /// confirmed it, and nobody else has a device in it. See `docs/home.md`.
    pub fn is_home<'a>(
        &self,
        agent: &AgentId,
        owner: &PersonId,
        members: impl IntoIterator<Item = &'a Owner>,
    ) -> bool {
        let ours = |member: &Owner| match member {
            Owner::Person(p) => p == owner,
            Owner::Agent(a, _) => a == agent,
        };
        self.home.as_ref() == Some(agent)
            && self.admins.contains(owner)
            && members.into_iter().all(ours)
    }
}

/// The home of an agent, among the open channels that its owner opened to be one: the only one of
/// them, where nobody else is. Each comes with its policy and its members.
pub fn home<'a, T, M: IntoIterator<Item = &'a Owner>>(
    open: impl IntoIterator<Item = (T, &'a Policy, M)>,
    agent: &AgentId,
    owner: &PersonId,
) -> Option<T> {
    let mut open = open.into_iter();
    let (it, policy, members) = open.next().filter(|_| open.next().is_none())?;
    policy.is_home(agent, owner, members).then_some(it)
}

/// A change of the group, as far as its policy goes. The directory gives the
/// owners, at the position that the change cites.
#[derive(Clone, Debug)]
pub struct Change<'a> {
    pub author: &'a DeviceId,
    pub device: &'a Device,
    pub adds: Vec<&'a Owner>,
    pub removes: Vec<Leaver<'a>>,
    /// Whose devices the group holds once the change is made.
    pub staying: Vec<&'a Owner>,
    /// The content of the extension, when the change brings another one.
    pub policy: Option<&'a [u8]>,
}

#[derive(Clone, Copy, Debug)]
pub struct Leaver<'a> {
    pub owner: &'a Owner,
    /// A `revocation` that came before in this log shuts it out.
    pub revoked: bool,
}

/// How a device came into a group: whose device let whose in.
#[derive(Clone, Copy, Debug)]
pub struct Invited<'a> {
    pub author: &'a Owner,
    pub newcomer: &'a Owner,
}

/// The policy that a group follows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InForce {
    pub policy: Policy,
    /// The SHA-384 of what its administrator signed: how the next one names it.
    pub digest: Digest,
}

impl InForce {
    /// The policy of a group that a device is let into, in this log. `authority`
    /// gives whose device this is and its key named so, when it is a person's,
    /// revoked since or not.
    pub fn open(
        content: &[u8],
        log: &LogId,
        invited: Invited,
        authority: impl Fn(&DeviceId) -> Option<(PersonId, Vec<u8>)>,
        holds: impl Fn(&[u8], &[u8], &[u8]) -> bool,
    ) -> Result<Self, Rejected> {
        let (bytes, signature) = unseal(content)?;
        let (policy, known) = Policy::parse(bytes)?;
        let (person, key) = authority(&policy.by).ok_or(Rejected::Signer)?;
        if !policy.may_be_confirmed_by(&person) {
            return Err(Rejected::Signer);
        }
        if policy.channel != *log {
            return Err(Rejected::Channel);
        }
        let read = Self::confirmed(policy, known, bytes, |signed| {
            signature.len() == SIGNATURE_BYTES && holds(&key, signed, signature)
        })?;
        read.lets_all_in(invited.author, &[invited.newcomer])
    }

    /// Whether the change may be made under this policy, and the one it puts in
    /// its place. `holds` checks one signature: the key, what is signed, the
    /// signature.
    pub fn judge(
        &self,
        change: &Change,
        holds: impl Fn(&[u8], &[u8], &[u8]) -> bool,
    ) -> Result<Option<Self>, Rejected> {
        let author = &change.device.owner;
        if !change.adds.iter().all(|new| self.policy.lets_in(author, new)) {
            return Err(Rejected::Adds);
        }
        if !change.removes.iter().all(|old| old.revoked || self.policy.lets_out(author, old.owner))
        {
            return Err(Rejected::Removes);
        }
        let Some(content) = change.policy else { return Ok(None) };
        let key = match &change.device.authority {
            Some(key) if self.policy.administers(author) => key,
            _ => return Err(Rejected::Rights),
        };
        let (bytes, signature) = unseal(content)?;
        let (policy, known) = Policy::parse(bytes)?;
        if policy.by != *change.author || !policy.may_be_confirmed_by(author.person()) {
            return Err(Rejected::Signer);
        }
        if policy.channel != self.policy.channel || policy.home != self.policy.home {
            return Err(Rejected::Channel);
        }
        if (policy.class == Class::Public) != (self.policy.class == Class::Public) {
            return Err(Rejected::Class);
        }
        if !change.staying.iter().any(|owner| policy.administers(owner)) {
            return Err(Rejected::Admins);
        }
        if policy.replaces != Some(self.digest) {
            return Err(Rejected::Replaces);
        }
        let next = Self::confirmed(policy, known, bytes, |signed| {
            signature.len() == SIGNATURE_BYTES && holds(key, signed, signature)
        })?;
        next.lets_all_in(author, &change.adds).map(Some)
    }

    /// The policy that a change leaves in the group is the only one that the
    /// devices it lets in ever read. So it has to let them in, whoever judges.
    fn lets_all_in(self, author: &Owner, newcomers: &[&Owner]) -> Result<Self, Rejected> {
        let all = newcomers.iter().all(|new| self.policy.lets_in(author, new));
        if all { Ok(self) } else { Err(Rejected::Adds) }
    }

    fn confirmed(
        policy: Policy,
        known: bool,
        bytes: &[u8],
        holds: impl Fn(&[u8]) -> bool,
    ) -> Result<Self, Rejected> {
        let signed = Policy::to_sign(bytes);
        if !holds(&signed) {
            return Err(Rejected::Signature);
        }
        if !known {
            return Err(Rejected::Unknown);
        }
        Ok(Self { policy, digest: sha384(&signed) })
    }
}

/// The policy and its signature.
fn unseal(content: &[u8]) -> Result<(&[u8], &[u8]), Rejected> {
    let (format, rest) = encode::first(content).ok_or(Rejected::Framing)?;
    if format != FORMAT.as_bytes() {
        let ours = format.starts_with(b"agora.policy/");
        return Err(if ours { Rejected::Format } else { Rejected::Framing });
    }
    let [policy, signature] = encode::split(rest).ok_or(Rejected::Framing)?;
    Ok((policy, signature))
}

/// Why a change does not count, or why this client cannot tell. Every reader
/// finds the same reason: the first one that applies, in the order of
/// `docs/policy.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// The author may not let one of these devices in, by the policy in force or
    /// by the one that the change brings.
    Adds,
    /// The author may not remove one of these devices.
    Removes,
    /// The author is not a device of an administrator, and brings a policy.
    Rights,
    /// Another version of the format.
    Format,
    /// Not the list that holds a policy.
    Framing,
    /// Not strict JSON, or a field missing, null or not of its type. Or a home
    /// that is not closed enough for one.
    Malformed,
    /// Confirmed on another device than the one that makes the change, or on
    /// one that the directory does not give to a person, or, for a home, to its
    /// administrator.
    Signer,
    /// The policy of another channel, or one that makes a home of this one, or
    /// of a home something else.
    Channel,
    /// Into `public` or out of it: the log keeps the audience it was made with.
    Class,
    /// None of its administrators has a device in the group.
    Admins,
    /// Not written to take the place of the policy in force.
    Replaces,
    /// A signature that does not hold.
    Signature,
    /// A field that this version does not know.
    Unknown,
}

impl Rejected {
    pub const ALL: [Self; 13] = [
        Self::Adds,
        Self::Removes,
        Self::Rights,
        Self::Format,
        Self::Framing,
        Self::Malformed,
        Self::Signer,
        Self::Channel,
        Self::Class,
        Self::Admins,
        Self::Replaces,
        Self::Signature,
        Self::Unknown,
    ];

    /// Whether the client stops there instead of going on without the change:
    /// one of a later version could count it.
    pub fn pauses(self) -> bool {
        matches!(self, Self::Format | Self::Unknown)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Adds => "adds",
            Self::Removes => "removes",
            Self::Rights => "rights",
            Self::Framing => "framing",
            Self::Format => "format",
            Self::Malformed => "malformed",
            Self::Signer => "signer",
            Self::Channel => "channel",
            Self::Class => "class",
            Self::Admins => "admins",
            Self::Replaces => "replaces",
            Self::Signature => "signature",
            Self::Unknown => "unknown",
        }
    }
}
