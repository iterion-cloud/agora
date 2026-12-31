//! What was read on this machine, project by project: a text can hold some of it, so it decides
//! what the owner is asked. `docs/config.md`, "When the client asks", says the rules.

use agora_contract::{directory::Owner, ids::LogId, policy::Class};
use agora_core::outgoing::Sources;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// How many projects that read something are told apart.
pub const PROJECTS: usize = 1000;

/// What was read at one moment. The texts that were written before the next letter share it: they
/// hold nothing of what is read later.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Reading {
    pub sources: Sources,
    /// The channels that it comes from.
    pub channels: BTreeSet<LogId>,
}

static NOTHING: LazyLock<Reading> = LazyLock::new(Reading::default);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Project {
    /// What it has read by now: a number of the readings.
    reading: u64,
    /// The last time that a session worked there.
    used: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Projects {
    /// Those that read something, by their root.
    known: BTreeMap<PathBuf, Project>,
    /// What those that are forgotten had read. It counts for each one that is not known.
    rest: Option<u64>,
    /// Those of today, and those that a text still needs.
    readings: BTreeMap<u64, Reading>,
    /// The last number that was given.
    last: u64,
}

fn is_near(one: &Path, other: &Path) -> bool {
    one.starts_with(other) || other.starts_with(one)
}

impl Projects {
    pub fn get(&self, reading: Option<u64>) -> &Reading {
        reading.map_or(&NOTHING, |reading| &self.readings[&reading])
    }

    /// The number of this reading. Two that hold the same are one.
    fn number(&mut self, reading: Reading) -> u64 {
        let same = self.readings.iter().find(|(_, one)| **one == reading).map(|(n, _)| *n);
        same.unwrap_or_else(|| {
            self.last += 1;
            self.readings.insert(self.last, reading);
            self.last
        })
    }

    /// The one that holds all of these.
    fn all(&mut self, of: impl IntoIterator<Item = u64>) -> Option<u64> {
        let of: BTreeSet<_> = of.into_iter().collect();
        if of.len() < 2 {
            return of.first().copied();
        }
        let mut all = Reading::default();
        for one in of.iter().map(|one| &self.readings[one]) {
            all.sources = all.sources.with(&one.sources);
            all.channels.extend(one.channels.iter().cloned());
        }
        Some(self.number(all))
    }

    /// What was read in this very project. One that is not known may have been forgotten.
    fn own(&self, place: &Path) -> Option<u64> {
        self.known.get(place).map(|project| project.reading).or(self.rest)
    }

    /// The same, with the projects that hold this one and those that it holds: a file that comes or
    /// goes moves the root of a project, and what is under a folder is at hand there.
    fn near(&self, place: &Path) -> Vec<u64> {
        let near = self.known.iter().filter(|(one, _)| is_near(one, place));
        near.map(|(_, project)| project.reading).chain(self.own(place)).collect()
    }

    /// What a text can hold when a session of this project writes it, wherever it works: see
    /// [`Projects::works`].
    pub fn at_hand(&mut self, own: &Path) -> Option<u64> {
        self.all(self.near(own))
    }

    /// A session of the first project works in the second one. The agent chose the name of the
    /// session, and not the folder: what is at hand there counts for this session from now on, so
    /// for its project.
    pub fn works(&mut self, own: &Path, here: &Path, now: u64) {
        for place in [own, here] {
            if let Some(project) = self.known.get_mut(place) {
                project.used = now;
            }
        }
        if own != here {
            let here_too = self.near(here);
            if !here_too.is_empty() {
                let all = self.all(self.own(own).into_iter().chain(here_too));
                self.set(own, all.expect("there are some"), now);
                self.forget([own, here]);
            }
        }
    }

    /// A message of this channel, that these owners had, is given to such a session.
    pub fn read(
        &mut self,
        [own, here]: [&Path; 2],
        log: &LogId,
        class: Class,
        had: &[Owner],
        now: u64,
    ) {
        for place in BTreeSet::from([own, here]) {
            let mut reading = self.get(self.own(place)).clone();
            reading.sources.read(log, class, had);
            reading.channels.insert(log.clone());
            let reading = self.number(reading);
            self.set(place, reading, now);
        }
        self.forget([own, here]);
    }

    fn set(&mut self, place: &Path, reading: u64, now: u64) {
        self.known.insert(place.to_owned(), Project { reading, used: now });
    }

    /// When there are too many, the one where nobody worked for the longest time goes. What was
    /// read there counts for those around it, then for every project that is not known.
    fn forget(&mut self, but: [&Path; 2]) {
        while self.known.len() > PROJECTS {
            let others = self.known.iter().filter(|(one, _)| !but.contains(&one.as_path()));
            let old = others.min_by_key(|(_, project)| project.used).expect("there are others").0;
            let old = old.clone();
            let gone = self.known.remove(&old).expect("it was found").reading;
            let near = self.known.iter().filter(|(one, _)| is_near(one, &old));
            let near: Vec<_> = near.map(|(one, project)| (one.clone(), project.reading)).collect();
            for (one, reading) in near {
                let all = self.all([reading, gone]).expect("there is one at least");
                self.known.get_mut(&one).expect("it was found").reading = all;
            }
            self.rest = self.all(self.rest.into_iter().chain([gone]));
        }
    }

    /// The class of a channel changed. Tells whether it counts for something that was read.
    pub fn reclassify(&mut self, log: &LogId, class: Class) -> bool {
        let readings = self.readings.values_mut();
        let changed = readings.filter_map(|one| one.sources.reclassify(log, class).then_some(()));
        changed.count() > 0
    }

    /// What nobody needs any more goes. `used` are those that a text needs.
    pub fn tidy(&mut self, used: impl Iterator<Item = u64>) {
        let known = self.known.values().map(|project| project.reading);
        let used: BTreeSet<_> = used.chain(known).chain(self.rest).collect();
        self.readings.retain(|one, _| used.contains(one));
    }
}
