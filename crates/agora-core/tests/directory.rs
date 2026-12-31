//! The directory with real keys. What the core signs counts, at the relay and
//! at its own reader. What a forger sends counts for nothing, for every reason
//! of the page. Two clients that read the same log know the same people, and
//! the directory survives a restore.

mod common;

use std::fmt;

use agora_awslc::AwsLc;
use agora_contract::{
    Fields,
    directory::{self, Level, Line, Rejected, Signer, Statement, Target},
    frame::Point,
    ids::{Digest, Payload, PersonId},
    relay::{Audience, Chain, Kind},
};
use agora_core::{
    directory::{By, Error, Ledger, Sight},
    ids,
    keys::{Key, Pair, Seed},
};
use common::{Grown, at, code, forged, kept, machine, person};

fn stranger() -> PersonId {
    ids::person(&AwsLc).expect("an identifier")
}

/// A person line as a forger writes it: what it says is right, and the key
/// that signs is not the organisation's.
fn forged_person(organisation: &Digest, by: &Seed, recovery: &Key) -> Payload {
    let newcomer = person(Level::Separate);
    let line = Line {
        statement: Statement::Person {
            person: stranger(),
            own: newcomer.own(),
            recovery: recovery.fingerprint(),
        },
        by: vec![Signer::Organisation],
    };
    let bytes = line.write();
    let signed = Line::to_sign(organisation, &bytes);
    let signature = by.sign(&AwsLc, &signed).expect("a signature");
    Line::seal(
        &bytes,
        &[newcomer.key.key.as_bytes(), newcomer.authority.key.as_bytes()],
        &[&signature],
    )
}

/// One case of the page: what came back, and the reason it had to come with.
fn refuse<T: fmt::Debug>(
    met: &mut Vec<Rejected>,
    case: &str,
    read: Result<T, Error>,
    want: Rejected,
) {
    assert_eq!(read.err(), Some(Error::Line(want)), "{case}");
    assert!(!met.contains(&want), "{case}: met twice");
    met.push(want);
}

fn payload(bytes: Vec<u8>) -> Payload {
    Payload::try_from(bytes).expect("not empty")
}

#[test]
fn nothing_the_core_signs_is_refused_by_the_relay_or_by_its_reader() {
    let mut g = Grown::new();
    let second = g.member.id.clone();
    let Grown {
        world,
        organisation,
        admin,
        admin_person,
        admin_code: _,
        member,
        machine: first_machine,
        member_person,
        agent,
        ledger,
        ..
    } = &mut g;
    let of = &admin.id;
    // Two more people, each with a recovery code of their own.
    let (third, third_code, third_person) = (person(Level::Separate), code(), stranger());
    let (fourth, old, fourth_person) = (person(Level::Separate), code(), stranger());
    kept(
        ledger.enrol(&AwsLc, of, organisation, &third_person, &third, &third_code),
        world,
        ledger,
        of,
    );
    kept(ledger.enrol(&AwsLc, of, organisation, &fourth_person, &fourth, &old), world, ledger, of);
    // One more device of the second person, let in by their first one.
    let phone = person(Level::Separate);
    kept(ledger.add_device(&AwsLc, of, member, member_person, &phone, None), world, ledger, of);
    // Let in by a recovery code, which serves once and names the next one.
    let (tablet, next) = (person(Level::Separate), code());
    kept(ledger.recover(&AwsLc, of, &fourth_person, &tablet, &old, &next), world, ledger, of);
    // Let in by two other people.
    let (watch, fresh) = (person(Level::Separate), code());
    kept(
        ledger.vouch(&AwsLc, of, &fourth_person, &watch, [member, &third], &fresh),
        world,
        ledger,
        of,
    );
    // One more machine of the agent.
    kept(ledger.add_machine(&AwsLc, of, admin, admin_person, agent, &machine()), world, ledger, of);
    // A person's device takes out one of their own devices. Only the
    // organisation takes out an agent, or a person.
    kept(
        ledger.revoke(&AwsLc, of, By::Device(member), Target::Device(phone.id.clone())),
        world,
        ledger,
        of,
    );
    kept(
        ledger.revoke(&AwsLc, of, By::Organisation(organisation), Target::Agent(agent.clone())),
        world,
        ledger,
        of,
    );
    kept(
        ledger.revoke(&AwsLc, of, By::Organisation(organisation), Target::Person(third_person)),
        world,
        ledger,
        of,
    );

    // The line of the organisation is not one of the lines that are counted.
    let now = at(ledger.position().number.get());
    assert_eq!((ledger.settled(), ledger.earlier().len(), now.get()), (true, 12, 13));
    assert_eq!(ledger.key(&tablet.id, now), Some(tablet.key.key.as_bytes()));
    assert_eq!(ledger.key(&phone.id, now), None, "a revoked device has no key");
    assert_eq!(ledger.key(&first_machine.id, now), None, "the agent took its machine with it");
    let counted = ledger.checkpoint();
    // Someone else reads the same people.
    assert_eq!(g.reader(&second).checkpoint(), counted);
}

