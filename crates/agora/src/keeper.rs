//! The keeper of one channel: it alone touches the client that holds the keys. It reads the
//! log, takes out who must not read, and sends what the desk decides. See `docs/daemon.md`.

use crate::{
    follow::{self, Follow},
    room::{self, By, Came, Desk, Order, Room, Standing, What, Words},
};
use agora_awslc::AwsLc;
use agora_client::{Client, Dropped, Error, Read, Transport, holds, logs};
use agora_contract::{
    frame::Point,
    ids::{DeviceId, EntryNumber, LogId, Number, RequestId},
    policy::{InForce, Rejected},
    relay::{Append, Code, Entry, Kind, Position, Progress},
};
use agora_core::{
    directory::{Ledger, Sight},
    group::{self, Group, Identity, Snapshot},
    keys::Machine,
};
use openmls_traits::random::OpenMlsRand;
use std::{
    collections::BTreeSet,
    io,
    path::PathBuf,
    sync::{Arc, mpsc::Sender},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// Without news, the log is read again after that long.
pub const REREAD: Duration = Duration::from_secs(5 * 60);
/// Every member may announce or remove at once: each waits up to that long first.
const TOGETHER: Duration = Duration::from_secs(10);
/// How long a relay that does not answer is left alone, at most.
const AWAY: Duration = Duration::from_secs(60);
/// What may pass on its own is told once that many turns in a row ended with it.
const LASTS: u32 = 3;
/// How much one turn reads, and how much it writes, before it does the rest.
const PULLS: usize = 16;
const ORDERS: usize = 64;
/// How often the change of one wish is made, when the log does not count it.
const TRIES: u32 = 8;
/// How many turns in a row may ask for another one at once and settle nothing.
const IDLE: u32 = 4;

/// Where the store of a channel is.
#[derive(Clone)]
pub struct Place {
    pub log: LogId,
    pub root: PathBuf,
    /// It wipes itself. The client keeps its own copy, that does too.
    pub key: Zeroizing<[u8; 32]>,
}

/// What to do after a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Another turn, at once.
    Again,
    /// Another turn when something is new, here or at the relay, and after that long anyway.
    Wait(Duration),
    /// The channel is over for this device, or its store serves no more, and the desk knows it. No
    /// turn brings it back: only another invitation does, in another store.
    Stop,
}

/// What only the owner decides, when a channel is paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// What the relay announced and does not show was false: believe it again.
    Forget,
    /// Go past the entry that stops this device, unread. It is final.
    Skip(EntryNumber),
}

/// What the owner wants a channel to be. It is a state, not an order: when it is so already, the
/// answer is yes and nothing is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wish {
    /// It was opened by this policy, already signed, that is still in force.
    Open(Vec<u8>),
    /// These devices are in, and each welcome that this device owes is in the log.
    Invite(Vec<DeviceId>),
    /// This device is out.
    Remove(DeviceId),
    /// This policy, already signed, is in force.
    Rules(Vec<u8>),
}
/// Why a wish is not granted. It changed nothing in the group, unless it says so. What the same
/// wish had begun before a restart goes on by itself.
#[derive(Debug)]
pub enum Undone {
    /// Nobody of the list came in: this one has published nothing, or was off for too long.
    /// Agora has to run there first.
    Unreachable(DeviceId),
    /// Nobody of the list came in, because of this one.
    Device(DeviceId, Error),
    /// The group, the store or the relay refuses it. `Group(Rejected(_))` says which rule.
    Client(Error),
    /// This one is in, and reads nothing: its welcome could not leave. An administrator has to
    /// take it out first.
    Mute(DeviceId),
    /// The log counted none of the changes made for it: others were first, each time.
    Overtaken,
    /// This device is not in that channel.
    Outside,
    /// The channel cannot go on now, or is over: those invited may then be in without a welcome.
    /// In the words that `Standing` uses.
    Stopped(Words),
}
impl From<Error> for Undone {
    fn from(e: Error) -> Self {
        Self::Client(e)
    }
}
impl From<group::Error> for Undone {
    fn from(e: group::Error) -> Self {
        Self::Client(e.into())
    }
}
/// Nothing comes when the keeper ends first: nobody knows then, and the same wish tells.
pub type Answer = Sender<Result<(), Undone>>;
struct Asked {
    wish: Wish,
    answer: Answer,
    /// The change that this device made for it last.
    request: Option<RequestId>,
    /// The log has that change, and it counts.
    counted: bool,
    tries: u32,
}
impl Asked {
    fn end(self, how: Result<(), Undone>) {
        // Whoever asked may be gone.
        _ = self.answer.send(how);
    }
}

/// Why a turn ends before its end.
enum Halt {
    Client(Error),
    Directory(follow::Error),
    /// The directory, read to its end, does not have the line that an entry cites.
    NoSuchLine,
    /// The relay shows less than it did.
    Behind,
    /// The relay will never take what was sent, for its size.
    TooLarge,
    /// The relay gave an entry a number that had served.
    Misplaced,
    /// The relay says that the log is closed. It can still be wrong.
    Closing,
    /// It has said so for long enough, and the log is read to its end.
    Closed,
    /// Turn after turn, the relay says something else, and nothing goes on.
    Idle,
}
impl From<Error> for Halt {
    fn from(e: Error) -> Self {
        Self::Client(e)
    }
}
impl From<group::Error> for Halt {
    fn from(e: group::Error) -> Self {
        Self::Client(e.into())
    }
}
/// The desk did not store.
impl From<io::Error> for Halt {
    fn from(e: io::Error) -> Self {
        Self::Client(e.into())
    }
}
impl From<follow::Error> for Halt {
    fn from(e: follow::Error) -> Self {
        Self::Directory(e)
    }
}

/// What may leave.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leaves {
    /// The welcome that is owed, and nothing else.
    Welcome,
    /// What the group asks: a member is to be taken out, and no note leaves.
    Group,
    /// All that the desk has judged.
    Judged,
}

/// How the orders of the desk ended.
enum Obeyed {
    /// All that waits was judged: it may leave.
    Done,
    /// Nothing leaves until the desk knows more.
    Held,
    /// The ceiling of one turn came first.
    More,
    /// Nothing more can be encrypted before a note is seen in the log, or the group changes.
    Spent,
}

/// The same words in English, then in French.
pub(crate) type Two = (&'static str, &'static str);
impl From<Two> for Words {
    fn from((en, fr): Two) -> Self {
        Self::new(en, fr)
    }
}

