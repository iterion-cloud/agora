//! `agora.relay/0`: what a client and a relay say to each other over HTTP, and
//! the digest chain that clients compute over a log. See `docs/relay.md`.

use crate::{
    Fields, Malformed,
    ids::{AccountId, DeviceId, Digest, EntryNumber, LogId, Number, Payload, RequestId},
    json, present,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest as _, Sha384};
use std::collections::BTreeMap;

pub const FORMAT: &str = "agora.relay/0";

/// The most logs one wait may name.
pub const WAIT_LOGS: usize = 256;

/// The most entries one page may hold.
pub const PAGE_ENTRIES: usize = 256;

/// The most payload one page may hold, in bytes once decoded. A first entry
/// larger than that comes alone.
pub const PAGE_BYTES: usize = 8 * 1024 * 1024;

/// The most key packages one publication may hold.
pub const PUBLISH_PACKAGES: usize = 64;

/// Reads one body.
pub fn read<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T, Malformed> {
    json::typed(&json::document(bytes)?)
}

/// What an entry is, as its author declares it. The relay believes it; clients
/// check it against the content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// An encrypted message.
    Note,
    /// A change of the group.
    Change,
    /// What new members need to join, posted once their change has won.
    Welcome,
    /// A key or a device that no longer counts. Not encrypted.
    Revocation,
    /// A signed "this is the log I have read". Not encrypted.
    Checkpoint,
    /// A line of the organisation's directory. Not encrypted.
    Statement,
    /// A device outside the group asks to come in. Not encrypted.
    Join,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Change => "change",
            Self::Welcome => "welcome",
            Self::Revocation => "revocation",
            Self::Checkpoint => "checkpoint",
            Self::Statement => "statement",
            Self::Join => "join",
        }
    }
}

