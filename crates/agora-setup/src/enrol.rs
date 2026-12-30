//! Lines of the directory, sent once whatever stops the program.

use crate::relay;
use agora_awslc::AwsLc;
use agora_client::Transport;
use agora_contract::{
    ids::DeviceId,
    relay::{Append, Appended},
};
use agora_core::directory::{self, Ledger};
use std::fmt;

/// Why a step of an enrolment did not end. After `Relay` or `Unsteady`, do it again: nothing is
/// written twice.
#[derive(Debug)]
pub enum Error {
    /// The relay, or the way to it.
    Relay(agora_client::Error),
    /// The relay never says twice the same.
    Unsteady,
    /// The relay lost what an entry held.
    Emptied,
    /// The relay shows less of the directory than this device has read.
    Less,
    /// The relay shows another directory than the one this device has read.
    Another,
    /// The relay says that it took the line, and does not show it.
    Hidden,
    /// The line is in the directory and counts for nothing. Sign another one, if it is still
    /// wanted.
    Worthless(directory::Error),
    /// The line was not signed: it would count for nothing.
    Unsigned(directory::Error),
    /// The keys at the relay are not those of the line that a person sent.
    Swapped,
    /// What was deposited is not the keys of a device.
    Deposit,
    /// A machine asks where a person is awaited.
    Machine,
    /// A person asks where a machine is awaited.
    Person,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Relay(why) => return write!(f, "the relay does not do what is asked: {why:?}"),
            Self::Worthless(why) => return write!(f, "the line was sent, but {why}"),
            Self::Unsigned(why) => return write!(f, "nothing was signed: {why}"),
            Self::Unsteady => "the relay never says twice the same: try again",
            Self::Emptied => "the relay has lost a part of what it kept",
            Self::Less => "the relay shows less of the directory than before",
            Self::Another => "the relay shows another directory than before",
            Self::Hidden => "the relay took the line and does not show it",
            Self::Swapped => "the keys at the relay are not those of this line: accept nobody",
            Self::Deposit => "what was deposited is not the keys of a device",
            Self::Machine => "this line comes from the machine of an agent, not from a person",
            Self::Person => "this line comes from a person, not from the machine of an agent",
        })
    }
}

impl std::error::Error for Error {}

impl Error {
    /// The same words, in French. The reasons of a program stay in English.
    pub fn french(&self) -> String {
        match self {
            Self::Relay(why) => format!("le relais ne fait pas ce qui est demandé : {why:?}"),
            Self::Worthless(why) => format!("la ligne est partie, mais ne compte pas : {why}"),
            Self::Unsigned(why) => format!("rien n'a été signé : {why}"),
            Self::Unsteady => "le relais ne dit jamais deux fois la même chose : réessaie".into(),
            Self::Emptied => "le relais a perdu une partie de ce qu'il gardait".into(),
            Self::Less => "le relais montre moins de l'annuaire qu'avant".into(),
            Self::Another => "le relais montre un autre annuaire qu'avant".into(),
            Self::Hidden => "le relais a pris la ligne et ne la montre pas".into(),
            Self::Swapped => {
                "les clés déposées ne sont pas celles de cette ligne : n'accepte personne".into()
            }
            Self::Deposit => "ce qui a été déposé n'est pas les clés d'un appareil".into(),
            Self::Machine => {
                "cette ligne vient de la machine d'un agent, pas d'une personne".into()
            }
            Self::Person => "cette ligne vient d'une personne, pas de la machine d'un agent".into(),
        }
    }
}

impl From<agora_client::Error> for Error {
    fn from(e: agora_client::Error) -> Self {
        Self::Relay(e)
    }
}

/// Sends a line that was signed, and answers the directory once the line counts there. `known`
/// is the directory as this device has read it.
///
/// Keep `line` on the disk before the first call. Whatever stops this, call it again with the
/// same one: it reads the directory before it sends.
pub fn post(
    t: &impl Transport,
    device: &DeviceId,
    known: &Ledger,
    line: &Append,
) -> Result<Ledger, Error> {
    relay::connect(t, device)?;
    let mut sent = false;
    loop {
        let (ledger, fate) = read(t, known, Some((device, line)))?;
        match fate {
            Some(Ok(())) => return Ok(ledger),
            Some(Err(why)) => return Err(Error::Worthless(why)),
            None if sent => return Err(Error::Hidden),
            None => {
                let path = format!("/v0/logs/{}/entries", known.log());
                relay::post::<Appended>(t, &path, line)?;
                sent = true;
            }
        }
    }
}

/// Reads the directory to its end, from its first line. A new device starts from
/// `Ledger::new`.
pub fn follow(t: &impl Transport, device: &DeviceId, known: &Ledger) -> Result<Ledger, Error> {
    relay::connect(t, device)?;
    Ok(read(t, known, None)?.0)
}

type Fate = Option<Result<(), directory::Error>>;

/// With what became of this line of this device, once it is there.
fn read(
    t: &impl Transport,
    known: &Ledger,
    line: Option<(&DeviceId, &Append)>,
) -> Result<(Ledger, Fate), Error> {
    let mut ledger = Ledger::new(*known.organisation(), known.log().clone());
    let mut fate: Fate = None;
    for entry in relay::entries(t, known.log())? {
        let read = ledger.read(&entry, &AwsLc).map(|_| ());
        if ledger.position().number == known.position().number
            && ledger.position() != known.position()
        {
            return Err(Error::Another);
        }
        let ours = line.is_some_and(|(device, line)| {
            entry.device == *device
                && entry.request == line.request
                && entry.payload == line.payload
        });
        // A relay that forgot the request may hold the line twice: only the first one counts.
        if ours && fate.is_none() {
            fate = Some(read);
        }
    }
    if ledger.position().number < known.position().number {
        return Err(Error::Less);
    }
    Ok((ledger, fate))
}
