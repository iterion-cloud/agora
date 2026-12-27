//! `agora.frame/0`: what the payload of an entry holds, kind by kind, and the
//! bytes its author signs. See `docs/frame.md`.
//!
//! Nothing here checks a signature or opens a message: that takes keys. What
//! passes here is a frame whose signature is worth checking.

use crate::{
    Fields, encode,
    ids::{DeviceId, Digest, EntryNumber, LogId, Payload, RequestId},
    json,
    relay::{Append, Chain, Entry, Kind, Position},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeSet;

/// The first field of a frame.
pub const FORMAT: &str = "agora.frame/0";

/// The first field of what an author signs, or binds to a note.
const ENTRY: &str = "agora.frame/0 entry";

/// An ML-DSA-87 signature.
pub const SIGNATURE_BYTES: usize = 4627;

/// The first bytes of an `MLSMessage` (RFC 9420, section 6): version 1.0, then
/// the type of what follows.
const PRIVATE_MESSAGE: [u8; 4] = [0, 1, 0, 2];
const WELCOME: [u8; 4] = [0, 1, 0, 3];

/// One entry of a log, and the digest of the log up to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub number: EntryNumber,
    pub digest: Digest,
}

/// What an author says beside the content, in clear.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// How far its author had read the organisation's directory.
    pub directory: Point,
    pub detail: Detail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detail {
    Note,
    Change,
    Welcome {
        /// The devices it lets in, each once.
        to: Vec<DeviceId>,
        /// The change that added them.
        change: Point,
    },
    Revocation {
        /// The line of the directory that revokes.
        statement: EntryNumber,
    },
    Checkpoint,
    Join,
}

#[derive(Serialize, Deserialize)]
struct Plain {
    directory: Point,
}

#[derive(Serialize, Deserialize)]
struct Welcome {
    directory: Point,
    to: Vec<DeviceId>,
    change: Point,
}

#[derive(Serialize, Deserialize)]
struct Revocation {
    directory: Point,
    statement: EntryNumber,
}

impl Header {
    /// The header of an entry of this kind.
    pub fn read(kind: Kind, bytes: &[u8]) -> Result<Self, Rejected> {
        fn as_type<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T, Rejected> {
            json::document(bytes).and_then(|d| json::typed(&d)).map_err(|_| Rejected::Header)
        }
        let plain = |detail| as_type(bytes).map(|Plain { directory }| Self { directory, detail });
        match kind {
            Kind::Note => plain(Detail::Note),
            Kind::Change => plain(Detail::Change),
            Kind::Checkpoint => plain(Detail::Checkpoint),
            Kind::Join => plain(Detail::Join),
            Kind::Welcome => {
                let Welcome { directory, to, change } = as_type(bytes)?;
                let each_once = to.iter().collect::<BTreeSet<_>>().len() == to.len();
                if to.is_empty() || !each_once {
                    return Err(Rejected::Header);
                }
                Ok(Self { directory, detail: Detail::Welcome { to, change } })
            }
            Kind::Revocation => {
                let Revocation { directory, statement } = as_type(bytes)?;
                if statement > directory.number {
                    return Err(Rejected::Position);
                }
                Ok(Self { directory, detail: Detail::Revocation { statement } })
            }
            Kind::Statement => Err(Rejected::Kind),
        }
    }

    pub fn write(&self) -> Vec<u8> {
        let directory = self.directory;
        match &self.detail {
            Detail::Note | Detail::Change | Detail::Checkpoint | Detail::Join => {
                serde_json::to_vec(&Plain { directory })
            }
            Detail::Welcome { to, change } => {
                serde_json::to_vec(&Welcome { directory, to: to.clone(), change: *change })
            }
            Detail::Revocation { statement } => {
                serde_json::to_vec(&Revocation { directory, statement: *statement })
            }
        }
        .expect("a header is always JSON")
    }

    pub fn kind(&self) -> Kind {
        match self.detail {
            Detail::Note => Kind::Note,
            Detail::Change => Kind::Change,
            Detail::Welcome { .. } => Kind::Welcome,
            Detail::Revocation { .. } => Kind::Revocation,
            Detail::Checkpoint => Kind::Checkpoint,
            Detail::Join => Kind::Join,
        }
    }

    /// What the header says of the log its entry is in.
    fn agrees(&self, cites: Position) -> bool {
        match self.detail {
            Detail::Welcome { change, .. } if change.number.get() == cites.number.get() => {
                change.digest == cites.digest
            }
            Detail::Welcome { change, .. } => change.number.get() < cites.number.get(),
            _ => true,
        }
    }

    fn holds(&self, content: &[u8]) -> bool {
        match self.detail {
            Detail::Note | Detail::Change => content.starts_with(&PRIVATE_MESSAGE),
            Detail::Welcome { .. } => content.starts_with(&WELCOME),
            Detail::Revocation { .. } | Detail::Checkpoint | Detail::Join => content.is_empty(),
        }
    }
}

/// What an author knows of an entry before the relay numbers it.
#[derive(Clone, Copy, Debug)]
pub struct Envelope<'a> {
    pub log: &'a LogId,
    pub device: &'a DeviceId,
    pub request: &'a RequestId,
    pub cites: Position,
}

impl<'a> Envelope<'a> {
    fn of(log: &'a LogId, e: &'a Entry) -> Self {
        Self { log, device: &e.device, request: &e.request, cites: e.cites }
    }

    /// Ties a header to one entry of one log.
    fn bind(&self, kind: Kind) -> Fields {
        Fields::new(ENTRY)
            .bytes(self.log.as_str().as_bytes())
            .bytes(self.device.as_str().as_bytes())
            .bytes(self.request.as_str().as_bytes())
            .bytes(kind.as_str().as_bytes())
            .number(self.cites.number.get())
            .bytes(self.cites.digest.as_bytes())
    }

