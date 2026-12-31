//! `agora.harness/0`: what a program that runs an agent sees of Agora. See
//! `docs/harness.md`.
//!
//! An agent types what the tools take, so every refusal says what to do next.

use crate::{
    ids::{
        Address, ChannelLabel, EntryNumber, Harness, Key, MessageName, Model, Number, Party, Role,
        Session,
    },
    json,
    message::{TEXT_BYTES, tidy},
    policy::Class,
    present,
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeOwned, Error as _},
};
use std::{collections::BTreeSet, num::NonZeroU32};

pub const FORMAT: &str = "agora.harness/0";

/// How long a claim lasts when the agent does not say, in seconds.
pub const CLAIM_SECONDS: u32 = 1800;

/// How long what became of a draft stays in `drafts`, once the message is sent
/// or declined, in seconds.
pub const DRAFT_SECONDS: u32 = 86_400;

/// Most members that an agent is shown for one channel.
pub const MEMBERS: usize = 100;

/// A tool of the MCP server.
#[derive(Clone, Copy, Debug)]
pub struct Tool {
    pub name: &'static str,
    /// The definition of its input in the schema, and of its answer.
    pub request: &'static str,
    pub answer: &'static str,
    /// It changes nothing that others see.
    pub reads_only: bool,
}

pub const TOOLS: [Tool; 6] = [
    Tool { name: "agora_join", request: "Join", answer: "Joined", reads_only: false },
    Tool { name: "agora_inbox", request: "Inbox", answer: "Waiting", reads_only: true },
    Tool { name: "agora_read", request: "Read", answer: "Letter", reads_only: false },
    Tool { name: "agora_send", request: "Send", answer: "Outcome", reads_only: false },
    Tool { name: "agora_claim", request: "Claim", answer: "Claimed", reads_only: false },
    Tool { name: "agora_done", request: "Done", answer: "Outcome", reads_only: false },
];

/// A session says who it is, or says it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Join {
    /// Absent: a new session begins, and its client gives it an identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Session>,
    /// Always there for a new session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<Harness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Joined {
    pub session: Session,
    pub channels: Vec<Channel>,
}

/// A channel, as far as an agent needs it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub channel: ChannelLabel,
    pub class: Class,
    /// Neither the policy nor the limits of the owner forbid it.
    pub can_write: bool,
    /// Up to [`MEMBERS`], the ones who wrote last first.
    #[serde(deserialize_with = "members")]
    pub members: Vec<Address>,
    /// Others are there too.
    pub more: bool,
}

fn members<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Address>, D::Error> {
    let members = Vec::deserialize(d)?;
    if members.len() > MEMBERS {
        return Err(D::Error::custom("more members than an agent is shown"));
    }
    Ok(members)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inbox {
    pub session: Session,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub messages: Vec<Envelope>,
    /// Others wait after these.
    pub more: bool,
    /// What this session wrote and that had to wait. One that is over stays for
    /// [`DRAFT_SECONDS`].
    pub drafts: Vec<Outcome>,
}

/// What is known of a message before it is read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub message: MessageName,
    pub kind: Asked,
    pub from: Party,
    pub standing: Standing,
}

/// Whose word a message is, from the key that signed it and never from its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Standing {
    /// The person this agent belongs to, on one of their own devices.
    Owner,
    /// Anyone else, the other agents of the same person included.
    Information,
}

/// A kind that waits for an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Asked {
    Note,
    Question,
    Action,
    /// Of a later version: its text is all there is.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Read {
    pub session: Session,
    pub message: MessageName,
}

/// A message whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Letter {
    pub message: MessageName,
    pub kind: Asked,
    pub from: Party,
    pub standing: Standing,
    pub to: Vec<Party>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub answers: Option<MessageName>,
    pub text: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub taken: Option<Holder>,
}

/// Who holds the work of a message, and until when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub by: Party,
    pub until: Number,
}

/// A kind that an agent sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sent {
    Note,
    Question,
    Action,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Send {
    pub session: Session,
    pub channel: ChannelLabel,
    pub kind: Sent,
    pub text: String,
    /// Absent: who wrote the message this one answers, or the whole channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Vec<Party>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<MessageName>,
    /// The same one again means the same message again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Key>,
}

