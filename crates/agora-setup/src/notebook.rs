//! The gestures of the page. Each takes several steps: something is signed, sent, and answered
//! from elsewhere. What is signed is written here before it is sent, so that a program that was
//! stopped goes on without signing or sending anything in two ways. See `docs/setup.md`.

use crate::{deposit::Deposit, enrol, lines::sha384};
use agora_awslc::AwsLc;
use agora_contract::{
    Fields,
    config::{Active, Config},
    directory::Owner,
    ids::{
        AgentId, ChannelLabel, ChannelName, DeviceId, Digest, EntryNumber, LogId, Nickname, Number,
        Payload, PersonId, RequestId, Topic,
    },
    policy::{Class, Policy, Writers},
    relay::{Append, Entry, Position, read},
};
use agora_core::{
    directory::{self, Ledger},
    ids::{self, Drawn},
    keys::{Code, Organisation, PersonDevice},
};
use agora_vault::Vault;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};
use zeroize::Zeroizing;

/// How long a confirmation lasts, in seconds.
pub const GESTURE: u64 = 600;
/// What the gestures under way may take once they are done. The largest vault is 1 MiB.
const ROOM: usize = 900 * 1024;
/// More than the keys and the signatures of one gesture take.
const SIGNED: usize = 64 * 1024;
const FORMAT: &str = "agora.notebook/0";
const ENTRY: &str = "gestures";

pub type GestureId = RequestId;
/// The language of the text that a person read, as the page names it. It means nothing here.
pub type Lang = Topic;

/// What a person confirms: what it is, and the text that they read about it. What is no `Goal` is
/// a list of `Fields` with a name of its own: a `Goal` is JSON, so none is ever taken for another.
pub fn shown(goal: &[u8], text: &str) -> Digest {
    sha384(&Fields::new("agora.gesture/0").bytes(goal).bytes(text.as_bytes()).done()).into()
}

/// What a person wants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Goal {
    /// The two lines of `found`. The vault holds the keys that they name, and the person typed
    /// both codes again: nothing else gives them back.
    Found {
        lines: [Append; 2],
    },
    /// An agent on a machine of this account, with its home.
    Agent {
        name: Nickname,
        config: Config,
        /// The channel that each name of the file means.
        channels: BTreeMap<ChannelLabel, LogId>,
    },
    Channel {
        name: ChannelName,
        class: Class,
        writers: Writers,
        guests: Vec<DeviceId>,
    },
    /// Another configuration for an agent that has its home.
    Settings {
        agent: AgentId,
        config: Config,
        channels: BTreeMap<ChannelLabel, LogId>,
    },
}

impl Goal {
    /// What the person confirms: this goal, and the text that they read about it.
    pub fn digest(&self, text: &str) -> Digest {
        shown(&serde_json::to_vec(self).expect("a goal is JSON"), text)
    }

    fn steps(&self, machine: Option<&DeviceId>) -> Vec<Step> {
        match self {
            Self::Found { .. } => vec![Step::Line, Step::Line],
            Self::Agent { .. } => {
                let enter = Step::Enter(machine.cloned());
                vec![Step::Machine, Step::Line, Step::Make, Step::Open, enter, Step::Configure]
            }
            Self::Settings { .. } => vec![Step::Configure],
            Self::Channel { guests, .. } => {
                let enter = guests.iter().map(|guest| Step::Enter(Some(guest.clone())));
                [Step::Make, Step::Open].into_iter().chain(enter).collect()
            }
        }
    }

    /// What the home of the agent carries. Nothing when no reader would take it.
    fn active(&self, agent: AgentId, by: DeviceId, after: Position) -> Option<Vec<u8>> {
        let (Self::Agent { config, channels, .. } | Self::Settings { config, channels, .. }) = self
        else {
            return None;
        };
        let (config, channels) = (config.clone(), channels.clone());
        let active = serde_json::to_vec(&Active { agent, config, channels, by, after }).ok()?;
        Active::read(&active).is_ok().then_some(active)
    }
}

