//! What the client keeps of the directory that the host gives. The relay of a lab may show
//! less of it than before, or another one: nothing may then leave for whoever it revoked.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_client::Error;
use agora_contract::policy::Writers;
use agora_core::{
    directory::Sight,
    group::{self, Error::OlderDirectory},
};
use common::Grown;
use pair::{Host, Link, Peer, another_directory, changed, only_group, revoke, turned};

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
        let kept = Some(Grown::point(&std::mem::replace(&mut alice.ledger, before)));
        alice.reopen();
        alice.client().forget().unwrap();
        alice.read(&link);
        assert_eq!(alice.client().directory().unwrap(), kept);
        assert_eq!(alice.queue(b"no").map_err(only_group), Err(OlderDirectory));
        assert_eq!(alice.flush_one(&link).map_err(only_group), Err(OlderDirectory));
        // The owner finds that the relay showed too much.
        alice.client().forget_directory().unwrap();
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
        alice.client().forget_directory().unwrap();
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
    alice.client().forget_directory().unwrap();
    assert!(matches!(alice.flush_one(&link), Err(Error::OtherDirectory(_))));
    bob.ledger = whole.clone();
    alice.ledger = whole;
    alice.flush_one(&link).unwrap().unwrap();
    bob.catch_up();
    assert_eq!(bob.heard, ["hello"]);
}
