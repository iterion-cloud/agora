//! What the client keeps of the directory that the host gives. The relay of a lab may show
//! less of it than before, or another one: nothing may then leave for whoever it revoked.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_client::Error;
use agora_contract::{frame::Detail, policy::Writers};
use agora_core::{
    directory::Sight,
    group::{self, Error::OlderDirectory},
};
use common::Grown;
use pair::{Host, Link, Peer, another_directory, both, changed, now, only_group, revoke, turned};

/// Even when it fails, or has nothing to do. The host then starts again, and has not read
/// the directory to its end yet. What the owner lets go of in the log changes nothing here.
#[test]
fn every_call_that_takes_the_directory_keeps_how_far_it_went() {
    let calls: [fn(&mut Host, &mut Peer, &Link); 5] = [
        |alice, _, link| assert_eq!(alice.flush_one(link).unwrap(), None),
        |alice, _, _| {
            alice.announce().unwrap().unwrap();
        },
        |alice, bob, _| {
            alice.remove(bob.id.device).unwrap();
        },
        |alice, _, _| {
            let revoked = alice.queue(b"no").map_err(only_group);
            assert_eq!(revoked, Err(group::Error::Revoked));
        },
        |alice, bob, link| {
            bob.say(b"hello");
            alice.fetch(link);
            assert!(matches!(alice.queue(b"no"), Err(Error::Pending)));
        },
    ];
    for call in calls {
        let g = Grown::new();
        let (mut alice, mut bob) = turned(&g);
        let link = Link::new(&g, &g.admin.id);
        let before = alice.ledger.clone();
        revoke(&g, &mut alice.ledger, &g.member.id);
        call(&mut alice, &mut bob, &link);
        let kept = Grown::point(&std::mem::replace(&mut alice.ledger, before));
        alice.reopen();
        alice.client().forget().unwrap();
        alice.read(&link);
        assert_eq!(alice.client().directory().unwrap(), kept);
        assert_eq!(alice.queue(b"no").map_err(only_group), Err(OlderDirectory));
        assert_eq!(alice.flush_one(&link).map_err(only_group), Err(OlderDirectory));
        // The owner finds that the relay showed too much.
        alice.choose_directory().unwrap();
        assert!(!matches!(alice.queue(b"no"), Err(Error::Group(OlderDirectory))));
    }
}

/// It is shorter than the one before. That is not what the owner has to hear.
#[test]
fn the_directory_of_another_organisation_is_told_apart_from_an_older_one() {
    let (g, other) = (Grown::new(), Grown::new());
    let (mut alice, bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    revoke(&g, &mut alice.ledger, &g.member.id);
    alice.announce().unwrap().unwrap();
    let whole = std::mem::replace(&mut alice.ledger, other.ledger.clone());
    let policy = changed(&g.admin, &bob.group, |policy| policy.writers = Writers::Admins);
    let another = Sight::Another { mine: other.ledger.position().digest };
    for answer in [
        alice.flush_one(&link).map(|_| ()),
        alice.queue(b"no").map(|_| ()),
        alice.announce().map(|_| ()),
        alice.remove(&g.member.id).map(|_| ()),
        alice.change_policy(&policy).map(|_| ()),
    ] {
        assert_eq!(answer.map_err(only_group), Err(group::Error::Directory(another)));
    }
    // It took the place of nothing.
    alice.ledger = whole;
    assert_eq!(alice.queue(b"no").map_err(only_group), Err(group::Error::Revoked));
}

/// The others would stop at it. This device signed it while the relay showed it a false
/// directory, and it had not left when the owner found out.
#[test]
fn what_cites_a_directory_let_go_does_not_leave() {
    for what in ["note", "revocation", "change"] {
        let g = Grown::new();
        let (mut alice, mut bob) = turned(&g);
        let link = Link::new(&g, &g.admin.id);
        if what == "revocation" {
            bob.invite_agent();
            alice.read(&link);
        }
        let policy = changed(&g.admin, &bob.group, |policy| policy.writers = Writers::Admins);
        let write = |alice: &mut Host| match what {
            "note" => alice.queue(b"hello").unwrap(),
            "revocation" => alice.announce().unwrap().unwrap(),
            _ => alice.change_policy(&policy).unwrap(),
        };
        let is_held = |alice: &mut Host| match alice.flush_one(&link) {
            Err(Error::OtherDirectory(request)) => request,
            other => panic!("{what}: {other:?}"),
        };
        let mut tip = alice.ledger.clone();
        revoke(&g, &mut tip, &g.machine.id);
        alice.ledger = another_directory(&g, &tip);
        let request = write(&mut alice);
        alice.ledger = tip.clone();
        alice.choose_directory().unwrap();
        if what == "note" {
            // A newer text would come first.
            assert!(matches!(alice.queue(b"newer"), Err(Error::Pending)));
        }
        for _ in 0..2 {
            assert_eq!(is_held(&mut alice), request);
        }
        // It may have left before the restart.
        alice.reopen();
        alice.read(&link);
        assert!(matches!(alice.client().withdraw(&request), Err(Error::NotRefused)));
        assert_eq!(is_held(&mut alice), request);
        assert!(matches!(alice.client().withdraw(&request), Err(Error::Pending)));
        alice.read(&link);
        alice.client().withdraw(&request).unwrap();
        assert_eq!(link.posts.get(), 0);

        assert_ne!(write(&mut alice), request);
        alice.flush(&link);
        bob.ledger = tip;
        bob.catch_up();
        assert_eq!(bob.heard, if what == "note" { vec!["hello"] } else { vec![] });
        let read = if what == "note" { "sent" } else { what };
        assert_eq!(alice.read(&link).1, [read]);
    }
}

/// The directory given in place of the first one is the same, and is not read to its end.
#[test]
fn a_request_leaves_once_the_lines_that_it_cites_are_read_again() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    let before = alice.ledger.clone();
    revoke(&g, &mut alice.ledger, &g.machine.id);
    alice.queue(b"hello").unwrap();
    let whole = std::mem::replace(&mut alice.ledger, before);
    alice.choose_directory().unwrap();
    assert!(matches!(alice.queue(b"newer"), Err(Error::Pending)));
    assert!(matches!(alice.flush_one(&link), Err(Error::OtherDirectory(_))));
    bob.ledger = whole.clone();
    alice.ledger = whole;
    alice.flush_one(&link).unwrap().unwrap();
    bob.catch_up();
    assert_eq!(bob.heard, ["hello"]);
}

