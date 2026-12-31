//! The directory that a channel goes by. The relay of a lab may show less of it than before, or
//! another one, to one member or to all of them. Nothing may then leave for whoever it revoked,
//! and nobody may stay alone in the channel without knowing it.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_client::Error;
use agora_contract::{
    frame::{Detail, Envelope},
    ids::DeviceId,
    policy::Writers,
    relay::Chain,
};
use agora_core::{
    directory::Sight,
    group::{self, Error::OlderDirectory},
};
use common::{Grown, request};
use pair::{Host, Link, another_directory, both, changed, longer, now, only_group, revoke, turned};

/// What the calls that write, send or read say of the directory given. An entry waits, so that
/// there is something to read.
fn refused(host: &mut Host, link: &Link, who: &DeviceId) -> &'static str {
    let calls = [
        host.queue(b"no").map(|_| ()),
        host.announce().map(|_| ()),
        host.remove(who).map(|_| ()),
        host.change_policy(b"no").map(|_| ()),
        host.take(link, who),
        host.invite(std::slice::from_ref(who)).map(|_| ()),
        host.welcome().map(|_| ()),
        host.flush_one(link).map(|_| ()),
        host.consume().map(|_| ()),
    ];
    let said = calls.map(|call| match call.map_err(only_group) {
        Err(OlderDirectory) => "older",
        Err(group::Error::Directory(Sight::Another { .. })) => "another",
        other => panic!("{other:?}"),
    });
    assert!(said.iter().all(|one| *one == said[0]), "{said:?}");
    said[0]
}

/// The relay showed it to this device alone, and nothing here went by it: the others are still
/// with this device.
#[test]
fn a_directory_that_was_only_given_is_let_go() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    let right = alice.ledger.clone();
    revoke(&g, &mut alice.ledger, &g.member.id);
    assert_eq!(alice.flush_one(&link).unwrap(), None);
    bob.say(b"hello");
    alice.fetch(&link);
    assert!(matches!(alice.announce(), Err(Error::Pending)));
    assert_eq!(alice.read(&link).1, ["hello"]);
    assert_eq!(alice.queue(b"no").map_err(only_group), Err(group::Error::Revoked));
    assert_eq!(alice.client().directory().unwrap(), Grown::point(&right));
    alice.ledger = right;
    alice.queue(b"goes on").unwrap();
    alice.flush(&link);
    bob.catch_up();
    assert_eq!(bob.heard, ["goes on"]);
}

/// This device signed it while the relay showed it a false directory. The others would stop at
/// it, or wait for its lines.
#[test]
fn what_was_written_by_another_directory_never_leaves() {
    for what in ["note", "revocation", "change"] {
        let g = Grown::new();
        let (mut alice, mut bob) = turned(&g);
        let link = Link::new(&g, &g.admin.id);
        if what == "revocation" {
            bob.invite_agent();
            alice.read(&link);
        }
        let policy = changed(&g.admin, &bob.group, |policy| policy.writers = Writers::Admins);
        let mut right = alice.ledger.clone();
        revoke(&g, &mut right, &g.machine.id);
        alice.ledger = another_directory(&g, &right);
        let cited = Grown::point(&alice.ledger);
        match what {
            "note" => _ = alice.queue(b"hello").unwrap(),
            "revocation" => _ = alice.announce().unwrap().unwrap(),
            _ => _ = alice.change_policy(&policy).unwrap(),
        }
        bob.post(Detail::Checkpoint, vec![]);
        alice.ledger = right;
        for _ in 0..2 {
            alice.fetch(&link);
            assert_eq!(refused(&mut alice, &link, &g.member.id), "another", "{what}");
            assert_eq!(alice.client().directory().unwrap(), cited);
            alice.reopen();
        }
        assert_eq!(link.posts.get(), 0);
    }
}

