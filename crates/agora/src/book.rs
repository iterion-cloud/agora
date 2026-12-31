//! All that the daemon of one agent has in hand, but for its keys and its network: the
//! channels as they were read, what each session wrote, and what the owner decided. It
//! answers the tools, and tells the keeper of each channel what leaves. `docs/daemon.md`,
//! "The book", says what it holds and for how long.
//!
//! It is a value. It reads no clock and no file, draws nothing and waits for nothing: the
//! caller gives all of it in [`Given`], saves the whole after each call, and shows it only then.

mod channel;
mod home;
mod outbox;
mod projects;
mod rules;

pub use channel::{GONE, GROUPS, KNOWN, LOST, Lost, Stands};
pub use outbox::{DAYS, IN_HAND, RETURNS};
pub use projects::PROJECTS;
pub use rules::{Carried, Given, Machine, Unreadable};

use crate::{
    mail::{Arrived, At, Hears, Mail, Signed},
    names::Labels,
    room::{Came, Room, Standing, What as Entry, Words},
    server::{Caller, Fault, Heard},
};
use agora_contract::{
    config::{self, Active},
    directory::{Device, Owner, fingerprint},
    harness::{
        self, CLAIM_SECONDS, Claimed, DRAFT_SECONDS, Error, Inbox, Join, Joined, Letter, MEMBERS,
        Outcome, Read, Refusal, Sent, Standing as Whose, Unsent, Waiting,
    },
    ids::{
        AgentId, ChannelLabel, DeviceId, Digest, EntryNumber, Folder, Harness, Key, LogId,
        MessageName, Model, Number, Party, PersonId, Program, Role, Session,
    },
    message::{self, Content, DONE, HOPS, Identity, Message, Receipt, Rejected, State},
    policy::Class,
    relay::Position,
};
use agora_core::outgoing::{Contacts, Day, Refused, Verdict};
use channel::{Channel, Known, identity};
use home::{Decided, Door, House};
use outbox::{Item, Look, Place, READ, Stage, What, counts};
use projects::Projects;
use rules::{is_there, reaches, rules_of, start_alike};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{
        self,
        ErrorKind::{InvalidInput, NotADirectory, NotFound},
    },
    num::NonZeroU32,
    path::{Path, PathBuf},
};

/// How many channels are followed at once. The home always finds its place.
pub const CHANNELS: usize = 256;
/// How many people and agents are told apart by the start of their identifier. The others are
/// called by all of it.
pub const MET: usize = 20_000;
/// How many texts of the sessions can wait at once.
pub const TEXTS: usize = 1000;
/// How many receipts can wait at once. The oldest are let go first.
pub const RECEIPTS: usize = 2000;
/// How many texts with a key, and how many `agora_done`, one session can write.
pub const KEYS: usize = 1000;
/// How many claims one session can still finish.
pub const HAD: usize = 1000;
/// How far back in its home a configuration can cite.
pub const HISTORY: u64 = 1000;
/// The most addresses that one answer of `agora_join` holds.
const SHOWN: usize = 10_000;
/// The most links that are followed for one path, as many as Linux follows.
const LINKS: u8 = 40;

const NO_SESSION: &str =
    "This client does not know this session. Call agora_join with a role and no session.";
const NO_CHANNEL: &str = "Call agora_join with your session: it lists your channels.";
const NO_MESSAGE: &str =
    "No message has this name, or it is gone. Call agora_inbox to see what waits.";
const OLD: &str =
    "No message that can be answered or taken has this name, or it is too old. Write a new one.";
const ELSEWHERE: &str = "This message is in another channel. Answer it there.";
const NOBODY: &str =
    "Nobody in this channel has this name. Call agora_join with your session to see who is there.";
const OTHER_KEY: &str = "This session gave this key to another message. Choose another key.";
const STOPPED: &str =
    "Your owner stopped every agent. Send nothing until you hear that they go on.";
const PAUSED: &str =
    "The client stopped in this channel, and told your owner why. Go on with something else.";
const POLICY: &str = "Agents may not write in this channel. You can read it.";
const LIMIT: &str = "A limit of your owner does not allow it. Do not try another way: ask them.";
const PROJECT: &str = "The .agora.yaml of this project does not allow it. Tell your owner.";
const UNREADABLE: &str = "The .agora.yaml of this project cannot be read, so only the channel of your owner works here. Tell them to correct it.";
const FOLDER: &str = "The path of this folder is not plain text, so no session can work here. Tell your owner to rename it.";
const HOUR_FULL: &str = "Too many messages went to this channel in an hour. Try again later.";
const TOO_MANY_HOPS: &str =
    "Agents have answered each other too many times here. Ask your owner to answer.";
const WORDS: &str = "Your owner has to see this text first. Send it with agora_send, then call agora_done without a text.";
const ASIDE: &str = "Your owner has to see first what one of your sessions tells another. Send it with agora_send in another channel, where it waits for their answer, and end work with agora_done without a text.";
const WAITING_FULL: &str = "Too many messages wait to leave. Wait until some have left.";
const KEYS_FULL: &str = "This session has written too many messages. Call agora_join with a role and no session to start another one.";
const NEVER: &str =
    "This session never had this claim. Give the generation that agora_claim answered, or none.";
const TAKEN: &str = "This claim did not count, and nobody has this work now. Read the message again, then claim it once more if it is still to do.";
const AWAY: &str =
    "the relay does not answer, and nobody would know of this claim. Try again later";
/// What a call for a claim answers when it waited too long.
pub const LATE: &str =
    "the relay did not answer in time, so this claim is taken back. Try again later";

fn no(error: Error, hint: impl Into<String>) -> Fault {
    Refusal { error, hint: hint.into() }.into()
}

/// The store keeps the folder of each session as text.
pub(crate) fn unnamed() -> Fault {
    no(Error::NotAllowed, FOLDER)
}

fn number(n: u64) -> Number {
    n.try_into().expect("numbers and times stay below 2^53")
}

/// How the agent calls what it wrote and that waits.
pub(crate) fn draft(n: u64) -> EntryNumber {
    n.try_into().expect("they start at 1")
}

/// Whether a working directory is in a folder of the settings, whose `~` is `home`. Links are
/// followed in both, those that lead nowhere too: a text can wait while its disk is out. When
/// nobody can tell where that folder is, its limit applies.
pub fn inside(limit: &Folder, home: &Path, folder: &Path) -> bool {
    let limit = PathBuf::from(limit.path(&home.to_string_lossy()));
    let limit = limit.canonicalize().ok().or_else(|| follow(&limit));
    limit.is_none_or(|limit| folder.starts_with(limit))
}

