//! The cases of iterion-cloud/iterion#4726, one test per promise.

use openmls::prelude::*;
use openmls_rust_crypto::RustCrypto;
use proof_core::{
    awslc::AwsLc,
    client::{Backend, Change, Client, Directory, Mute, Rules, Verdict},
    evil::Evil,
    relay::{Body, MemRelay, Relay, Stale, cbor},
};
use std::collections::BTreeSet;
use tempfile::TempDir;

struct World {
    tmp: TempDir,
    dir: Directory,
}

impl World {
    fn new() -> Self {
        Self { tmp: tempfile::tempdir().unwrap(), dir: Directory::default() }
    }
    fn device<C: Backend>(&self, id: &str, crypto: C) -> Client<C> {
        Client::open(&self.tmp.path().join(id), id, crypto, self.dir.clone()).unwrap()
    }
}

fn admins(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

/// `first` creates the channel, every other device joins through the log.
fn channel<C: Backend>(relay: &mut MemRelay, who: &mut [&mut Client<C>], chiefs: &[&str]) {
    let (first, rest) = who.split_first_mut().unwrap();
    first.create(&admins(chiefs)).unwrap();
    let kps = rest.iter().map(|c| c.key_package().unwrap()).collect();
    first.change(relay, Change::Add(kps)).unwrap();
    for c in rest {
        c.sync(relay).unwrap();
    }
}

fn same<C: Backend>(who: &[&Client<C>]) {
    for w in who.windows(2) {
        assert_eq!(w[0].state(), w[1].state(), "{} and {} differ", w[0].id, w[1].id);
    }
}

#[test]
fn three_members_exchange_across_two_crypto_backends() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let mut a = w.device("a", AwsLc);
    let mut b = w.device("b", RustCrypto::default());
    let mut c = w.device("c", AwsLc);
    a.create(&admins(&["a", "b"])).unwrap();
    a.change(&mut relay, Change::Add(vec![b.key_package().unwrap(), c.key_package().unwrap()]))
        .unwrap();
    a.send(&mut relay, "from a").unwrap();
    b.send(&mut relay, "from b").unwrap();
    c.send(&mut relay, "from c").unwrap();
    b.change(&mut relay, Change::Refresh).unwrap();
    a.change(&mut relay, Change::Refresh).unwrap();
    c.send(&mut relay, "again").unwrap();
    a.sync(&relay).unwrap();
    b.sync(&relay).unwrap();
    let want = ["from a", "from b", "from c", "again"];
    assert_eq!(a.notes(), want);
    assert_eq!(b.notes(), want);
    assert_eq!(c.notes(), want);
    assert_eq!(a.state(), b.state());
    assert_eq!(a.state(), c.state());
}

#[test]
fn a_removed_member_reads_nothing_that_follows() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let (mut a, mut b, mut c) =
        (w.device("a", AwsLc), w.device("b", AwsLc), w.device("c", AwsLc));
    channel(&mut relay, &mut [&mut a, &mut b, &mut c], &["a"]);
    a.send(&mut relay, "before").unwrap();
    // `b` has read nothing since: it is late when the removal lands.
    b.note("late").unwrap();
    a.change(&mut relay, Change::Remove(vec!["c".into()])).unwrap();
    b.flush(&mut relay).unwrap();
    a.send(&mut relay, "after").unwrap();
    c.sync(&relay).unwrap();
    assert_eq!(c.notes(), ["before"]);
    assert!(matches!(c.muted().unwrap(), Some(Mute::Removed { .. })));
    b.sync(&relay).unwrap();
    assert_eq!(b.notes(), ["before", "late", "after"]);
}