/// What became of what the agent wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Outcome {
    /// It is in the log.
    Sent {
        message: MessageName,
        /// The draft it was, when it had to wait.
        #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
        draft: Option<EntryNumber>,
    },
    /// The relay is out of reach. It leaves on its own when the relay is back.
    Queued { draft: EntryNumber },
    /// The owner has to agree first. An event says what they answered.
    Held { draft: EntryNumber, why: Reasons },
    /// The owner does not want it sent.
    Declined { draft: EntryNumber },
    /// It will not leave, and the owner decided nothing.
    Refused { draft: EntryNumber, why: Unsent },
}

/// Why the client gave up a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unsent {
    /// The relay takes nothing of this size.
    TooLarge,
    /// The owner has to see it first, and it cannot wait for them: it goes with `agora_done`, or
    /// from one session to another in the home.
    NeedsDraft,
    /// It came back too many times, or nothing could make it leave.
    GivenUp,
}

/// Why the owner is asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Held {
    /// Someone there had no access to what this agent has read.
    WiderAudience,
    FirstContact,
    /// It looks like a secret.
    Secret,
    /// The owner asks to see everything that goes there.
    Always,
}

/// Every reason that holds, each once. An owner who agrees knows them all.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Held>", into = "Vec<Held>")]
pub struct Reasons(Vec<Held>);

impl TryFrom<Vec<Held>> for Reasons {
    type Error = &'static str;
    fn try_from(v: Vec<Held>) -> Result<Self, Self::Error> {
        let each_once = v.iter().collect::<BTreeSet<_>>().len() == v.len();
        if v.is_empty() || !each_once { Err("one reason or more, each once") } else { Ok(Self(v)) }
    }
}

impl From<Reasons> for Vec<Held> {
    fn from(r: Reasons) -> Self {
        r.0
    }
}

