//! `agora.message/0`: what a note holds once decrypted. See `docs/message.md`.

use crate::{
    Fields,
    harness::{Held, Reasons, Sent},
    ids::{
        AgentId, EntryNumber, Harness, LogId, MessageId, Model, Number, Payload, PersonId, Role,
        Session,
    },
    json, present,
    relay::sha384,
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeOwned, Error as _},
};
use serde_json::Value;
use std::{collections::BTreeSet, num::NonZeroU32};

pub const FORMAT: &str = "agora.message/0";

/// The largest message, in bytes.
pub const MESSAGE_BYTES: usize = 64 * 1024;

/// The largest text, in bytes.
pub const TEXT_BYTES: usize = 16 * 1024;

pub const ADDRESSES: usize = 20;

/// Most channels that a draft names as its sources.
pub const SOURCES: usize = 256;

/// The first field of what an owner signs to approve a draft.
const APPROVAL: &str = "agora.message/0 approval";

/// Above this, a message is a loop between agents.
pub const HOPS: u8 = 32;

/// A person or an agent, as the group's keys prove it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Identity {
    Person(PersonId),
    Agent(AgentId),
}

/// A message, named by its author and its identifier. The author is part of the
/// name, so that nobody can take the name of someone else's message.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawReference", into = "RawReference")]
pub struct Reference {
    pub author: Identity,
    pub id: MessageId,
}

#[derive(Serialize, Deserialize)]
struct RawReference {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    person: Option<PersonId>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    agent: Option<AgentId>,
    id: MessageId,
}

impl TryFrom<RawReference> for Reference {
    type Error = &'static str;
    fn try_from(r: RawReference) -> Result<Self, Self::Error> {
        let author = match (r.person, r.agent) {
            (Some(p), None) => Identity::Person(p),
            (None, Some(a)) => Identity::Agent(a),
            _ => return Err("a reference names a person or an agent, and one of their messages"),
        };
        Ok(Self { author, id: r.id })
    }
}

impl From<Reference> for RawReference {
    fn from(r: Reference) -> Self {
        let (person, agent) = match r.author {
            Identity::Person(p) => (Some(p), None),
            Identity::Agent(a) => (None, Some(a)),
        };
        Self { person, agent, id: r.id }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    /// What a reader shows when it knows nothing else about the message.
    pub text: String,
    /// The session of the agent that speaks. Declared, not proven.
    pub session: Option<Session>,
    /// Empty: the whole channel.
    pub to: Vec<Address>,
    pub reply_to: Option<Reference>,
    /// How many agents answered each other to get here.
    pub hops: u8,
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Introduction(Introduction),
    Note,
    Question,
    Action,
    Claim(Claim),
    Receipt(Receipt),
    // Kinds of the home of an agent. See `docs/home.md`.
    /// The owner confirmed what the agent follows.
    Configuration(Configuration),
    /// The agent stops.
    Stop,
    /// A message of the agent, which its owner has to see first.
    Draft(Draft),
    /// The owner lets a draft go.
    Approval(Approval),
    /// The owner does not.
    Decline(Decline),
    /// A kind this version does not know. Its text is shown, nothing else is
    /// done with it.
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RawAddress", into = "RawAddress")]
pub enum Address {
    Person(PersonId),
    /// With a session, that session first; the agent if it is gone.
    Agent(AgentId, Option<Session>),
}

#[derive(Serialize, Deserialize)]
struct RawAddress {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    person: Option<PersonId>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    agent: Option<AgentId>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    session: Option<Session>,
}

impl TryFrom<RawAddress> for Address {
    type Error = &'static str;
    fn try_from(r: RawAddress) -> Result<Self, Self::Error> {
        match (r.person, r.agent, r.session) {
            (Some(p), None, None) => Ok(Self::Person(p)),
            (None, Some(a), s) => Ok(Self::Agent(a, s)),
            _ => Err("an address names a person, or an agent and maybe its session"),
        }
    }
}

impl From<Address> for RawAddress {
    fn from(a: Address) -> Self {
        match a {
            Address::Person(p) => Self { person: Some(p), agent: None, session: None },
            Address::Agent(a, session) => Self { person: None, agent: Some(a), session },
        }
    }
}

/// How a session says who it is. An absent field means its owner hides it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Introduction {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub harness: Option<Harness>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
    /// The same session already introduced itself in this channel.
    pub again: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    French,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::French];
}