/// Without the relay refusing notes written before the last commit, a member
/// who has not yet seen the removal still writes to the removed one, and the
/// others can no longer read that note.
#[test]
fn without_the_stale_rule_a_late_note_reaches_the_removed_member() {
    for (refuse, removed_reads, others_read) in [(false, true, false), (true, false, true)] {
        let (w, mut relay) = (World::new(), MemRelay::new());
        relay.refuse_stale = refuse;
        let (mut a, mut b, mut c) =
            (w.device("a", AwsLc), w.device("b", AwsLc), w.device("c", AwsLc));
        channel(&mut relay, &mut [&mut a, &mut b, &mut c], &["a"]);
        let mut old_c = c.group().unwrap().unwrap();
        b.sync(&relay).unwrap();
        let uid = b.note("late").unwrap();
        let sealed = b.seal(&uid).unwrap();
        a.change(&mut relay, Change::Remove(vec!["c".into()])).unwrap();
        let bytes = |d: &proof_core::relay::Draft| match &d.body {
            Body::App(b) => b.clone(),
            _ => unreachable!(),
        };
        let reaches_c = match relay.append(sealed.clone()) {
            Ok(_) => {
                let m = MlsMessageIn::tls_deserialize_exact_bytes(&bytes(&sealed)).unwrap();
                c.open_with(&mut old_c, m).is_ok()
            }
            Err(Stale) => {
                b.flush(&mut relay).unwrap();
                let resent = relay.log.last().unwrap().draft.clone();
                assert_ne!(bytes(&resent), bytes(&sealed), "encrypted again");
                let m = MlsMessageIn::tls_deserialize_exact_bytes(&bytes(&resent)).unwrap();
                c.open_with(&mut old_c, m).is_ok()
            }
        };
        a.sync(&relay).unwrap();
        assert_eq!(reaches_c, removed_reads, "refuse_stale={refuse}");
        assert_eq!(a.notes().contains(&"late".to_string()), others_read, "refuse_stale={refuse}");
    }
}

#[test]
fn simultaneous_changes_leave_everyone_in_the_first_one() {
    for swap in [false, true] {
        let (w, mut relay) = (World::new(), MemRelay::new());
        let (mut a, mut b, mut c, mut d) = (
            w.device("a", AwsLc),
            w.device("b", AwsLc),
            w.device("c", AwsLc),
            w.device("d", AwsLc),
        );
        channel(&mut relay, &mut [&mut a, &mut b, &mut c, &mut d], &["a", "b"]);
        // Each removes the other from the administrators, at the same time.
        let x = a.propose(Change::Admins(admins(&["a"]))).unwrap();
        let y = b.propose(Change::Admins(admins(&["b"]))).unwrap();
        let (first, second) = if swap { (y, x) } else { (x, y) };
        let winner = first.author.clone();
        relay.append(first).unwrap();
        relay.append(second).unwrap();
        for m in [&a, &b, &c, &d] {
            m.sync(&relay).unwrap();
        }
        same(&[&a, &b, &c, &d]);
        assert_eq!(c.admins(&c.group().unwrap().unwrap()), admins(&[&winner]));
        // The loser is not stuck and can still write.
        b.send(&mut relay, "b").unwrap();
        a.send(&mut relay, "a").unwrap();
        c.sync(&relay).unwrap();
        assert_eq!(c.notes(), ["b", "a"]);
    }
}

/// Every kind of refused change, before a valid one, then after it.
#[test]
fn an_invalid_change_never_blocks_the_valid_one() {
    for invalid_first in [true, false] {
        let (w, mut relay) = (World::new(), MemRelay::new());
        let (mut a, mut b, mut c) =
            (w.device("a", AwsLc), w.device("b", AwsLc), w.device("c", AwsLc));
        channel(&mut relay, &mut [&mut a, &mut b, &mut c], &["a", "b"]);
        let good = a.propose(Change::Refresh).unwrap();
        // c is not an administrator; its commit is perfectly formed.
        let not_allowed = c.propose(Change::Remove(vec!["a".into()])).unwrap();
        let mut forged = b.propose(Change::Refresh).unwrap();
        forged.author = "a".into();
        forged.uid = "a-forged".into();
        let mut torn = b.checkpoint().unwrap();
        torn.body = Body::Commit(b"garbage".to_vec());
        torn.uid = "b-torn".into();
        torn.sig = b.sign(&torn.to_sign());
        let bad = [not_allowed, forged, torn];
        if invalid_first {
            bad.iter().for_each(|d| drop(relay.append(d.clone()).unwrap()));
            relay.append(good.clone()).unwrap();
        } else {
            relay.append(good.clone()).unwrap();
            bad.iter().for_each(|d| drop(relay.append(d.clone()).unwrap()));
        }
        let seen = [a.sync(&relay).unwrap(), c.sync(&relay).unwrap()];
        for s in &seen {
            let applied: Vec<_> =
                s.iter().filter(|(_, v)| *v == Verdict::Applied).map(|(n, _)| *n).collect();
            let at = relay.log.iter().find(|e| e.draft.uid == good.uid).unwrap().seq;
            assert!(applied.contains(&at) && s.len() >= 4, "{s:?}");
            assert_eq!(s.iter().filter(|(_, v)| matches!(v, Verdict::Ignored(_))).count(), 3);
        }
        same(&[&a, &c]);
        a.send(&mut relay, "go on").unwrap();
        c.send(&mut relay, "yes").unwrap();
        a.sync(&relay).unwrap();
        assert_eq!(a.notes(), ["go on", "yes"]);
    }
}

