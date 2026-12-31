//! Lines of the directory, sent once whatever stops the program.

use crate::relay;
use agora_awslc::AwsLc;
use agora_client::{Error as Client, Transport};
use agora_contract::{
    directory::Checkpoint,
    frame::Point,
    ids::{DeviceId, Digest, EntryNumber, LogId, Number},
    relay::{Append, Appended, Chain, Code, Position},
};
use agora_core::directory::{self, Ledger, Sight, is_blank};
use serde::{Deserialize, Serialize};
use std::{fmt, ops::ControlFlow};

/// How many times `post` reads the directory after the relay took a line.
const REREAD: usize = 3;

/// Why a step of an enrolment did not end. `docs/setup.md` says what to do after each.
#[derive(Debug)]
pub enum Error {
    /// The relay, or the way to it.
    Relay(Client),
    /// The relay never says twice the same.
    Unsteady,
    /// The relay lost what an entry held.
    Emptied,
    /// The relay shows less of the directory than this device has read. This is what it shows:
    /// after a restore, compare it with a person.
    Less(Checkpoint),
    /// The relay shows another directory than the one this device has read. This is what it shows:
    /// compare it with the mark.
    Another(Checkpoint),
    /// The relay keeps its directory in another log.
    Moved,
    /// The line was signed for another directory, and is not in this one.
    Elsewhere,
    /// The relay took the line, and does not show the directory that far yet.
    Late,
    /// The relay took the line, and shows something else in its place.
    Hidden,
    /// The line is in the directory and counts for nothing.
    Worthless(directory::Error),
    /// The line was not signed: it would count for nothing.
    Unsigned(directory::Error),
    /// The directory is not open: it has no first line, or it is being restored.
    Unsettled,
    /// The directory holds something, and no first line of this organisation.
    Stranger,
    /// The key is not the one of this organisation.
    OtherPaper,
    /// The invitation is not one that this host sent: it names another organisation.
    OtherInvitation,
    /// Nothing is deposited yet.
    Empty,
    /// The keys at the relay are not those of the line that a person sent.
    Swapped,
    /// A line of the directory names this device, and is not the one that was asked for.
    Misnamed,
    /// This device came in as it asked, and was revoked since.
    Revoked,
    /// What was deposited is not the keys of a device.
    Deposit,
    /// The deposit names another device than the one that sends it.
    OtherDevice,
    /// A machine asks where a person is awaited.
    Machine,
    /// A person asks where a machine is awaited.
    Person,
}

/// A few words of this program. What the relay writes for a person is not shown: it could tell
/// them to accept someone.
fn words(why: &Client) -> String {
    match why {
        Client::Refused(refusal) => format!("{:?}", refusal.error_code),
        Client::Version(spoken) => {
            let number = |version: &&String| {
                let number = version.strip_prefix("agora.relay/").unwrap_or_default();
                (1..=4).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit())
            };
            let known: Vec<_> = spoken.iter().filter(number).map(String::as_str).collect();
            format!("Version, {}", known.join(", "))
        }
        why => format!("{why:?}"),
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Relay(why) => {
                return write!(f, "the relay does not do what is asked: {}", words(why));
            }
            Self::Another(now) => {
                let Checkpoint { lines, digest } = now;
                let lines = lines.get();
                return write!(f, "the relay shows another directory: {lines} lines, {digest}");
            }
            Self::Less(now) => {
                let Checkpoint { lines, digest } = now;
                let lines = lines.get();
                return write!(
                    f,
                    "the relay shows less of the directory than before: {lines} lines, {digest}"
                );
            }
            Self::Worthless(why) => return write!(f, "the line was sent, but {why}"),
            Self::Unsigned(why) => return write!(f, "nothing was signed: {why}"),
            Self::Unsteady => "the relay never says twice the same: try again",
            Self::Emptied => "the relay has lost a part of what it kept",
            Self::Moved => "the directory of this relay is not the one that this device follows",
            Self::Elsewhere => "this line was signed for another directory, and is not in this one",
            Self::Late => "the relay took the line and does not show it yet: try again",
            Self::Hidden => "the relay took the line and shows something else in its place",
            Self::Unsettled => "the directory is not open: nobody comes in for now",
            Self::Stranger => "this directory is not the one of this organisation",
            Self::OtherPaper => "this is the paper of another organisation",
            Self::OtherInvitation => "this is not the invitation that you sent",
            Self::Empty => "nothing is deposited yet: try again",
            Self::Swapped => "the keys at the relay are not those of this line: accept nobody",
            Self::Misnamed => "someone else had this device written in the directory: stop here",
            Self::Revoked => "this device came in, and was revoked since: ask who invited you",
            Self::Deposit => "what was deposited is not the keys of a device",
            Self::OtherDevice => "these are the keys of another device than this one",
            Self::Machine => "this line comes from the machine of an agent, not from a person",
            Self::Person => "this line comes from a person, not from the machine of an agent",
        })
    }
}