/// Where a path that is not there leads, as far as the disk shows. Nothing when a link cannot be
/// read, or when they turn in circles.
fn follow(path: &Path) -> Option<PathBuf> {
    let parts = |path: &Path| -> Vec<_> {
        path.components().rev().map(|part| part.as_os_str().to_owned()).collect()
    };
    let (mut left, mut found, mut links) = (parts(path), PathBuf::new(), 0);
    while let Some(part) = left.pop() {
        if part == ".." {
            found.pop();
            continue;
        }
        let next = found.join(part);
        match next.read_link() {
            Ok(to) if links < LINKS => {
                links += 1;
                left.extend(parts(&to));
            }
            // It is no link, or nothing is there.
            Err(e) if matches!(e.kind(), InvalidInput | NotFound | NotADirectory) => found = next,
            Ok(_) | Err(_) => return None,
        }
    }
    Some(found)
}

/// The agent that this book is for, and the person it belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    pub agent: AgentId,
    pub owner: PersonId,
}

impl Me {
    fn is_owned_by(&self, owner: &Owner) -> bool {
        matches!(owner, Owner::Person(person) if *person == self.owner)
    }
}

/// A device of the owner whose signature was checked already.
fn device_of(me: &Me) -> Device {
    Device {
        owner: Owner::Person(me.owner.clone()),
        key: vec![],
        authority: Some(vec![]),
        level: None,
        enrolled: draft(1),
        revoked: None,
    }
}

/// What a channel was told of a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Said {
    role: Option<Role>,
    harness: Option<Harness>,
    model: Option<Model>,
    /// The last entry that was read then.
    at: u64,
}

/// What became of a text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum End {
    Sent(MessageName),
    Declined,
    Refused(Unsent),
}

/// A text of a session, that the same call must not write again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Wrote {
    key: Option<Key>,
    /// The digest of the whole call. Nothing for a message without a key.
    call: Option<Digest>,
    /// The agent heard that it had to wait.
    waited: bool,
    /// Its owner was asked.
    held: bool,
    end: Option<(End, u64)>,
}

/// A claim that the log took for this session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Had {
    /// The number of the claim in the book.
    n: u64,
    /// The message.
    at: At,
    generation: NonZeroU32,
    until: Number,
}

/// A session, as others see it and as it wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Speaker {
    /// Where it joined first. What it knows was read there.
    project: PathBuf,
    role: Option<Role>,
    harness: Option<Harness>,
    model: Option<Model>,
    said: BTreeMap<LogId, Said>,
    had: VecDeque<Had>,
    wrote: BTreeMap<u64, Wrote>,
}

impl Speaker {
    fn had(&mut self, claim: Had) {
        self.had.push_back(claim);
        if self.had.len() > HAD {
            self.had.pop_front();
        }
    }

    /// The text that this same call wrote.
    fn again(&self, key: Option<&Key>, call: &Digest) -> Option<Result<u64, Fault>> {
        let mut found = self.wrote.iter().filter(|(_, wrote)| wrote.call.is_some());
        let (n, wrote) = match key {
            Some(key) => found.find(|(_, wrote)| wrote.key.as_ref() == Some(key))?,
            None => found.find(|(_, wrote)| wrote.key.is_none() && wrote.call == Some(*call))?,
        };
        let is_same = wrote.call == Some(*call);
        Some(if is_same { Ok(*n) } else { Err(no(Error::KeyUsed, OTHER_KEY)) })
    }

    fn is_full(&self) -> bool {
        self.wrote.values().filter(|wrote| wrote.call.is_some()).count() >= KEYS
    }

    /// It is told now what became of this draft. That answer can be lost: the next ones say it for a
    /// day more, however old it is.
    fn learns(&mut self, ended: Outcome, now: u64) {
        let (draft, end) = match ended {
            Outcome::Sent { message, draft: Some(draft) } => (draft, End::Sent(message)),
            Outcome::Declined { draft } => (draft, End::Declined),
            Outcome::Refused { draft, why } => (draft, End::Refused(why)),
            Outcome::Sent { draft: None, .. } | Outcome::Held { .. } | Outcome::Queued { .. } => {
                return;
            }
        };
        let gone = Wrote { key: None, call: None, waited: true, held: true, end: None };
        let wrote = self.wrote.entry(draft.get()).or_insert(gone);
        (wrote.waited, wrote.end) = (true, Some((end, now)));
    }

    fn tidy(&mut self, now: u64) {
        self.wrote.retain(|_, wrote| {
            wrote.call.is_some() || wrote.end.as_ref().is_none_or(|(_, at)| is_recent(*at, now))
        });
    }
}

fn is_recent(at: u64, now: u64) -> bool {
    now.saturating_sub(at) < u64::from(DRAFT_SECONDS)
}

/// A channel, for the owner of this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Followed {
    pub log: LogId,
    pub label: ChannelLabel,
    /// The device that let this one in.
    pub by: DeviceId,
    pub stands: Stands,
    /// Why it is paused or over, or what its owner has to know while it goes on.
    pub why: Option<Words>,
    /// What will never leave, the oldest first.
    pub lost: Vec<Lost>,
    /// It is the home of the agent.
    pub is_home: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    me: Me,
    mail: Mail,
    labels: Labels,
    /// Everyone that this client knows of, so that no name means two of them.
    met: BTreeSet<Identity>,
    channels: BTreeMap<LogId, Channel>,
    speakers: BTreeMap<Session, Speaker>,
    projects: Projects,
    contacts: Contacts,
    days: Vec<Day>,
    /// The configuration in force, or the last one that was.
    active: Option<Active>,
    /// What has not left, by its number, in the order it was written.
    items: BTreeMap<u64, Item>,
    /// The last number that was given.
    last: u64,
    decided: Decided,
    /// The home where the drafts and the days are.
    door: Option<Door>,
    /// The agent was stopped on this machine, and no home that is open shows it: the next one
    /// does.
    halt: bool,
    /// The channels whose keeper may have something to do.
    #[serde(skip)]
    stirred: BTreeSet<LogId>,
}

impl Book {
    /// `clock` is in milliseconds.
    pub fn new(me: Me, clock: u64) -> Self {
        Self {
            me,
            mail: Mail::new(clock),
            labels: Labels::default(),
            met: BTreeSet::new(),
            channels: BTreeMap::new(),
            speakers: BTreeMap::new(),
            projects: Projects::default(),
            contacts: Contacts::default(),
            days: vec![],
            active: None,
            items: BTreeMap::new(),
            last: 0,
            decided: Decided::NOTHING,
            door: None,
            halt: false,
            stirred: BTreeSet::new(),
        }
    }

    pub fn me(&self) -> &Me {
        &self.me
    }

