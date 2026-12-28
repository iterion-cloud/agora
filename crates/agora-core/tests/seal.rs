//! What an owner confirms, with real keys. The key that signs only what its
//! owner has just confirmed opens a policy, starts an agent and lets a draft
//! go. The key that signs entries all day is never enough for any of them.

mod common;

use agora_awslc::AwsLc;
use agora_contract::{
    config::{Active, Home, Rejected as NotFollowed},
    directory::{Device, Owner},
    ids::{DeviceId, Digest, LogId, MessageId, Number, PersonId},
    message::Reference,
    message::{Approval, Identity, Scope},
    policy::{Change, Class, InForce, Invited, Policy, Rejected, Writers},
    relay::Chain,
};
use agora_core::seal::Authority;
use common::{Grown, at};

fn holds(key: &[u8], signed: &[u8], signature: &[u8]) -> bool {
    agora_core::holds(&AwsLc, key, signed, signature)
}

/// Who stands behind a device of the directory, and the key that signs what
/// they confirm.
fn authority(g: &Grown, device: &DeviceId) -> Option<(PersonId, Vec<u8>)> {
    match g.ledger.device(device, at(4))? {
        Device { owner: Owner::Person(person), authority: Some(key), .. } => {
            Some((person.clone(), key.clone()))
        }
        _ => None,
    }
}

/// The policy of a channel, as bytes: its administrators, confirmed on `by`.
fn policy(log: &LogId, admins: &[&PersonId], by: &DeviceId, replaces: Option<Digest>) -> Vec<u8> {
    Policy {
        channel: log.clone(),
        name: "team".to_owned().try_into().expect("a name"),
        home: None,
        class: Class::Internal,
        writers: Writers::Everyone,
        admins: admins.iter().map(|person| (*person).clone()).collect(),
        by: by.clone(),
        replaces,
    }
    .write()
    .expect("a reader would take it")
}

fn owner(person: &PersonId) -> Owner {
    Owner::Person(person.clone())
}

#[test]
fn a_policy_opens_only_when_its_administrator_confirmed_it() {
    let g = Grown::new();
    let (log, _) = g.channel();
    let admins = [&g.admin_person, &g.member_person];
    let bytes = policy(&log, &admins, &g.admin.id, None);
    let invited = Invited { author: &owner(&g.admin_person), newcomer: &owner(&g.member_person) };

    let confirmed = g.admin.authority().policy(&AwsLc, &bytes).expect("sealed");
    let opened = InForce::open(&confirmed, &log, invited, |device| authority(&g, device), holds)
        .expect("a newcomer takes the policy");
    assert_eq!((opened.policy.by.clone(), opened.policy.admins.len()), (g.admin.id.clone(), 2));
    // The key that signs entries all day is not enough.
    let casual = Authority(&g.admin.key.seed).policy(&AwsLc, &bytes).expect("sealed");
    let taken = InForce::open(&casual, &log, invited, |device| authority(&g, device), holds);
    assert_eq!(taken.err(), Some(Rejected::Signature));
}

#[test]
fn a_change_of_policy_is_judged_with_real_signatures() {
    let g = Grown::new();
    let (log, _) = g.channel();
    let admins = [&g.admin_person, &g.member_person];
    let invited = Invited { author: &owner(&g.admin_person), newcomer: &owner(&g.member_person) };
    let first = g
        .admin
        .authority()
        .policy(&AwsLc, &policy(&log, &admins, &g.admin.id, None))
        .expect("sealed");
    let in_force = InForce::open(&first, &log, invited, |device| authority(&g, device), holds)
        .expect("it opens");
    let staying = [owner(&g.admin_person), owner(&g.member_person)];

    // The second administrator confirms the next one, on their own device.
    let next = policy(&log, &admins, &g.member.id, Some(in_force.digest));
    let change = Change {
        author: &g.member.id,
        device: g.ledger.device(&g.member.id, at(4)).expect("in the directory"),
        adds: vec![],
        removes: vec![],
        staying: staying.iter().collect(),
        policy: Some(&g.member.authority().policy(&AwsLc, &next).expect("sealed")),
    };
    let after = in_force.judge(&change, holds).expect("the change counts");
    assert_eq!(after.map(|next| next.policy.by.clone()), Some(g.member.id.clone()));

    // Not written to take the place of the policy in force.
    let stale = g
        .member
        .authority()
        .policy(&AwsLc, &policy(&log, &admins, &g.member.id, None))
        .expect("sealed");
    let stale = Change { policy: Some(&stale), ..change.clone() };
    assert_eq!(in_force.judge(&stale, holds).err(), Some(Rejected::Replaces));
    // Signed with the key of every day.
    let casual = Authority(&g.member.key.seed).policy(&AwsLc, &next).expect("sealed");
    let casual = Change { policy: Some(&casual), ..change.clone() };
    assert_eq!(in_force.judge(&casual, holds).err(), Some(Rejected::Signature));
    // Brought by someone who is not an administrator: refused before its
    // signature is read.
    let outsider = Change {
        author: &g.machine.id,
        device: g.ledger.device(&g.machine.id, at(4)).expect("in the directory"),
        ..change
    };
    assert_eq!(in_force.judge(&outsider, holds).err(), Some(Rejected::Rights));
}

