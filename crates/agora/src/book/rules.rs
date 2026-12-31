//! What the owner wants, and how the client calls channels and people. `docs/config.md` and
//! `docs/harness.md` say the rules.

use super::{Book, Me, channel::Channel};
use crate::{
    mail::{Seat, Signed},
    names::{self, Labels, People},
};
use agora_contract::{
    config::{Act, Active, Arriving, Config, Each, Limits, Project, To, Version},
    harness::Asked,
    ids::{Address, ChannelLabel, Folder, LogId, Party, Program, Session},
    message::{self, Identity},
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// The `.agora.yaml` of a project is there, and cannot be read or understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// The root of a project, and the file that it carries.
pub type Carried = Option<(PathBuf, Project)>;

/// What the book asks of the machine.
pub trait Machine: Send + Sync {
    /// In milliseconds since 1970.
    fn clock(&self) -> u64;
    /// Fresh from a secure source.
    fn draw(&self) -> [u8; 16];
    /// The project that holds this folder, when it carries a file.
    fn project(&self, folder: &Path) -> Result<Carried, Unreadable>;
    /// Whether a working directory is in a folder of the settings. See [`super::inside`].
    fn inside(&self, limit: &Folder, folder: &Path) -> bool;
    /// Checks one signature: the key, what is signed, the signature.
    fn holds(&self, key: &[u8], signed: &[u8], signature: &[u8]) -> bool;
}

/// What is true during one call.
pub struct Given<'a> {
    /// In seconds since 1970.
    pub now: u64,
    pub machine: &'a dyn Machine,
    projects: RefCell<BTreeMap<PathBuf, Option<Result<Carried, Unreadable>>>>,
    inside: RefCell<BTreeMap<(Folder, PathBuf), Option<bool>>>,
    /// Someone waits: no file can be read now.
    is_held: Cell<bool>,
    lacks: Cell<bool>,
}

impl<'a> Given<'a> {
    pub fn new(now: u64, machine: &'a dyn Machine) -> Self {
        Self {
            now,
            machine,
            projects: RefCell::default(),
            inside: RefCell::default(),
            is_held: Cell::new(false),
            lacks: Cell::new(false),
        }
    }

    /// While a lock is held, what the files say has to be here already. What is not makes
    /// [`Given::lacks`] true, and the call then counts for nothing.
    pub fn holds(&self, is_held: bool) {
        self.is_held.set(is_held);
    }

    pub fn lacks(&self) -> bool {
        self.lacks.get()
    }

    /// Reads what a call lacked, without a lock.
    pub fn completes(&self) {
        self.is_held.set(false);
        self.lacks.set(false);
        for (folder, found) in self.projects.borrow_mut().iter_mut() {
            if found.is_none() {
                *found = Some(self.machine.project(folder));
            }
        }
        for ((limit, folder), found) in self.inside.borrow_mut().iter_mut() {
            found.get_or_insert_with(|| self.machine.inside(limit, folder));
        }
    }

    /// Each file is read once in a call.
    pub(super) fn project(&self, folder: &Path) -> Result<Carried, Unreadable> {
        let mut projects = self.projects.borrow_mut();
        let found = projects.entry(folder.to_owned()).or_default();
        if found.is_none() {
            if self.is_held.get() {
                self.lacks.set(true);
                return Err(Unreadable);
            }
            *found = Some(self.machine.project(folder));
        }
        found.clone().expect("it was just read")
    }

    pub(super) fn inside(&self, limit: &Folder, folder: &Path) -> bool {
        let mut inside = self.inside.borrow_mut();
        let found = inside.entry((limit.clone(), folder.to_owned())).or_default();
        if found.is_none() {
            if self.is_held.get() {
                self.lacks.set(true);
                return false;
            }
            *found = Some(self.machine.inside(limit, folder));
        }
        found.expect("it was just read")
    }

    pub(super) fn id<T: TryFrom<String>>(&self) -> T {
        let hex: String = self.machine.draw().iter().map(|byte| format!("{byte:02x}")).collect();
        T::try_from(hex).ok().expect("32 digits")
    }
}

/// Without a configuration, everything has its default.
static CAREFUL: Config = Config {
    version: Version::V0,
    preset: None,
    show: None,
    people: BTreeMap::new(),
    wake: Vec::new(),
    limits: None,
};

