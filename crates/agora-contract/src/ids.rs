//! Identifiers, digests and numbers: what each may look like.

use crate::message::hidden;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::fmt;

/// The text does not have the shape its type asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape(&'static str);

impl fmt::Display for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "expected {}", self.0)
    }
}

impl std::error::Error for Shape {}

macro_rules! text {
    ($(#[$doc:meta])* $name:ident, $shape:expr, $check:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = Shape;
            fn try_from(s: String) -> Result<Self, Shape> {
                let check: fn(&str) -> bool = $check;
                if check(&s) { Ok(Self(s)) } else { Err(Shape($shape)) }
            }
        }

        impl TryFrom<&str> for $name {
            type Error = Shape;
            fn try_from(s: &str) -> Result<Self, Shape> {
                Self::try_from(s.to_owned())
            }
        }

        impl From<$name> for String {
            fn from(v: $name) -> String {
                v.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 16 random bytes in lower-case hexadecimal.
const ID: &str = "32 lower-case hexadecimal digits";

fn id(s: &str) -> bool {
    hex(s, 32)
}

text!(
    /// One log of the relay. Drawn at random and never given again.
    LogId,
    ID,
    id
);
text!(
    /// One device of a person, or one agent's daemon.
    DeviceId,
    ID,
    id
);
text!(
    /// Chosen by a device for one append or one take, so that a retry is
    /// recognised.
    RequestId,
    ID,
    id
);
text!(
    /// Chosen by the author of a message. It survives a second encryption,
    /// which changes the request.
    MessageId,
    ID,
    id
);
text!(PersonId, ID, id);
text!(
    /// What people and agents type to say which channel. The alphabet has no two
    /// letters that look alike and nothing to quote.
    ChannelName,
    "1 to 32 lower-case letters, digits or `-`, starting with a letter",
    |s| (1..=32).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
);
text!(
    /// How a client calls a channel to its agent: the name, and the start of the
    /// identifier when two channels have the same name.
    ChannelLabel,
    "the name of a channel, then `.` and 4 to 32 hexadecimal digits when two have it",
    |s| {
        let (name, start) = s.split_once('.').unwrap_or((s, "0000"));
        ChannelName::try_from(name).is_ok()
            && (4..=32).contains(&start.len())
            && hex(start, start.len())
    }
);
text!(
    /// How a client calls a message to its agent: the label of its channel and its
    /// number in the log. An agent repeats it and draws nothing from it.
    MessageName,
    "the label of a channel, then `#` and a number",
    |s| s.split_once('#').is_some_and(|(channel, number)| {
        ChannelLabel::try_from(channel).is_ok()
            && (1..=16).contains(&number.len())
            && number.bytes().all(|b| b.is_ascii_digit())
            && !number.starts_with('0')
    })
);
text!(
    /// How a client calls someone to its agent. An agent repeats it and draws
    /// nothing from it.
    Address,
    "1 to 64 lower-case letters, digits, `.`, `-` or `/`, starting with a letter or a digit",
    |s| (1..=64).contains(&s.len())
        && !s.starts_with(['.', '-', '/'])
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-/".contains(&b))
);
text!(
    /// Who speaks, or who is spoken to: someone, or one session of an agent.
    Party,
    "an address, then `:` and a session when it is one of an agent",
    |s| match s.split_once(':') {
        Some((who, session)) =>
            Address::try_from(who).is_ok() && Session::try_from(session).is_ok(),
        None => Address::try_from(s).is_ok(),
    }
);
text!(
    /// Chosen by an agent for one message, so that a second call writes nothing
    /// twice.
    Key,
    "1 to 32 lower-case letters, digits or `-`, starting with a letter or a digit",
    |s| (1..=32).contains(&s.len())
        && !s.starts_with('-')
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
);
text!(
    /// The name an owner gives to someone, for their own agents only.
    Nickname,
    "1 to 24 lower-case letters, digits or `-`, starting with a letter",
    |s| Topic::try_from(s).is_ok()
);
text!(
    /// A program that runs agents, as its adapter calls itself: `claude-code`. The
    /// agent does not choose it.
    Program,
    "1 to 24 lower-case letters, digits or `-`, starting with a letter",
    |s| Topic::try_from(s).is_ok()
);
text!(
    /// A folder of the owner's machine, and all that is under it.
    Folder,
    "a path from `/` or `~/`, without `.`, `..`, empty parts or characters that do not show",
    |s| s.chars().count() <= 1024
        && !s.chars().any(|c| c.is_control() || hidden(c))
        && s.strip_prefix('~')
            .unwrap_or(s)
            .strip_prefix('/')
            .is_some_and(|path| path.split('/').all(|part| !matches!(part, "" | "." | "..")))
);
text!(
    /// The word that starts the identifier of a session.
    Topic,
    "1 to 24 lower-case letters, digits or `-`, starting with a letter",
    |s| (1..=24).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
);
text!(AgentId, ID, id);
text!(
    /// An account of the server that hosts the relay. Agora gives it no
    /// meaning.
    AccountId,
    "1 to 64 letters, digits, `-` or `_`",
    |s| (1..=64).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
);
text!(
    /// One session of an agent: a short public word, then 4 random characters.
    Session,
    "a word of 1 to 24 characters, `-`, then 4 lower-case letters or digits",
    |s| s.is_ascii()
        && s.len().checked_sub(5).is_some_and(|cut| {
            let (word, tail) = s.split_at(cut);
            let small = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
            (1..=24).contains(&word.len())
                && word.as_bytes()[0].is_ascii_lowercase()
                && word.bytes().all(|b| small(b) || b == b'-')
                && tail.as_bytes()[0] == b'-'
                && tail.bytes().skip(1).all(small)
        })
);
/// A Latin letter, with or without its accent, or a digit. The ranges are written
/// out because what counts as a letter changes from one version of Unicode to the
/// next, and every implementation has to take the same ones.
fn latin(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, 'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ſ')
}

text!(
    /// What a session is there for, in a few words that every member reads.
    Role,
    "1 to 40 Latin letters, digits, spaces, `_`, `'`, `’` or `-`, starting with a letter or a digit",
    |s| s.chars().count() <= 40
        && s.chars().next().is_some_and(latin)
        && s.chars().all(|c| latin(c) || " _'’-".contains(c))
);
text!(
    /// The program that runs an agent, without its version.
    Harness,
    "1 to 30 letters, digits, spaces, `.`, `_` or `-`, starting with a letter or a digit",
    |s| s.len() <= 30
        && s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b" ._-".contains(&b))
);
text!(
    /// The model, under the name its provider serves it.
    Model,
    "1 to 60 letters, digits, `.`, `_`, `/`, `:` or `-`, starting with a letter or a digit",
    |s| s.len() <= 60
        && s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._/:-".contains(&b))
);

/// A SHA-384 digest, in 96 lower-case hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Digest([u8; 48]);

impl Digest {
    pub fn as_bytes(&self) -> &[u8; 48] {
        &self.0
    }
}

impl From<[u8; 48]> for Digest {
    fn from(b: [u8; 48]) -> Self {
        Self(b)
    }
}

impl TryFrom<String> for Digest {
    type Error = Shape;
    fn try_from(s: String) -> Result<Self, Shape> {
        if !hex(&s, 96) {
            return Err(Shape("96 lower-case hexadecimal digits"));
        }
        let digit = |b: u8| if b.is_ascii_digit() { b - b'0' } else { b - b'a' + 10 };
        let mut out = [0; 48];
        for (o, [high, low]) in out.iter_mut().zip(s.as_bytes().as_chunks::<2>().0) {
            *o = digit(*high) << 4 | digit(*low);
        }
        Ok(Self(out))
    }
}

impl From<Digest> for String {
    fn from(d: Digest) -> String {
        d.to_string()
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// A whole number that every JSON reader holds exactly, JavaScript included.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(try_from = "u64", into = "u64")]
pub struct Number(u64);

impl Number {
    pub const MAX: u64 = (1 << 53) - 1;

    pub fn get(self) -> u64 {
        self.0
    }
}

impl TryFrom<u64> for Number {
    type Error = Shape;
    fn try_from(n: u64) -> Result<Self, Shape> {
        if n <= Self::MAX { Ok(Self(n)) } else { Err(Shape("a whole number up to 2^53 - 1")) }
    }
}

impl From<u8> for Number {
    fn from(n: u8) -> Self {
        Self(n.into())
    }
}

impl From<Number> for u64 {
    fn from(n: Number) -> u64 {
        n.0
    }
}

/// The number of an entry. Entries start at 1; a [`Number`] also counts from 0,
/// where nothing was read or written yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct EntryNumber(u64);

impl EntryNumber {
    pub fn get(self) -> u64 {
        self.0
    }
}

impl TryFrom<u64> for EntryNumber {
    type Error = Shape;
    fn try_from(n: u64) -> Result<Self, Shape> {
        if n == 0 { Err(Shape("a number from 1")) } else { Number::try_from(n).map(|n| Self(n.0)) }
    }
}

impl From<EntryNumber> for u64 {
    fn from(n: EntryNumber) -> u64 {
        n.0
    }
}

impl From<EntryNumber> for Number {
    fn from(n: EntryNumber) -> Self {
        Self(n.0)
    }
}

/// Bytes the relay carries without reading them: standard base64, padded, with
/// exactly one spelling per content. Never empty.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Payload(Vec<u8>);

impl Payload {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl TryFrom<Vec<u8>> for Payload {
    type Error = Shape;
    fn try_from(b: Vec<u8>) -> Result<Self, Shape> {
        if b.is_empty() { Err(Shape("at least one byte")) } else { Ok(Self(b)) }
    }
}

impl TryFrom<String> for Payload {
    type Error = Shape;
    fn try_from(s: String) -> Result<Self, Shape> {
        STANDARD.decode(s).map_err(|_| Shape("padded standard base64")).and_then(Self::try_from)
    }
}

impl From<Payload> for String {
    fn from(p: Payload) -> String {
        STANDARD.encode(p.0)
    }
}

impl fmt::Debug for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Payload({} bytes)", self.0.len())
    }
}