#[test]
fn two_clients_that_read_the_same_directory_know_the_same_people() {
    let mut g = Grown::new();
    let phone = person(Level::Separate);
    let line = {
        let Grown { world, member, member_person, ledger, .. } = &mut g;
        let of = &member.id;
        kept(ledger.add_device(&AwsLc, of, member, member_person, &phone, None), world, ledger, of);
        let line = at(ledger.position().number.get() + 1);
        kept(
            ledger.revoke(&AwsLc, of, By::Device(member), Target::Device(phone.id.clone())),
            world,
            ledger,
            of,
        );
        line
    };
    let ledger = &g.ledger;
    let other = g.reader(&g.member.id);
    assert_eq!(other.checkpoint(), ledger.checkpoint());
    assert_eq!(other.position(), ledger.position());
    // Who was enrolled by which entry, and who was revoked there.
    let facts = [
        (&g.admin.id, &g.admin.key.key, 2, None),
        (&g.member.id, &g.member.key.key, 3, None),
        (&g.machine.id, &g.machine.key.key, 4, None),
        (&phone.id, &phone.key.key, 5, Some(line)),
    ];

    for (id, key, enrolled, revoked) in facts {
        for number in 1..=line.get() + 1 {
            let number = at(number);
            let known = number.get() >= enrolled && revoked.is_none_or(|at| number < at);
            let want = if known { Some(key.as_bytes()) } else { None };
            assert_eq!(ledger.key(id, number), want, "the key of {id} at {}", number.get());
            assert_eq!(other.key(id, number), want, "as another client reads it");
        }
    }
    for reader in [ledger, &other] {
        assert_eq!(reader.revoked_by(line).collect::<Vec<_>>(), &[&phone.id]);
        assert_eq!(reader.revoked_by(at(line.get() - 1)).count(), 0);
    }
}