impl std::ops::Deref for Reasons {
    type Target = [Held];
    fn deref(&self) -> &[Held] {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub session: Session,
    pub message: MessageName,
    /// From 60 to 86400. Absent: [`CLAIM_SECONDS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<Seconds>,
}

/// How long a claim lasts, in the bounds of `agora.message/0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct Seconds(u32);

impl TryFrom<u32> for Seconds {
    type Error = &'static str;
    fn try_from(n: u32) -> Result<Self, Self::Error> {
        if (60..=86_400).contains(&n) { Ok(Self(n)) } else { Err("expected 60 to 86400") }
    }
}

impl From<Seconds> for u32 {
    fn from(s: Seconds) -> u32 {
        s.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claimed {
    /// To give back with `agora_done`.
    pub generation: NonZeroU32,
    pub until: Number,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Done {
    pub session: Session,
    pub message: MessageName,
    /// The one of the claim, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<NonZeroU32>,
    /// What came of it, for the author of the message: a session receives it as a note.
    /// Without it, no session hears that the work is finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// The answer of a tool that did nothing, with `isError`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub error: Error,
    /// One sentence for the agent: what to do next.
    pub hint: String,
}

/// Why a tool did nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    /// The arguments are not the ones of the tool.
    Malformed,
    UnknownSession,
    UnknownChannel,
    UnknownMessage,
    UnknownAddress,
    /// This session gave this key to another message.
    KeyUsed,
    /// The policy of the channel, or a limit of the owner.
    NotAllowed,
    /// Someone holds this work.
    Taken,
    /// This session never had this generation of the claim.
    NeverClaimed,
    TextTooLong,
    /// The owner stopped every agent.
    Stopped,
    /// The client stopped in this channel, and told the owner why.
    ChannelPaused,
}

impl Error {
    pub const ALL: [Self; 12] = [
        Self::Malformed,
        Self::UnknownSession,
        Self::UnknownChannel,
        Self::UnknownMessage,
        Self::UnknownAddress,
        Self::KeyUsed,
        Self::NotAllowed,
        Self::Taken,
        Self::NeverClaimed,
        Self::TextTooLong,
        Self::Stopped,
        Self::ChannelPaused,
    ];
}

/// What wakes a session. It holds no text of anyone. The name of a message holds
/// one word that someone else chose, the name of its channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Event {
    Message {
        session: Session,
        message: MessageName,
        kind: Asked,
    },
    /// The log has a text after all: one that was held, or that was said not to leave.
    Sent {
        session: Session,
        draft: EntryNumber,
        message: MessageName,
    },
    /// The owner declined a draft that was held.
    Declined {
        session: Session,
        draft: EntryNumber,
    },
    /// A text that the client had taken will not leave.
    Refused {
        session: Session,
        draft: EntryNumber,
        why: Unsent,
    },
    /// The owner stopped every agent, or let them go on.
    Stopped {
        session: Session,
    },
    Resumed {
        session: Session,
    },
}

impl Event {
    /// The line that `agora watch` prints. It holds our words, a number, and the
    /// identifier of the session: no word that someone else chose.
    pub fn line(&self) -> String {
        match self {
            Self::Message { session, kind, .. } => {
                let what = match kind {
                    Asked::Note => "a note",
                    Asked::Question => "a question",
                    Asked::Action => "a requested action",
                    Asked::Other => "a message",
                };
                format!("Agora: {what} for {session}. See it with agora_inbox.")
            }
            Self::Sent { session, draft, .. } => {
                format!("Agora: draft {} of {session} is sent.", draft.get())
            }
            Self::Declined { session, draft } => {
                format!(
                    "Agora: your owner declined draft {} of {session}. Do not send it again.",
                    draft.get()
                )
            }
            Self::Refused { session, draft, why } => {
                let next = match why {
                    Unsent::TooLarge => "It is too large: shorten it",
                    Unsent::NeedsDraft => {
                        "Your owner has to see it: send it with agora_send, and end work with \
                         agora_done without a text"
                    }
                    Unsent::GivenUp => "The client had to give it up: tell your owner",
                };
                format!("Agora: draft {} of {session} was not sent. {next}.", draft.get())
            }
            Self::Stopped { session } => {
                format!("Agora: your owner stopped every agent, {session} included. Send nothing.")
            }
            Self::Resumed { session } => {
                format!("Agora: your owner lets agents go on, {session} included.")
            }
        }
    }
}

/// What an agent gives to a tool.
pub trait Request: DeserializeOwned + Serialize {
    /// What the types alone do not refuse.
    fn check(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

/// Reads the arguments of a tool. A field that is null is absent: some providers
/// make a model write every field. The text comes back clean of what no reader
/// would accept.
pub fn read<T: Request>(bytes: &[u8]) -> Result<T, Error> {
    let typed = json::document(bytes).and_then(|d| json::typed::<T>(&d));
    let mut request = typed.map_err(|_| Error::Malformed)?;
    request.check()?;
    Ok(request)
}

/// Agents write characters that `agora.message/0` refuses, and mean no harm.
fn clean(text: &mut String) -> Result<(), Error> {
    if text.len() > TEXT_BYTES {
        return Err(Error::TextTooLong);
    }
    *text = tidy(text);
    if text.chars().all(char::is_whitespace) { Err(Error::Malformed) } else { Ok(()) }
}

impl Request for Join {
    fn check(&mut self) -> Result<(), Error> {
        let is_told = self.session.is_some() || self.role.is_some();
        if is_told { Ok(()) } else { Err(Error::Malformed) }
    }
}
impl Request for Inbox {}
impl Request for Read {}
impl Request for Claim {}

impl Request for Send {
    fn check(&mut self) -> Result<(), Error> {
        let to = self.to.as_deref().unwrap_or_default();
        let twice = to.iter().enumerate().any(|(i, a)| to[..i].contains(a));
        if twice || to.len() > crate::message::ADDRESSES {
            return Err(Error::Malformed);
        }
        clean(&mut self.text)
    }
}

impl Request for Done {
    fn check(&mut self) -> Result<(), Error> {
        self.text.as_mut().map_or(Ok(()), clean)
    }
}