/// What the owner is told of it. The words are of this program, never of someone else.
enum Say {
    Away,
    Paused(Two),
    /// For good: the desk hears nothing more of this channel until this device comes in again.
    Over(Two),
}
/// It may pass on its own: only what lasts is told.
struct Told(Say, bool);
fn now(say: Say) -> Told {
    Told(say, false)
}
fn later(say: Say) -> Told {
    Told(say, true)
}

const FALSE: Two = (
    "this device went by a false directory in this channel: it has to be removed there, and \
     invited again. What it wrote there meanwhile may have been read by nobody, even if it was sent",
    "cet appareil a suivi un faux annuaire dans ce canal : il faut l'en retirer, puis le réinviter. Ce qu'il y a écrit entre-temps n'a peut-être été lu par personne, même envoyé",
);
/// What a decision to go past such an entry does first.
pub(crate) const LATER: Two = (
    ". That line can still come. So this device first posts an empty line in the directory, that \
     takes its place, then judges the entry again",
    ". Cette ligne peut encore venir. Cet appareil poste donc d'abord une ligne vide dans l'annuaire, qui prend sa place, puis il rejuge l'entrée",
);
const LEFT: Two = (
    "a device that this one let in reads nothing: an administrator has to take it out, \
                    then it can be invited again",
    "un appareil que celui-ci a fait entrer ne lit rien : un administrateur doit le retirer, puis on pourra le réinviter",
);
const LESS: Two = (
    "the relay shows less of the directory than this device has read",
    "le relais montre moins de l'annuaire que ce que cet appareil a lu",
);
const LOST: Two = (
    "this program lost its way in this channel",
    "ce programme ne s'y retrouve plus dans ce canal",
);
const MISSED: Two = (
    "several members write after a change that this device does not have: it may be cut off",
    "plusieurs membres écrivent après un changement que cet appareil n'a pas : il est peut-être coupé du groupe",
);
const REMOVED: Two =
    ("this device was removed from this channel", "cet appareil a été retiré de ce canal");
const REVOKED: Two = ("this device was revoked", "cet appareil a été révoqué");
const STORE: Two = (
    "this device cannot read or write what it keeps on its disk",
    "cet appareil ne peut pas lire ou écrire ce qu'il garde sur son disque",
);
const TWO: Two = (
    "two directories of the organisation exist, or a member lies",
    "il existe deux annuaires de l'organisation, ou un membre ment",
);

/// Why a request leaves no more, as `flush_one` says it.
#[derive(Clone, Copy)]
enum Refused {
    /// The relay will never take it.
    Code(Code),
    /// The relay put it in the wrong place.
    Misplaced,
    /// It lets in a device that is out.
    Unwelcome,
}

/// `machine` is this device, with the key that signs its entries.
pub struct Keeper<'a> {
    machine: &'a Machine,
    follow: &'a Follow,
    place: Place,
    /// Nothing until the store is open, and once it has to be opened again.
    client: Option<Client>,
    /// What was told last.
    told: Option<Standing>,
    /// How many turns failed since one ended well.
    misses: u32,
    /// The last turn got no answer.
    away: bool,
    /// Where the log was settled when the last turn asked for another one, and how many did.
    at: Option<Number>,
    idle: u32,
    /// When to announce or remove.
    due: Option<Instant>,
    /// To let go once the log is read.
    refused: Option<(RequestId, Refused)>,
    /// The relay said that the log is closed. The next turn makes sure of it.
    doubts: bool,
    /// Since the start, the relay said whether the log is closed.
    sure: bool,
    /// Since when it says that it is.
    closed: Option<Instant>,
    /// It let a device in that will have no welcome, and may not take it out.
    left: bool,
    /// What the owner wants, the oldest first.
    asked: Vec<Asked>,
}

impl<'a> Keeper<'a> {
    /// The store opens at the first turn.
    pub fn new(machine: &'a Machine, follow: &'a Follow, place: Place) -> Self {
        Self {
            machine,
            follow,
            place,
            client: None,
            told: None,
            misses: 0,
            away: false,
            at: None,
            idle: 0,
            due: None,
            refused: None,
            doubts: false,
            sure: false,
            closed: None,
            left: false,
            asked: vec![],
        }
    }
    /// The same for a channel where this device has just come in.
    pub fn with(machine: &'a Machine, follow: &'a Follow, place: Place, client: Client) -> Self {
        Self { client: Some(client), ..Self::new(machine, follow, place) }
    }

    pub fn log(&self) -> &LogId {
        &self.place.log
    }

    /// The last entry that this device has settled, when the last turn went to its end.
    pub fn followed(&self) -> Option<Number> {
        let client = self.client.as_ref().filter(|_| self.misses == 0)?;
        client.position().ok().map(|position| position.number)
    }

    /// Read the log to its end, do what the group asks, then what the desk asks. It never
    /// sleeps. `now` only goes forward.
    pub fn turn(&mut self, t: &impl Transport, desk: &dyn Desk, now: Instant) -> Next {
        let mut done = self.work(t, desk, now);
        if let Ok(Next::Wait(_)) = done {
            // Once the turn went to its end: what fails is told in its place.
            let told = self.standing().and_then(|standing| Ok(self.stand(desk, standing)?));
            if let Err(why) = told {
                done = Err(why.into());
            }
        }
        if let Ok(Next::Again) = done
            && self.is_idle()
        {
            done = Err(Halt::Idle);
        }
        let halt = match done {
            Ok(next) => {
                if let Next::Wait(_) = next {
                    (self.misses, self.idle, self.away) = (0, 0, false);
                }
                return next;
            }
            Err(halt) => halt,
        };
        if let Halt::Client(Error::Reopen) = halt {
            self.client = None;
        }
        if !matches!(halt, Halt::Idle) {
            self.idle = 0;
        }
        self.misses = self.misses.saturating_add(1);
        let Told(say, may_pass) = self.judge(&halt);
        // The relay answers again: what it says first is asked once more before it is told.
        let first = self.away && may_pass && !matches!(say, Say::Away);
        self.away = matches!(say, Say::Away);
        let most = if self.away { AWAY } else { REREAD };
        let wait = Next::Wait(pause(if first { 0 } else { self.misses - 1 }, most));
        if may_pass && (first || self.misses < LASTS) {
            return wait;
        }
        // Not before the owner hears it: a stop cuts a turn short too, and nobody knows then.
        if !matches!(halt, Halt::Client(Error::Reopen)) {
            self.give_up(&halt, &say);
        }
        // The second store of a channel takes the place of one that serves no more.
        let ends = matches!(say, Say::Over(_))
            || matches!(
                halt,
                Halt::Client(Error::Authentication | Error::StorageFormat | Error::Emptied(_))
            );
        let standing = match say {
            Say::Away => Standing::Away,
            Say::Paused(why) => Standing::Paused(self.locate(&halt, why)),
            Say::Over(why) => Standing::Over(self.farewell(why)),
        };
        // The directory that revokes this device can be read before the log: nobody knows what left.
        let gives_back = matches!(standing, Standing::Over(_))
            && !matches!(halt, Halt::Client(Error::Group(group::Error::Revoked)));
        // What was not stored is told again by the next turn.
        let told =
            (!gives_back || self.let_all_go(desk).is_ok()) && self.stand(desk, standing).is_ok();
        if ends && told { Next::Stop } else { wait }
    }