#[test]
fn a_line_that_would_count_for_nothing_is_not_signed() {
    let mut g = Grown::new();
    let Grown { world, organisation, admin, admin_person, admin_code, member, ledger, .. } = &mut g;
    let of = &admin.id;
    let (again, fresh) = (person(Level::Separate), code());
    let nobody = stranger();

    // The same person a second time, or the same key under another device.
    let twice = ledger.enrol(&AwsLc, of, organisation, admin_person, &again, &fresh);
    assert_eq!(twice, Err(Error::Line(Rejected::Taken)));
    let twin = agora_core::PersonDevice {
        id: ids::device(&AwsLc).expect("an identifier"),
        level: Level::Separate,
        key: admin.key.clone(),
        authority: Pair::generate(&AwsLc).expect("a key pair"),
    };
    assert_eq!(
        ledger.add_device(&AwsLc, of, admin, admin_person, &twin, None),
        Err(Error::Line(Rejected::Taken))
    );
    // Someone who is not in the directory.
    let mate = person(Level::Separate);
    assert_eq!(
        ledger.add_device(&AwsLc, of, admin, &nobody, &mate, None),
        Err(Error::Line(Rejected::Signer))
    );
    assert_eq!(
        ledger.revoke(&AwsLc, of, By::Organisation(organisation), Target::Person(nobody.clone())),
        Err(Error::Line(Rejected::Absent))
    );
    // A device that does not stand apart lets nobody in.
    let (shared, shared_person) = (person(Level::Shared), stranger());
    kept(
        ledger.enrol(&AwsLc, of, organisation, &shared_person, &shared, &code()),
        world,
        ledger,
        of,
    );
    let position = ledger.position();
    assert_eq!(
        ledger.add_device(&AwsLc, of, &shared, &shared_person, &mate, None),
        Err(Error::Line(Rejected::Signer))
    );
    // A device signs no person in, and takes out only what belongs to its owner.
    let by_device = Line {
        statement: Statement::Person {
            person: nobody,
            own: mate.own(),
            recovery: fresh.0.key.fingerprint(),
        },
        by: vec![Signer::Device(admin.id.clone())],
    };
    assert_eq!(
        ledger.post(
            &AwsLc,
            of,
            &by_device,
            &[&mate.key.key, &mate.authority.key],
            &[By::Device(admin)]
        ),
        Err(Error::Line(Rejected::Signer))
    );
    assert_eq!(
        ledger.revoke(&AwsLc, of, By::Device(member), Target::Person(admin_person.clone())),
        Err(Error::Line(Rejected::Signer))
    );
    // The first line of another log.
    let elsewhere = Line {
        statement: Statement::Organisation {
            key: organisation.0.key.fingerprint(),
            log: ids::log(&AwsLc).expect("an identifier"),
            restorers: vec![],
        },
        by: vec![Signer::Organisation],
    };
    assert_eq!(
        ledger.post(
            &AwsLc,
            of,
            &elsewhere,
            &[&organisation.0.key],
            &[By::Organisation(organisation)]
        ),
        Err(Error::Line(Rejected::Organisation))
    );
    // Those given do not sign as the line names.
    let by_anyone = Line {
        statement: Statement::Person {
            person: stranger(),
            own: mate.own(),
            recovery: admin_code.0.key.fingerprint(),
        },
        by: vec![Signer::Organisation],
    };
    assert_eq!(
        ledger.post(
            &AwsLc,
            of,
            &by_anyone,
            &[&mate.key.key, &mate.authority.key],
            &[By::Device(admin)]
        ),
        Err(Error::Signers)
    );
    // Preparing an entry does not advance the ledger.
    assert_eq!(ledger.position(), position);
}