/// An administrator signs a commit that some members cannot open. The plan as
/// written splits the group in silence; the hardened rule mutes the victim.
#[test]
fn a_commit_that_only_some_can_open_never_splits_in_silence() {
    for (rules, silent_split) in [(Rules::Naive, true), (Rules::Hardened, false)] {
        let (w, mut relay) = (World::new(), MemRelay::new());
        let mk = |id: &str| {
            let mut c = w.device(id, Evil::<AwsLc>::new());
            c.rules = rules;
            c
        };
        let (mut a, mut b, mut c, mut d) = (mk("a"), mk("b"), mk("c"), mk("d"));
        channel(&mut relay, &mut [&mut a, &mut b, &mut c, &mut d], &["a", "b"]);
        // Everyone commits once so that the tree has no blank node.
        a.crypto.spoil_nth(-1);
        let before = b.state();
        a.crypto.spoil_nth(1);
        a.change(&mut relay, Change::Refresh).unwrap();
        for m in [&b, &c, &d] {
            m.sync(&relay).unwrap();
        }
        let split: Vec<_> = [&b, &c, &d].into_iter().filter(|m| m.state() == before).collect();
        let moved = [&b, &c, &d].into_iter().filter(|m| m.state() == a.state()).count();
        assert_eq!((split.len(), moved), (1, 2), "one victim, the others follow");
        let victim = split[0];
        assert_eq!(victim.muted().unwrap().is_none(), silent_split, "{rules:?}");
        if rules == Rules::Naive {
            continue;
        }
        // The victim says so and comes back as a new leaf.
        let id = victim.id.clone();
        let mut all = [b, c, d];
        let at = all.iter().position(|m| m.id == id).unwrap();
        assert!(all[at].send(&mut relay, "no").is_err());
        let kp = Box::new(all[at].key_package().unwrap());
        a.change(&mut relay, Change::Replace(id, kp)).unwrap();
        for m in &all {
            m.sync(&relay).unwrap();
            assert_eq!(m.state(), a.state(), "{}", m.id);
        }
        // Its queued "no" goes out now that it is back.
        all[at].flush(&mut relay).unwrap();
        a.sync(&relay).unwrap();
        assert_eq!(a.notes(), ["no"]);
    }
}

/// Without an author readable before decryption, a member with no right at all
/// could cut others off with such a commit.
#[test]
fn a_member_without_rights_cannot_cut_anyone_off() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let mk = |id: &str| w.device(id, Evil::<AwsLc>::new());
    let (mut a, mut b, mut c, mut d) = (mk("a"), mk("b"), mk("c"), mk("d"));
    channel(&mut relay, &mut [&mut a, &mut b, &mut c, &mut d], &["a"]);
    d.crypto.spoil_nth(1);
    let bad = d.propose(Change::Refresh).unwrap();
    relay.append(bad).unwrap();
    for m in [&a, &b, &c, &d] {
        m.sync(&relay).unwrap();
        assert_eq!(m.muted().unwrap(), None, "{}", m.id);
    }
    same(&[&a, &b, &c, &d]);
}