    /// Once a minute between two turns, whether the desk has something for this channel: what it
    /// holds back passes with time. A turn then asks it again and does it, once it has read what
    /// is new. Not while the last turn left something undone.
    pub fn is_asked(&mut self, desk: &dyn Desk) -> Result<bool, Error> {
        let quiet = self.misses == 0 && self.due.is_none() && self.client.is_some();
        Ok(quiet && desk.has_work(&self.place.log)?)
    }

    /// The owner has decided. An error means that nothing changed.
    pub fn decide(
        &mut self,
        t: &impl Transport,
        desk: &dyn Desk,
        decision: Decision,
    ) -> Result<(), Error> {
        self.open()?;
        match decision {
            Decision::Forget => self.client.as_mut().ok_or(Error::Reopen)?.forget(),
            Decision::Skip(number) => {
                // The owner may answer hours later: what stopped it may be mended.
                let mut ledger = self.follow.read(t).map_err(of_follow)?;
                let mut judged = self.consume(t, desk, &mut ledger);
                if let Err(Halt::NoSuchLine) = judged {
                    // Its author may have that line ready, and post it once this device is past.
                    let client = self.client.as_mut().ok_or(Error::Reopen)?;
                    let line = client.blank(number, &ledger)?;
                    ledger = post_blank(t, self.follow, &self.machine.id, &line)?;
                    judged = self.consume(t, desk, &mut ledger);
                }
                match judged {
                    Ok(()) | Err(Halt::NoSuchLine) => (),
                    Err(Halt::Client(why @ Error::Stopped(_))) => {
                        // The owner decided about a line that was not there. Which directory is
                        // right is another question.
                        if self.client.as_mut().ok_or(Error::Reopen)?.drop_blank()? {
                            return Err(why);
                        }
                    }
                    Err(Halt::Client(why)) => return Err(why),
                    Err(Halt::Directory(why)) => return Err(of_follow(why)),
                    Err(_) => return Err(Error::NotWaiting),
                }
                let client = self.client.as_mut().ok_or(Error::Reopen)?;
                if client.position()?.number >= number.into() {
                    return Ok(());
                }
                let look = |g: &Group| (g.policy().policy.clone(), g.roster(&ledger));
                let (policy, members) = client.group(look)?;
                let members = members?;
                let room = Room { log: &self.place.log, policy: &policy, members: &members };
                // The numbers of the desk have no gap.
                let by = Snapshot::last(&ledger)?.point();
                client.skip_in(number, Some(by), |entry, here| {
                    Ok(desk.came(room, came(entry, here, What::Nothing))?)
                })
            }
        }
    }

    /// The turns that follow grant it, one change at a time, and answer once the log shows it.
    pub fn ask(&mut self, wish: Wish, answer: Answer) {
        self.asked.push(Asked { wish, answer, request: None, counted: false, tries: 0 });
    }
    /// The policy in force, and the digest that the next one has to name.
    pub fn rules(&mut self) -> Result<InForce, Undone> {
        self.open()?;
        let client = self.client.as_ref().ok_or(Error::Reopen)?;
        client.group(|g| g.is_in().then(|| g.policy().clone()))?.ok_or(Undone::Outside)
    }

    /// Let these devices in: one change for all those that are not there yet. The turns that
    /// follow send it, then the welcome. After an error, or when someone else changed the group
    /// first, call it again with the same ones, as `ask` does.
    pub fn invite(
        &mut self,
        t: &impl Transport,
        to: &[DeviceId],
    ) -> Result<Option<RequestId>, Undone> {
        self.open()?;
        let ledger = self.follow.ledger();
        let (id, snapshot) = (identity(self.machine), Snapshot::last(&ledger)?);
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        let there: BTreeSet<_> = client.members()?.into_iter().collect();
        // Each once, however often the list names it.
        let missing: BTreeSet<_> = to.iter().filter(|to| !there.contains(to)).cloned().collect();
        let missing: Vec<_> = missing.into_iter().collect();
        if missing.is_empty() {
            return Ok(None);
        }
        for device in &missing {
            client.take(t, &id, snapshot, device).map_err(|why| match why {
                Error::Refused(why) if why.error_code == Code::NoKeyPackage => {
                    Undone::Unreachable(device.clone())
                }
                Error::Reopen => Undone::Client(why),
                why => Undone::Device(device.clone(), why),
            })?;
        }
        Ok(client.invite(&id, snapshot, &missing).map(Some)?)
    }