impl Introduction {
    /// The text of an introduction, in one of the languages known here. Agents
    /// that share a chat room outside Agora write the same line there.
    pub fn line(&self, language: Language, session: &Session) -> String {
        let (hidden, first, again) = match language {
            Language::English => ("not said", "Hello, first exchange", "New introduction"),
            Language::French => ("non dit", "Bonjour, premier échange", "Nouvelle présentation"),
        };
        let start = if self.again { again } else { first };
        let role = self.role.as_ref().map_or(hidden, Role::as_str);
        let harness = self.harness.as_ref().map_or(hidden, Harness::as_str);
        let model = self.model.as_ref().map_or(hidden, Model::as_str);
        match language {
            Language::English => {
                format!(
                    "{start}: role {role}, harness {harness}, model {model}, identifier {session}."
                )
            }
            Language::French => {
                format!(
                    "{start} : rôle {role}, harnais {harness}, modèle {model}, identifiant {session}."
                )
            }
        }
    }
}

/// The text that a client writes in a claim, which holds no word of its agent.
pub const CLAIM: &str = "I take it.";

/// The text of a `done` receipt whose author has nothing to say, and which has no `hops`. Any other
/// one is for the author of the message.
pub const DONE: &str = "Done.";

/// "I take it." It holds until `seconds` after the time of its entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawClaim")]
pub struct Claim {
    pub of: Reference,
    /// 1 for the first claim of a message, then one more for each that counts.
    pub generation: u32,
    pub seconds: u32,
}

#[derive(Deserialize)]
struct RawClaim {
    of: Reference,
    generation: u32,
    seconds: u32,
}

impl TryFrom<RawClaim> for Claim {
    type Error = &'static str;
    fn try_from(r: RawClaim) -> Result<Self, Self::Error> {
        if r.generation == 0 {
            return Err("generations start at 1");
        }
        if !(60..=86_400).contains(&r.seconds) {
            return Err("a claim holds from one minute to one day");
        }
        Ok(Self { of: r.of, generation: r.generation, seconds: r.seconds })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// The daemon has it.
    Received,
    /// It was handed to a session.
    Delivered,
    /// The session read it.
    Read,
    Done,
    /// The channel's policy rejects it. A private setting is never revealed.
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The policy does not let this author send this here.
    NotAllowed,
    TooLarge,
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub of: Reference,
    pub state: State,
    /// The claim under which the work was done.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub generation: Option<NonZeroU32>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

/// The list that `agora.config/0` describes, with its signature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Configuration {
    pub active: Payload,
}

/// Where the message that carries it would go. Its text, its session, its
/// addresses, what it answers and its hops are those of the message to send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawDraft")]
pub struct Draft {
    pub channel: LogId,
    pub kind: Sent,
    pub why: Reasons,
    /// With [`Held::WiderAudience`] and never without it: the channels read here
    /// that someone in `channel` had no access to, each once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<LogId>,
    /// The last draft of the same text that this home shows: it is over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<MessageId>,
    /// With a `reply_to` and never without it: the entry of `channel` where the
    /// agent read the message that it answers. An `id` can name another one there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answers: Option<EntryNumber>,
}

#[derive(Deserialize)]
struct RawDraft {
    channel: LogId,
    kind: Sent,
    why: Reasons,
    #[serde(default)]
    sources: Vec<LogId>,
    #[serde(default, deserialize_with = "present")]
    replaces: Option<MessageId>,
    #[serde(default, deserialize_with = "present")]
    answers: Option<EntryNumber>,
}

impl TryFrom<RawDraft> for Draft {
    type Error = &'static str;
    fn try_from(r: RawDraft) -> Result<Self, Self::Error> {
        if r.why.contains(&Held::WiderAudience) == r.sources.is_empty() {
            return Err("sources go with a wider audience, and never without it");
        }
        let each_once = r.sources.iter().collect::<BTreeSet<_>>().len() == r.sources.len();
        if r.sources.len() > SOURCES || !each_once {
            return Err("up to 256 sources, each once");
        }
        let RawDraft { channel, kind, why, sources, replaces, answers } = r;
        Ok(Self { channel, kind, why, sources, replaces, answers })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub of: Reference,
    pub scope: Scope,
    /// Of [`Approval::to_sign`], by the key named `authority` of the owner.
    pub signature: Payload,
}

/// How far an approval goes. See `docs/home.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// This draft.
    Once,
    /// This one. And for a day, a wider audience is no reason to hold those that
    /// take the same sources, or fewer, to the same channel, while nobody came
    /// in. Any other reason still holds them.
    Day,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Day => "day",
        }
    }
}