#[test]
fn a_revocation_known_to_one_client_does_not_split_the_group() {
    for revoke_first in [true, false] {
        let (w, mut relay) = (World::new(), MemRelay::new());
        let (mut a, mut b, mut c) =
            (w.device("a", AwsLc), w.device("b", AwsLc), w.device("c", AwsLc));
        channel(&mut relay, &mut [&mut a, &mut b, &mut c], &["a", "b", "c"]);
        let hostile = c.propose(Change::Remove(vec!["a".into()])).unwrap();
        // Only b has learned that c is revoked. It publishes, whatever the order.
        if revoke_first {
            b.revoke(&mut relay, "c").unwrap();
            relay.append(hostile).unwrap();
        } else {
            relay.append(hostile).unwrap();
            b.revoke(&mut relay, "c").unwrap();
        }
        a.sync(&relay).unwrap();
        b.sync(&relay).unwrap();
        c.sync(&relay).unwrap();
        if revoke_first {
            same(&[&a, &b, &c]);
        } else {
            // The removal came first, so it stands for everyone, a included.
            assert!(matches!(a.muted().unwrap(), Some(Mute::Removed { .. })));
            same(&[&b, &c]);
        }
        b.change(&mut relay, Change::Remove(vec!["c".into()])).unwrap();
        c.sync(&relay).unwrap();
        assert!(matches!(c.muted().unwrap(), Some(Mute::Removed { .. })));
        // A device that joins later reads the same revocation in the log.
        let d = w.device("d", AwsLc);
        b.change(&mut relay, Change::Add(vec![d.key_package().unwrap()])).unwrap();
        d.sync(&relay).unwrap();
        assert_eq!(d.revoked().unwrap(), b.revoked().unwrap());
        same(&[&b, &d]);
    }
}

/// A device that reads an addition months later must judge it as the others
/// did, not by its own clock.
#[test]
fn a_late_reader_accepts_what_was_valid_at_the_time() {
    for (rules, agrees) in [(Rules::Naive, false), (Rules::Hardened, true)] {
        let (w, mut relay) = (World::new(), MemRelay::new());
        let (mut a, mut b) = (w.device("a", AwsLc), w.device("b", AwsLc));
        b.rules = rules;
        channel(&mut relay, &mut [&mut a, &mut b], &["a"]);
        // The key package was valid when the relay numbered the commit, and is
        // no longer by the time b reads it.
        let c = w.device("c", AwsLc);
        let past = relay.now - 90 * 86_400;
        relay.now = past;
        let life = Lifetime::init(past - 3600, past + 3600);
        a.change(&mut relay, Change::Add(vec![c.key_package_valid_for(life).unwrap()])).unwrap();
        b.sync(&relay).unwrap();
        assert_eq!(a.state() == b.state(), agrees, "{rules:?}");
    }
}

/// The relay shows two orders. Each side learns it from the first thing that
/// crosses from the other side.
#[test]
fn two_orders_are_detected_on_both_sides() {
    let (w, mut common) = (World::new(), MemRelay::new());
    let (mut a, mut b, mut c) =
        (w.device("a", AwsLc), w.device("b", AwsLc), w.device("c", AwsLc));
    channel(&mut common, &mut [&mut a, &mut b, &mut c], &["a", "b"]);
    let x = a.propose(Change::Refresh).unwrap();
    let y = b.propose(Change::Refresh).unwrap();
    let (mut to_a, mut to_b) = (common.clone(), common);
    to_a.append(x.clone()).unwrap();
    to_a.append(y.clone()).unwrap();
    to_b.append(y).unwrap();
    to_b.append(x).unwrap();
    a.sync(&to_a).unwrap();
    b.sync(&to_b).unwrap();
    assert_ne!(a.state(), b.state(), "the lie worked so far");

    // A note cannot be opened on the other side, so it proves nothing alone.
    a.send(&mut to_a, "hello").unwrap();
    let note = to_a.log.last().unwrap().draft.clone();
    to_b.append(note).unwrap();
    let seen = b.sync(&to_b).unwrap();
    assert_eq!(seen.last().unwrap().1, Verdict::Unreadable);
    assert_eq!(b.muted().unwrap(), None);

    // That is when a signed statement goes out, readable without the group key.
    let from_b = b.checkpoint().unwrap();
    to_b.append(from_b.clone()).unwrap();
    to_a.append(from_b).unwrap();
    a.sync(&to_a).unwrap();
    assert!(matches!(a.muted().unwrap(), Some(Mute::Fork { witness, .. }) if witness == "b"));
    let from_a = a.checkpoint().unwrap();
    to_b.append(from_a).unwrap();
    b.sync(&to_b).unwrap();
    assert!(matches!(b.muted().unwrap(), Some(Mute::Fork { witness, .. }) if witness == "a"));
    assert!(a.send(&mut to_a, "no").is_err());
}