#[test]
fn a_configuration_is_followed_only_when_its_owner_confirmed_it() {
    let g = Grown::new();
    let (home, _) = g.channel();
    let start = Chain::start(&home).position();
    // What the owner confirms: the agent, and a file that names no channel.
    let bytes = serde_json::to_vec(&serde_json::json!({
        "agent": g.agent.to_string(),
        "config": {"version": "agora.config/0"},
        "channels": {},
        "by": g.admin.id.to_string(),
        "after": {"number": 0, "digest": start.digest.to_string()},
    }))
    .expect("JSON");
    Active::read(&bytes).expect("a configuration the home would take");
    let device = |device: &DeviceId| g.ledger.device(device, at(4));
    let digest = |number: Number| (number.get() == 0).then_some(start.digest);
    let confirmed = g.admin.authority().configuration(&AwsLc, &bytes).expect("sealed");

    let mut followed = Home::new(g.agent.clone(), g.admin_person.clone(), 0u8.into());
    assert!(followed.stopped(), "without a configuration, an agent does not act");
    let active = followed
        .follow((1u8.into(), &g.admin.id), &confirmed, digest, device, holds)
        .expect("followed");
    assert_eq!((active.agent.clone(), followed.stopped()), (g.agent.clone(), false));
    // The key that signs entries all day is not enough.
    let casual = Authority(&g.admin.key.seed).configuration(&AwsLc, &bytes).expect("sealed");
    let mut other = Home::new(g.agent.clone(), g.admin_person.clone(), 0u8.into());
    let read = other.follow((1u8.into(), &g.admin.id), &casual, digest, device, holds);
    assert_eq!(read.err(), Some(NotFollowed::Signature));
    // Confirmed on a device of someone else.
    let theirs = g.member.authority().configuration(&AwsLc, &bytes).expect("sealed");
    let mut other = Home::new(g.agent.clone(), g.admin_person.clone(), 0u8.into());
    let read = other.follow((1u8.into(), &g.member.id), &theirs, digest, device, holds);
    assert_eq!(read.err(), Some(NotFollowed::Signer));
}

#[test]
fn an_approval_lets_one_draft_of_one_agent_go() {
    let g = Grown::new();
    let home = Home::new(g.agent.clone(), g.admin_person.clone(), 0u8.into());
    let draft = b"the message that carries the draft, byte for byte";
    let device = |device: &DeviceId| g.ledger.device(device, at(4));
    let signature =
        g.admin.authority().approval(&AwsLc, &g.agent, Scope::Day, draft).expect("sealed");
    let approval = Approval {
        of: Reference {
            author: Identity::Agent(g.agent.clone()),
            id: MessageId::try_from("0".repeat(32)).expect("an identifier"),
        },
        scope: Scope::Day,
        signature,
    };
    home.approves(&approval, draft, device(&g.admin.id), holds).expect("the owner lets it go");

    // Another draft, another scope, the key of every day: none of them holds.
    assert_eq!(
        home.approves(&approval, b"another draft", device(&g.admin.id), holds),
        Err(NotFollowed::Signature)
    );
    let once = Approval { scope: Scope::Once, ..approval.clone() };
    assert_eq!(
        home.approves(&once, draft, device(&g.admin.id), holds),
        Err(NotFollowed::Signature)
    );
    let casual =
        Authority(&g.admin.key.seed).approval(&AwsLc, &g.agent, Scope::Day, draft).expect("sealed");
    let casual = Approval { signature: casual, ..approval.clone() };
    assert_eq!(
        home.approves(&casual, draft, device(&g.admin.id), holds),
        Err(NotFollowed::Signature)
    );
    // Signed on a device of someone else.
    assert_eq!(
        home.approves(&approval, draft, device(&g.member.id), holds),
        Err(NotFollowed::Signer)
    );
}