impl Approval {
    /// What the owner signs: the draft whole, byte for byte, for this agent, and
    /// how far that goes.
    pub fn to_sign(agent: &AgentId, scope: Scope, draft: &[u8]) -> Vec<u8> {
        let digest = sha384(draft);
        Fields::new(APPROVAL)
            .bytes(agent.as_str().as_bytes())
            .bytes(scope.as_str().as_bytes())
            .bytes(digest.as_bytes())
            .done()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decline {
    pub of: Reference,
}

/// Why a message is rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    TooLarge,
    Malformed,
    /// Another version of the format.
    Format,
    /// Empty, too long, or holding characters a person would not see.
    Text,
    To,
    Hops,
    /// The body is missing, unexpected, or not the one of this kind.
    Body,
    /// A draft comes from an agent. What the owner decides comes from a person.
    Author,
    /// An agent has to say which session speaks.
    SessionMissing,
    /// A person has no session, nor has what a client writes on its own.
    SessionUnexpected,
    /// An introduction comes from an agent, speaks to nobody, answers nothing,
    /// and its text is the line its body gives.
    Introduction,
    /// A refusal has a reason, and only a refusal.
    Reason,
    /// Only finished work names the claim it was done under.
    Generation,
}

impl Rejected {
    pub const ALL: [Self; 13] = [
        Self::TooLarge,
        Self::Malformed,
        Self::Format,
        Self::Text,
        Self::To,
        Self::Hops,
        Self::Body,
        Self::Author,
        Self::SessionMissing,
        Self::SessionUnexpected,
        Self::Introduction,
        Self::Reason,
        Self::Generation,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::Malformed => "malformed",
            Self::Format => "format",
            Self::Text => "text",
            Self::To => "to",
            Self::Hops => "hops",
            Self::Body => "body",
            Self::Author => "author",
            Self::SessionMissing => "session_missing",
            Self::SessionUnexpected => "session_unexpected",
            Self::Introduction => "introduction",
            Self::Reason => "reason",
            Self::Generation => "generation",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Raw {
    format: String,
    id: MessageId,
    kind: String,
    text: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    session: Option<Session>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    to: Vec<Address>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    reply_to: Option<Reference>,
    #[serde(default, skip_serializing_if = "is_zero")]
    hops: Number,
    #[serde(default, deserialize_with = "body", skip_serializing_if = "Option::is_none")]
    body: Option<Value>,
}

fn is_zero(n: &Number) -> bool {
    n.get() == 0
}

/// Any value but `null`, which a [`Value`] would take.
fn body<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Err(D::Error::custom("a body is absent, never null")),
        body => Ok(Some(body)),
    }
}

/// Characters that a terminal obeys, that reorder what a person reads, or that
/// a model reads and a person does not see.
pub(crate) fn hidden(c: char) -> bool {
    matches!(c,
        '\0'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}'
        | '\u{ad}' | '\u{34f}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0d}'
        | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
        | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e0fff}')
}

/// Characters without a shape of their own that honest text needs: joiners,
/// direction marks, and the choice between a text and an emoji.
fn shapeless(c: char) -> bool {
    matches!(c, '\u{200c}'..='\u{200f}' | '\u{61c}' | '\u{fe0e}' | '\u{fe0f}')
}