impl std::error::Error for Error {}

impl Error {
    /// Before the first line and during a restore, the reason of the reader says nothing of the
    /// line itself.
    pub(crate) fn unsigned(ledger: &Ledger, why: directory::Error) -> Self {
        match why {
            directory::Error::Line(_) if !ledger.settled() => Self::Unsettled,
            why => Self::Unsigned(why),
        }
    }

    /// Whether the same call may pass later as it is. The others need someone to do something
    /// first.
    pub fn may_pass(&self) -> bool {
        match self {
            Self::Relay(Client::Transport) => true,
            Self::Relay(Client::Refused(why)) => {
                matches!(why.error_code, Code::RateExceeded | Code::Draining)
            }
            Self::Unsteady | Self::Less(_) | Self::Late | Self::Empty | Self::Unsettled => true,
            _ => false,
        }
    }

    /// The same words, in French. The reasons of a program stay in English.
    pub fn french(&self) -> String {
        match self {
            Self::Relay(why) => {
                format!("le relais ne fait pas ce qui est demandé : {}", words(why))
            }
            Self::Worthless(why) => format!("la ligne est partie, mais ne compte pas : {why}"),
            Self::Unsigned(why) => format!("rien n'a été signé : {why}"),
            Self::Unsteady => "le relais ne dit jamais deux fois la même chose : réessaie".into(),
            Self::Emptied => "le relais a perdu une partie de ce qu'il gardait".into(),
            Self::Less(Checkpoint { lines, digest }) => {
                let lines = lines.get();
                format!("le relais montre moins de l'annuaire qu'avant : {lines} lignes, {digest}")
            }
            Self::Another(Checkpoint { lines, digest }) => {
                format!("le relais montre un autre annuaire : {} lignes, {digest}", lines.get())
            }
            Self::Moved => "l'annuaire de ce relais n'est pas celui que suit cet appareil".into(),
            Self::Elsewhere => {
                "cette ligne a été signée pour un autre annuaire, et n'est pas dans celui-ci".into()
            }
            Self::Late => "le relais a pris la ligne et ne la montre pas encore : réessaie".into(),
            Self::Hidden => "le relais a pris la ligne et montre autre chose à sa place".into(),
            Self::Unsettled => {
                "l'annuaire n'est pas ouvert : personne n'entre pour l'instant".into()
            }
            Self::Stranger => "cet annuaire n'est pas celui de cette organisation".into(),
            Self::OtherInvitation => "ceci n'est pas l'invitation que tu as envoyée".into(),
            Self::OtherPaper => "ceci est la feuille d'une autre organisation".into(),
            Self::Empty => "rien n'est encore déposé : réessaie".into(),
            Self::Swapped => {
                "les clés déposées ne sont pas celles de cette ligne : n'accepte personne".into()
            }
            Self::Misnamed => {
                "quelqu'un d'autre a fait inscrire cet appareil dans l'annuaire : arrête-toi là"
                    .into()
            }
            Self::Revoked => {
                "cet appareil est entré, puis il a été révoqué : demande à qui t'a invité".into()
            }
            Self::Deposit => "ce qui a été déposé n'est pas les clés d'un appareil".into(),
            Self::OtherDevice => "ces clés sont celles d'un autre appareil que celui-ci".into(),
            Self::Machine => {
                "cette ligne vient de la machine d'un agent, pas d'une personne".into()
            }
            Self::Person => "cette ligne vient d'une personne, pas de la machine d'un agent".into(),
        }
    }
}

impl From<Client> for Error {
    fn from(e: Client) -> Self {
        Self::Relay(e)
    }
}

/// How far this device has read the directory, and which one it is. Keep it on the disk: without
/// it, a new program believes a relay that hides the last lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    /// The fingerprint of the key of the organisation.
    organisation: Digest,
    log: LogId,
    position: Position,
    /// How many lines counted, and their digest: the same after a restore, in another log.
    lines: Number,
    digest: Digest,
}

impl Mark {
    /// For a device that has read nothing yet, and for the one in charge of a restore. Both come
    /// from a person.
    pub fn new(organisation: Digest, log: LogId) -> Self {
        Self::of(&Ledger::new(organisation, log))
    }

    /// For the log where the relay was restored. The lines that this device has read have to be
    /// there.
    pub fn moved(&self, log: LogId) -> Self {
        Self { position: Chain::start(&log).position(), log, ..self.clone() }
    }

    /// What two people compare: how many lines counted, and their digest.
    pub fn read(&self) -> Checkpoint {
        Checkpoint { lines: self.lines, digest: self.digest }
    }