#[test]
fn every_reason_to_refuse_a_line_is_met_with_real_keys() {
    let mut met = Vec::new();

    // An entry of another kind.
    let mut g = Grown::new();
    let line = payload(Fields::new(directory::FORMAT).bytes(b"{}").done());
    let read = forged(&g.world, &g.log, &mut g.ledger, &g.admin.id, Kind::Note, line);
    refuse(&mut met, "kind", read, Rejected::Kind);

    // Another version, not a list, not JSON, a kind unknown.
    let mut g = Grown::new();
    let (of, log) = (g.admin.id.clone(), g.log.clone());
    for (case, bytes, want) in [
        ("format", Fields::new("agora.directory/1").bytes(b"{}").done(), Rejected::Format),
        ("framing", b"agora.directory/0".to_vec(), Rejected::Framing),
        ("malformed", Fields::new(directory::FORMAT).bytes(b"{").done(), Rejected::Malformed),
        (
            "unknown",
            Fields::new(directory::FORMAT)
                .bytes(br#"{"kind":"other","by":["organisation"]}"#)
                .done(),
            Rejected::Unknown,
        ),
    ] {
        let read = forged(&g.world, &log, &mut g.ledger, &of, Kind::Statement, payload(bytes));
        refuse(&mut met, case, read, want);
    }

    // An attached key that is not the size of a key.
    let mut g = Grown::new();
    let newcomer = person(Level::Separate);
    let line = Line {
        statement: Statement::Person {
            person: stranger(),
            own: newcomer.own(),
            recovery: code().0.key.fingerprint(),
        },
        by: vec![Signer::Organisation],
    };
    let bytes = line.write();
    let signed = Line::to_sign(g.ledger.organisation(), &bytes);
    let signature = g.organisation.0.seed.sign(&AwsLc, &signed).expect("a signature");
    let short = Line::seal(&bytes, &[&[0u8], &[0u8]], &[&signature]);
    let read = forged(&g.world, &g.log, &mut g.ledger, &g.admin.id, Kind::Statement, short);
    refuse(&mut met, "key", read, Rejected::Key);

    // A line that says something right, signed by a key that may not.
    let mut g = Grown::new();
    let wrong = forged_person(g.ledger.organisation(), &g.admin.authority.seed, &code().0.key);
    let read = forged(&g.world, &g.log, &mut g.ledger, &g.admin.id, Kind::Statement, wrong);
    refuse(&mut met, "signature", read, Rejected::Signature);

    // A directory that starts again after a restore.
    let g = Grown::new();
    let (admin, organisation) = (g.admin.clone(), g.organisation.clone());
    let log = g
        .world
        .channel(&admin.id, Audience::Members, std::slice::from_ref(&g.member.id))
        .expect("a log");
    let mut after = Ledger::new(g.organisation.0.key.fingerprint(), log.clone());
    let (newcomer, newcomer_person) = (person(Level::Separate), stranger());
    let line = after.enrol(&AwsLc, &admin.id, &organisation, &newcomer_person, &newcomer, &code());
    refuse(&mut met, "every line before the first", line, Rejected::Signer);
    kept(
        after.start(&AwsLc, &admin.id, &organisation, vec![admin.id.clone()]),
        &g.world,
        &mut after,
        &admin.id,
    );
    assert!(!after.settled(), "nobody is let in until a checkpoint counts");
    // Nothing new is signed, even for the device in charge.
    let line = after.enrol(&AwsLc, &admin.id, &organisation, &newcomer_person, &newcomer, &code());
    assert_eq!(line.err(), Some(Error::Line(Rejected::Early)));
    let line = after.revoke(
        &AwsLc,
        &admin.id,
        By::Organisation(&organisation),
        Target::Device(g.member.id.clone()),
    );
    assert_eq!(line.err(), Some(Error::Line(Rejected::Early)));
    // A line of the earlier directory counts from the device in charge, and from no other.
    let signed = g
        .ledger
        .enrol(&AwsLc, &admin.id, &organisation, &newcomer_person, &newcomer, &code())
        .expect("it counts in the earlier directory")
        .payload;
    let again = after.again(&AwsLc, &signed).expect("an entry");
    let entry = g.world.post(&admin.id, &log, &again).expect("the relay carries it");
    assert!(after.clone().read(&entry, &AwsLc).is_ok(), "the restorer may post it");
    let other = g.world.channel(&admin.id, Audience::Members, std::slice::from_ref(&g.member.id));
    let log = other.expect("a log");
    let mut after = Ledger::new(g.organisation.0.key.fingerprint(), log.clone());
    kept(
        after.start(&AwsLc, &admin.id, &organisation, vec![admin.id.clone()]),
        &g.world,
        &mut after,
        &admin.id,
    );
    let entry = g.world.post(&g.member.id, &log, &again).expect("the relay carries it");
    refuse(&mut met, "early", after.read(&entry, &AwsLc), Rejected::Early);

    // Another log, an identifier that served, someone unknown.
    let g = Grown::new();
    let (of, organisation) = (g.admin.id.clone(), g.organisation.clone());
    let elsewhere = Line {
        statement: Statement::Organisation {
            key: organisation.0.key.fingerprint(),
            log: ids::log(&AwsLc).expect("an identifier"),
            restorers: vec![],
        },
        by: vec![Signer::Organisation],
    };
    let read = g.ledger.post(
        &AwsLc,
        &of,
        &elsewhere,
        &[&organisation.0.key],
        &[By::Organisation(&organisation)],
    );
    refuse(&mut met, "organisation", read, Rejected::Organisation);
    let read = g.ledger.enrol(
        &AwsLc,
        &of,
        &organisation,
        &g.admin_person,
        &person(Level::Separate),
        &code(),
    );
    refuse(&mut met, "taken", read, Rejected::Taken);
    let read =
        g.ledger.revoke(&AwsLc, &of, By::Organisation(&organisation), Target::Person(stranger()));
    refuse(&mut met, "absent", read, Rejected::Absent);

    // A checkpoint that was signed before one more line counted.
    let mut g = Grown::new();
    let close = g
        .ledger
        .close(&AwsLc, &g.admin.id, &g.organisation)
        .expect("it counts as the ledger stands");
    let of = g.admin.id.clone();
    let Grown { world, log: original, member, member_person, ledger, .. } = &mut g;
    kept(
        ledger.add_device(&AwsLc, &of, member, member_person, &person(Level::Separate), None),
        world,
        ledger,
        &of,
    );
    let read = forged(world, original, ledger, &of, Kind::Statement, close.payload);
    refuse(&mut met, "checkpoint", read, Rejected::Checkpoint);

    assert_eq!(met.len(), Rejected::ALL.len(), "met: {met:?}");
    for why in Rejected::ALL {
        assert!(met.contains(&why), "{} was not met with real keys", why.as_str());
    }
}

#[test]
fn the_directory_survives_a_restore() {
    let mut g = Grown::new();
    let Grown {
        world,
        log: original,
        organisation,
        admin,
        member,
        member_person,
        ledger,
        machine,
        ..
    } = &mut g;
    let of = &admin.id;
    // A line that counts for nothing is not one to post again.
    let wrong = forged_person(ledger.organisation(), &admin.authority.seed, &code().0.key);
    assert_eq!(
        forged(world, original, ledger, of, Kind::Statement, wrong),
        Err(Error::Line(Rejected::Signature))
    );
    let (third, third_code, third_person) = (person(Level::Separate), code(), stranger());
    kept(
        ledger.enrol(&AwsLc, of, organisation, &third_person, &third, &third_code),
        world,
        ledger,
        of,
    );
    let phone = person(Level::Separate);
    kept(ledger.add_device(&AwsLc, of, member, member_person, &phone, None), world, ledger, of);
    let revoked = at(ledger.position().number.get() + 1);
    kept(
        ledger.revoke(&AwsLc, of, By::Device(member), Target::Device(phone.id.clone())),
        world,
        ledger,
        of,
    );
    let (before, earlier) = (ledger.checkpoint(), ledger.earlier().to_vec());
    assert_eq!(earlier.len(), 6);

    // The relay was restored: the directory starts again in another log.
    let log = world
        .channel(&admin.id, Audience::Members, &[member.id.clone(), machine.id.clone()])
        .expect("a log");
    let mut after = Ledger::new(organisation.0.key.fingerprint(), log.clone());
    kept(
        after.start(&AwsLc, &admin.id, organisation, vec![admin.id.clone()]),
        world,
        &mut after,
        &admin.id,
    );
    assert!(!after.settled());
    // The lines that counted, byte for byte, posted by the device in charge.
    for line in &earlier {
        let again = after.again(&AwsLc, line).expect("an entry");
        let entry = world.post(&admin.id, &log, &again).expect("the relay takes it");
        assert_eq!(entry.payload, *line);
        after.read(&entry, &AwsLc).expect("it counts again");
    }
    assert_eq!(after.checkpoint(), before);
    assert_eq!(after.earlier(), earlier);
    for device in [&admin.id, &member.id, &machine.id, &third.id, &phone.id] {
        for (old, new) in [(2, 2), (5, 4), (6, 5), (7, 6), (8, 7)] {
            assert_eq!(
                after.key(device, at(new)),
                ledger.key(device, at(old)),
                "the key of {device} at {old} before and {new} after restore"
            );
        }
    }
    assert!(
        after.key(&phone.id, at(revoked.get() - 2)).is_some(),
        "what the device signed before stays valid"
    );
    assert_eq!(after.key(&phone.id, at(revoked.get() - 1)), None, "what was revoked is not back");
    // The checkpoint closes it.
    kept(after.close(&AwsLc, &admin.id, organisation), world, &mut after, &admin.id);
    assert!(after.settled());
    // Someone who reads the new log from the start knows the same people.
    let mut other = Ledger::new(organisation.0.key.fingerprint(), log.clone());
    let mut chain = Chain::start(&log);
    for entry in world.page(&admin.id, &log, 0).expect("the log is read") {
        chain.read(&entry).expect("in a row");
        other.read(&entry, &AwsLc).expect("it counts");
    }
    assert_eq!((other.checkpoint(), other.settled()), (before, true));
    assert_eq!(other.position(), chain.position());
}

#[test]
fn a_revoked_device_has_no_key_from_its_line_on() {
    let mut g = Grown::new();
    let Grown { world, admin, machine, ledger, .. } = &mut g;
    let of = &admin.id;
    let line = at(ledger.position().number.get() + 1);
    kept(
        ledger.revoke(&AwsLc, of, By::Device(admin), Target::Device(machine.id.clone())),
        world,
        ledger,
        of,
    );
    assert!(ledger.key(&machine.id, at(line.get() - 1)).is_some(), "before the line");
    assert_eq!(ledger.key(&machine.id, line), None, "from the line on");
    assert_eq!(ledger.key(&machine.id, at(line.get() + 10)), None);
    assert_eq!(ledger.revoked_by(line).collect::<Vec<_>>(), &[&machine.id]);
    assert_eq!(ledger.revoked_by(at(line.get() - 1)).count(), 0);
    // What the others signed stays.
    assert!(ledger.key(&admin.id, line).is_some());
}

#[test]
fn a_point_of_the_directory_is_there_ahead_or_another() {
    let g = Grown::new();
    let first = g.world.page(&g.admin.id, &g.log, 0).expect("the log is read").remove(0);
    let start = Chain::start(&g.log).read(&first).expect("the first entry").digest;
    assert_eq!(g.ledger.sight(Point { number: at(1), digest: start }), Sight::There);
    assert_eq!(g.ledger.sight(Grown::point(&g.ledger)), Sight::There);
    assert_eq!(g.ledger.sight(Point { number: at(5), digest: start }), Sight::Ahead);
    assert_eq!(
        g.ledger.sight(Point { number: at(1), digest: g.ledger.position().digest }),
        Sight::Another { mine: start }
    );
}

/// The one that a device posts to know where the directory goes: see `docs/client.md`.
#[test]
fn a_blank_line_counts_for_nothing_and_nobody_foretells_it() {
    let mut g = Grown::new();
    let (lines, end) = (g.ledger.checkpoint(), g.ledger.position().number.get());
    let [one, other] = [(); 2].map(|()| g.ledger.blank(&AwsLc).expect("an entry"));
    assert_ne!(one.request, other.request);
    // Any device may post it, a machine too.
    let entry = g.world.post(&g.machine.id, &g.log, &one).expect("the relay takes it");
    assert_eq!(g.ledger.read(&entry, &AwsLc), Err(Error::Line(Rejected::Framing)));
    assert_eq!((g.ledger.checkpoint(), g.ledger.position().number.get()), (lines, end + 1));
}

#[test]
fn an_entry_out_of_order_moves_nothing() {
    let mut g = Grown::new();
    let second = g.world.page(&g.admin.id, &g.log, 0).expect("the log is read").remove(1);
    let before = g.ledger.position();
    assert_eq!(g.ledger.read(&second, &AwsLc), Err(Error::Hole));
    assert_eq!(g.ledger.position(), before);
    assert_eq!(g.ledger.earlier().len(), 3);
}

#[test]
fn a_directory_entry_must_cite_the_past() {
    let mut g = Grown::new();
    let newcomer = person(Level::Separate);
    let id = stranger();
    let recovery = code();
    let before = g.ledger.checkpoint();
    for offset in [0, 1] {
        let mut line = g
            .ledger
            .enrol(&AwsLc, &g.admin.id, &g.organisation, &id, &newcomer, &recovery)
            .expect("valid enrolment");
        let next = g.ledger.position().number.get() + 1;
        line.cites.number = at(next + offset).into();
        let entry = g.world.post(&g.admin.id, &g.log, &line).expect("the relay accepts it");
        let result = g.ledger.read(&entry, &AwsLc);
        assert_eq!(g.ledger.position().number.get(), next);
        assert!(
            g.ledger.key(&newcomer.id, entry.number).is_none(),
            "a non-past citation must not enrol a device"
        );
        assert_eq!(result, Err(Error::Position));
        assert_eq!(g.ledger.checkpoint(), before);
        assert_eq!(g.ledger.sight(Grown::point(&g.ledger)), Sight::There);
    }
    kept(
        g.ledger.enrol(&AwsLc, &g.admin.id, &g.organisation, &id, &newcomer, &recovery),
        &g.world,
        &mut g.ledger,
        &g.admin.id,
    );
}