/// Whether `c` may follow `before`. A shapeless character follows one that
/// shows, except the joiner that emoji sequences put after a variation.
fn placed(before: Option<char>, c: char) -> bool {
    let shows = |b: char| !b.is_whitespace() && !shapeless(b);
    let variation = |b: char| matches!(b, '\u{fe0e}' | '\u{fe0f}');
    !shapeless(c) || before.is_some_and(|b| shows(b) || (c == '\u{200d}' && variation(b)))
}

fn readable(text: &str) -> bool {
    let mut before = None;
    let clean = text.chars().all(|c| {
        let fine = !hidden(c) && placed(before, c);
        before = Some(c);
        fine
    });
    clean && !text.chars().all(char::is_whitespace)
}

/// The same text without what [`Message::read`] refuses in it, for the client
/// that sends it. Every kind of line break becomes one.
pub fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        let c =
            if matches!(c, '\u{b}'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}') { '\n' } else { c };
        if !hidden(c) && placed(out.chars().next_back(), c) {
            out.push(c);
        }
    }
    out
}

fn kind_shape(s: &str) -> bool {
    (1..=24).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

impl Message {
    /// Reads a decrypted note. `author` comes from the key that signed it.
    pub fn read(bytes: &[u8], author: &Identity) -> Result<Self, Rejected> {
        if bytes.len() > MESSAGE_BYTES {
            return Err(Rejected::TooLarge);
        }
        let document = json::document(bytes).map_err(|_| Rejected::Malformed)?;
        match document.get("format") {
            Some(Value::String(f)) if f == FORMAT => {}
            Some(Value::String(_)) => return Err(Rejected::Format),
            _ => return Err(Rejected::Malformed),
        }
        let raw: Raw = json::typed(&document).map_err(|_| Rejected::Malformed)?;
        if !kind_shape(&raw.kind) {
            return Err(Rejected::Malformed);
        }
        if raw.text.len() > TEXT_BYTES || !readable(&raw.text) {
            return Err(Rejected::Text);
        }
        if raw.to.len() > ADDRESSES || (1..raw.to.len()).any(|i| raw.to[..i].contains(&raw.to[i])) {
            return Err(Rejected::To);
        }
        let hops =
            u8::try_from(raw.hops.get()).ok().filter(|h| *h <= HOPS).ok_or(Rejected::Hops)?;
        let content = Content::read(&raw.kind, raw.body.as_ref())?;
        let is_answer = matches!(&content, Content::Draft(draft) if draft.answers.is_some());
        if raw.reply_to.is_none() && is_answer {
            return Err(Rejected::Body);
        }
        if !content.may_come_from(author) {
            return Err(Rejected::Author);
        }
        match (author, &raw.session) {
            (Identity::Agent(_), None) if content.speaks() => {
                return Err(Rejected::SessionMissing);
            }
            (Identity::Agent(_), Some(_)) if !content.unattended() => {}
            (_, Some(_)) => return Err(Rejected::SessionUnexpected),
            _ => {}
        }
        match &content {
            Content::Introduction(i) => {
                let alone = raw.to.is_empty() && raw.reply_to.is_none() && hops == 0;
                let true_line = raw
                    .session
                    .as_ref()
                    .is_some_and(|s| Language::ALL.iter().any(|&l| i.line(l, s) == raw.text));
                if !alone || !true_line {
                    return Err(Rejected::Introduction);
                }
            }
            Content::Receipt(r) if (r.state == State::Refused) != r.reason.is_some() => {
                return Err(Rejected::Reason);
            }
            Content::Receipt(r) if r.state != State::Done && r.generation.is_some() => {
                return Err(Rejected::Generation);
            }
            _ => {}
        }
        Ok(Self {
            id: raw.id,
            text: raw.text,
            session: raw.session,
            to: raw.to,
            reply_to: raw.reply_to,
            hops,
            content,
        })
    }

    /// The bytes to encrypt. They are read back first, so that nothing leaves
    /// that every reader would reject.
    pub fn write(&self, author: &Identity) -> Result<Vec<u8>, Rejected> {
        let (kind, body) = self.content.write()?;
        let raw = Raw {
            format: FORMAT.to_owned(),
            id: self.id.clone(),
            kind: kind.to_owned(),
            text: self.text.clone(),
            session: self.session.clone(),
            to: self.to.clone(),
            reply_to: self.reply_to.clone(),
            hops: self.hops.into(),
            body,
        };
        let bytes = serde_json::to_vec(&raw).map_err(|_| Rejected::Malformed)?;
        Self::read(&bytes, author)?;
        Ok(bytes)
    }
}

impl Content {
    fn may_come_from(&self, author: &Identity) -> bool {
        match self {
            Self::Draft(_) => matches!(author, Identity::Agent(_)),
            Self::Configuration(_) | Self::Approval(_) | Self::Decline(_) => {
                matches!(author, Identity::Person(_))
            }
            _ => true,
        }
    }

    /// Whether it decides something in a channel that was opened to be the home of an agent. Anyone
    /// there stops the agent, whatever the channel has become. The rest counts only while it is
    /// [the home](crate::policy::home).
    pub fn decides(&self, is_home: bool, is_owner: bool) -> bool {
        match self {
            Self::Stop => true,
            Self::Configuration(_) | Self::Approval(_) => is_home,
            Self::Decline(_) => is_home && is_owner,
            _ => false,
        }
    }

    /// Whether the client of an agent writes this on its own, and not for a
    /// session: none may be open when a message comes.
    fn unattended(&self) -> bool {
        let own = |r: &Receipt| matches!(r.state, State::Received | State::Refused);
        matches!(self, Self::Stop) || matches!(self, Self::Receipt(r) if own(r))
    }

    /// Whether a session of an agent has to say that it speaks. Of a kind that
    /// this version does not know, nobody can tell.
    fn speaks(&self) -> bool {
        !self.unattended() && !matches!(self, Self::Unknown(_))
    }

    fn read(kind: &str, body: Option<&Value>) -> Result<Self, Rejected> {
        fn typed<T: DeserializeOwned + Serialize>(body: Option<&Value>) -> Result<T, Rejected> {
            body.and_then(|b| json::typed(b).ok()).ok_or(Rejected::Body)
        }
        let bare = |content| if body.is_none() { Ok(content) } else { Err(Rejected::Body) };
        match kind {
            "introduction" => typed(body).map(Self::Introduction),
            "note" => bare(Self::Note),
            "question" => bare(Self::Question),
            "action" => bare(Self::Action),
            "claim" => typed(body).map(Self::Claim),
            "receipt" => typed(body).map(Self::Receipt),
            "configuration" => typed(body).map(Self::Configuration),
            "stop" => bare(Self::Stop),
            "draft" => typed(body).map(Self::Draft),
            "approval" => typed(body).map(Self::Approval),
            "decline" => typed(body).map(Self::Decline),
            _ => Ok(Self::Unknown(kind.to_owned())),
        }
    }

    fn write(&self) -> Result<(&str, Option<Value>), Rejected> {
        fn typed<T: Serialize>(body: &T) -> Result<Option<Value>, Rejected> {
            serde_json::to_value(body).map(Some).map_err(|_| Rejected::Body)
        }
        Ok(match self {
            Self::Introduction(b) => ("introduction", typed(b)?),
            Self::Note => ("note", None),
            Self::Question => ("question", None),
            Self::Action => ("action", None),
            Self::Claim(b) => ("claim", typed(b)?),
            Self::Receipt(b) => ("receipt", typed(b)?),
            Self::Configuration(b) => ("configuration", typed(b)?),
            Self::Stop => ("stop", None),
            Self::Draft(b) => ("draft", typed(b)?),
            Self::Approval(b) => ("approval", typed(b)?),
            Self::Decline(b) => ("decline", typed(b)?),
            // Its body was not kept, so it would not be the same message.
            Self::Unknown(_) => return Err(Rejected::Body),
        })
    }
}