/// How far a reader has read: a number, and the digest of the log up to it.
/// Exactly these two fields, in requests and in answers alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub number: Number,
    pub digest: Digest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Append {
    pub request: RequestId,
    pub kind: Kind,
    pub cites: Position,
    pub payload: Payload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Appended {
    pub number: EntryNumber,
    /// Seconds since 1970, by the relay's clock. It may go back between two
    /// entries. Absent when a retry comes after the entry was emptied: the
    /// relay no longer knows it.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub time: Option<Number>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub number: EntryNumber,
    pub time: Number,
    pub device: DeviceId,
    pub request: RequestId,
    pub kind: Kind,
    pub cites: Position,
    pub payload: Payload,
}

/// What a reader gets for one number.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawSlot", into = "RawSlot")]
pub enum Slot {
    Entry(Entry),
    /// The relay has dropped the content. It may have been a group change: a
    /// reader that still needed it cannot go on.
    Emptied(EntryNumber),
}

impl Slot {
    pub fn number(&self) -> EntryNumber {
        match self {
            Self::Entry(e) => e.number,
            Self::Emptied(n) => *n,
        }
    }

    fn weight(&self) -> usize {
        match self {
            Self::Entry(e) => e.payload.as_bytes().len(),
            Self::Emptied(_) => 0,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct RawSlot {
    number: EntryNumber,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    emptied: Option<bool>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    time: Option<Number>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    device: Option<DeviceId>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    request: Option<RequestId>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    kind: Option<Kind>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    cites: Option<Position>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    payload: Option<Payload>,
}

impl TryFrom<RawSlot> for Slot {
    type Error = &'static str;
    fn try_from(r: RawSlot) -> Result<Self, Self::Error> {
        match (r.emptied, r.time, r.device, r.request, r.kind, r.cites, r.payload) {
            (Some(true), None, None, None, None, None, None) => Ok(Self::Emptied(r.number)),
            (
                None,
                Some(time),
                Some(device),
                Some(request),
                Some(kind),
                Some(cites),
                Some(payload),
            ) => Ok(Self::Entry(Entry {
                number: r.number,
                time,
                device,
                request,
                kind,
                cites,
                payload,
            })),
            _ => Err("an entry is whole, or emptied and holds nothing but its number"),
        }
    }
}

impl From<Slot> for RawSlot {
    fn from(s: Slot) -> Self {
        match s {
            Slot::Emptied(number) => Self {
                number,
                emptied: Some(true),
                time: None,
                device: None,
                request: None,
                kind: None,
                cites: None,
                payload: None,
            },
            Slot::Entry(e) => Self {
                number: e.number,
                emptied: None,
                time: Some(e.time),
                device: Some(e.device),
                request: Some(e.request),
                kind: Some(e.kind),
                cites: Some(e.cites),
                payload: Some(e.payload),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawPage")]
pub struct Page {
    pub entries: Vec<Slot>,
    /// The last number of the log when the page was read, 0 for an empty log.
    pub last: Number,
}

#[derive(Deserialize)]
struct RawPage {
    entries: Vec<Slot>,
    last: Number,
}

impl TryFrom<RawPage> for Page {
    type Error = &'static str;
    fn try_from(r: RawPage) -> Result<Self, Self::Error> {
        let bytes: usize = r.entries.iter().map(Slot::weight).sum();
        if r.entries.len() > PAGE_ENTRIES {
            return Err("a page holds at most 256 entries");
        }
        if bytes > PAGE_BYTES && r.entries.len() > 1 {
            return Err("a page of more than 8 MiB holds a single entry");
        }
        Ok(Self { entries: r.entries, last: r.last })
    }
}

/// Where a reader stands in one log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    after: Number,
    seen: Number,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    CaughtUp,
    More,
    /// The relay shows less than it did before. A server that lags does that
    /// for a moment: ask again. The reader is not caught up.
    Behind,
}

/// The page contradicts itself or skips a number. The relay is at fault, never
/// a member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadPage {
    /// A number is missing, given twice or out of order.
    Hole,
    /// It shows more than its last number, or shows nothing while its last
    /// number is ahead.
    Last,
}

impl Cursor {
    /// Starts after the last entry the reader holds.
    pub fn new(after: Number) -> Self {
        Self { after, seen: after }
    }

    pub fn after(&self) -> Number {
        self.after
    }

    /// Notes a last number learnt elsewhere: the answer to a wait or to an
    /// append.
    pub fn saw(&mut self, last: Number) {
        self.seen = self.seen.max(last);
    }

    /// Takes the page that follows. A refused page changes nothing.
    pub fn page(&mut self, page: &Page) -> Result<Progress, BadPage> {
        let mut at = self.after;
        for slot in &page.entries {
            if slot.number().get() != at.get() + 1 {
                return Err(BadPage::Hole);
            }
            at = slot.number().into();
        }
        let shown_past_last = !page.entries.is_empty() && page.last < at;
        let silent = page.entries.is_empty() && page.last > at;
        if shown_past_last || silent {
            return Err(BadPage::Last);
        }
        self.after = at;
        self.saw(page.last);
        Ok(if page.last < self.seen {
            Progress::Behind
        } else if at == self.seen {
            Progress::CaughtUp
        } else {
            Progress::More
        })
    }
}

/// The digest of a log, entry after entry. Clients compute it; the relay does
/// not have to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    at: Position,
}

/// The entry does not carry the number that comes next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hole;

impl Chain {
    /// The digest of a log nothing was written to.
    pub fn start(log: &LogId) -> Self {
        let bytes = Fields::new("agora.relay/0 log").bytes(log.as_str().as_bytes()).done();
        Self { at: Position { number: Number::default(), digest: sha384(&bytes) } }
    }

    /// Goes on from a position computed earlier.
    pub fn resume(at: Position) -> Self {
        Self { at }
    }

    pub fn position(&self) -> Position {
        self.at
    }

    pub fn read(&mut self, e: &Entry) -> Result<Position, Hole> {
        if e.number.get() != self.at.number.get() + 1 {
            return Err(Hole);
        }
        let bytes = Fields::new("agora.relay/0 entry")
            .bytes(self.at.digest.as_bytes())
            .number(e.number.get())
            .number(e.time.get())
            .bytes(e.device.as_str().as_bytes())
            .bytes(e.request.as_str().as_bytes())
            .bytes(e.kind.as_str().as_bytes())
            .number(e.cites.number.get())
            .bytes(e.cites.digest.as_bytes())
            .bytes(e.payload.as_bytes())
            .done();
        self.at = Position { number: e.number.into(), digest: sha384(&bytes) };
        Ok(self.at)
    }
}

pub(crate) fn sha384(bytes: &[u8]) -> Digest {
    let out: [u8; 48] = Sha384::digest(bytes).into();
    out.into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, try_from = "RawWait")]
pub struct Wait {
    /// For each log, the last number the client has.
    pub after: BTreeMap<LogId, Number>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWait {
    after: BTreeMap<LogId, Number>,
}

impl TryFrom<RawWait> for Wait {
    type Error = &'static str;
    fn try_from(r: RawWait) -> Result<Self, Self::Error> {
        if (1..=WAIT_LOGS).contains(&r.after.len()) {
            Ok(Self { after: r.after })
        } else {
            Err("a wait names 1 to 256 logs")
        }
    }
}

/// The answer to a wait. Both fields are empty when time ran out, or when the
/// server is about to stop.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    /// The logs whose last number differs from the one the client gave.
    pub logs: BTreeMap<LogId, Number>,
    /// The logs this device cannot read, or that no longer exist.
    pub unavailable: Vec<LogId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versions {
    pub relay: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relay {
    pub account: AccountId,
    pub device: DeviceId,
    pub directory: LogId,
    pub limits: Limits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// The largest payload, in bytes once decoded.
    pub entry_bytes: Number,
    pub wait_seconds: Number,
    pub retention_days: Number,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Audience {
    /// The accounts on the access list.
    Members,
    /// Every current account of the organisation, except those shut out.
    Organisation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateLog {
    pub request: RequestId,
    pub audience: Audience,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Log {
    pub log: LogId,
    pub audience: Audience,
    pub last: Number,
    /// Nothing more can be written to it.
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Logs {
    pub logs: Vec<Log>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Member,
    Administrator,
    /// Only on a log open to the organisation. Only an administrator lifts it.
    ShutOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub account: AccountId,
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    pub accounts: Vec<Place>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyPackage {
    pub package: Payload,
    /// When it stops being valid, in seconds since 1970. The relay cannot read
    /// it in the package.
    pub expires: Number,
    /// Handed out again and again once no other is left.
    pub last_resort: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, try_from = "RawPublish")]
pub struct Publish {
    pub packages: Vec<KeyPackage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPublish {
    packages: Vec<KeyPackage>,
}

impl TryFrom<RawPublish> for Publish {
    type Error = &'static str;
    fn try_from(r: RawPublish) -> Result<Self, Self::Error> {
        if (1..=PUBLISH_PACKAGES).contains(&r.packages.len()) {
            Ok(Self { packages: r.packages })
        } else {
            Err("a publication holds 1 to 64 packages")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stock {
    /// Packages not handed out yet, the last-resort one apart.
    pub available: Number,
    pub last_resort: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Take {
    pub request: RequestId,
    pub device: DeviceId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taken {
    /// The account behind the device, to put on the access list.
    pub account: AccountId,
    pub package: Payload,
    pub last_resort: bool,
}

/// Why the relay refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Malformed,
    TokenRefused,
    NotEnabled,
    NotAllowed,
    UnknownLog,
    UnknownDevice,
    NoKeyPackage,
    RequestReused,
    StaleNote,
    LogClosed,
    EntryTooLarge,
    RateExceeded,
    VolumeExceeded,
    Draining,
}

impl Code {
    pub const ALL: [Self; 14] = [
        Self::Malformed,
        Self::TokenRefused,
        Self::NotEnabled,
        Self::NotAllowed,
        Self::UnknownLog,
        Self::UnknownDevice,
        Self::NoKeyPackage,
        Self::RequestReused,
        Self::StaleNote,
        Self::LogClosed,
        Self::EntryTooLarge,
        Self::RateExceeded,
        Self::VolumeExceeded,
        Self::Draining,
    ];

    pub fn status(self) -> u16 {
        match self {
            Self::Malformed => 400,
            Self::TokenRefused => 401,
            Self::NotEnabled | Self::NotAllowed => 403,
            Self::UnknownLog | Self::UnknownDevice | Self::NoKeyPackage => 404,
            Self::RequestReused | Self::StaleNote | Self::LogClosed => 409,
            Self::EntryTooLarge => 413,
            Self::RateExceeded => 429,
            Self::Draining => 503,
            Self::VolumeExceeded => 507,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawRefusal")]
pub struct Refusal {
    pub error_code: Code,
    /// For a person. Nothing reads it to decide.
    pub error: String,
    /// The setting whose ceiling was reached.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setting: Option<String>,
    /// The number of the last group change, for a stale note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_change: Option<EntryNumber>,
}

#[derive(Deserialize)]
struct RawRefusal {
    error_code: Code,
    error: String,
    #[serde(default, deserialize_with = "present")]
    setting: Option<String>,
    #[serde(default, deserialize_with = "present")]
    last_change: Option<EntryNumber>,
}

impl TryFrom<RawRefusal> for Refusal {
    type Error = &'static str;
    fn try_from(r: RawRefusal) -> Result<Self, Self::Error> {
        let ceiling =
            matches!(r.error_code, Code::EntryTooLarge | Code::RateExceeded | Code::VolumeExceeded);
        if ceiling && r.setting.as_deref().is_none_or(str::is_empty) {
            return Err("a ceiling names its setting");
        }
        if r.error_code == Code::StaleNote && r.last_change.is_none() {
            return Err("a stale note names the last change");
        }
        Ok(Self {
            error_code: r.error_code,
            error: r.error,
            setting: r.setting,
            last_change: r.last_change,
        })
    }
}

/// One route, under the address of the relay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    /// The name of the request's type in the schema.
    pub request: Option<&'static str>,
    pub answer: Option<&'static str>,
}

const fn route(
    method: &'static str,
    path: &'static str,
    request: Option<&'static str>,
    answer: Option<&'static str>,
) -> Route {
    Route { method, path, request, answer }
}

pub const ROUTES: [Route; 14] = [
    route("GET", "/versions", None, Some("Versions")),
    route("GET", "/v0/relay", None, Some("Relay")),
    route("GET", "/v0/logs", None, Some("Logs")),
    route("POST", "/v0/logs", Some("CreateLog"), Some("Log")),
    route("DELETE", "/v0/logs/{log}", None, None),
    route("POST", "/v0/logs/{log}/entries", Some("Append"), Some("Appended")),
    route("GET", "/v0/logs/{log}/entries", None, Some("Page")),
    route("POST", "/v0/wait", Some("Wait"), Some("Ready")),
    route("GET", "/v0/logs/{log}/access", None, Some("Access")),
    route("PUT", "/v0/logs/{log}/access/{account}", Some("Grant"), None),
    route("DELETE", "/v0/logs/{log}/access/{account}", None, None),
    route("GET", "/v0/key-packages", None, Some("Stock")),
    route("POST", "/v0/key-packages", Some("Publish"), Some("Stock")),
    route("POST", "/v0/key-packages/take", Some("Take"), Some("Taken")),
];