    /// The daemon starts again. Nothing leaves until the home is read to its end, then what
    /// each project has read. No call waits for its answer any more.
    pub fn start(&mut self, given: &Given) {
        self.mail.start(given.now);
        let mut there = vec![];
        for (log, channel) in &mut self.channels {
            if matches!(channel.stands, Stands::Follows | Stands::Paused) {
                channel.stands = Stands::Away;
                channel.why = None;
            }
            if let Some(house) = &mut channel.house {
                house.is_mute = false;
            }
            there.push((log.clone(), channel.owners(), channel.policy.class));
        }
        for (log, owners, class) in there {
            self.stay(&log, &owners);
            self.reclassify(&log, class);
        }
        self.doubt();
        let is_claim = |item: &Item| matches!(item.what, What::Claim { .. });
        let claims = self.items.iter().filter(|(_, item)| is_claim(item)).map(|(n, _)| *n);
        claims.collect::<Vec<_>>().into_iter().for_each(|n| self.cancel(n));
        let wrote = self.speakers.values_mut().flat_map(|speaker| speaker.wrote.values_mut());
        wrote.filter(|wrote| wrote.end.is_none()).for_each(|wrote| wrote.waited = true);
        self.settle(given);
    }

    /// These keepers said nothing for a while: the machine slept, or they are gone. What waits
    /// for their channels waits until each is read again to its end.
    pub fn silent(&mut self, is_silent: impl Fn(&LogId) -> bool) {
        let mut any = false;
        for (log, channel) in &mut self.channels {
            if channel.stands == Stands::Follows && is_silent(log) {
                channel.stands = Stands::Away;
                any = true;
            }
        }
        if any {
            self.doubt();
        }
    }

    /// The keepers that may have something to do since the last time.
    pub fn stirred(&mut self) -> BTreeSet<LogId> {
        std::mem::take(&mut self.stirred)
    }

    pub fn followed(&self) -> Vec<Followed> {
        let home = self.home().map(|(log, _, _)| log);
        let shown = |(log, channel): (&LogId, &Channel)| Followed {
            log: log.clone(),
            label: channel.label.clone(),
            by: channel.by.clone(),
            stands: channel.stands,
            why: channel.why.clone(),
            lost: channel.lost.iter().cloned().collect(),
            is_home: home == Some(log),
        };
        self.channels.iter().map(shown).collect()
    }

    /// After anything that may change what waits for whom.
    fn settle(&mut self, given: &Given) {
        self.decide(given.now);
        self.tidy(given.now);
        self.wake(given);
    }

    /// Whether this channel was read to its end a moment ago.
    pub fn is_followed(&self, log: &LogId) -> bool {
        self.channels.get(log).is_some_and(|channel| channel.stands == Stands::Follows)
    }

    // What the keepers say.