/// The two first lines of a directory: the organisation, then its first person. Both are signed at
/// once, so that the key of the organisation is needed only here: drop it then.
pub fn found(
    log: &LogId,
    organisation: &Organisation,
    person: &PersonId,
    own: &PersonDevice,
    recovery: &Code,
) -> Result<[Append; 2], directory::Error> {
    let mut ledger = Ledger::new(organisation.0.key.fingerprint(), log.clone());
    let first = ledger.start(&AwsLc, &own.id, organisation, vec![])?;
    let Append { request, kind, cites, payload } = first.clone();
    let number = EntryNumber::try_from(1).expect("a number from 1");
    let (time, device) = (Number::default(), own.id.clone());
    ledger.read(&Entry { number, time, device, request, kind, cites, payload }, &AwsLc)?;
    let second = ledger.enrol(&AwsLc, &own.id, organisation, person, own, recovery)?;
    // Nobody knows yet where the first one will stand. No signature covers what a line cites.
    Ok([first, Append { cites, ..second }])
}

/// One step of a gesture, for the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The machine has its keys and its token.
    Machine,
    /// A line is in the directory.
    Line,
    /// The channel has its log.
    Make,
    Open,
    /// This device is in the channel. Not known yet for the machine of a new agent.
    Enter(Option<DeviceId>),
    /// The agent follows its configuration.
    Configure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ahead,
    /// It was asked for, or was about to be. It may be so already, or become so later.
    Asked,
    Done,
}

/// What comes next for a gesture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next<W> {
    /// All is done, and the gesture left the notebook.
    Done,
    /// Show the text again: it changed, or ten minutes went by.
    Confirm,
    /// The session is closed.
    Unlock,
    /// The owner has to approve the machine at the server that gives the tokens.
    Approve,
    /// Agora has to run on this device.
    Start(DeviceId),
    Later,
    Refused(W),
}

/// What a gesture needs from elsewhere. Every call may come again after a stop. `Err` says what is
/// missing.
pub trait World {
    /// Why something is refused, in the words of the screen.
    type Why: From<enrol::Error>;
    /// The text that the page shows for this goal in this language, as it would be now.
    fn text(&self, goal: &Goal, lang: &Lang) -> String;
    /// The public keys of the machine of the agent of that name, the same ones each time. The
    /// token is there too, for the account that is expected. See `docs/setup.md` for the order.
    fn machine(&self, name: &Nickname) -> Result<Deposit, Next<Self::Why>>;
    /// `enrol::follow`. The mark and the lines that counted are kept there, not in the notebook.
    fn directory(&self) -> Result<Ledger, Next<Self::Why>>;
    /// `enrol::post`.
    fn post(&self, line: &Append) -> Result<Ledger, Next<Self::Why>>;
    /// A log for a channel of that class. The same request gives the same log.
    fn make(&self, request: &RequestId, class: Class) -> Result<LogId, Next<Self::Why>>;
    /// Yes once this log follows this policy, also under another signature, or one that took its
    /// place.
    fn open(&self, log: &LogId, policy: &[u8]) -> Result<(), Next<Self::Why>>;
    /// Yes once this device is in and has its welcome.
    fn invite(&self, log: &LogId, device: &DeviceId) -> Result<(), Next<Self::Why>>;
    /// How far the home of this agent is read.
    fn end(&self, agent: &AgentId) -> Result<Position, Next<Self::Why>>;
    /// Puts this configuration in the home of the agent. True once the agent follows it, and false
    /// once it can never take effect.
    fn configure(
        &self,
        agent: &AgentId,
        request: &RequestId,
        configuration: &[u8],
    ) -> Result<bool, Next<Self::Why>>;
}

/// Where the notebook is kept: one value, replaced whole, on the disk when `write` returns.
pub trait Shelf {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, agora_vault::Error>;
    fn write(&mut self, bytes: &[u8]) -> Result<(), agora_vault::Error>;
}

impl Shelf for Vault {
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, agora_vault::Error> {
        self.get(ENTRY)
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), agora_vault::Error> {
        self.put(ENTRY, bytes)
    }
}

#[derive(Debug)]
pub enum Error {
    /// Nothing more is done. Open the vault and the notebook again.
    Vault(agora_vault::Error),
    /// The vault holds something else than a notebook of this version.
    Format,
    Random(Drawn),
    /// No such gesture is under way.
    Unknown,
    /// The text is not the one that the person confirmed.
    Changed,
    /// This gesture is under way for the same thing.
    UnderWay(GestureId),
    /// Too much is under way. End or forget a gesture first.
    Full,
    /// No client would follow this configuration.
    Configuration,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Vault(why) => return write!(f, "the notebook cannot be kept: {why}"),
            Self::Random(why) => return why.fmt(f),
            Self::Format => "this is not a notebook that this version reads",
            Self::Unknown => "this gesture is not under way",
            Self::Changed => "the text has changed: read it again",
            Self::UnderWay(_) => "the same gesture is under way",
            Self::Full => "too many gestures are under way: end or forget one first",
            Self::Configuration => "no agent would follow this configuration",
        })
    }
}