/// It left before the owner found out. The others stop at it, and nobody reads it.
#[test]
fn a_note_that_cites_another_directory_is_not_told_as_sent() {
    let g = Grown::new();
    let (mut alice, _bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    let mut right = alice.ledger.clone();
    revoke(&g, &mut right, &g.machine.id);
    alice.ledger = another_directory(&g, &right);
    alice.queue(b"hello").unwrap();
    alice.flush(&link);
    alice.ledger = right;
    alice.fetch(&link);
    assert_eq!(refused(&mut alice, &link, &g.member.id), "another");
}

/// The relay fooled Bob, and the one who wrote it. From there on, he would judge otherwise than
/// the others: whatever he is given later, he has to come back.
#[test]
fn what_counted_by_another_directory_is_never_let_go() {
    for what in ["revocation", "change"] {
        for which in ["another", "longer", "longest", "never"] {
            let g = Grown::new();
            let (mut alice, mut bob) = both(&g);
            let link = Link::new(&g, &g.member.id);
            let before = bob.ledger.clone();
            let mut tip = before.clone();
            revoke(&g, &mut tip, &g.machine.id);
            let statement = Grown::point(&tip).number;
            let (right, wrong) = match which {
                "another" => (tip.clone(), another_directory(&g, &tip)),
                "longer" => (tip.clone(), longer(&g, &tip)),
                "longest" => (tip.clone(), longer(&g, &longer(&g, &tip))),
                // The right one has nothing of it.
                _ => (before, tip),
            };
            let cited = Grown::point(&wrong);
            alice.ledger = wrong.clone();
            match what {
                "change" => _ = alice.rename(),
                _ => _ = alice.post(Detail::Revocation { statement }, vec![]),
            }
            bob.ledger = wrong;
            assert_eq!(bob.read(&link).1, [what]);
            // This one cites nothing that he lacks: no entry is to blame.
            alice.ledger = right.clone();
            alice.post(Detail::Checkpoint, vec![]);
            bob.ledger = right;
            let said = match which {
                "another" => ["another"; 3],
                "longest" => ["older", "older", "another"],
                _ => ["older", "another", "another"],
            };
            for said in said {
                bob.reopen();
                bob.fetch(&link);
                assert_eq!(refused(&mut bob, &link, &g.machine.id), said, "{what}, {which}");
                assert_eq!(bob.client().directory().unwrap(), cited);
                // A line of his own in the right one: what he went by never comes after it.
                bob.ledger = longer(&g, &bob.ledger);
            }
        }
    }
}

/// The relay hides the end of the right one, as when a server lags. Nothing is lost.
#[test]
fn a_channel_waits_for_the_line_that_it_goes_by() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let before = bob.ledger.clone();
    revoke(&g, &mut alice.ledger, &g.machine.id);
    alice.announce();
    let whole = alice.ledger.clone();
    bob.ledger = whole.clone();
    assert_eq!(bob.read(&link).1, ["revocation"]);
    bob.queue(b"hello").unwrap();
    alice.ledger = before.clone();
    alice.post(Detail::Checkpoint, vec![]);
    bob.ledger = before;
    bob.reopen();
    bob.fetch(&link);
    assert_eq!(refused(&mut bob, &link, &g.machine.id), "older");
    assert_eq!(bob.client().directory().unwrap(), Grown::point(&whole));
    bob.ledger = whole.clone();
    assert_eq!(bob.read(&link).1, ["checkpoint"]);
    bob.flush(&link);
    alice.ledger = whole;
    alice.catch_up();
    assert_eq!(alice.heard, ["hello"]);
}

/// Its author had not read that line, and nobody owes the others what they cannot know: a
/// newcomer never sees the revocation. The change counts, and the channel still goes by the
/// line of the revocation.
#[test]
fn a_change_may_cite_less_than_a_revocation_before_it() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let before = alice.ledger.clone();
    let change = alice.prepare(|policy| policy.name = "late".to_owned().try_into().unwrap());
    revoke(&g, &mut alice.ledger, &g.machine.id);
    alice.announce();
    let whole = std::mem::replace(&mut alice.ledger, before);
    let change = alice.post(Detail::Change, change);
    alice.ledger = whole.clone();
    alice.group.settle(&alice.p, &alice.ledger, &change).unwrap();
    bob.ledger = whole.clone();
    assert_eq!(bob.read(&link).1, ["revocation", "change"]);
    assert_eq!(bob.client().directory().unwrap(), Grown::point(&whole));
    bob.queue(b"goes on").unwrap();
    bob.flush(&link);
    alice.catch_up();
    assert_eq!(alice.heard, ["goes on"]);
}

/// What `docs/core.md` promises to a caller that is not this client.
#[test]
fn a_group_judges_nothing_by_another_directory() {
    let g = Grown::new();
    let (mut alice, _bob) = both(&g);
    let before = alice.ledger.clone();
    revoke(&g, &mut alice.ledger, &g.machine.id);
    alice.announce();
    let whole = std::mem::replace(&mut alice.ledger, before.clone());
    let entry = alice.post(Detail::Checkpoint, vec![]);
    let another = another_directory(&g, &whole);
    let mine = another.position().digest;
    let another = longer(&g, &another);
    let is_another = || group::Error::Directory(Sight::Another { mine });
    let ahead = group::Error::Directory(Sight::Ahead);
    for (ledger, of_entry, of_group) in
        [(&before, ahead, OlderDirectory), (&another, is_another(), is_another())]
    {
        // It does not make the entry worthless.
        let judged = alice.group.settle(&alice.p, ledger, &entry);
        assert_eq!(judged, Err(of_entry));
        let (log, cites, request) = (&alice.log, Chain::start(&alice.log).position(), request());
        let env = Envelope { log, device: alice.id.device, request: &request, cites };
        let written = alice.group.write(&alice.p, &alice.id, now(ledger), env, b"no");
        let removed = alice.group.remove(&alice.p, &alice.id, now(ledger), &g.member.id);
        let went = alice.group.go_by(now(ledger));
        assert_eq!(written.err().as_ref(), Some(&of_group));
        assert_eq!(removed.err().as_ref(), Some(&of_group));
        assert_eq!(went, Err(of_group));
    }
    assert_eq!(alice.group.directory(), Grown::point(&whole));
    alice.group.settle(&alice.p, &whole, &entry).unwrap();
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
