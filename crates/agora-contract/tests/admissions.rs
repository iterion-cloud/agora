//! What letting a device in guarantees: the members and the newcomer give the
//! same verdict, whatever came before. The newcomer reads only the policy that it
//! finds in the group, so this walks every policy that can be in force, whoever
//! confirmed it, every author, and every policy that the change can bring.

mod toy;

use agora_contract::{
    directory::{Device, Owner},
    ids::{DeviceId, Digest, PersonId},
    policy::{Change, Class, InForce, Invited, Policy, Rejected, Writers},
};
use toy::{holds, id, key, sign};

/// Whose devices let in, and can be let in.
const OWNERS: [&str; 6] = ["ada", "bob", "eve", "ada bot", "bob bot", "eve bot"];

fn owner(who: &str) -> Owner {
    match who.strip_suffix(" bot") {
        Some(person) => Owner::Agent(id(who), id(person)),
        None => Owner::Person(id(who)),
    }
}

/// The device of an owner bears their name.
fn authority(device: &DeviceId) -> Option<(PersonId, Vec<u8>)> {
    let who = OWNERS.into_iter().find(|who| id::<DeviceId>(who) == *device)?;
    matches!(owner(who), Owner::Person(_)).then(|| (id(who), key(who)))
}

/// Every class with every set of administrators.
fn rules() -> Vec<(Class, Vec<&'static str>)> {
    let sets = (1..8).map(|set| (0..3).filter(|i| set >> i & 1 == 1).map(|i| OWNERS[i]).collect());
    let sets: Vec<Vec<_>> = sets.collect();
    let classes = [Class::Public, Class::Internal, Class::Restricted];
    classes.into_iter().flat_map(|c| sets.iter().map(move |s| (c, s.clone()))).collect()
}

/// The content of a group, confirmed on this device.
fn sealed(rules: &(Class, Vec<&str>), by: &str, replaces: Option<Digest>) -> Vec<u8> {
    let policy = Policy {
        channel: id("here"),
        name: "team".to_owned().try_into().unwrap(),
        home: None,
        class: rules.0,
        writers: Writers::Everyone,
        admins: rules.1.iter().map(|a| id(a)).collect(),
        by: id(by),
        replaces,
    };
    let bytes = policy.write().unwrap();
    Policy::seal(&bytes, &sign(&key(by), &Policy::to_sign(&bytes)))
}

fn open(content: &[u8], author: &Owner, newcomer: &Owner) -> Result<InForce, Rejected> {
    InForce::open(content, &id("here"), Invited { author, newcomer }, authority, holds)
}

#[test]
fn the_members_and_the_newcomer_give_the_same_verdict() {
    let rules = rules();
    // One device, or two by the same change.
    let mut comers: Vec<Vec<_>> = OWNERS.iter().map(|who| vec![owner(who)]).collect();
    comers.extend((1..OWNERS.len()).map(|i| vec![owner(OWNERS[i - 1]), owner(OWNERS[i])]));
    let (mut counted, mut refused) = (0, 0);
    // Whoever confirmed the policy in force may administer nothing any more.
    for (now, by) in rules.iter().flat_map(|r| OWNERS[..3].iter().map(move |by| (r, by))) {
        let inside = sealed(now, by, None);
        let first = owner(now.1[0]);
        let before = open(&inside, &first, &first).unwrap();
        for who in OWNERS {
            let author = owner(who);
            let administers = now.1.contains(&who);
            let device = Device {
                owner: author.clone(),
                key: vec![],
                authority: authority(&id(who)).map(|(_, key)| key),
                level: None,
                enrolled: 1.try_into().unwrap(),
                revoked: None,
            };
            let brought = rules.iter().map(|r| Some(sealed(r, who, Some(before.digest))));
            for brings in brought.chain([None]) {
                for adds in &comers {
                    let staying: Vec<_> = OWNERS.iter().map(|who| owner(who)).collect();
                    let change = Change {
                        author: &id(who),
                        device: &device,
                        adds: adds.iter().collect(),
                        removes: vec![],
                        staying: staying.iter().collect(),
                        policy: brings.as_deref(),
                    };
                    let after = before.judge(&change, holds);
                    let left = brings.as_deref().unwrap_or(&inside);
                    let opened = || adds.iter().map(|new| open(left, &author, new));
                    let case = format!("{now:?} by {by}, {who} lets in {adds:?}: {after:?}");
                    match after {
                        Ok(next) => {
                            let next = next.unwrap_or_else(|| before.clone());
                            assert!(opened().all(|o| o.as_ref() == Ok(&next)), "{case}");
                            counted += 1;
                        }
                        // The newcomer cannot tell who may bring a policy.
                        Err(Rejected::Adds) if brings.is_none() || administers => {
                            assert!(opened().any(|o| o == Err(Rejected::Adds)), "{case}");
                            refused += 1;
                        }
                        Err(reason) => assert!(brings.is_some(), "{case}: {reason:?}"),
                    }
                }
            }
        }
    }
    println!("{counted} changes count, {refused} let in someone they may not");
    assert!(counted > 0 && refused > 0);
}