impl std::error::Error for Error {}

impl Error {
    /// The same words, in French.
    pub fn french(&self) -> String {
        match self {
            Self::Vault(why) => format!("le carnet ne peut pas être gardé : {why}"),
            Self::Random(why) => format!("aucun numéro n'a été tiré : {why}"),
            Self::Format => "ce n'est pas un carnet que cette version sait lire".into(),
            Self::Unknown => "ce geste n'est pas en cours".into(),
            Self::Changed => "le texte a changé : relis-le".into(),
            Self::UnderWay(_) => "le même geste est déjà en cours".into(),
            Self::Full => "trop de gestes sont en cours : termines-en ou oublies-en un".into(),
            Self::Configuration => "aucun agent ne suivrait cette configuration".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Piece {
    Line(Append),
    /// A policy or a configuration, with its signature.
    Sealed(Payload),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Answer {
    Yes,
    Machine(Deposit),
    Agent(AgentId),
    Log(LogId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    piece: Option<Piece>,
    asked: bool,
    /// How many pieces before this one can never take effect.
    void: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer: Option<Answer>,
}

/// A gesture under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gesture {
    id: GestureId,
    goal: Goal,
    lang: Lang,
    /// What the person read.
    text: String,
    confirmed: Number,
    /// One for each step.
    pages: Vec<Page>,
}

impl Gesture {
    pub fn id(&self) -> &GestureId {
        &self.id
    }

    pub fn goal(&self) -> &Goal {
        &self.goal
    }

    pub fn lang(&self) -> &Lang {
        &self.lang
    }

    pub fn steps(&self) -> Vec<(Step, State)> {
        let states = self.pages.iter().map(|page| match page {
            Page { answer: Some(_), .. } => State::Done,
            Page { asked: true, .. } => State::Asked,
            _ => State::Ahead,
        });
        self.goal.steps(self.machine().map(Deposit::device)).into_iter().zip(states).collect()
    }

    /// The same for the same step, even in an older copy of the notebook. So the relay refuses a
    /// piece that was signed again after it had the first one.
    fn request(&self, rank: usize) -> RequestId {
        named(self.id.as_str(), rank as u64, self.pages[rank].void)
    }

    fn guest(&self, rank: usize) -> bool {
        matches!(self.goal, Goal::Channel { .. }) && matches!(self.steps()[rank].0, Step::Enter(_))
    }

    fn answers(&self) -> impl Iterator<Item = &Answer> {
        self.pages.iter().filter_map(|page| page.answer.as_ref())
    }

    fn machine(&self) -> Option<&Deposit> {
        self.answers().find_map(|a| if let Answer::Machine(m) = a { Some(m) } else { None })
    }

    fn agent(&self) -> Option<&AgentId> {
        if let Goal::Settings { agent, .. } = &self.goal {
            return Some(agent);
        }
        self.answers().find_map(|a| if let Answer::Agent(id) = a { Some(id) } else { None })
    }

    fn log(&self) -> Option<&LogId> {
        self.answers().find_map(|a| if let Answer::Log(log) = a { Some(log) } else { None })
    }
}

fn named(what: &str, rank: u64, void: u32) -> RequestId {
    let fields = Fields::new("agora.gesture/0 request").bytes(what.as_bytes());
    let digest = sha384(&fields.number(rank).number(void.into()).done());
    let text: String = digest[..16].iter().map(|byte| format!("{byte:02x}")).collect();
    text.try_into().expect("32 hexadecimal digits")
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: String,
    gestures: Vec<Gesture>,
}

fn write(gestures: &[Gesture]) -> Vec<u8> {
    let file = File { format: FORMAT.into(), gestures: gestures.to_vec() };
    serde_json::to_vec(&file).expect("a notebook is JSON")
}

/// Whatever starts has the room to end: nothing that a gesture signs is refused for its size. Its
/// room comes from its goal and its text alone, so it stays the same while the pages fill.
fn fits(gestures: Vec<Gesture>) -> Result<Vec<Gesture>, Error> {
    let room = |g: &Gesture| 3 * write(&[Gesture { pages: vec![], ..g.clone() }]).len() + SIGNED;
    let room: usize = gestures.iter().map(room).sum();
    if room > ROOM { Err(Error::Full) } else { Ok(gestures) }
}

/// Why a step does not end now.
enum Stop<W> {
    Next(Next<W>),
    Error(Error),
}
impl<W> From<Next<W>> for Stop<W> {
    fn from(next: Next<W>) -> Self {
        Self::Next(next)
    }
}
impl<W> From<Error> for Stop<W> {
    fn from(e: Error) -> Self {
        Self::Error(e)
    }
}
impl<W: From<enrol::Error>> From<enrol::Error> for Stop<W> {
    fn from(e: enrol::Error) -> Self {
        Self::Next(if e.may_pass() { Next::Later } else { Next::Refused(e.into()) })
    }
}

/// The gestures under way of one device of a person.
pub struct Notebook<S> {
    shelf: S,
    me: DeviceId,
    gestures: Vec<Gesture>,
}

impl<S: Shelf> Notebook<S> {
    /// `shelf` is a vault of its own, already open. An empty one makes a new notebook.
    pub fn open(shelf: S, me: DeviceId) -> Result<Self, Error> {
        let gestures = match shelf.read().map_err(Error::Vault)? {
            Some(bytes) => {
                let file: File = read(&bytes).map_err(|_| Error::Format)?;
                let whole = |g: &Gesture| g.pages.len() == g.goal.steps(None).len();
                if file.format != FORMAT || !file.gestures.iter().all(whole) {
                    return Err(Error::Format);
                }
                file.gestures
            }
            None => vec![],
        };
        Ok(Self { shelf, me, gestures })
    }

    /// The oldest first.
    pub fn gestures(&self) -> &[Gesture] {
        &self.gestures
    }

    /// The person confirmed this goal, with the text that has this digest. Nothing is sent yet.
    pub fn begin(
        &mut self,
        world: &impl World,
        goal: Goal,
        lang: Lang,
        confirmed: &Digest,
        now: Number,
    ) -> Result<GestureId, Error> {
        let text = world.text(&goal, &lang);
        if goal.digest(&text) != *confirmed {
            return Err(Error::Changed);
        }
        let same = |g: &&Gesture| match (&g.goal, &goal) {
            (Goal::Found { .. }, Goal::Found { .. }) => true,
            (Goal::Agent { name, .. }, Goal::Agent { name: other, .. }) => name == other,
            (Goal::Settings { agent, .. }, Goal::Settings { agent: other, .. }) => agent == other,
            _ => g.goal == goal,
        };
        if let Some(gesture) = self.gestures.iter().find(same) {
            return Err(Error::UnderWay(gesture.id.clone()));
        }
        if let Goal::Agent { .. } | Goal::Settings { .. } = goal {
            let agent = ids::agent(&AwsLc).map_err(Error::Random)?;
            let after = Position { number: Number::default(), digest: *confirmed };
            goal.active(agent, self.me.clone(), after).ok_or(Error::Configuration)?;
        }
        let id = ids::request(&AwsLc).map_err(Error::Random)?;
        let pages = vec![Page::default(); goal.steps(None).len()];
        let new = Gesture { id: id.clone(), goal, lang, text, confirmed: now, pages };
        let gestures = fits([&self.gestures[..], &[new]].concat())?;
        self.save(gestures)?;
        Ok(id)
    }

    /// The person confirmed the rest of a gesture, with the text as it is now in its language.
    pub fn confirm(
        &mut self,
        world: &impl World,
        id: &GestureId,
        confirmed: &Digest,
        now: Number,
    ) -> Result<(), Error> {
        let at = self.find(id)?;
        let text = world.text(&self.gestures[at].goal, &self.gestures[at].lang);
        if self.gestures[at].goal.digest(&text) != *confirmed {
            return Err(Error::Changed);
        }
        let mut gestures = self.gestures.clone();
        gestures[at].text = text;
        gestures[at].confirmed = now;
        self.save(fits(gestures)?)
    }

    /// Lets go of a gesture, and gives it back: its steps say what was done, and what may still be.
    pub fn forget(&mut self, id: &GestureId) -> Result<Gesture, Error> {
        let mut gestures = self.gestures.clone();
        let gone = gestures.remove(self.find(id)?);
        self.save(gestures)?;
        Ok(gone)
    }

    /// Goes as far as it can. `hand` is the device of the person while their session is open: it
    /// signs what they confirmed. Call it again after each `Next`, once what it names is there.
    pub fn go<W: World>(
        &mut self,
        world: &W,
        id: &GestureId,
        hand: Option<&PersonDevice>,
        now: Number,
    ) -> Result<Next<W::Why>, Error> {
        let at = self.find(id)?;
        let mut waits = None;
        for rank in 0..self.gestures[at].pages.len() {
            if self.gestures[at].pages[rank].answer.is_some() {
                continue;
            }
            match self.play(world, at, rank, hand, now) {
                Ok(()) => {}
                Err(Stop::Error(why)) => return Err(why),
                // A guest who is away holds nobody else back.
                Err(Stop::Next(next)) if self.gestures[at].guest(rank) => {
                    waits.get_or_insert(next);
                }
                Err(Stop::Next(next)) => return Ok(next),
            }
        }
        if let Some(next) = waits {
            return Ok(next);
        }
        self.forget(id)?;
        Ok(Next::Done)
    }

    fn find(&self, id: &GestureId) -> Result<usize, Error> {
        self.gestures.iter().position(|g| g.id == *id).ok_or(Error::Unknown)
    }

    /// What is in memory is never ahead of the disk.
    fn save(&mut self, gestures: Vec<Gesture>) -> Result<(), Error> {
        self.shelf.write(&write(&gestures)).map_err(Error::Vault)?;
        self.gestures = gestures;
        Ok(())
    }

    fn change(&mut self, at: usize, how: impl FnOnce(&mut Gesture)) -> Result<(), Error> {
        let mut gestures = self.gestures.clone();
        how(&mut gestures[at]);
        self.save(gestures)
    }

    fn answer(&mut self, at: usize, rank: usize, answer: Answer) -> Result<(), Error> {
        self.change(at, |gesture| gesture.pages[rank].answer = Some(answer))
    }

    /// Before anything is sent for this step.
    fn asked(&mut self, at: usize, rank: usize) -> Result<(), Error> {
        if self.gestures[at].pages[rank].asked {
            return Ok(());
        }
        self.change(at, |gesture| gesture.pages[rank].asked = true)
    }

    /// The piece of this step: the one that is written, or a new one, written before it is given.
    fn piece<W: World>(
        &mut self,
        world: &W,
        (at, rank): (usize, usize),
        hand: Option<&PersonDevice>,
        now: Number,
        sign: impl FnOnce(&Gesture, &PersonDevice) -> Result<Piece, Stop<W::Why>>,
    ) -> Result<Piece, Stop<W::Why>> {
        let gesture = &self.gestures[at];
        if let Some(piece) = gesture.pages[rank].piece.clone() {
            self.asked(at, rank)?;
            return Ok(piece);
        }
        let hand = hand.filter(|hand| hand.id == self.me).ok_or(Next::Unlock)?;
        // A clock that went back tells nothing of the time that went by.
        let age = now.get().checked_sub(gesture.confirmed.get());
        if age.is_none_or(|age| age > GESTURE)
            || world.text(&gesture.goal, &gesture.lang) != gesture.text
        {
            return Err(Next::Confirm.into());
        }
        let piece = sign(gesture, hand)?;
        self.change(at, |gesture| {
            gesture.pages[rank].piece = Some(piece.clone());
            gesture.pages[rank].asked = true;
        })?;
        Ok(piece)
    }

    /// Whose page this is, by the directory.
    fn owner(&self, ledger: &Ledger) -> Result<PersonId, enrol::Error> {
        let last = EntryNumber::try_from(ledger.position().number.get()).ok();
        match last.and_then(|last| ledger.device(&self.me, last)).map(|device| &device.owner) {
            _ if !ledger.settled() => Err(enrol::Error::Unsettled),
            Some(Owner::Person(person)) => Ok(person.clone()),
            _ => Err(enrol::Error::Revoked),
        }
    }

    /// The agent that runs on the machine of this gesture, by the directory.
    fn agent(&self, at: usize, ledger: &Ledger) -> Result<Option<AgentId>, enrol::Error> {
        let Some(machine) = self.gestures[at].machine() else { return Ok(None) };
        let entered = machine.entered(ledger, &self.owner(ledger)?)?;
        Ok(entered.and_then(|entered| match entered.owner {
            Owner::Agent(agent, _) => Some(agent),
            Owner::Person(_) => None,
        }))
    }

    fn play<W: World>(
        &mut self,
        world: &W,
        at: usize,
        rank: usize,
        hand: Option<&PersonDevice>,
        now: Number,
    ) -> Result<(), Stop<W::Why>> {
        let gesture = self.gestures[at].clone();
        let place = (at, rank);
        let log = || gesture.log().expect("the log comes first");
        let agent = || gesture.agent().expect("the agent comes first");
        let step = gesture.goal.steps(gesture.machine().map(Deposit::device)).swap_remove(rank);
        let answer = match (step, &gesture.goal) {
            (Step::Machine, Goal::Agent { name, .. }) => {
                self.asked(at, rank)?;
                Answer::Machine(world.machine(name)?)
            }
            (Step::Line, Goal::Agent { .. }) => {
                let ledger = world.directory()?;
                // It is in already: an older gesture, or an older copy of this one, let it in.
                if let Some(agent) = self.agent(at, &ledger)? {
                    return Ok(self.answer(at, rank, Answer::Agent(agent))?);
                }
                let person = self.owner(&ledger)?;
                let piece = self.piece(world, place, hand, now, |gesture, hand| {
                    let machine = gesture.machine().expect("the machine comes first");
                    let agent = ids::agent(&AwsLc).map_err(Error::Random)?;
                    let line = machine.add_machine(&ledger, hand, &person, &agent)?;
                    Ok(Piece::Line(Append { request: gesture.request(rank), ..line }))
                })?;
                let Piece::Line(line) = piece else { return Err(Error::Format.into()) };
                let ledger = world.post(&line)?;
                Answer::Agent(self.agent(at, &ledger)?.ok_or(Next::Later)?)
            }
            (Step::Line, Goal::Found { lines }) => {
                self.asked(at, rank)?;
                world.post(&lines[rank])?;
                Answer::Yes
            }
            (Step::Make, goal) => {
                self.asked(at, rank)?;
                // One home for one agent, whichever gesture asks: with two, the agent is stopped.
                let (request, class) = match goal {
                    Goal::Channel { class, .. } => (gesture.request(rank), *class),
                    _ => (named(agent().as_str(), 0, 0), Class::Restricted),
                };
                Answer::Log(world.make(&request, class)?)
            }
            (Step::Open, goal) => {
                let person = self.owner(&world.directory()?)?;
                let (name, class, writers) = match goal {
                    Goal::Channel { name, class, writers, .. } => (name.clone(), *class, *writers),
                    Goal::Agent { name, .. } => {
                        let name = name.as_str().try_into().expect("a nickname names a channel");
                        (name, Class::Restricted, Writers::Everyone)
                    }
                    _ => return Err(Error::Format.into()),
                };
                let policy = Policy {
                    channel: log().clone(),
                    name,
                    home: gesture.agent().cloned(),
                    class,
                    writers,
                    admins: vec![person],
                    by: self.me.clone(),
                    replaces: None,
                };
                let policy = policy.write().expect("a policy that readers take");
                let piece = self.piece(world, place, hand, now, |_, hand| {
                    sealed(hand.authority().policy(&AwsLc, &policy))
                })?;
                world.open(log(), bytes(&piece)?)?;
                Answer::Yes
            }
            (Step::Enter(device), _) => {
                self.asked(at, rank)?;
                world.invite(log(), &device.expect("the machine comes first"))?;
                Answer::Yes
            }
            (Step::Configure, goal) => {
                let piece = self.piece(world, place, hand, now, |_, hand| {
                    let active = goal.active(agent().clone(), hand.id.clone(), world.end(agent())?);
                    let active = active.ok_or(Error::Configuration)?;
                    sealed(hand.authority().configuration(&AwsLc, &active))
                })?;
                if !world.configure(agent(), &gesture.request(rank), bytes(&piece)?)? {
                    // Another device came in the home first. The next one is a new request.
                    self.change(at, |gesture| {
                        gesture.pages[rank].piece = None;
                        gesture.pages[rank].void += 1;
                    })?;
                    return Err(Next::Later.into());
                }
                Answer::Yes
            }
            (Step::Machine | Step::Line, _) => return Err(Error::Format.into()),
        };
        Ok(self.answer(at, rank, answer)?)
    }
}

fn sealed<W: From<enrol::Error>>(
    signed: Result<Vec<u8>, openmls_traits::types::CryptoError>,
) -> Result<Piece, Stop<W>> {
    let sealed = signed.map_err(|why| enrol::Error::Unsigned(directory::Error::Signing(why)))?;
    Ok(Piece::Sealed(sealed.try_into().expect("a signature is not empty")))
}

fn bytes(piece: &Piece) -> Result<&[u8], Error> {
    if let Piece::Sealed(sealed) = piece { Ok(sealed.as_bytes()) } else { Err(Error::Format) }
}