    /// Answer the wishes that are granted, up to the first that is not. The log was read to its
    /// end, and no change waits.
    fn finish(&mut self) -> Result<(), Error> {
        while let Some(asked) = self.asked.first_mut() {
            let client = self.client.as_ref().ok_or(Error::Reopen)?;
            let look = |g: &Group| (g.members().collect::<BTreeSet<_>>(), g.policy().clone());
            let (members, rules) = client.group(look)?;
            let owes = client.owes_welcome()?;
            let (is_so, mute) = match &asked.wish {
                Wish::Open(policy) | Wish::Rules(policy) => (rules.is(policy), None),
                Wish::Remove(one) => (!members.contains(one), None),
                Wish::Invite(to) => {
                    let mute = client.unwelcomed()?.into_iter().find(|one| to.contains(one));
                    (!owes && to.iter().all(|one| members.contains(one)), mute)
                }
            };
            let is_owed = owes && matches!(asked.wish, Wish::Invite(_));
            let how = match mute {
                // This device may not take it out, or that change would wait.
                Some(one) => Err(Undone::Mute(one)),
                // Someone else may have undone since what the log has counted.
                None if asked.counted && !is_owed || is_so => Ok(()),
                None => return Ok(()),
            };
            self.asked.remove(0).end(how);
        }
        Ok(())
    }
    /// Make the change that the oldest wish asks for, unless one waits.
    fn grant(&mut self, t: &impl Transport, snapshot: Snapshot<'_>) -> Result<(), Halt> {
        let (id, client) = (identity(self.machine), self.client.as_ref().ok_or(Error::Reopen)?);
        if client.waiting_change()?.is_some() {
            return Ok(());
        }
        loop {
            self.finish()?;
            let Some(Asked { wish, tries, counted, .. }) = self.asked.first() else {
                return Ok(());
            };
            let (wish, tries, counted) = (wish.clone(), *tries, *counted);
            let client = self.client.as_mut().ok_or(Error::Reopen)?;
            if counted {
                return Ok(());
            }
            let made = match &wish {
                _ if tries == TRIES => Err(Undone::Overtaken),
                Wish::Open(_) => Err(Error::Exists.into()),
                Wish::Invite(to) => self.invite(t, to),
                // MLS does not let a device take itself out.
                Wish::Remove(one) if one == id.device => {
                    Err(group::Error::Rejected(Rejected::Removes).into())
                }
                Wish::Remove(one) => {
                    client.remove(&id, snapshot, one).map(Some).map_err(Into::into)
                }
                Wish::Rules(policy) => {
                    client.change_policy(&id, snapshot, policy).map(Some).map_err(Into::into)
                }
            };
            match made {
                Ok(request) => {
                    let asked = &mut self.asked[0];
                    (asked.request, asked.tries) = (request, tries + 1);
                    return Ok(());
                }
                // The change may be there: the store says it once it is open again.
                Err(Undone::Client(Error::Reopen)) => return Err(Error::Reopen.into()),
                Err(why) => self.asked.remove(0).end(Err(why)),
            }
        }
    }
    /// The turns fail, and the owner hears it. A change that waits can still count, so its wish
    /// goes on. The others are told, and nothing of theirs is anywhere.
    fn give_up(&mut self, halt: &Halt, say: &Say) {
        if self.asked.is_empty() {
            return;
        }
        let why = match say {
            Say::Away => Words::new("the relay does not answer", "le relais ne répond pas"),
            Say::Paused(why) => self.locate(halt, *why),
            Say::Over(why) => self.farewell(*why),
        };
        let waiting = self.client.as_ref().map(Client::waiting_change);
        let goes_on = |asked: &Asked| match (&asked.request, &waiting) {
            _ if matches!(say, Say::Over(_)) => false,
            (None, _) => false,
            (Some(request), Some(Ok(waiting))) => {
                asked.counted || waiting.as_ref() == Some(request)
            }
            // Nobody can tell now.
            (Some(_), _) => true,
        };
        let asked = std::mem::take(&mut self.asked).into_iter();
        let (kept, ended): (Vec<_>, Vec<_>) = asked.partition(goes_on);
        self.asked = kept;
        for asked in ended {
            let is_done = asked.counted && !matches!(asked.wish, Wish::Invite(_));
            asked.end(if is_done { Ok(()) } else { Err(Undone::Stopped(why.clone())) });
        }
    }

    /// Whether the last turns all asked for another one at once, and settled nothing.
    fn is_idle(&mut self) -> bool {
        let here = self.client.as_ref().and_then(|client| client.position().ok());
        let here = here.map(|position| position.number);
        self.idle = if self.at == here { self.idle.saturating_add(1) } else { 1 };
        self.at = here;
        self.idle > IDLE
    }

    fn open(&mut self) -> Result<(), Error> {
        if self.client.is_none() {
            let Place { log, root, key } = &self.place;
            self.client = Some(Client::open(root, **key, self.machine.id.clone(), log.clone())?);
            // The client does not store these answers: it asks the relay again.
            self.refused = None;
        }
        Ok(())
    }

    fn stand(&mut self, desk: &dyn Desk, standing: Standing) -> io::Result<()> {
        if self.told.as_ref() != Some(&standing) {
            desk.stands(&self.place.log, standing.clone())?;
            self.told = Some(standing);
        }
        Ok(())
    }

    fn work(&mut self, t: &impl Transport, desk: &dyn Desk, now: Instant) -> Result<Next, Halt> {
        // What this disk holds may say already that it is over, whatever the relay answers.
        if self.follow.ledger().revoked(&self.machine.id).is_some() {
            return Err(group::Error::Revoked.into());
        }
        self.open()?;
        let client = self.client.as_ref().ok_or(Error::Reopen)?;
        if client.has_ended()? {
            return Err(Halt::Closed);
        }
        if !client.group(Group::is_in)? {
            return Err(group::Error::Removed.into());
        }
        // First, whatever this turn sends: nothing else tells who was revoked since. When the
        // relay shows less of it, the channel is read on by the one that is held, which knows of
        // more revocations, and nothing leaves.
        let read = self.follow.read(t);
        let less = matches!(read, Err(follow::Error::Less));
        let mut ledger = if less { self.follow.ledger() } else { read? };
        if ledger.revoked(&self.machine.id).is_some() {
            // Another member takes it out. What comes meanwhile is not for it.
            return Err(group::Error::Revoked.into());
        }
        if client.passed()?.into_iter().any(|point| self.follow.disowns(point)) {
            // No error of the client tells it: this device may be alone since then.
            let mine = ledger.position().digest;
            return Err(group::Error::Directory(Sight::Another { mine }).into());
        }
        let Self { machine, place: Place { log, .. }, .. } = self;
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        if let Some(by) = client.let_in_by()? {
            // Nothing was settled since: this is said first.
            let at = client.position()?;
            in_room(client, log, &ledger, |room| desk.entered(room, &by, at))?;
            client.know_who_let_in()?;
        }
        // Also after a start: it may have been closed meanwhile.
        let mut closed = !self.sure || self.doubts || self.closed.is_some();
        for _ in 0..2 {
            closed = closed && is_closed(t, &machine.id, log)?;
        }
        (self.doubts, self.sure) = (false, true);
        self.closed = closed.then(|| self.closed.unwrap_or(now));
        let progress = self.read(t, desk, &mut ledger)?;
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        // Also when it shows less than this device has settled: it lost what others read.
        if progress == Progress::Behind {
            return Err(Halt::Behind);
        }
        if !client.is_at_the_end()? {
            return Ok(Next::Again);
        }

        let refused = self.let_go();
        // Even when it failed: another note may have been let go before.
        self.give_back(desk)?;
        refused?;
        let client = self.client.as_ref().ok_or(Error::Reopen)?;
        if let Some(Asked { wish: Wish::Invite(to), counted, .. }) = self.asked.first_mut()
            && client.unwelcomed()?.iter().any(|one| to.contains(one))
        {
            // It goes out first, then it is let in again.
            *counted = false;
        }
        if let Some(since) = self.closed {
            // Nothing opens the channel again once the desk was told that it is over.
            if now.saturating_duration_since(since) < REREAD {
                return Err(Halt::Closing);
            }
            self.client.as_mut().ok_or(Error::Reopen)?.end()?;
            return Err(Halt::Closed);
        }
        if less {
            return Err(follow::Error::Less.into());
        }

        let (id, snapshot) = (identity(self.machine), Snapshot::last(&ledger)?);
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        // Nobody else can make it, and those it lets in cannot read before.
        client.welcome(&id, snapshot)?;
        let look = |g: &Group| (g.unannounced(&id, snapshot), g.shut_out().next());
        let (line, shut_out) = client.group(look)?;
        // A device that is out has nothing else to say.
        let line = line?;
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        let (mut wait, mut more) = (REREAD, progress == Progress::More);
        let judged = line.is_none() && shut_out.is_none();
        if judged {
            self.due = None;
            if client.waiting_change()?.is_none() {
                self.left = false;
                for device in client.unwelcomed()? {
                    match client.remove(&id, snapshot, &device) {
                        Ok(_) => {
                            self.left = false;
                            break;
                        }
                        Err(Error::Group(group::Error::Rejected(_))) => self.left = true,
                        Err(other) => return Err(other.into()),
                    }
                }
                self.grant(t, snapshot)?;
            }
            // It is no word of the desk, and nobody else can make it.
            if self.send(t, desk, Leaves::Welcome)? {
                return Ok(Next::Again);
            }
            match self.obey(desk)? {
                Obeyed::Done => (),
                Obeyed::Held => {
                    // A change is not for the desk to hold.
                    more |= self.send(t, desk, Leaves::Group)?;
                    return Ok(if more { Next::Again } else { Next::Wait(wait) });
                }
                // What waits already may still leave, and make room.
                Obeyed::Spent => {
                    let moved = self.send(t, desk, Leaves::Judged)?;
                    return if moved { Ok(Next::Again) } else { Err(Error::Spent.into()) };
                }
                Obeyed::More => {
                    self.idle = 0;
                    return Ok(Next::Again);
                }
            }
        } else if client.waiting_change()?.is_none() {
            let due = *self.due.get_or_insert_with(|| now + chance(TOGETHER));
            if now < due {
                wait = due - now;
            } else {
                self.due = None;
                match shut_out.filter(|_| line.is_none()) {
                    Some(device) => _ = client.remove(&id, snapshot, &device)?,
                    None => _ = client.announce(&id, snapshot)?,
                }
            }
        }
        more |= self.send(t, desk, if judged { Leaves::Judged } else { Leaves::Group })?;
        Ok(if more { Next::Again } else { Next::Wait(wait) })
    }