/// The host stops right after the owner chose. The relay then shows less, or the false one
/// again.
#[test]
fn the_directory_that_the_owner_chose_outlives_a_restart() {
    for shows_less in [true, false] {
        let g = Grown::new();
        let (mut alice, mut bob) = turned(&g);
        let link = Link::new(&g, &g.admin.id);
        let before = alice.ledger.clone();
        alice.queue(b"secret plan").unwrap();
        let mut tip = before.clone();
        // Both have the line that revokes Bob. They differ after it.
        revoke(&g, &mut tip, &g.member.id);
        revoke(&g, &mut tip, &g.machine.id);
        let wrong = another_directory(&g, &tip);
        alice.ledger = wrong.clone();
        assert_eq!(alice.flush_one(&link).map_err(only_group), Err(group::Error::Revoked));
        alice.client().change_directory(now(&tip)).unwrap();
        alice.reopen();
        alice.ledger = if shows_less { before } else { wrong };
        alice.read(&link);
        for answer in [alice.queue(b"no").map(|_| ()), alice.flush_one(&link).map(|_| ())] {
            match answer.map_err(only_group) {
                Err(OlderDirectory) if shows_less => (),
                Err(group::Error::Directory(Sight::Another { .. })) if !shows_less => (),
                other => panic!("{shows_less}: {other:?}"),
            }
        }
        bob.catch_up();
        assert_eq!(bob.heard, [""; 0]);
    }
}

/// A change can cite lines that this device never gave itself, and that the relay then hides.
#[test]
fn the_directory_goes_on_from_the_furthest_point_known() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    bob.flush_one(&link).unwrap();
    assert_eq!(bob.client().directory().unwrap(), Grown::point(&g.ledger));
    revoke(&g, &mut alice.ledger, &g.machine.id);
    alice.rename();
    let other = another_directory(&g, &alice.ledger);
    bob.read(&link);
    assert_eq!(bob.client().directory().unwrap(), Grown::point(&alice.ledger));
    revoke(&g, &mut bob.ledger, &g.admin.id);
    bob.flush_one(&link).unwrap();
    let last = Grown::point(&bob.ledger);
    assert_eq!(bob.client().directory().unwrap(), last);
    // The owner may choose another one, as long as what counted cites.
    bob.client().change_directory(now(&other)).unwrap();
    assert_eq!(bob.client().directory().unwrap(), Grown::point(&other));
}

/// Bob counted a revocation. The relay then hides the line that it cites.
#[test]
fn a_channel_waits_for_the_line_that_a_revocation_cites() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    revoke(&g, &mut alice.ledger, &g.machine.id);
    alice.announce();
    let before = std::mem::replace(&mut bob.ledger, alice.ledger.clone());
    assert_eq!(bob.read(&link).1, ["revocation"]);
    let whole = std::mem::replace(&mut alice.ledger, before.clone());
    // It cites nothing that Bob lacks.
    alice.post(Detail::Checkpoint, vec![]);
    bob.ledger = before;
    bob.reopen();
    bob.fetch(&link);
    assert_eq!(bob.queue(b"no").map_err(only_group), Err(OlderDirectory));
    let waits = bob.consume().map_err(only_group);
    assert_eq!(waits, Err(group::Error::Directory(Sight::Ahead)));
    assert_eq!(bob.client().directory().unwrap(), Grown::point(&whole));
    bob.ledger = whole;
    assert_eq!(bob.read(&link).1, ["checkpoint"]);
    bob.queue(b"goes on").unwrap();
}