/// Same commits, but one note withheld from b: no epoch differs, and the next
/// note gives the lie away.
#[test]
fn a_withheld_note_is_detected_by_the_next_one() {
    let (w, mut honest) = (World::new(), MemRelay::new());
    let (mut a, mut b, mut c) =
        (w.device("a", AwsLc), w.device("b", AwsLc), w.device("c", AwsLc));
    channel(&mut honest, &mut [&mut a, &mut b, &mut c], &["a"]);
    let mut to_b = honest.clone();
    a.send(&mut honest, "hidden from b").unwrap();
    c.send(&mut honest, "one").unwrap();
    c.send(&mut honest, "two").unwrap();
    for e in &honest.log[honest.log.len() - 2..] {
        to_b.append(e.draft.clone()).unwrap();
    }
    b.sync(&to_b).unwrap();
    assert!(matches!(b.muted().unwrap(), Some(Mute::Fork { witness, .. }) if witness == "c"));
}

#[test]
fn a_restored_state_does_not_send() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let (mut a, mut b) = (w.device("a", AwsLc), w.device("b", AwsLc));
    channel(&mut relay, &mut [&mut a, &mut b], &["a"]);
    a.send(&mut relay, "one").unwrap();
    let backup = w.tmp.path().join("backup");
    a.conn.execute("VACUUM INTO ?1", [backup.to_str().unwrap()]).unwrap();

    // Nothing sent since the backup: the restored device just catches up.
    b.send(&mut relay, "b one").unwrap();
    let twin = w.tmp.path().join("twin");
    std::fs::copy(&backup, &twin).unwrap();
    let mut idle = Client::open(&twin, "a", AwsLc, w.dir.clone()).unwrap();
    idle.sync(&relay).unwrap();
    assert_eq!(idle.muted().unwrap(), None);
    assert_eq!(idle.notes(), ["one", "b one"]);

    a.send(&mut relay, "two").unwrap();
    let mut old = Client::open(&backup, "a", AwsLc, w.dir.clone()).unwrap();
    let before = relay.log.len();
    assert!(old.send(&mut relay, "from the past").is_err());
    assert!(matches!(old.muted().unwrap(), Some(Mute::Restored { .. })));
    assert_eq!(relay.log.len(), before, "nothing left the device");

    // It comes back as a new leaf.
    let kp = Box::new(old.key_package().unwrap());
    // A stands for another administrator device here.
    a.change(&mut relay, Change::Admins(admins(&["a", "b"]))).unwrap();
    b.change(&mut relay, Change::Replace("a".into(), kp)).unwrap();
    old.flush(&mut relay).unwrap();
    b.sync(&relay).unwrap();
    assert_eq!(b.notes(), ["one", "b one", "two", "from the past"]);
}

/// Why the rule above exists: what the group sees if a restored state sends.
#[test]
fn a_restored_state_that_sends_reuses_a_key() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let (mut a, mut b) = (w.device("a", AwsLc), w.device("b", AwsLc));
    channel(&mut relay, &mut [&mut a, &mut b], &["a"]);
    let backup = w.tmp.path().join("backup");
    a.sync(&relay).unwrap();
    a.conn.execute("VACUUM INTO ?1", [backup.to_str().unwrap()]).unwrap();
    a.send(&mut relay, "two").unwrap();
    let mut old = Client::open(&backup, "a", AwsLc, w.dir.clone()).unwrap();
    let uid = old.note("from the past").unwrap();
    let blind = old.seal(&uid).unwrap();
    relay.append(blind).unwrap();
    let seen = b.sync(&relay).unwrap();
    assert_eq!(seen.last().unwrap().1, Verdict::Unreadable, "same generation, refused");
}