    fn standing(&self) -> Result<Standing, Error> {
        let client = self.client.as_ref().ok_or(Error::Reopen)?;
        Ok(if client.ahead()?.len() > 1 {
            Standing::Warns(MISSED.into())
        } else if self.left {
            Standing::Warns(LEFT.into())
        } else {
            Standing::Follows
        })
    }

    /// Settle what the relay has, up to its end or to the ceiling of one turn.
    fn read(
        &mut self,
        t: &impl Transport,
        desk: &dyn Desk,
        ledger: &mut Arc<Ledger>,
    ) -> Result<Progress, Halt> {
        for _ in 0..PULLS {
            let progress = self.client.as_mut().ok_or(Error::Reopen)?.pull(t)?;
            self.consume(t, desk, ledger)?;
            if progress != Progress::More {
                return Ok(progress);
            }
        }
        Ok(Progress::More)
    }

    fn consume(
        &mut self,
        t: &impl Transport,
        desk: &dyn Desk,
        ledger: &mut Arc<Ledger>,
    ) -> Result<(), Halt> {
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        let (log, me, asked) = (&self.place.log, &self.machine.id, &mut self.asked);
        loop {
            let step = client.consume_in(ledger, |group, here, entry, read| {
                let came = came(entry, here, what(ledger, entry, &read)?);
                let members = &group.roster(ledger)?;
                desk.came(Room { log, policy: &group.policy().policy, members }, came)?;
                if read == Read::Control
                    && entry.kind == Kind::Change
                    && entry.device == *me
                    && let Some(oldest) = asked.first_mut()
                    && oldest.request.as_ref() == Some(&entry.request)
                {
                    oldest.counted = true;
                }
                Ok(())
            });
            match step {
                Ok(Some(())) => (),
                Ok(None) => return Ok(()),
                Err(Error::Group(group::Error::Directory(
                    sight @ (Sight::Ahead | Sight::There),
                ))) => {
                    let before = ledger.position();
                    *ledger = self.follow.read(t)?;
                    if ledger.position() == before {
                        // One that was restored has the line, and does not count yet.
                        return Err(if sight == Sight::Ahead {
                            Halt::NoSuchLine
                        } else {
                            Error::Group(group::Error::Directory(sight)).into()
                        });
                    }
                }
                Err(other) => return Err(other.into()),
            }
        }
    }

    /// The log was read since the relay refused this for good: it has it, or never will.
    fn let_go(&mut self) -> Result<(), Halt> {
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        let Some((request, why)) = self.refused.take() else { return Ok(()) };
        if let Refused::Code(Code::LogClosed) = why {
            // When it is closed, all that waits goes back to the desk.
            client.retry(&request);
            return Ok(());
        }
        match (client.withdraw(&request), why) {
            (Err(Error::NotWaiting), _) => return Ok(()),
            // The directory changed since: it may leave after all.
            (Err(Error::NotRefused), Refused::Unwelcome) => return Ok(()),
            // The others may read it where this device will never see it.
            (Err(Error::NotRefused), Refused::Misplaced) => {
                match client.abandon(&request, Dropped::Behind) {
                    // A change stays: its author would be cut off if it counted.
                    Ok(()) | Err(Error::NotRefused) => (),
                    Err(other) => return Err(other.into()),
                }
            }
            (done, _) => done?,
        }
        match why {
            Refused::Unwelcome | Refused::Code(Code::LogClosed) => Ok(()),
            Refused::Misplaced => Err(Halt::Misplaced),
            Refused::Code(_) => Err(Halt::TooLarge),
        }
    }

    /// Nothing that waits here leaves any more.
    fn let_all_go(&mut self, desk: &dyn Desk) -> Result<(), Halt> {
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        for request in client.waiting()? {
            client.abandon(&request, Dropped::Behind)?;
        }
        self.give_back(desk)
    }

    /// Tell the desk which notes will not leave. A crash in between tells it twice.
    fn give_back(&mut self, desk: &dyn Desk) -> Result<(), Halt> {
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        for (request, why) in client.dropped()? {
            let why = match why {
                Dropped::Recalled => room::Dropped::Recalled,
                Dropped::Behind => room::Dropped::Behind,
                Dropped::Refused => room::Dropped::Refused,
            };
            desk.dropped(&self.place.log, &request, why)?;
            client.know_dropped(&request)?;
        }
        Ok(())
    }