/// The parts of the book that say what is allowed, and who is who.
pub(super) struct Rules<'a> {
    pub me: &'a Me,
    pub active: Option<&'a Active>,
    pub labels: &'a Labels,
    pub channels: &'a BTreeMap<LogId, Channel>,
    pub met: &'a BTreeSet<Identity>,
    pub given: &'a Given<'a>,
}

/// While another part of the book changes.
macro_rules! rules_of {
    ($book:expr, $given:expr) => {
        $crate::book::rules::Rules {
            me: &$book.me,
            active: $book.active.as_ref(),
            labels: &$book.labels,
            channels: &$book.channels,
            met: &$book.met,
            given: $given,
        }
    };
}
pub(super) use rules_of;

pub(super) fn is_there(limits: &Limits, setting: &ChannelLabel) -> bool {
    limits.channels.as_ref().is_none_or(|each| each.as_slice().contains(setting))
}

/// Whether messages may reach this program. One that nobody knows is in no list.
pub(super) fn reaches(limits: &Limits, program: Option<&Program>) -> bool {
    limits
        .deliver_to
        .as_ref()
        .is_none_or(|each| program.is_some_and(|program| each.as_slice().contains(program)))
}

fn digits(one: &Identity) -> &str {
    match one {
        Identity::Person(id) => id.as_str(),
        Identity::Agent(id) => id.as_str(),
    }
}

/// No start of an identifier that the client gives as a name is shorter.
const START: usize = 8;

/// The one or the other needs a longer name.
pub(super) fn start_alike(one: &Identity, other: &Identity) -> bool {
    digits(one)[..START] == digits(other)[..START]
}