/// The relay showed Bob a directory of its own when he announced the revocation. The others
/// passed it. He judges nothing by it alone: he waits for his owner, and is then like the others.
#[test]
fn the_revocations_of_the_other_directory_go_with_it() {
    for which in ["another", "longer", "never"] {
        let g = Grown::new();
        let (mut alice, mut bob) = both(&g);
        let link = Link::new(&g, &g.member.id);
        alice.invite_agent();
        bob.read(&link);
        let before = bob.ledger.clone();
        let mut tip = before.clone();
        revoke(&g, &mut tip, &g.machine.id);
        // The right one may never revoke that device.
        let right = if which == "never" { before } else { tip.clone() };
        bob.ledger = match which {
            "another" => another_directory(&g, &tip),
            "longer" => {
                let mut longer = tip.clone();
                revoke(&g, &mut longer, &g.admin.id);
                longer
            }
            _ => tip,
        };
        let cited = Grown::point(&bob.ledger);
        bob.announce().unwrap().unwrap();
        bob.flush(&link);
        assert_eq!(bob.read(&link).1, ["revocation"]);
        alice.ledger = right.clone();
        alice.catch_up();
        let then = if which == "never" {
            alice.say(b"hello");
            "hello"
        } else {
            alice.announce();
            "revocation"
        };

        bob.ledger = right;
        for _ in 0..2 {
            bob.reopen();
            bob.fetch(&link);
            let held = match bob.consume() {
                Err(Error::Stopped(group::Error::Directory(Sight::Another { .. }))) => "another",
                Err(Error::Group(group::Error::Directory(Sight::Ahead))) => "ahead",
                other => panic!("{which}: {other:?}"),
            };
            assert_eq!(held, if which == "another" { "another" } else { "ahead" });
            for call in [
                bob.queue(b"no").map(|_| ()),
                bob.announce().map(|_| ()),
                bob.remove(&g.machine.id).map(|_| ()),
                bob.flush_one(&link).map(|_| ()),
            ] {
                let why = call.map_err(only_group);
                let is_another = matches!(why, Err(group::Error::Directory(Sight::Another { .. })));
                assert!(is_another || why == Err(OlderDirectory), "{which}: {why:?}");
            }
            assert_eq!(bob.client().directory().unwrap(), cited);
        }
        bob.choose_directory().unwrap();
        assert_eq!(bob.read(&link).1, [then]);
        // What the right one has stays.
        bob.choose_directory().unwrap();
        if which != "never" {
            assert_eq!(bob.announce().unwrap(), None);
            bob.remove(&g.machine.id).unwrap();
            bob.flush(&link);
            assert_eq!(bob.read(&link).1, ["change"]);
        }
        bob.queue(b"goes on").unwrap();
        bob.flush(&link);
        alice.heard.clear();
        alice.catch_up();
        assert_eq!(alice.heard, ["goes on"]);
    }
}

/// All counted the revocation, and the agent was not in the channel yet. Otherwise nobody could
/// let it in, or a member would pass that change alone.
#[test]
fn whom_the_other_directory_revoked_can_come_in() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let before = bob.ledger.clone();
    revoke(&g, &mut bob.ledger, &g.machine.id);
    alice.ledger = bob.ledger.clone();
    alice.announce();
    assert_eq!(bob.read(&link).1, ["revocation"]);
    alice.ledger = before.clone();
    alice.group.change_directory(now(&before)).unwrap();
    alice.invite_agent();
    bob.ledger = before;
    bob.choose_directory().unwrap();
    assert_eq!(bob.read(&link).1, ["change"]);
    bob.queue(b"hello").unwrap();
    bob.flush(&link);
    alice.catch_up();
    assert_eq!(alice.heard, ["hello"]);
}

/// Bob, who cannot go on, still remembers how far he read, after a restart too.
#[test]
fn a_directory_is_remembered_when_nothing_can_be_done_with_it() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let mut tip = bob.ledger.clone();
    revoke(&g, &mut tip, &g.machine.id);
    alice.ledger = another_directory(&g, &tip);
    alice.announce();
    // He gave no directory of his own to any call.
    bob.ledger = alice.ledger.clone();
    assert_eq!(bob.read(&link).1, ["revocation"]);
    bob.ledger = tip.clone();
    revoke(&g, &mut bob.ledger, &g.admin.id);
    let refused = bob.queue(b"no").map_err(only_group);
    let is_another = matches!(refused, Err(group::Error::Directory(Sight::Another { .. })));
    assert!(is_another, "{refused:?}");
    let far = Grown::point(&bob.ledger);
    assert_eq!(bob.client().directory().unwrap(), far);
    bob.reopen();
    bob.ledger = tip;
    assert_eq!(bob.queue(b"no").map_err(only_group), Err(OlderDirectory));
}