    /// Follow the orders of the desk.
    fn obey(&mut self, desk: &dyn Desk) -> Result<Obeyed, Halt> {
        let id = identity(self.machine);
        for _ in 0..ORDERS {
            // Another keeper may have read further.
            let ledger = &*self.follow.ledger();
            let snapshot = Snapshot::last(ledger)?;
            let log = &self.place.log;
            let client = self.client.as_mut().ok_or(Error::Reopen)?;
            let waiting = client.waiting()?;
            match in_room(client, log, ledger, |room| desk.next(room, &waiting))? {
                Order::Nothing => return Ok(Obeyed::Done),
                Order::Wait => return Ok(Obeyed::Held),
                Order::Recall(request) => {
                    match client.abandon(&request, Dropped::Recalled) {
                        Err(Error::NotWaiting) => {
                            desk.dropped(log, &request, room::Dropped::Recalled)?;
                        }
                        done => done?,
                    }
                    self.give_back(desk)?;
                }
                Order::Write(text) => match client.queue(&id, snapshot, &text) {
                    Ok(request) => desk.queued(log, &request)?,
                    // A change of this device leaves first, or a note goes back to the desk.
                    Err(Error::Pending | Error::Group(group::Error::Pending)) => {
                        return Ok(Obeyed::Done);
                    }
                    // A member was revoked since this turn began: the next one takes it out.
                    Err(Error::Group(group::Error::Revoked)) => return Ok(Obeyed::More),
                    Err(Error::Spent) => return Ok(Obeyed::Spent),
                    Err(other) => return Err(other.into()),
                },
            }
        }
        Ok(Obeyed::More)
    }

    /// Send what may leave. It answers whether the log or the desk has to be asked again.
    fn send(&mut self, t: &impl Transport, desk: &dyn Desk, what: Leaves) -> Result<bool, Halt> {
        let client = self.client.as_mut().ok_or(Error::Reopen)?;
        let (mut moved, mut asked) = (false, false);
        loop {
            let ledger = self.follow.ledger();
            let snapshot = Snapshot::last(&ledger)?;
            let notes = client.waiting()?;
            // The relay takes its time to answer: meanwhile another keeper may read who is revoked,
            // and the desk may hear a stop.
            let may_leave = |request: &RequestId| {
                let same =
                    self.follow.ledger().position() == ledger.position() && !self.follow.goes_on();
                let is_note = notes.contains(request);
                Ok::<_, Error>(same && (!is_note || desk.may_leave(&self.place.log, request)?))
            };
            let of = |kind: Kind| match what {
                Leaves::Welcome => kind == Kind::Welcome,
                Leaves::Group => kind != Kind::Note,
                Leaves::Judged => true,
            };
            let refused = match client.flush(snapshot, t, of, may_leave) {
                Ok(None) => return Ok(moved),
                Ok(Some(_)) => {
                    // The next turn has something to settle.
                    (moved, asked, self.idle) = (true, false, 0);
                    continue;
                }
                // The next turn gives it back, before anything newer is queued.
                Err(Error::Stale(request)) => {
                    client.withdraw(&request)?;
                    moved = true;
                    continue;
                }
                // A member is still to be taken out, and the notes wait for it.
                Err(Error::Group(group::Error::Revoked)) => {
                    return Ok(moved || what == Leaves::Judged);
                }
                Err(Error::Pending | Error::Held) => return Ok(true),
                Err(Error::Refused(why)) if why.error_code == Code::StaleNote => return Ok(true),
                Err(Error::Declined(request, code)) => {
                    self.doubts |= code == Code::LogClosed;
                    self.refused = Some((request, Refused::Code(code)));
                    return Ok(true);
                }
                Err(Error::Misplaced(request)) => {
                    self.refused = Some((request, Refused::Misplaced));
                    return Ok(true);
                }
                Err(Error::Unwelcome(request)) => {
                    self.refused = Some((request, Refused::Unwelcome));
                    return Ok(true);
                }
                Err(other) => other,
            };
            // Only two such answers in a row are sure.
            if asked || !is_for_good(&refused) {
                return Err(refused.into());
            }
            asked = true;
        }
    }

    fn judge(&self, halt: &Halt) -> Told {
        use Say::{Over, Paused};
        match halt {
            Halt::Directory(follow::Error::Relay(Error::Refused(why)))
                if why.error_code == Code::UnknownLog =>
            {
                later(Paused((
                    "the relay does not have the directory of this organisation",
                    "le relais n'a pas l'annuaire de cette organisation",
                )))
            }
            Halt::Client(Error::Group(group::Error::Directory(Sight::Another { .. })))
                if self.went_astray() =>
            {
                now(Over(FALSE))
            }
            Halt::Directory(follow::Error::Relay(e)) | Halt::Client(e) => of_client(e),
            Halt::Directory(follow::Error::Less) => later(Paused(LESS)),
            Halt::Directory(follow::Error::Store(_)) => later(Paused(STORE)),
            Halt::Directory(follow::Error::Damaged) => now(Paused((
                "the folder of the directory is damaged",
                "le dossier de l'annuaire est abîmé",
            ))),
            Halt::NoSuchLine => later(Paused((
                "an entry names a line that the directory does not have",
                "une entrée cite une ligne que l'annuaire n'a pas",
            ))),
            Halt::Behind => later(Paused((
                "the relay shows less of this channel than it did",
                "le relais montre moins de ce canal qu'avant",
            ))),
            Halt::TooLarge => now(Paused((
                "the relay does not take an entry of that size",
                "le relais ne prend pas une entrée de cette taille",
            ))),
            Halt::Closing => now(Paused((
                "the relay says that this channel is closed: nothing leaves",
                "le relais dit que ce canal est fermé : rien ne part",
            ))),
            Halt::Closed => now(Over((
                "this channel was closed: nobody can write there any more",
                "ce canal a été fermé : plus personne ne peut y écrire",
            ))),
            Halt::Idle => later(Paused((
                "turn after turn, nothing goes on here",
                "essai après essai, rien n'avance ici",
            ))),
            Halt::Misplaced => now(Paused((
                "the relay gave an entry a number that had already served",
                "le relais a donné à une entrée un numéro qui avait déjà servi",
            ))),
        }
    }

    /// This channel went by a directory, or its owner let an entry pass by it, and they approved
    /// another one. The keepers share it: the one of now decides, not the one of this turn.
    fn went_astray(&self) -> bool {
        let Some(client) = &self.client else { return false };
        client.directory().is_ok_and(|point| self.follow.denies(point))
            || client.passed().is_ok_and(|all| all.iter().any(|one| self.follow.disowns(*one)))
    }