    fn channel(&mut self, log: &LogId) -> io::Result<&mut Channel> {
        let why = "the desk was not told that this device came in this channel";
        self.channels.get_mut(log).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, why))
    }

    /// The same, of a channel that this device is in: only [`Book::entered`] opens again one that
    /// is over, since it says who is there.
    fn live(&mut self, log: &LogId) -> io::Result<&mut Channel> {
        let channel = self.channel(log)?;
        if channel.is_over() {
            let why = "this channel is over until this device comes in again";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        Ok(channel)
    }

    pub fn entered(
        &mut self,
        room: Room<'_>,
        by: &DeviceId,
        at: Position,
        given: &Given,
    ) -> io::Result<()> {
        let log = room.log;
        if self.channels.get(log).is_some_and(|channel| at.number.get() <= channel.start) {
            return Ok(());
        }
        self.meet(room);
        let file = self.active.as_ref().map(|active| active.channels.clone()).unwrap_or_default();
        let label = self.labels.give(log, &room.policy.name, &file);
        let mut new = Channel::new(room, label, by, at.number);
        if Self::is_house(&self.me, &new) {
            let mut house = House::new(&self.me, at.number, at.digest);
            // A stop that another home has still to show is for this one too, whichever of them
            // ends first. The log can hold it already: under its own name, it would be a copy.
            let is_untold = self.houses().any(|other| other.halt.is_some());
            if std::mem::take(&mut self.halt) || is_untold {
                house.halt = Some(given.id());
            }
            new.house = Some(house);
        }
        if self.channels.contains_key(log) {
            // Nobody was there, as far as this device knows.
            self.stay(log, &[]);
            self.abandon(log, given);
            self.channel(log)?.again(new);
        } else {
            self.make_room(new.house.is_some())?;
            self.channels.insert(log.clone(), new);
        }
        self.reclassify(log, room.policy.class);
        if self.houses().count() > 1 {
            // The owner closes one, then confirms in the other.
            let houses = self.channels.values_mut().filter_map(|one| one.house.as_mut());
            houses.for_each(|house| house.home.stop(house.home.last()));
        }
        // It may be another home, or hold what nobody could read until now.
        self.doubt();
        self.review(given);
        self.settle(given);
        Ok(())
    }

    /// One that is over and that no text waits for goes first.
    fn make_room(&mut self, is_home: bool) -> io::Result<()> {
        if is_home || self.channels.len() < CHANNELS {
            return Ok(());
        }
        let is_free = |log: &LogId| self.items.values().all(|item| item.place.channel != *log);
        let mut over = self.channels.iter().filter(|(log, one)| one.is_over() && is_free(log));
        let Some(log) = over.next().map(|(log, _)| log.clone()) else {
            return Err(io::Error::other(format!("{CHANNELS} channels are followed already")));
        };
        self.channels.remove(&log);
        // Nobody knows any more who had them.
        self.mail.forget(&log);
        Ok(())
    }

    /// Everyone there can be named from now on. Tells whether the name of someone else may have
    /// changed: two identifiers start alike.
    fn meet(&mut self, room: Room<'_>) -> bool {
        let mut some = false;
        for (_, owner) in room.members {
            for one in [identity(owner), Identity::Person(owner.person().clone())] {
                if self.met.len() < MET && !self.met.contains(&one) {
                    some = some || self.met.iter().any(|other| start_alike(other, &one));
                    self.met.insert(one);
                }
            }
        }
        some
    }

    /// The channel is as this room says. `at` is the entry that made it so.
    fn see(&mut self, room: Room<'_>, at: Option<EntryNumber>, given: &Given) {
        let log = room.log;
        let channel = self.channels.get_mut(log).expect("it is known");
        let moved = channel.members != room.members;
        if !moved && channel.policy == *room.policy {
            return;
        }
        let is_new = |(device, _): &&(DeviceId, Owner)| {
            !channel.members.iter().any(|(before, _)| before == device)
        };
        let came = room.members.iter().any(|one| is_new(&one));
        channel.members = room.members.to_vec();
        if channel.policy.name != room.policy.name {
            let file = self.active.as_ref().map(|active| &active.channels);
            let none = BTreeMap::new();
            channel.label = self.labels.give(log, &room.policy.name, file.unwrap_or(&none));
        }
        channel.policy = room.policy.clone();
        channel.regroup();
        if let Some(at) = at.filter(|_| came) {
            channel.newcomer = at.get();
            if let Some(house) = &mut channel.house {
                house.home.lets_in(at.into());
            }
        }
        if moved {
            let owners = channel.owners();
            self.stay(log, &owners);
            if self.meet(room) {
                self.review(given);
            }
        }
        self.reclassify(log, room.policy.class);
    }

    fn reclassify(&mut self, log: &LogId, class: Class) {
        if self.projects.reclassify(log, class) {
            self.doubt();
        }
    }

    pub fn came(&mut self, room: Room<'_>, came: Came<'_>, given: &Given) -> io::Result<()> {
        let log = room.log;
        let channel = self.live(log)?;
        let Came { number, digest, time, what } = came;
        if number.get() <= channel.last {
            return Ok(());
        }
        if number.get() != channel.last + 1 {
            let why = format!("entry {} came after entry {}", number.get(), channel.last);
            return Err(io::Error::new(io::ErrorKind::InvalidData, why));
        }
        channel.last = number.get();
        // Whatever it is, it may count for what is in hand.
        channel.doubt();
        if let Some(house) = &mut channel.house {
            house.read(number, digest);
        }
        self.see(room, Some(number), given);
        let at = (number, time);
        match what {
            Entry::Note { by, bytes } => {
                let author = identity(&by.enrolled.owner);
                // One that breaks a rule counts for nothing.
                if let Ok(message) = Message::read(bytes, &author) {
                    let channel = self.channel(log)?;
                    let effect = channel.hear(at, &author, &message, false);
                    if effect != agora_contract::claims::Effect::Duplicate {
                        self.elsewhere(log, at, &author, &message, given);
                        self.decides(log, at, by, &message, given);
                        self.comes(log, number, &message, given);
                    }
                }
            }
            Entry::Sent(request) => self.sent(log, at, request, given),
            // The room says what it changed.
            Entry::Control { .. } | Entry::Nothing => {}
        }
        self.settle(given);
        Ok(())
    }

    /// Another device of this agent wrote: its hour is the same.
    fn elsewhere(
        &mut self,
        log: &LogId,
        (_, time): (EntryNumber, Number),
        author: &Identity,
        message: &Message,
        given: &Given,
    ) {
        if *author == self.myself() && counts(message) {
            self.last += 1;
            let channel = self.channels.get_mut(log).expect("it is known");
            channel.wrote.insert(self.last, time.get().min(given.now));
        }
    }

    /// A message of the log goes to the sessions that it is for.
    fn comes(&mut self, log: &LogId, number: EntryNumber, message: &Message, given: &Given) {
        let channel = &self.channels[log];
        let Some(known) = channel.known.get(&number.get()) else { return };
        let Some(kind) = known.kind else { return };
        let (author, session, to) = (known.author(), &known.session, &known.to);
        let me = self.myself();
        // The home has no other public than its owner and the agent.
        let is_at_home = *author == me || self.whose(author) == Whose::Owner;
        if channel.house.is_some() && !is_at_home {
            return;
        }
        let signed = Signed { author: author.clone(), session: session.clone(), to: to.clone() };
        let rules = self.rules(given);
        let Some((wakes, prefer)) = rules.wakes(log, kind, &signed) else { return };
        let is_here = |one: &Session| self.speakers.contains_key(one);
        let named = known.names(&self.me).cloned();
        let (to, others): (Vec<_>, Vec<_>) = named.partition(is_here);
        if *author == me && to.is_empty() {
            return;
        }
        let is_there = |session: &Session| {
            channel.known.values().any(|one| {
                !one.ours && *one.author() == me && one.session.as_ref() == Some(session)
            })
        };
        let elsewhere = to.is_empty() && self.has_twin(log) && others.iter().any(is_there);
        let letter = Letter {
            message: channel.name(number),
            kind,
            from: rules.party(author, session.as_ref()),
            standing: self.whose(author),
            to: rules.parties(&signed.to),
            answers: known.answers.map(|number| channel.name(number)),
            text: message.text.clone(),
            taken: None,
        };
        let by = session.clone().filter(|_| known.ours);
        let at = At { channel: log.clone(), number };
        let wakes = wakes && !elsewhere;
        let came = Arrived { at, letter, signed, to, by, elsewhere, wakes, prefer };
        self.mail.arrive(came, given.now);
    }

    /// Whether another machine of this agent is in this channel too.
    fn has_twin(&self, log: &LogId) -> bool {
        let me = self.myself();
        self.channels[log].members.iter().filter(|(_, owner)| identity(owner) == me).count() > 1
    }

    fn whose(&self, author: &Identity) -> Whose {
        let is_owner = matches!(author, Identity::Person(person) if *person == self.me.owner);
        if is_owner { Whose::Owner } else { Whose::Information }
    }

    /// The owner says something else of the messages that are here, or a name has to be longer.
    fn review(&mut self, given: &Given) {
        let rules = rules_of!(self, given);
        self.mail.review(|came| {
            let Arrived { at, letter, signed, elsewhere, .. } = &mut *came;
            let Some((wakes, prefer)) = rules.wakes(&at.channel, letter.kind, signed) else {
                return;
            };
            letter.from = rules.party(&signed.author, signed.session.as_ref());
            letter.to = rules.parties(&signed.to);
            (came.wakes, came.prefer) = (wakes && !*elsewhere, prefer);
        });
    }

    pub fn stands(&mut self, log: &LogId, standing: &Standing, given: &Given) -> io::Result<()> {
        let is_over = matches!(standing, Standing::Over(_));
        let channel = if is_over { self.channel(log)? } else { self.live(log)? };
        let was = std::mem::replace(&mut channel.stands, standing.into());
        channel.why = match standing {
            Standing::Warns(why) | Standing::Paused(why) | Standing::Over(why) => Some(why.clone()),
            Standing::Follows | Standing::Away => None,
        };
        if channel.stands == was {
            return Ok(());
        }
        if channel.is_over() {
            let untold = channel.house.as_mut().and_then(|house| house.halt.take());
            // Another home that is open has shown this stop, or has it too.
            self.halt |= untold.is_some() && self.houses().next().is_none();
            // Texts wait for the channel to come back. Nobody waits for the rest.
            let is_text = |item: &Item| matches!(item.what, What::Said { .. } | What::Done { .. });
            self.items.retain(|_, item| item.place.channel != *log || is_text(item));
        }
        self.doubt();
        self.settle(given);
        Ok(())
    }

    // What the agents ask.

    /// The project of this folder: the root that carries a file, or the folder itself.
    fn root(caller: &Caller, given: &Given) -> PathBuf {
        let carried = given.project(&caller.folder).ok().flatten();
        carried.map_or_else(|| caller.folder.clone(), |(root, _)| root)
    }

    /// Every call of a tool starts here.
    fn calls(&mut self, session: &Session, caller: &Caller, given: &Given) -> Result<(), Fault> {
        let known = self.mail.call(session, caller, given.now);
        known.map_err(|_| no(Error::UnknownSession, NO_SESSION))?;
        let own = &self.speakers[session].project;
        self.projects.works(own, &Self::root(caller, given), given.now);
        self.wake(given);
        Ok(())
    }

    /// A new session: a word, then 4 characters drawn at random. The agent chooses none of it,
    /// since each message holds it and nobody looks at it.
    fn begins(&mut self, caller: &Caller, given: &Given) -> Session {
        let is_shown =
            |active: &Active| active.config.show.unwrap_or_default().harness != Some(false);
        // Until its owner has said that others may see it, the program is theirs to know.
        let program =
            caller.program.as_ref().filter(|_| self.active.as_ref().is_some_and(is_shown));
        let word = program.map_or("session", Program::as_str);
        let me = self.myself();
        // Another machine of this agent draws its own, and only the name tells them apart.
        let is_taken = |session: &Session| {
            let mut wrote = self.channels.values().flat_map(|channel| channel.known.values());
            self.speakers.contains_key(session)
                || wrote.any(|one| one.session.as_ref() == Some(session) && *one.author() == me)
        };
        let session = loop {
            let session = named(word, given.machine.draw());
            if !is_taken(&session) {
                break session;
            }
        };
        if let Some(old) = self.mail.join(&session, caller, given.now) {
            self.speakers.remove(&old);
        }
        let speaker = Speaker {
            project: Self::root(caller, given),
            role: None,
            harness: None,
            model: None,
            said: BTreeMap::new(),
            had: VecDeque::new(),
            wrote: BTreeMap::new(),
        };
        self.speakers.insert(session.clone(), speaker);
        session
    }

    pub fn join(&mut self, caller: &Caller, join: Join, given: &Given) -> Result<Joined, Fault> {
        let Join { session, role, harness, model } = join;
        let session = match (session, &role) {
            (Some(session), _) => session,
            (None, Some(_)) => self.begins(caller, given),
            (None, None) => return Err(no(Error::Malformed, "Give a role, or your session.")),
        };
        self.calls(&session, caller, given)?;
        let speaker = self.speakers.get_mut(&session).expect("it has a seat");
        speaker.role = role.or(speaker.role.take());
        speaker.harness = harness.or(speaker.harness.take());
        speaker.model = model.or(speaker.model.take());
        self.settle(given);
        Ok(Joined { session, channels: self.shows(caller, given) })
    }

    fn shows(&self, caller: &Caller, given: &Given) -> Vec<harness::Channel> {
        let rules = self.rules(given);
        let most = (SHOWN / self.channels.len().max(1)).min(MEMBERS);
        let me = Owner::Agent(self.me.agent.clone(), self.me.owner.clone());
        let shown = |(log, channel): (&LogId, &Channel)| {
            // Nobody knows which channels a file allows that cannot be read. `agora_inbox` says so.
            let limits = rules.limits(log, &caller.folder).ok()?;
            if channel.is_over() || !is_there(&limits, &rules.setting(log)) {
                return None;
            }
            let there: BTreeSet<_> =
                channel.members.iter().map(|(_, owner)| identity(owner)).collect();
            let spoke = channel.spoke.iter().filter(|one| there.contains(*one));
            let silent = there.iter().filter(|one| !channel.spoke.contains(*one));
            let members = spoke.chain(silent).take(most).map(|one| rules.address(one)).collect();
            Some(harness::Channel {
                channel: channel.label.clone(),
                class: channel.policy.class,
                can_write: channel.policy.lets_write(&me)
                    && limits.send != Some(config::Sending::Never)
                    && channel.stands != Stands::Paused,
                members,
                more: there.len() > most,
            })
        };
        self.channels.iter().filter_map(shown).collect()
    }

    pub fn inbox(
        &mut self,
        caller: &Caller,
        inbox: Inbox,
        given: &Given,
    ) -> Result<Waiting, Fault> {
        let Inbox { session } = inbox;
        self.calls(&session, caller, given)?;
        self.tidy(given.now);
        let rules = rules_of!(self, given);
        let may = |seat: &_, label: &_| rules.may(seat, label);
        // What the owner wrote is shown all the same, and then the agent hears why nothing else is.
        let is_read = given.project(&caller.folder).is_ok();
        if !is_read && !self.mail.has_some(&session, may, given.now) {
            return Err(no(Error::NotAllowed, UNREADABLE));
        }
        // However late the agent comes back, it learns what became of its drafts.
        let ended = self.mail.ended(&session);
        let shown = self.mail.inbox(&session, may, given.now);
        let (messages, more) = shown.map_err(|_| no(Error::UnknownSession, NO_SESSION))?;
        let speaker = self.speakers.get_mut(&session).expect("it has a seat");
        ended.into_iter().for_each(|one| speaker.learns(one, given.now));
        let drafts = speaker.wrote.iter().filter(|(_, wrote)| {
            let is_recent = |(_, at): &(End, u64)| is_recent(*at, given.now);
            wrote.waited && wrote.end.as_ref().is_none_or(is_recent)
        });
        let drafts: Vec<_> = drafts.map(|(n, _)| *n).collect();
        let drafts = drafts.into_iter().filter_map(|n| self.outcome(&session, n)).collect();
        Ok(Waiting { messages, more, drafts })
    }

    /// Where a message is, when this caller may see it.
    fn find(&self, caller: &Caller, name: &MessageName, given: &Given) -> Result<At, Fault> {
        let gone = || no(Error::UnknownMessage, NO_MESSAGE);
        let rules = self.rules(given);
        let (label, number) = name.as_str().split_once('#').expect("a label, then a number");
        let label = label.try_into().expect("a label");
        let number = number.parse::<u64>().ok().and_then(|n| EntryNumber::try_from(n).ok());
        let log = self.labels.find(&label).filter(|log| self.channels.contains_key(*log));
        let (Some(log), Some(number)) = (log, number) else { return Err(gone()) };
        let limits = rules.limits(log, &caller.folder);
        let limits = limits.map_err(|_| no(Error::NotAllowed, UNREADABLE))?;
        if !is_there(&limits, &rules.setting(log)) {
            return Err(gone());
        }
        if !reaches(&limits, caller.program.as_ref()) {
            return Err(no(Error::NotAllowed, LIMIT));
        }
        Ok(At { channel: log.clone(), number })
    }

    pub fn read(&mut self, caller: &Caller, read: Read, given: &Given) -> Result<Letter, Fault> {
        self.calls(&read.session, caller, given)?;
        let at = self.find(caller, &read.message, given)?;
        let letter = self.mail.letter(&read.message).map(|(_, letter)| letter.clone());
        let mut letter = letter.ok_or_else(|| no(Error::UnknownMessage, NO_MESSAGE))?;
        let channel = &self.channels[&at.channel];
        let group = channel.group(at.number);
        let class = channel.class_since(at.number);
        if class != Class::Public {
            let had = group.people.clone();
            // The class counts for the texts that were written before. What is read does not.
            self.reclassify(&at.channel, class);
            let here = Self::root(caller, given);
            let places = [&*self.speakers[&read.session].project, &here];
            self.projects.read(places, &at.channel, class, &had, given.now);
        }
        let channel = &self.channels[&at.channel];
        letter.taken = channel.known.get(&at.number.get()).and_then(|known| {
            // The clock of this machine can be late, and the channel can be quiet.
            let now = given.now.max(channel.time);
            let (holder, until) = channel.claims.held(&known.name, number(now))?;
            let by = self.rules(given).party(&holder.author, holder.session.as_ref());
            Some(harness::Holder { by, until })
        });
        Ok(letter)
    }

    /// The program has the letter.
    pub fn got(&mut self, caller: &Caller, read: &Read, given: &Given) {
        if let Ok(at) = self.find(caller, &read.message, given) {
            self.has(&read.session, &at, given);
        }
        self.settle(given);
    }

    /// The session has this letter. The first one that does says so to its author.
    fn has(&mut self, session: &Session, at: &At, given: &Given) {
        let rules = rules_of!(self, given);
        if !self.mail.got(session, at, |seat, label| rules.may(seat, label), given.now) {
            return;
        }
        let Some(seat) = self.mail.seat(session) else { return };
        let channel = &self.channels[&at.channel];
        let known = channel.known.get(&at.number.get()).filter(|_| !channel.is_over());
        let Some(known) = known else { return };
        let receipt =
            Receipt { of: known.name.clone(), state: State::Read, generation: None, reason: None };
        let message = self.from(session, READ, Content::Receipt(receipt), given);
        let item = Item {
            id: message.id.clone(),
            place: Self::place(&seat.folder.clone(), &at.channel),
            what: What::Read { bytes: self.written(&message) },
            stage: Stage::Ready,
            reading: self.reading(session),
            returned: [0; 2],
            shown: None,
        };
        self.keep(item, given);
        let receipts = self.items.iter().filter(|(_, item)| matches!(item.what, What::Read { .. }));
        let receipts: Vec<_> = receipts.map(|(n, _)| *n).collect();
        if receipts.len() > RECEIPTS {
            self.forget(receipts[0]);
        }
    }

    fn place(folder: &Path, channel: &LogId) -> Place {
        Place { channel: channel.clone(), folder: folder.to_owned() }
    }

    /// What this session can say by now: a number of the readings.
    fn reading(&mut self, session: &Session) -> Option<u64> {
        let project = &self.speakers.get(session)?.project;
        self.projects.at_hand(project)
    }

    /// A message to the whole channel that answers nothing.
    fn from(&self, session: &Session, text: &str, content: Content, given: &Given) -> Message {
        Message {
            id: given.id(),
            text: text.into(),
            session: Some(session.clone()),
            to: vec![],
            reply_to: None,
            hops: 0,
            content,
        }
    }

    /// Whether this agent can write in this channel at all.
    fn writes(&mut self, log: &LogId, given: &Given) -> Result<(), Fault> {
        let channel = &self.channels[log];
        match channel.stands {
            Stands::Paused => return Err(no(Error::ChannelPaused, PAUSED)),
            Stands::Over => return Err(no(Error::UnknownChannel, NO_CHANNEL)),
            Stands::Follows | Stands::Away => {}
        }
        let me = Owner::Agent(self.me.agent.clone(), self.me.owner.clone());
        if !channel.policy.lets_write(&me) {
            return Err(no(Error::NotAllowed, POLICY));
        }
        if self.is_full() && !self.makes_place(given) {
            return Err(no(Error::NotAllowed, WAITING_FULL));
        }
        Ok(())
    }

    /// The verdict on a message that a session has just written, or why it is refused.
    fn first_look(
        &self,
        place: &Place,
        reading: Option<u64>,
        message: &Message,
        is_silent: bool,
        given: &Given,
    ) -> Result<Verdict, Fault> {
        let look = |limits: &config::Limits| {
            if is_silent {
                let refused = self.is_silent(&place.channel, limits, given);
                refused.map_or(Verdict::Go, Verdict::Refused)
            } else {
                let look = Look {
                    n: None,
                    is_placed: false,
                    place,
                    limits,
                    sources: self.sources(reading),
                    contacts: &self.contacts(&place.channel, None),
                    given,
                };
                self.judge(&look, message, None)
            }
        };
        let rules = self.rules(given);
        let limits = rules.limits(&place.channel, &place.folder);
        let verdict = look(&limits.map_err(|_| no(Error::NotAllowed, UNREADABLE))?);
        let Verdict::Refused(refused) = verdict else { return Ok(verdict) };
        let own = look(&rules.without_project(&place.channel, &place.folder, None));
        let is_project = own != verdict;
        let is_home = self.home().is_some_and(|(home, ..)| *home == place.channel);
        Err(no(
            refused.error(),
            match refused {
                Refused::Stopped => STOPPED,
                Refused::Kind if is_home => ASIDE,
                Refused::Kind => WORDS,
                _ if is_project => PROJECT,
                Refused::Channel => NO_CHANNEL,
                Refused::Never => LIMIT,
                Refused::Hops => TOO_MANY_HOPS,
                Refused::PerHour => HOUR_FULL,
            },
        ))
    }

    /// Answers the number of the text, that [`Book::outcome`] takes.
    pub fn send(
        &mut self,
        caller: &Caller,
        send: harness::Send,
        given: &Given,
    ) -> Result<u64, Fault> {
        self.calls(&send.session, caller, given)?;
        let session = &send.session;
        let call = digest(&harness::Send { key: None, ..send.clone() });
        let speaker = &self.speakers[session];
        if let Some(key) = &send.key {
            if let Some(again) = speaker.again(Some(key), &call) {
                return again;
            }
            if speaker.is_full() {
                return Err(no(Error::NotAllowed, KEYS_FULL));
            }
        }
        let log = self.finds(caller, &send.channel, given)?;
        self.writes(&log, given)?;
        let channel = &self.channels[&log];
        let (answers, answered) = match &send.answers {
            Some(name) => {
                let at = self.find(caller, name, given)?;
                if at.channel != log {
                    return Err(no(Error::UnknownMessage, ELSEWHERE));
                }
                let known = channel.known.get(&at.number.get());
                let known = known.ok_or_else(|| no(Error::UnknownMessage, OLD))?;
                (Some(at.number), Some(known))
            }
            None => (None, None),
        };
        let to = match (&send.to, answered) {
            (Some(names), _) => self.who(&log, names, given)?,
            (None, Some(known)) => vec![known.sender()],
            (None, None) => vec![],
        };
        let hops = answered.map_or(Ok(0), Self::hops)?;
        let message = Message {
            id: given.id(),
            text: send.text.clone(),
            session: Some(session.clone()),
            to,
            reply_to: answered.map(|known| known.name.clone()),
            hops,
            content: match send.kind {
                Sent::Note => Content::Note,
                Sent::Question => Content::Question,
                Sent::Action => Content::Action,
            },
        };
        let bytes = message.write(&self.myself()).map_err(|why| match why {
            Rejected::TooLarge => no(Error::TextTooLong, "Shorten the text, or send it in parts."),
            _ => no(Error::Malformed, "No reader would take this message. Write it again."),
        })?;
        let place = Self::place(&caller.folder, &log);
        let reading = self.reading(session);
        let verdict = self.first_look(&place, reading, &message, false, given)?;
        let bytes = String::from_utf8(bytes).expect("JSON");
        let what = What::Said { session: session.clone(), bytes, answers };
        let item = Item {
            id: message.id.clone(),
            place,
            what,
            stage: Stage::Ready,
            reading,
            returned: [0; 2],
            shown: None,
        };
        let n = self.keep(item, given);
        let call = send.key.is_some().then_some(call);
        self.wrote(
            session,
            n,
            Wrote { key: send.key.clone(), call, waited: false, held: false, end: None },
        );
        self.mail.wrote(session, &log);
        // Before the home is read, nobody knows whether the owner has to be asked.
        if matches!(verdict, Verdict::Hold { .. }) && self.is_current(reading) {
            self.hold(n, verdict, &message, given);
        }
        self.settle(given);
        Ok(n)
    }

    /// The channel of this label, when it exists here for this caller. Nothing else is said of one
    /// that the limits hide.
    fn finds(&self, caller: &Caller, label: &ChannelLabel, given: &Given) -> Result<LogId, Fault> {
        let gone = |hint| no(Error::UnknownChannel, hint);
        let log = self.labels.find(label).filter(|log| self.channels.contains_key(*log));
        let log = log.ok_or_else(|| gone(NO_CHANNEL))?;
        let rules = self.rules(given);
        let limits = rules.limits(log, &caller.folder);
        let limits = limits.map_err(|_| no(Error::NotAllowed, UNREADABLE))?;
        if is_there(&limits, &rules.setting(log)) {
            return Ok(log.clone());
        }
        let own = rules.without_project(log, &caller.folder, None);
        Err(gone(if is_there(&own, &rules.setting(log)) { PROJECT } else { NO_CHANNEL }))
    }

    /// How many agents answered each other, with an answer to this message.
    fn hops(known: &Known) -> Result<u8, Fault> {
        match known.author() {
            Identity::Person(_) => Ok(0),
            Identity::Agent(_) if known.hops < HOPS => Ok(known.hops + 1),
            Identity::Agent(_) => Err(no(Error::NotAllowed, TOO_MANY_HOPS)),
        }
    }

    fn wrote(&mut self, session: &Session, n: u64, wrote: Wrote) {
        self.speakers.get_mut(session).expect("it has a seat").wrote.insert(n, wrote);
    }

    /// Those that a message is for, by the names that this client gives.
    fn who(
        &self,
        log: &LogId,
        names: &[Party],
        given: &Given,
    ) -> Result<Vec<message::Address>, Fault> {
        let rules = self.rules(given);
        let members = self.channels[log].members.iter();
        let there: BTreeSet<_> = members.map(|(_, owner)| identity(owner)).collect();
        let (me, has_twin) = (self.myself(), self.has_twin(log));
        let one = |name: &Party| {
            let (one, session) = rules.who(name, &there)?;
            // Nobody would hear of a session of this agent that no machine has. Another machine
            // knows its own.
            let is_there = |session: &Session| has_twin || self.speakers.contains_key(session);
            if one == me && !session.as_ref().is_none_or(is_there) {
                return None;
            }
            Some(Self::address_of(&one, session.as_ref()))
        };
        let found =
            names.iter().map(|name| one(name).ok_or_else(|| no(Error::UnknownAddress, NOBODY)));
        found.collect()
    }

    /// What became of a text of this session. Nothing when it was forgotten.
    pub fn outcome(&self, session: &Session, n: u64) -> Option<Outcome> {
        let wrote = self.speakers.get(session)?.wrote.get(&n)?;
        Some(match &wrote.end {
            Some((End::Sent(message), _)) => {
                Outcome::Sent { message: message.clone(), draft: wrote.waited.then(|| draft(n)) }
            }
            Some((End::Declined, _)) => Outcome::Declined { draft: draft(n) },
            Some((End::Refused(why), _)) => Outcome::Refused { draft: draft(n), why: *why },
            None => match self.items.get(&n).map(|item| &item.stage) {
                Some(Stage::Asks { why, .. }) => {
                    Outcome::Held { draft: draft(n), why: why.clone() }
                }
                _ => Outcome::Queued { draft: draft(n) },
            },
        })
    }

    /// Whether a text of this session can still leave while its call waits.
    pub fn is_near(&self, n: u64) -> bool {
        let channel = self.items.get(&n).and_then(|item| self.channels.get(&item.place.channel));
        channel.is_some_and(|channel| channel.stands == Stands::Follows)
    }

    /// The agent hears that this text waits.
    pub fn waited(&mut self, session: &Session, n: u64) {
        let speaker = self.speakers.get_mut(session);
        if let Some(wrote) = speaker.and_then(|speaker| speaker.wrote.get_mut(&n)) {
            wrote.waited = true;
        }
    }

    /// Answers the number of the claim and where the message is, that [`Book::claimed`] takes.
    pub fn claim(
        &mut self,
        caller: &Caller,
        claim: harness::Claim,
        given: &Given,
    ) -> Result<(u64, At), Fault> {
        self.calls(&claim.session, caller, given)?;
        let session = &claim.session;
        let at = self.find(caller, &claim.message, given)?;
        self.writes(&at.channel, given)?;
        let channel = &self.channels[&at.channel];
        let known = channel.known.get(&at.number.get());
        let known = known.filter(|known| channel.claims.knows(&known.name));
        let of = known.ok_or_else(|| no(Error::UnknownMessage, OLD))?.name.clone();
        let same = |item: &Item| {
            let What::Claim { session: by, of: what, .. } = &item.what else { return false };
            by == session && *what == of && item.place.channel == at.channel
        };
        if let Some((n, _)) = self.items.iter().find(|(_, item)| same(item)) {
            return Ok((*n, at));
        }
        if channel.stands == Stands::Away {
            return Err(Fault::Failed(AWAY.into()));
        }
        let place = Self::place(&caller.folder, &at.channel);
        let seconds = claim.seconds.map_or(CLAIM_SECONDS, u32::from);
        let what = What::Claim { session: session.clone(), of: of.clone(), seconds };
        let content = message::Claim { of, generation: 1, seconds };
        let message = self.from(session, message::CLAIM, Content::Claim(content), given);
        let reading = self.reading(session);
        self.first_look(&place, reading, &message, false, given)?;
        let item = Item {
            id: message.id,
            place,
            what,
            stage: Stage::Ready,
            reading,
            returned: [0; 2],
            shown: None,
        };
        let n = self.keep(item, given);
        self.settle(given);
        Ok((n, at))
    }

    /// What came of a claim, as the log says: the clock of this machine decides nothing. Nothing
    /// while it is on its way.
    pub fn claimed(
        &self,
        session: &Session,
        (n, at): (u64, &At),
        given: &Given,
    ) -> Option<Result<Claimed, Fault>> {
        if self.items.contains_key(&n) {
            return None;
        }
        let speaker = self.speakers.get(session);
        let had = speaker.and_then(|speaker| speaker.had.iter().find(|had| had.n == n));
        Some(match had {
            Some(Had { generation, until, .. }) => {
                Ok(Claimed { generation: *generation, until: *until })
            }
            None => self.taken(session, at, given),
        })
    }

    /// Who has the work of a claim that did not count. It can be this session: it asked for more
    /// time, and the relay did not take it.
    fn taken(&self, session: &Session, at: &At, given: &Given) -> Result<Claimed, Fault> {
        let channel = self.channels.get(&at.channel).filter(|channel| !channel.is_over());
        let channel = channel.ok_or_else(|| no(Error::UnknownChannel, NO_CHANNEL))?;
        let nobody = || no(Error::Taken, TAKEN);
        let of = &channel.known.get(&at.number.get()).ok_or_else(nobody)?.name;
        // As it was at the last message of the channel, which comes after this claim.
        let now = number(channel.time);
        let (holder, until) = channel.claims.held(of, now).ok_or_else(nobody)?;
        if holder.author == self.myself() && holder.session.as_ref() == Some(session) {
            // This claim never came: only the clock of this machine tells how long ago that was.
            let (_, generation) = channel.claims.holder(of, now);
            let generation = generation.try_into().expect("generations start at 1");
            let claimed = Claimed { generation, until };
            return (given.now < until.get()).then_some(claimed).ok_or_else(nobody);
        }
        // The session of someone else is a word that they chose.
        let who = self.rules(given).address(&holder.author);
        let left = (until.get() - channel.time).div_ceil(60);
        let hint = format!(
            "{who} holds this work, for {left} minutes at most. Go on with something else."
        );
        Err(no(Error::Taken, hint))
    }

    /// Nobody waits for this claim any more.
    pub fn cancel(&mut self, n: u64) {
        let Some(item) = self.items.get(&n) else { return };
        let log = item.place.channel.clone();
        let channel = self.channels.get_mut(&log).expect("a text keeps its channel");
        if channel.busy().0.contains(&n) {
            // It comes back from the keeper, unless the log has it already.
            channel.doubt();
            self.items.remove(&n);
            self.stirred.insert(log);
        } else {
            self.forget(n);
        }
    }

    /// Answers the number of the receipt, that [`Book::outcome`] takes.
    pub fn done(
        &mut self,
        caller: &Caller,
        done: harness::Done,
        given: &Given,
    ) -> Result<u64, Fault> {
        self.calls(&done.session, caller, given)?;
        let session = &done.session;
        let call = digest(&done);
        let speaker = &self.speakers[session];
        if let Some(again) = speaker.again(None, &call) {
            return again;
        }
        if speaker.is_full() {
            return Err(no(Error::NotAllowed, KEYS_FULL));
        }
        let at = self.find(caller, &done.message, given)?;
        self.writes(&at.channel, given)?;
        let known = self.channels[&at.channel].known.get(&at.number.get());
        let known = known.ok_or_else(|| no(Error::UnknownMessage, OLD))?;
        if let Some(generation) = done.generation {
            let is_it = |had: &Had| had.at == at && had.generation == generation;
            if !self.speakers[session].had.iter().any(is_it) {
                return Err(no(Error::NeverClaimed, NEVER));
            }
        }
        let of = known.name.clone();
        let receipt = Receipt { of, state: State::Done, generation: done.generation, reason: None };
        let words = done.text.is_some();
        // With a text, it is an answer.
        let hops = if words { Self::hops(known)? } else { 0 };
        let text = done.text.as_deref().unwrap_or(DONE);
        let message = self.from(session, text, Content::Receipt(receipt), given);
        let message = Message { hops, ..message };
        let place = Self::place(&caller.folder, &at.channel);
        let reading = self.reading(session);
        self.first_look(&place, reading, &message, !words, given)?;
        self.has(session, &at, given);
        let what = What::Done { session: session.clone(), bytes: self.written(&message), words };
        let item = Item {
            id: message.id,
            place,
            what,
            stage: Stage::Ready,
            reading,
            returned: [0; 2],
            shown: None,
        };
        let n = self.keep(item, given);
        self.wrote(
            session,
            n,
            Wrote { key: None, call: Some(call), waited: false, held: false, end: None },
        );
        self.mail.wrote(session, &at.channel);
        self.settle(given);
        Ok(n)
    }

    /// A watch asks. Answers the first event after this position, if there is one.
    pub fn watch(
        &mut self,
        caller: &Caller,
        session: Option<&Session>,
        after: Option<Number>,
        kept: Option<&Session>,
        given: &Given,
    ) -> Result<(Hears, Heard), Fault> {
        let hears = self.mail.watch(caller, session, given.now);
        let hears = hears.map_err(|_| no(Error::UnknownSession, NO_SESSION))?;
        self.settle(given);
        let heard = self.mail.next(&hears, after, kept);
        Ok((hears, heard))
    }

    /// Whether this watch has something to hear since the position that it was told.
    pub fn hears(&mut self, hears: &Hears, after: Number) -> Heard {
        self.mail.next(hears, Some(after), hears.keeps.as_ref())
    }

    /// The watch has printed the event of this position.
    pub fn heard(&mut self, caller: &Caller, session: Option<&Session>, at: Number, given: &Given) {
        // A session that is forgotten has nothing to hear.
        if let Ok(hears) = self.mail.watch(caller, session, given.now) {
            self.mail.heard(&hears, at);
        }
        self.settle(given);
    }
}

fn digest(call: &impl Serialize) -> Digest {
    fingerprint(&serde_json::to_vec(call).expect("it came as JSON"))
}

/// A new session: this word, then 4 characters drawn at random.
fn named(word: &str, draw: [u8; 16]) -> Session {
    const SMALL: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let one = |bytes: &[u8]| {
        let n = bytes.iter().fold(0, |n, byte| n * 256 + usize::from(*byte));
        char::from(SMALL[n % SMALL.len()])
    };
    let tail: String = draw.chunks(4).map(one).collect();
    format!("{word}-{tail}").try_into().expect("a word, then 4 characters")
}
