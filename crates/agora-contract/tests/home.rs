//! What the home of an agent guarantees: only its owner makes one, and whoever
//! the owner lets in knows it for one. The vectors hold chosen histories. This
//! walks every one that a few people can have, whatever an outsider signs.

mod toy;

use agora_contract::{
    directory::{Device, Owner},
    ids::{AgentId, DeviceId, Digest, LogId, PersonId},
    policy::{Change, Class, InForce, Invited, Leaver, Policy, Rejected, Writers},
};
use std::collections::{BTreeSet, HashSet};
use toy::{holds, id, key, sign};

/// Ada owns the helper. Eve belongs to the organisation, and has an agent too.
const RUNS: [(&str, &str); 5] = [
    ("desk", "ada"),
    ("phone", "ada"),
    ("server", "helper"),
    ("eve desk", "eve"),
    ("eve server", "spy"),
];

fn owner(who: &str) -> Owner {
    match who {
        "helper" => Owner::Agent(id("helper"), id("ada")),
        "spy" => Owner::Agent(id("spy"), id("eve")),
        person => Owner::Person(id(person)),
    }
}

fn runs(device: &str) -> &'static str {
    RUNS.iter().find(|d| d.0 == device).unwrap().1
}

fn authority(device: &DeviceId) -> Option<(PersonId, Vec<u8>)> {
    let (name, who) = RUNS.iter().find(|d| id::<DeviceId>(d.0) == *device)?;
    matches!(owner(who), Owner::Person(_)).then(|| (id(who), key(&format!("{name}+"))))
}

fn device(name: &str) -> Device {
    let authority = authority(&id(name)).map(|(_, key)| key);
    let enrolled = 1.try_into().unwrap();
    Device {
        owner: owner(runs(name)),
        key: key(name),
        authority,
        level: None,
        enrolled,
        revoked: None,
    }
}

/// The content of a group, whoever signs it and whether anyone would take it.
fn sealed(policy: &Policy, signer: &str) -> Vec<u8> {
    let bytes = serde_json::to_vec(policy).unwrap();
    let signature = sign(&key(&format!("{signer}+")), &Policy::to_sign(&bytes));
    Policy::seal(&bytes, &signature)
}

fn policy(log: &str, home: Option<&str>, admins: &[&str], by: &str) -> Policy {
    Policy {
        channel: id(log),
        name: "helper".to_owned().try_into().unwrap(),
        home: home.map(id),
        class: Class::Restricted,
        writers: Writers::Everyone,
        admins: admins.iter().map(|a| id(a)).collect(),
        by: id(by),
        replaces: None,
    }
}

/// A policy, and whose devices the group holds.
#[derive(Clone)]
struct Group {
    now: InForce,
    members: BTreeSet<&'static str>,
}

impl Group {
    fn is_home(&self) -> bool {
        let members: Vec<_> = self.members.iter().map(|m| owner(m)).collect();
        self.now.policy.is_home(&id("helper"), &id("ada"), &members)
    }

    /// Two groups of the same mark follow the same rules.
    fn mark(&self) -> String {
        let rules = Policy { replaces: None, ..self.now.policy.clone() };
        format!("{:?} {rules:?}", self.members)
    }