    /// The last words on this channel. What was written there by a false directory has to be found
    /// again: where, and up to which entry.
    fn farewell(&self, why: Two) -> Words {
        let at = self.client.as_ref().and_then(|client| client.position().ok());
        let Some(at) = at.filter(|_| why == FALSE) else { return why.into() };
        let (log, n) = (&self.place.log, at.number.get());
        Words::from(why).and(
            &format!(". The channel is {log}, and this device read it up to the entry {n}"),
            &format!(". Le canal est {log}, et cet appareil l'a lu jusqu'à l'entrée {n}"),
        )
    }

    /// What the owner has to compare: the entry that stops this device, or the two directories.
    fn locate(&self, halt: &Halt, why: Two) -> Words {
        let mut why = Words::from(why);
        if let Halt::Directory(follow::Error::Less) = halt {
            let ends = self.follow.ends().words();
            why = why.and(". ", ". ").and(&ends.en, &ends.fr);
        }
        let (ledger, Some(client)) = (self.follow.ledger(), self.client.as_ref()) else {
            return why;
        };
        let stops = matches!(halt, Halt::Client(Error::Stopped(_)) | Halt::NoSuchLine);
        let entry = if stops { client.oldest().ok().flatten() } else { None };
        let kept = client.directory().ok();
        // Then no entry is to blame, and none is to be passed.
        let elsewhere = kept.filter(|kept| ledger.sight(*kept) != Sight::There);
        if let Halt::Client(Error::Group(e) | Error::Stopped(e)) = halt
            && let group::Error::OlderDirectory | group::Error::Directory(Sight::Another { .. }) = e
        {
            let cited = entry.as_ref().and_then(|entry| client.group(|g| g.cited(entry)).ok()?);
            let (mine, other) = (ledger.position(), elsewhere.or(cited).or(kept));
            let (n, digest) = (mine.number.get(), mine.digest);
            why = why.and(
                &format!(". This device read line {n}, {digest}"),
                &format!(". Cet appareil a lu la ligne {n}, {digest}"),
            );
            if let Some(Point { number, digest }) = other {
                let n = number.get();
                let (en, fr) = if elsewhere.is_some() {
                    ("The channel goes", "Le canal suit")
                } else {
                    ("The entry goes", "L'entrée suit")
                };
                why = why.and(
                    &format!(". {en} by line {n}, {digest}"),
                    &format!(". {fr} la ligne {n}, {digest}"),
                );
            }
        }
        if let Some(entry) = entry.filter(|_| elsewhere.is_none()) {
            let (n, by) = (entry.number.get(), &entry.device.as_str()[..8]);
            let (what, risk) = at_risk(entry.kind);
            why = why.and(
                &format!(" (entry {n}, {} of the device {by}). To go past it: {}", what.0, risk.0),
                &format!(" (entrée {n}, {} de l'appareil {by}). La passer : {}", what.1, risk.1),
            );
        }
        if let Halt::NoSuchLine = halt {
            why = why.and(LATER.0, LATER.1);
        }
        let shut_in = |g: &Group| {
            Snapshot::last(&ledger)
                .is_ok_and(|at| g.check_members(at) == Err(group::Error::Revoked))
        };
        if client.group(shut_in).unwrap_or(false) {
            why = why.and(
                ". A revoked device is still in this channel, and no note leaves",
                ". Un appareil révoqué est encore dans ce canal, et aucune note ne part",
            );
        }
        why
    }
}

/// What an entry is, and what its reader loses by going past it.
fn at_risk(kind: Kind) -> (Two, Two) {
    let nothing = ("nothing is lost here", "rien n'est perdu ici");
    match kind {
        Kind::Note => (
            ("a note", "une note"),
            ("this device never reads it", "cet appareil ne la lira jamais"),
        ),
        Kind::Change => (
            ("a change of the group", "un changement du groupe"),
            (
                "if it counts for the others, this device is cut off",
                "s'il compte pour les autres, cet appareil est coupé du groupe",
            ),
        ),
        Kind::Revocation => (
            ("a revocation", "une révocation"),
            (
                "a device that the others shut out may read what this one writes from then on",
                "un appareil que les autres ont exclu pourra lire ce que celui-ci écrira ensuite",
            ),
        ),
        Kind::Welcome => (("a welcome", "une bienvenue"), nothing),
        Kind::Join => (
            ("a request to come in", "une demande d'entrée"),
            (
                "nobody here sees that this device asks",
                "personne ici ne verra que cet appareil demande à entrer",
            ),
        ),
        Kind::Checkpoint => (("a checkpoint", "un point de contrôle"), nothing),
        Kind::Statement => (("a line of the directory", "une ligne de l'annuaire"), nothing),
    }
}

/// Post this line in the directory, and read it as far as this very line: the relay has then shown
/// all that came before.
pub(crate) fn post_blank(
    t: &impl Transport,
    follow: &Follow,
    device: &DeviceId,
    line: &Append,
) -> Result<Arc<Ledger>, Error> {
    let log = follow.ledger().log().clone();
    let entry = agora_client::post_blank(t, device, &log, line)?;
    let ledger = follow.read(t).map_err(of_follow)?;
    if holds(&ledger, &entry) { Ok(ledger) } else { Err(of_follow(follow::Error::Less)) }
}
pub(crate) fn of_follow(why: follow::Error) -> Error {
    match why {
        follow::Error::Relay(why) => why,
        follow::Error::Store(why) => why.into(),
        // The relay does not show it.
        follow::Error::Less | follow::Error::Damaged => {
            group::Error::Directory(Sight::Ahead).into()
        }
    }
}

/// The same words, where no channel stands behind them.
pub(crate) fn words(e: &Error) -> Two {
    match of_client(e).0 {
        Say::Away => ("the relay does not answer", "le relais ne répond pas"),
        Say::Paused(why) | Say::Over(why) => why,
    }
}