    /// What to keep after this reading. A restore that is not over may hold a line that the next
    /// one leaves out: only the lines of an open directory are remembered.
    fn after(&self, ledger: &Ledger) -> Self {
        let now = Self::of(ledger);
        if ledger.settled() { now } else { Self { lines: self.lines, digest: self.digest, ..now } }
    }

    fn of(ledger: &Ledger) -> Self {
        let (organisation, log) = (*ledger.organisation(), ledger.log().clone());
        let Checkpoint { lines, digest } = ledger.checkpoint();
        Self { organisation, log, position: ledger.position(), lines, digest }
    }
}

/// Sends a line that was signed. Answers once the line counts, or once it is there for a blank one:
/// the directory, and the mark to keep in the place of the one that was given.
///
/// Keep `line` on the disk before the first call. Whatever stops this, call it again with the
/// same one: it reads the directory before it sends.
pub fn post(
    t: &impl Transport,
    device: &DeviceId,
    mark: &Mark,
    line: &Append,
) -> Result<(Ledger, Mark), Error> {
    same_log(t, device, mark)?;
    let mut taken: Option<EntryNumber> = None;
    for _ in 0..=REREAD {
        let (ledger, fate) = read(t, mark, Some((device, line)))?;
        match fate {
            Some(Err(why)) if !is_blank(line) => return Err(Error::Worthless(why)),
            // A blank line counts for nothing: it only has to be there.
            Some(_) => {
                let mark = mark.after(&ledger);
                return Ok((ledger, mark));
            }
            None => {}
        }
        match taken {
            Some(number) if ledger.position().number >= number.into() => {
                return Err(Error::Hidden);
            }
            // This server of the relay is behind the one that took the line.
            Some(_) => {}
            None => {
                if !signed_for(&ledger, line.cites) {
                    // The one in charge of the restore may still post it.
                    let open = ledger.settled();
                    return Err(if open { Error::Elsewhere } else { Error::Unsettled });
                }
                let path = format!("/v0/logs/{}/entries", mark.log);
                taken = Some(relay::post::<Appended>(t, &path, line)?.number);
            }
        }
    }
    Err(Error::Late)
}

/// Reads the directory to its end, from its first line. Answers it, and the mark to keep in the
/// place of the one that was given.
pub fn follow(t: &impl Transport, device: &DeviceId, mark: &Mark) -> Result<(Ledger, Mark), Error> {
    same_log(t, device, mark)?;
    let (ledger, _) = read(t, mark, None)?;
    if ledger.position().number > Number::default() && !ledger.settled() && !ledger.restoring() {
        return Err(Error::Stranger);
    }
    let mark = mark.after(&ledger);
    Ok((ledger, mark))
}

/// Anyone can fill a log of their own, and name it in an invitation. After a restore, the
/// directory has another log too.
fn same_log(t: &impl Transport, device: &DeviceId, mark: &Mark) -> Result<(), Error> {
    let relay = relay::connect(t, device)?;
    if relay.directory == mark.log { Ok(()) } else { Err(Error::Moved) }
}

/// Whether the position that a line cites is one of this directory. The signature of a line from
/// before a restore still holds, and it would spoil the lines that are posted again.
fn signed_for(ledger: &Ledger, cites: Position) -> bool {
    match EntryNumber::try_from(cites.number.get()) {
        Ok(number) => ledger.sight(Point { number, digest: cites.digest }) == Sight::There,
        Err(_) => cites == Chain::start(ledger.log()).position(),
    }
}

type Fate = Option<Result<(), directory::Error>>;

/// With what became of this line of this device, once it is there.
fn read(
    t: &impl Transport,
    mark: &Mark,
    line: Option<(&DeviceId, &Append)>,
) -> Result<(Ledger, Fate), Error> {
    let mut ledger = Ledger::new(mark.organisation, mark.log.clone());
    let (mut fate, mut same): (Fate, bool) = (None, true);
    relay::walk(t, &mark.log, |entry| {
        let read = ledger.read(&entry, &AwsLc).map(|_| ());
        let position = ledger.position();
        same &= position.number != mark.position.number || position == mark.position;
        if let Some((device, line)) = line {
            // After a restore, another device posts the lines that counted.
            let counts = read.is_ok() && entry.payload == line.payload;
            let ours = entry.device == *device
                && entry.request == line.request
                && entry.kind == line.kind
                && entry.cites == line.cites
                && entry.payload == line.payload;
            // A relay that forgot the request may hold the line twice: only one counts.
            if counts || (ours && fate.is_none()) {
                fate = Some(read);
            }
        }
        Ok(ControlFlow::Continue(()))
    })?;
    let digest = ledger.digest_after(mark.lines);
    if !same || digest.is_some_and(|digest| digest != mark.digest) {
        return Err(Error::Another(ledger.checkpoint()));
    }
    if ledger.position().number < mark.position.number || digest.is_none() {
        return Err(Error::Less(ledger.checkpoint()));
    }
    Ok((ledger, fate))
}