    fn change(
        &self,
        author: &str,
        adds: &[&'static str],
        removes: &[(&'static str, bool)],
        content: Option<&[u8]>,
    ) -> Result<Self, Rejected> {
        let mut members = self.members.clone();
        members.retain(|m| !removes.iter().any(|r| r.0 == *m));
        members.extend(adds);
        let staying: Vec<_> = members.iter().map(|m| owner(m)).collect();
        let adds: Vec<_> = adds.iter().map(|m| owner(m)).collect();
        let removes: Vec<_> = removes.iter().map(|(m, revoked)| (owner(m), *revoked)).collect();
        let change = Change {
            author: &id(author),
            device: &device(author),
            adds: adds.iter().collect(),
            removes: removes.iter().map(|(owner, r)| Leaver { owner, revoked: *r }).collect(),
            staying: staying.iter().collect(),
            policy: content,
        };
        let now = self.now.judge(&change, holds)?.unwrap_or_else(|| self.now.clone());
        Ok(Self { now, members })
    }
}

/// Every group that comes after these ones.
fn walk(starts: Vec<Group>, next: impl Fn(&Group) -> Vec<Group>) -> Vec<Group> {
    let mut seen = HashSet::new();
    let (mut todo, mut all) = (starts, vec![]);
    while let Some(group) = todo.pop() {
        if seen.insert(group.mark()) {
            todo.extend(next(&group));
            all.push(group);
        }
    }
    all
}

/// Eve signs what she wants with her own devices, posts again all that Ada signed
/// elsewhere, and says what she wants of the group that she lets Ada or the agent
/// into. Ada takes part, and signs anything but a home in this log.
#[test]
fn nobody_else_makes_the_home_of_an_agent() {
    let contents = |replaces: Option<Digest>| {
        let mut all = vec![sealed(
            &Policy { replaces, ..policy("elsewhere", Some("helper"), &["ada"], "desk") },
            "desk",
        )];
        let admins: [&[&str]; 3] = [&["eve"], &["ada"], &["eve", "ada"]];
        for admins in admins {
            for (class, writers) in [
                (Class::Restricted, Writers::Everyone),
                (Class::Restricted, Writers::People),
                (Class::Internal, Writers::Everyone),
            ] {
                for (home, by, signer) in [
                    (Some("helper"), "eve desk", "eve desk"),
                    (Some("helper"), "desk", "eve desk"),
                    (Some("spy"), "eve desk", "eve desk"),
                    (None, "eve desk", "eve desk"),
                    (None, "desk", "desk"),
                ] {
                    let policy = policy("here", home, admins, by);
                    all.push(sealed(&Policy { class, writers, replaces, ..policy }, signer));
                }
            }
        }
        all
    };
    let mut starts = vec![];
    for (content, comes) in contents(None).iter().flat_map(|c| [(c, "ada"), (c, "helper")]) {
        let (eve, newcomer) = (owner("eve"), owner(comes));
        let invited = Invited { author: &eve, newcomer: &newcomer };
        let opened = InForce::open(content, &id("here"), invited, authority, holds);
        let Ok(now) = opened else { continue };
        for others in 0..16 {
            let there = |(i, m)| (others >> i & 1 == 1).then_some(m);
            let others = ["ada", "helper", "eve", "spy"].into_iter().enumerate().filter_map(there);
            let members = others.chain([comes]).collect();
            starts.push(Group { now: now.clone(), members });
        }
    }
    let all = walk(starts, |group| {
        let away: Vec<_> = ["ada", "helper", "eve", "spy"]
            .into_iter()
            .filter(|m| !group.members.contains(m))
            .collect();
        let contents = contents(Some(group.now.digest));
        let mut next = vec![];
        for author in ["desk", "eve desk", "server", "eve server"] {
            if !group.members.contains(&runs(author)) {
                continue;
            }
            // An agent brings no policy: the vectors hold that.
            let person = matches!(owner(runs(author)), Owner::Person(_));
            for content in contents.iter().filter(|_| person) {
                let changes: [(&[_], &[_]); 3] =
                    [(&[], &[]), (&["ada"], &[]), (&[], &[("eve", false)])];
                next.extend(changes.iter().filter_map(|(adds, removes)| {
                    group.change(author, adds, removes, Some(content)).ok()
                }));
            }
            next.extend(away.iter().filter_map(|m| group.change(author, &[m], &[], None).ok()));
            for m in &group.members {
                // Eve can revoke what is hers, and nothing else.
                let revoked = [false, *m == "eve" || *m == "spy"];
                let out = |r| group.change(author, &[], &[(*m, r)], None).ok();
                next.extend(revoked.into_iter().filter_map(out));
            }
        }
        next
    });
    for group in &all {
        assert!(!group.is_home(), "{}", group.mark());
    }
    // She gets as far as a group that names the agent and holds only the two.
    let near = |g: &&Group| g.now.policy.home == Some(id::<AgentId>("helper"));
    assert!(all.iter().filter(near).any(|g| !g.members.iter().any(|m| ["eve", "spy"].contains(m))));
    println!("{} groups", all.len());
}

/// Ada opens the home on one device, and goes on from any other. Whoever is let
/// in finds the same home, even when the device that confirmed it is gone.
#[test]
fn whoever_the_owner_lets_in_finds_the_home() {
    let log: LogId = id("here");
    let first = policy("here", Some("helper"), &["ada"], "desk");
    let ada = owner("ada");
    let invited = Invited { author: &ada, newcomer: &ada };
    let now = InForce::open(&sealed(&first, "desk"), &log, invited, authority, holds).unwrap();
    let sealed_now = std::cell::RefCell::new(vec![(now.digest, sealed(&first, "desk"))]);
    let all = walk(vec![Group { now, members: ["ada"].into() }], |group| {
        let mut next = vec![];
        for author in ["desk", "phone", "server"] {
            if !group.members.contains(&runs(author)) {
                continue;
            }
            for who in ["ada", "helper", "eve", "spy"] {
                let Ok(after) = group.change(author, &[who], &[], None) else {
                    // The machine of the agent lets its owner back in.
                    assert!(author == "server" && who != "ada", "{author} keeps {who} out");
                    continue;
                };
                let ours = who == "ada" || who == "helper";
                assert!(ours || runs(author) == "ada", "{author} lets {who} in");
                let content =
                    sealed_now.borrow().iter().find(|c| c.0 == group.now.digest).unwrap().1.clone();
                let (owns, comes) = (owner(runs(author)), owner(who));
                let invited = Invited { author: &owns, newcomer: &comes };
                let opened = InForce::open(&content, &log, invited, authority, holds);
                assert_eq!(opened, Ok(group.now.clone()), "{author} lets {who} in");
                assert!(!ours || after.is_home() == group.is_home());
                if ours && !group.members.contains(&who) {
                    next.push(after);
                }
            }
            for (name, by) in [("helper", author), ("robin", author)] {
                let name = name.to_owned().try_into().unwrap();
                let replaces = Some(group.now.digest);
                let content = sealed(&Policy { name, by: id(by), replaces, ..first.clone() }, by);
                if let Ok(after) = group.change(author, &[], &[], Some(&content)) {
                    assert_eq!(runs(author), "ada");
                    sealed_now.borrow_mut().push((after.now.digest, content));
                    next.push(after);
                }
            }
        }
        next
    });
    assert!(all.iter().all(Group::is_home));
    println!("{} groups", all.len());
}