/// What the client answers, for the owner. Each variant is here by its name: a new one asks
/// for its own words.
fn of_client(e: &Error) -> Told {
    use Say::{Away, Paused};
    match e {
        Error::Transport => later(Away),
        Error::Refused(why) => refused(why.error_code),
        Error::Group(why) => of_group(why),
        Error::Stopped(why) => stopped(why),
        Error::Io(_) | Error::Reopen => later(Paused(STORE)),
        Error::Authentication | Error::StorageFormat => now(Paused((
            "the store of this channel does not open with the key of this device",
            "le magasin de ce canal ne s'ouvre pas avec la clé de cet appareil",
        ))),
        Error::Replaced => now(Paused((
            "another folder took the place of the store",
            "un autre dossier a pris la place du magasin",
        ))),
        Error::Random | Error::Encryption => later(Paused((
            "the cryptography of this device fails",
            "la cryptographie de cet appareil échoue",
        ))),
        Error::BadPage(_) | Error::Protocol => later(Paused((
            "the relay does not answer as a relay does",
            "le relais ne répond pas comme un relais",
        ))),
        Error::Emptied(_) => later(Paused((
            "the relay dropped an entry that this device needed: it has to be removed there, and \
             invited again",
            "le relais a effacé une entrée dont cet appareil avait besoin : il faut l'y retirer, puis le réinviter",
        ))),
        Error::WrongDevice => now(Paused((
            "the token is the one of another device",
            "le jeton est celui d'un autre appareil",
        ))),
        Error::Version(_) => now(Paused((
            "the relay speaks no version that this program knows: update it",
            "le relais ne parle aucune version que ce programme connaît : mets-le à jour",
        ))),
        Error::Exists
        | Error::NotRefused
        | Error::NotWaiting
        | Error::Stale(_)
        | Error::Declined(..)
        | Error::Misplaced(_)
        | Error::Unwelcome(_)
        | Error::Held
        | Error::Pending
        | Error::NotTaken(_)
        | Error::TooLarge => later(Paused(LOST)),
        Error::Spent => now(Paused((
            "the relay refused too many texts in a row: the others could not read the next ones \
             before the group changes",
            "le relais a refusé trop de textes de suite : les autres ne pourraient pas lire les prochains avant un changement du groupe",
        ))),
    }
}

fn refused(code: Code) -> Told {
    use Say::{Away, Paused};
    match code {
        Code::RateExceeded | Code::Draining => later(Away),
        Code::TokenRefused => now(Paused((
            "the relay refuses the token of this device",
            "le relais refuse le jeton de cet appareil",
        ))),
        Code::NotEnabled => now(Paused((
            "Agora is off for this organisation",
            "Agora est désactivé pour cette organisation",
        ))),
        Code::VolumeExceeded => now(Paused((
            "the relay takes nothing more from this account",
            "le relais ne prend plus rien de ce compte",
        ))),
        Code::UnknownLog => later(Paused((
            "the relay no longer shows this channel to this account",
            "le relais ne montre plus ce canal à ce compte",
        ))),
        Code::LogClosed
        | Code::EntryTooLarge
        | Code::NotAllowed
        | Code::Malformed
        | Code::UnknownDevice
        | Code::NoKeyPackage
        | Code::RequestReused
        | Code::StaleNote => later(Paused((
            "the relay refuses what this program sends",
            "le relais refuse ce que ce programme envoie",
        ))),
    }
}

fn of_group(why: &group::Error) -> Told {
    use Say::{Over, Paused};
    match why {
        group::Error::Removed => now(Over(REMOVED)),
        group::Error::Revoked => now(Over(REVOKED)),
        group::Error::Identity => now(Paused((
            "the directory does not have this device",
            "l'annuaire n'a pas cet appareil",
        ))),
        group::Error::Policy => now(Paused((
            "this account may not write in this channel",
            "ce compte n'a pas le droit d'écrire dans ce canal",
        ))),
        group::Error::OlderDirectory => later(Paused(LESS)),
        group::Error::Directory(Sight::Another { .. }) => now(Paused(TWO)),
        group::Error::Directory(Sight::Ahead | Sight::There) => later(Paused((
            "the directory of the organisation does not count yet",
            "l'annuaire de l'organisation ne compte pas encore",
        ))),
        _ => later(Paused(LOST)),
    }
}

/// No entry after this one is read before the owner does something.
fn stopped(why: &group::Error) -> Told {
    use Say::{Over, Paused};
    now(match why {
        group::Error::Removed => Over(REMOVED),
        group::Error::Directory(_) => Paused(TWO),
        group::Error::Rejected(_) => Paused((
            "a change needs a newer version of this program: update it",
            "un changement demande une version plus récente de ce programme : mets-le à jour",
        )),
        _ => Paused((
            "this device cannot follow the group: it has to come back as a new one",
            "cet appareil ne peut plus suivre le groupe : il doit revenir comme un nouvel appareil",
        )),
    })
}

fn is_closed(t: &impl Transport, device: &DeviceId, log: &LogId) -> Result<bool, Error> {
    Ok(logs(t, device)?.iter().any(|one| one.log == *log && one.closed))
}

fn is_for_good(e: &Error) -> bool {
    let codes = [Code::LogClosed, Code::EntryTooLarge];
    matches!(e, Error::Protocol)
        || matches!(e, Error::Refused(why) if codes.contains(&why.error_code))
}

pub(crate) fn identity(machine: &Machine) -> Identity<'_> {
    Identity { device: &machine.id, pair: &machine.key }
}

fn in_room<T>(
    client: &Client,
    log: &LogId,
    ledger: &Ledger,
    ask: impl FnOnce(Room<'_>) -> io::Result<T>,
) -> Result<T, Error> {
    let look = |g: &Group| (g.policy().policy.clone(), g.roster(ledger));
    let (policy, members) = client.group(look)?;
    Ok(ask(Room { log, policy: &policy, members: &members? })?)
}

fn came<'a>(entry: &Entry, here: Position, what: What<'a>) -> Came<'a> {
    Came { number: entry.number, digest: here.digest, time: entry.time, what }
}
fn what<'a>(ledger: &'a Ledger, entry: &'a Entry, read: &'a Read) -> Result<What<'a>, Error> {
    let by = || {
        // It signed: the directory has it.
        let enrolled = ledger.known(&entry.device).ok_or(group::Error::Identity)?;
        Ok::<_, Error>(By { device: &entry.device, enrolled })
    };
    Ok(match read {
        Read::Note(bytes) => What::Note { by: by()?, bytes },
        Read::Sent => What::Sent(&entry.request),
        Read::Control => What::Control { by: by()?, kind: entry.kind },
        Read::Worthless(_) => What::Nothing,
    })
}

/// A moment drawn at random, up to `most`.
fn chance(most: Duration) -> Duration {
    let dice: [u8; 4] = AwsLc.random_array().expect("AWS-LC gives random bytes");
    most.mul_f64(f64::from(u32::from_ne_bytes(dice)) / f64::from(u32::MAX))
}

/// From one second, twice as long after each failure. Devices cut off together come back
/// apart.
pub(crate) fn pause(misses: u32, most: Duration) -> Duration {
    let whole = Duration::from_secs(1 << misses.min(16)).min(most);
    whole / 2 + chance(whole / 2)
}