#[test]
fn the_relay_never_holds_the_text() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let (mut a, mut b) = (w.device("a", AwsLc), w.device("b", AwsLc));
    channel(&mut relay, &mut [&mut a, &mut b], &["a"]);
    let marker = "marker-7f3a9c51e2";
    a.send(&mut relay, marker).unwrap();
    let raw = cbor(&relay.log);
    assert!(!raw.windows(marker.len()).any(|w| w == marker.as_bytes()));
    b.sync(&relay).unwrap();
    assert_eq!(b.notes(), [marker], "the marker did travel");
}

/// A refused author must not keep its own change half applied.
#[test]
fn a_refused_author_goes_on_with_the_others() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let (mut a, mut b, mut c) =
        (w.device("a", AwsLc), w.device("b", AwsLc), w.device("c", AwsLc));
    channel(&mut relay, &mut [&mut a, &mut b, &mut c], &["a"]);
    c.change(&mut relay, Change::Remove(vec!["b".into()])).unwrap();
    assert!(c.group().unwrap().unwrap().pending_commit().is_none());
    c.send(&mut relay, "still here").unwrap();
    a.sync(&relay).unwrap();
    b.sync(&relay).unwrap();
    same(&[&a, &b, &c]);
    assert_eq!(b.notes(), ["still here"]);
    // Named administrator afterwards, it can commit.
    a.change(&mut relay, Change::Admins(admins(&["a", "c"]))).unwrap();
    c.change(&mut relay, Change::Remove(vec!["b".into()])).unwrap();
    a.sync(&relay).unwrap();
    same(&[&a, &c]);
}

/// The relay relabels a note: the signed content wins.
#[test]
fn a_relabelled_note_is_refused() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let (mut a, mut b, mut c) =
        (w.device("a", AwsLc), w.device("b", AwsLc), w.device("c", AwsLc));
    channel(&mut relay, &mut [&mut a, &mut b, &mut c], &["a"]);
    c.send(&mut relay, "I agree").unwrap();
    relay.log.last_mut().unwrap().draft.author = "a".into();
    b.sync(&relay).unwrap();
    assert!(b.notes().is_empty(), "{:?}", b.inbox());
}

/// Found by the random histories: a second change prepared while the first may
/// still reach the log leaves its author alone in another branch.
#[test]
fn a_prepared_change_cannot_be_replaced() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let (mut a, mut b) = (w.device("a", AwsLc), w.device("b", AwsLc));
    channel(&mut relay, &mut [&mut a, &mut b], &["a", "b"]);
    let first = a.propose(Change::Refresh).unwrap();
    assert!(a.propose(Change::Refresh).is_err());
    relay.append(first).unwrap();
    a.sync(&relay).unwrap();
    b.sync(&relay).unwrap();
    same(&[&a, &b]);
    a.propose(Change::Refresh).unwrap();
}

/// The net under the rule above: an author that lost its own change says so.
#[test]
fn an_author_that_forgot_its_change_goes_silent() {
    let (w, mut relay) = (World::new(), MemRelay::new());
    let (mut a, mut b) = (w.device("a", AwsLc), w.device("b", AwsLc));
    channel(&mut relay, &mut [&mut a, &mut b], &["a", "b"]);
    let first = a.propose(Change::Refresh).unwrap();
    a.forget_pending().unwrap();
    relay.append(first).unwrap();
    a.sync(&relay).unwrap();
    b.sync(&relay).unwrap();
    assert!(matches!(a.muted().unwrap(), Some(Mute::CutOff { author, .. }) if author == "a"));
    let kp = Box::new(a.key_package().unwrap());
    b.change(&mut relay, Change::Replace("a".into(), kp)).unwrap();
    a.sync(&relay).unwrap();
    same(&[&a, &b]);
}