    /// The authenticated data of a note, which MLS signs with it.
    pub fn note(&self, directory: Point) -> Vec<u8> {
        let header = Header { directory, detail: Detail::Note };
        self.bind(Kind::Note).bytes(&header.write()).done()
    }

    /// What to sign for an entry of any other kind, once every reader would
    /// take it.
    pub fn draft(self, header: &Header, content: Vec<u8>) -> Result<Draft<'a>, Rejected> {
        let kind = header.kind();
        if kind == Kind::Note {
            return Err(Rejected::Kind);
        }
        let bytes = header.write();
        let header = Header::read(kind, &bytes)?;
        if !from_the_start(self.log, kind, self.cites) || !header.agrees(self.cites) {
            return Err(Rejected::Position);
        }
        if !header.holds(&content) {
            return Err(Rejected::Content);
        }
        let to_sign = self.bind(kind).bytes(&bytes).bytes(&content).done();
        Ok(Draft { envelope: self, kind, header: bytes, content, to_sign })
    }
}

/// A frame that lacks its signature.
#[derive(Clone, Debug)]
pub struct Draft<'a> {
    envelope: Envelope<'a>,
    kind: Kind,
    header: Vec<u8>,
    content: Vec<u8>,
    to_sign: Vec<u8>,
}

impl Draft<'_> {
    pub fn to_sign(&self) -> &[u8] {
        &self.to_sign
    }

    pub fn seal(self, signature: &[u8]) -> Result<Append, Rejected> {
        if signature.len() != SIGNATURE_BYTES {
            return Err(Rejected::Signature);
        }
        let frame =
            Fields::new(FORMAT).bytes(&self.header).bytes(&self.content).bytes(signature).done();
        Ok(Append {
            request: self.envelope.request.clone(),
            kind: self.kind,
            cites: self.envelope.cites,
            payload: Payload::try_from(frame).expect("a frame is never empty"),
        })
    }
}

/// A signed entry, taken apart. Its signature is still to be checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub header: Header,
    pub content: &'a [u8],
    pub signature: &'a [u8],
    /// What `signature` has to cover.
    pub signed: Vec<u8>,
}

impl<'a> Frame<'a> {
    pub fn read(log: &LogId, entry: &'a Entry) -> Result<Self, Rejected> {
        if matches!(entry.kind, Kind::Note | Kind::Statement) {
            return Err(Rejected::Kind);
        }
        cites_the_past(entry)?;
        if !from_the_start(log, entry.kind, entry.cites) {
            return Err(Rejected::Position);
        }
        let (format, rest) = encode::first(entry.payload.as_bytes()).ok_or(Rejected::Framing)?;
        if format != FORMAT.as_bytes() {
            let ours = format.starts_with(b"agora.frame/");
            return Err(if ours { Rejected::Format } else { Rejected::Framing });
        }
        let [bytes, content, signature] = encode::split(rest).ok_or(Rejected::Framing)?;
        let header = Header::read(entry.kind, bytes)?;
        if !header.agrees(entry.cites) {
            return Err(Rejected::Position);
        }
        if !header.holds(content) {
            return Err(Rejected::Content);
        }
        if signature.len() != SIGNATURE_BYTES {
            return Err(Rejected::Signature);
        }
        let signed = Envelope::of(log, entry).bind(entry.kind).bytes(bytes).bytes(content).done();
        Ok(Self { header, content, signature, signed })
    }
}

/// Reads what a note was bound to. `data` is the authenticated data of its MLS
/// message, which counts once MLS has checked the message.
pub fn read_note(log: &LogId, entry: &Entry, data: &[u8]) -> Result<Header, Rejected> {
    if entry.kind != Kind::Note {
        return Err(Rejected::Kind);
    }
    cites_the_past(entry)?;
    if !entry.payload.as_bytes().starts_with(&PRIVATE_MESSAGE) {
        return Err(Rejected::Content);
    }
    let bound = Envelope::of(log, entry).bind(Kind::Note).done();
    let [header] = data.strip_prefix(&bound[..]).and_then(encode::split).ok_or(Rejected::Bound)?;
    Header::read(Kind::Note, header)
}

/// The relay takes an entry that cites itself or a later one. Clients do not.
fn cites_the_past(e: &Entry) -> Result<(), Rejected> {
    if e.cites.number.get() < e.number.get() { Ok(()) } else { Err(Rejected::Position) }
}

/// Who asks to come in has read nothing of the log that it can vouch for: it
/// cites its start, which everyone can compute.
fn from_the_start(log: &LogId, kind: Kind, cites: Position) -> bool {
    kind != Kind::Join || cites == Chain::start(log).position()
}

/// Why a frame is ignored. Every reader finds the same reason: the first one
/// that applies, in the order of `docs/frame.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// Not a kind that is read this way.
    Kind,
    /// A position that contradicts another one of the same entry.
    Position,
    /// Another version of the format.
    Format,
    /// The payload is not a list of four fields.
    Framing,
    Header,
    /// Not the content of this kind.
    Content,
    /// Not the length of a signature.
    Signature,
    /// A note encrypted for another entry, or for another log.
    Bound,
}

impl Rejected {
    pub const ALL: [Self; 8] = [
        Self::Kind,
        Self::Position,
        Self::Format,
        Self::Framing,
        Self::Header,
        Self::Content,
        Self::Signature,
        Self::Bound,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kind => "kind",
            Self::Position => "position",
            Self::Framing => "framing",
            Self::Format => "format",
            Self::Header => "header",
            Self::Content => "content",
            Self::Signature => "signature",
            Self::Bound => "bound",
        }
    }
}