impl<'a> Rules<'a> {
    pub fn config(&self) -> &'a Config {
        self.active.map_or(&CAREFUL, |active| &active.config)
    }

    fn people(&self) -> &'a People {
        &self.config().people
    }

    /// The name of a channel in the settings of the owner. They follow it when it is renamed,
    /// and another one that has a name of the file gets none of its settings.
    pub fn setting(&self, log: &LogId) -> ChannelLabel {
        let file = self.active.map(|active| &active.channels);
        let named = file.and_then(|file| file.iter().find(|(_, of)| *of == log));
        if let Some((label, _)) = named {
            return label.clone();
        }
        let channel = &self.channels[log];
        if file.is_some_and(|file| file.contains_key(&channel.label)) {
            let whole = format!("{}.{log}", channel.policy.name);
            return whole.try_into().expect("a name, then digits");
        }
        channel.label.clone()
    }

    /// The channel that the owner, or their client, calls so.
    fn called(&self, label: &ChannelLabel) -> Option<&LogId> {
        let file = self.active.and_then(|active| active.channels.get(label));
        file.or_else(|| self.labels.find(label)).filter(|log| self.channels.contains_key(*log))
    }

    /// Whether the owner speaks to this agent there.
    pub fn is_home(&self, log: &LogId) -> bool {
        self.channels[log].house.is_some()
    }

    /// What applies in this channel to a session that works in this folder. A file that anybody
    /// can write in a project never comes between the agent and its owner.
    pub fn limits(&self, log: &LogId, folder: &Path) -> Result<Limits, Unreadable> {
        if self.is_home(log) {
            return Ok(self.without_project(log, folder, None));
        }
        let project = self.given.project(folder)?.map(|(_, mut project)| {
            // It names channels as the client calls them, and the settings follow their own names.
            project.limits.channels = project.limits.channels.map(|each| {
                let mut all = vec![];
                for label in each.as_slice() {
                    let label = self.called(label).map_or(label.clone(), |log| self.setting(log));
                    if !all.contains(&label) {
                        all.push(label);
                    }
                }
                Each::try_from(all).expect("each once")
            });
            project
        });
        Ok(self.without_project(log, folder, project.as_ref()))
    }

    pub fn without_project(&self, log: &LogId, folder: &Path, of: Option<&Project>) -> Limits {
        let inside = |limit: &Folder| self.given.inside(limit, folder);
        let limits = self.config().limits(&self.setting(log), inside, of);
        // A list of channels is about the others.
        let channels = limits.channels.filter(|_| !self.is_home(log));
        Limits { channels, ..limits }
    }

    /// Whether a message of this channel may reach this session.
    pub fn may(&self, seat: &Seat, label: &ChannelLabel) -> bool {
        let Some(log) = self.labels.find(label).filter(|log| self.channels.contains_key(*log))
        else {
            return false;
        };
        self.limits(log, &seat.folder).is_ok_and(|limits| {
            is_there(&limits, &self.setting(log)) && reaches(&limits, seat.program.as_ref())
        })
    }

    fn is_named(&self, one: &Identity) -> bool {
        self.people().values().any(|known| match one {
            Identity::Person(id) => known.person == *id,
            Identity::Agent(id) => known.agents.values().any(|agent| agent == id),
        })
    }

    /// Everyone who could have a name that starts so, and those that the owner named.
    fn near(&self, start: &str) -> BTreeSet<Identity> {
        let start = &start[..start.len().min(START)];
        let met = self.met.iter().filter(|one| digits(one).starts_with(start)).cloned();
        let named = self.people().values().flat_map(|known| {
            let agents = known.agents.values().cloned().map(Identity::Agent);
            agents.chain([Identity::Person(known.person.clone())])
        });
        met.chain(named).collect()
    }

    pub fn address(&self, one: &Identity) -> Address {
        // Nobody compared this one with the others.
        if !self.met.contains(one) && !self.is_named(one) {
            return digits(one).try_into().expect("digits");
        }
        let near: Vec<_> = self.near(digits(one)).into_iter().collect();
        names::address(one, self.people(), &near)
    }

    pub fn party(&self, one: &Identity, session: Option<&Session>) -> Party {
        names::party(&self.address(one), session)
    }

    /// Those that a message names.
    pub fn parties(&self, to: &[message::Address]) -> Vec<Party> {
        let party = |to: &message::Address| match to {
            message::Address::Person(person) => self.party(&Identity::Person(person.clone()), None),
            message::Address::Agent(agent, session) => {
                self.party(&Identity::Agent(agent.clone()), session.as_ref())
            }
        };
        to.iter().map(party).collect()
    }

    /// Who has this name among those who are there.
    pub fn who(
        &self,
        name: &Party,
        there: &BTreeSet<Identity>,
    ) -> Option<(Identity, Option<Session>)> {
        let mut near = self.near(name.as_str());
        // One that nobody compared with the others has a whole identifier for a name.
        let is_whole = |one: &&Identity| name.as_str().starts_with(digits(one));
        near.extend(there.iter().filter(is_whole).cloned());
        let near: Vec<_> = near.into_iter().collect();
        names::who(name, self.people(), &near).filter(|(one, _)| there.contains(one))
    }

    /// What the settings say of a message of this kind: whether it wakes, and the programs to try
    /// first. Nothing when it is not for this agent.
    pub fn wakes(&self, log: &LogId, kind: Asked, signed: &Signed) -> Option<(bool, Vec<Program>)> {
        let names = |one: &message::Address| match one {
            message::Address::Agent(agent, _) if *agent == self.me.agent => Some(To::Agent),
            message::Address::Person(person) if *person == self.me.owner => Some(To::Me),
            _ => None,
        };
        let mut to: Vec<_> = signed.to.iter().filter_map(names).collect();
        if signed.to.is_empty() {
            // The owner has nobody else to write to in the home.
            to.push(if self.is_home(log) { To::Agent } else { To::Everyone });
        }
        if to.is_empty() {
            return None;
        }
        let from = self.is_named(&signed.author).then(|| self.address(&signed.author));
        let setting = self.setting(log);
        // Looked at once for each of them. The agent comes first.
        to.sort_by_key(|to| *to != To::Agent);
        let mut each = to.into_iter().map(|to| {
            let message = Arriving { kind, channel: &setting, from: from.as_ref(), to };
            self.config().wake(&message)
        });
        let wakes = each.find(|(act, _)| *act == Act::Deliver);
        Some(wakes.map_or((false, vec![]), |(_, prefer)| (true, prefer.to_vec())))
    }
}

impl Book {
    pub(super) fn rules<'a>(&'a self, given: &'a Given<'a>) -> Rules<'a> {
        rules_of!(self, given)
    }
}
