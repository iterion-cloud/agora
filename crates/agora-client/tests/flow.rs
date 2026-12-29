//! What leaves, what comes back, and what a false answer leaves behind.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Client, Error, Transport};
use agora_contract::{
    directory::Target,
    frame::Detail,
    ids::Number,
    policy::Writers,
    relay::{Code, Kind, Progress, Slot},
};
use agora_core::{
    directory::By,
    group::{self, Snapshot},
};
use common::{Grown, kept};
use openmls_traits::random::OpenMlsRand;
use pair::{Link, Pair, both, now, pair, people, post, refused, root};

fn number(n: u64) -> Number {
    n.try_into().unwrap()
}

#[test]
fn stale_notes_are_withdrawn_and_written_again_in_order() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let one = bob.queue(b"one").unwrap();
    let two = bob.queue(b"two").unwrap();
    assert!(matches!(bob.client().withdraw(&one), Err(Error::NotRefused)));
    alice.rename();
    assert_eq!(refused(bob.client(), &link), Code::StaleNote);
    assert!(matches!(bob.client().withdraw(&two), Err(Error::NotRefused)));
    // The refusal alone tells that there is a change to read first.
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    // A refusal does not outlive the store: the relay is asked again.
    bob.reopen();
    assert!(matches!(bob.client().withdraw(&one), Err(Error::NotRefused)));
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["change".to_owned()]));
    // Nothing newer goes ahead of the notes that the change left behind.
    assert!(matches!(bob.queue(b"three"), Err(Error::Pending)));
    for old in [&one, &two] {
        assert_eq!(refused(bob.client(), &link), Code::StaleNote);
        bob.client().withdraw(old).unwrap();
        assert!(matches!(bob.client().withdraw(old), Err(Error::NotRefused)));
    }
    for text in [&b"one"[..], b"two", b"three"] {
        bob.queue(text).unwrap();
    }
    while bob.client().flush_one(&link).unwrap().is_some() {}
    alice.catch_up();
    assert_eq!(alice.heard, ["one", "two", "three"]);
}

#[test]
fn only_a_final_refusal_lets_go_of_a_note() {
    let g = Grown::new();
    let (alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let cited = bob.client().position().unwrap().number.get();
    let note = bob.queue(b"kept").unwrap();
    let too_large = r#"{"error_code":"entry_too_large","error":"","setting":"entry"}"#;

    link.answer(429, r#"{"error_code":"rate_exceeded","error":"","setting":"rate"}"#);
    assert_eq!(refused(bob.client(), &link), Code::RateExceeded);
    assert!(matches!(bob.client().withdraw(&note), Err(Error::NotRefused)));
    // A code comes with its own status.
    link.answer(502, too_large);
    assert!(matches!(bob.client().flush_one(&link), Err(Error::Protocol)));
    // A note is not behind a change that it cites.
    link.answer(409, &format!(r#"{{"error_code":"stale_note","error":"","last_change":{cited}}}"#));
    let same = bob.client().flush_one(&link);
    assert!(matches!(same, Err(Error::Protocol)));
    assert!(matches!(bob.client().withdraw(&note), Err(Error::NotRefused)));
    // A ceiling was raised since the refusal: the note leaves, the next one stays.
    link.answer(413, too_large);
    assert_eq!(refused(bob.client(), &link), Code::EntryTooLarge);
    assert_eq!(bob.client().flush_one(&link).unwrap().unwrap().number.get(), cited + 1);
    assert!(matches!(bob.queue(b"before the echo"), Err(Error::Pending)));
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["echo".to_owned()]));
    let large = bob.queue(&vec![7; 1 << 20]).unwrap();
    let small = bob.queue(b"small").unwrap();
    assert!(matches!(bob.client().withdraw(&note), Err(Error::NotRefused)));

    assert_eq!(refused(bob.client(), &link), Code::EntryTooLarge);
    bob.client().withdraw(&large).unwrap();
    let path = format!("/v0/logs/{}", alice.log);
    assert_eq!(g.world.send(&g.admin.id, "DELETE", &path, None).unwrap().status, 204);
    assert_eq!(refused(bob.client(), &link), Code::LogClosed);
    bob.client().withdraw(&small).unwrap();
    assert!(bob.client().flush_one(&link).unwrap().is_none());
}

#[test]
fn the_host_may_give_up_a_note_that_never_gets_through() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let stuck = bob.queue(b"stuck").unwrap();
    let next = bob.queue(b"next").unwrap();
    link.answer(403, "<html>blocked on the way</html>");
    assert!(matches!(bob.client().flush_one(&link), Err(Error::Protocol)));
    assert!(matches!(bob.client().withdraw(&stuck), Err(Error::NotRefused)));
    assert!(matches!(bob.client().abandon(&next), Err(Error::NotOldest)));
    bob.client().abandon(&stuck).unwrap();
    assert_eq!(bob.client().waiting().unwrap(), [next]);
    bob.client().flush_one(&link).unwrap().unwrap();
    alice.catch_up();
    assert_eq!(alice.heard, ["next"]);
}

/// The host died before it kept what `queue` answered.
#[test]
fn a_request_that_the_host_lost_is_found_again() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    bob.queue(b"one").unwrap();
    bob.queue(b"two").unwrap();
    alice.rename();
    bob.reopen();
    bob.read(&link);
    for left in [2, 1] {
        assert_eq!(refused(bob.client(), &link), Code::StaleNote);
        let waiting = bob.client().waiting().unwrap();
        assert_eq!(waiting.len(), left);
        bob.client().withdraw(&waiting[0]).unwrap();
    }
    bob.queue(b"again").unwrap();
    bob.client().flush_one(&link).unwrap().unwrap();
    alice.catch_up();
    assert_eq!(alice.heard, ["again"]);
}

#[test]
fn an_acknowledgement_that_cannot_be_keeps_the_note() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let cited = bob.client().position().unwrap().number.get();
    bob.queue(b"one").unwrap();
    link.answer(200, &format!(r#"{{"number":{cited},"time":1}}"#));
    let impossible = bob.client().flush_one(&link);
    assert!(matches!(impossible, Err(Error::Protocol)));
    bob.client().flush_one(&link).unwrap().unwrap();
    alice.catch_up();
    assert_eq!(alice.heard, ["one"]);
}

/// One false number, then an honest relay. The host decides to believe it again.
#[test]
fn a_false_number_does_not_close_the_channel_for_good() {
    const FAR: u64 = (1 << 53) - 1;
    let g = Grown::new();
    let link = Link::new(&g, &g.member.id);
    for lie in ["change", "acknowledgement", "page"] {
        let (mut alice, mut bob) = both(&g);
        match lie {
            "change" => {
                let lost = bob.queue(b"lost").unwrap();
                let body =
                    format!(r#"{{"error_code":"stale_note","error":"","last_change":{FAR}}}"#);
                link.answer(409, &body);
                assert_eq!(refused(bob.client(), &link), Code::StaleNote);
                bob.client().withdraw(&lost).unwrap();
            }
            "acknowledgement" => {
                bob.queue(b"lost").unwrap();
                link.answer(200, &format!(r#"{{"number":{FAR},"time":1}}"#));
                bob.client().flush_one(&link).unwrap().unwrap();
            }
            _ => {
                alice.say(b"hello");
                link.twist(|page| page.last = number(FAR));
            }
        }
        assert_eq!(bob.read(&link).0, Progress::Behind, "{lie}");
        bob.reopen();
        assert_eq!(bob.read(&link).0, Progress::Behind, "{lie}");
        assert!(matches!(bob.queue(b"heard"), Err(Error::Pending)));
        bob.client().refetch().unwrap();
        assert_eq!(bob.read(&link).0, Progress::CaughtUp, "{lie}");
        bob.queue(b"heard").unwrap();
        bob.client().flush_one(&link).unwrap().unwrap();
        alice.catch_up();
        assert_eq!(alice.heard, ["heard"], "{lie}");
    }
}

/// An entry that was changed on the way is read again, not skipped.
#[test]
fn a_false_page_heals_before_it_is_settled() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.say(b"before");
    assert_eq!(bob.read(&link).1, ["before"]);
    let settled = bob.client().position().unwrap();
    alice.rename();
    link.twist(|page| {
        let Slot::Entry(entry) = &mut page.entries[0] else { unreachable!() };
        entry.payload = vec![1].try_into().unwrap();
    });
    bob.client().pull(&link).unwrap();
    assert!(matches!(bob.consume(), Err(Error::Group(_))));
    bob.client().refetch().unwrap();
    assert_eq!(bob.consume().unwrap(), None);
    assert_eq!(bob.client().position().unwrap(), settled);
    assert_eq!(bob.read(&link).1, ["change"]);

    // A change that never was does not keep the outbox shut either.
    bob.queue(b"one").unwrap();
    alice.say(b"hello");
    link.twist(|page| {
        let Slot::Entry(entry) = &mut page.entries[0] else { unreachable!() };
        entry.kind = Kind::Change;
    });
    bob.client().pull(&link).unwrap();
    bob.client().refetch().unwrap();
    assert_eq!(bob.read(&link).1, ["hello"]);
    let after = bob.queue(b"two");
    assert!(after.is_ok());
    while bob.client().flush_one(&link).unwrap().is_some() {}
    alice.catch_up();
    assert_eq!(alice.heard, ["one", "two"]);
}

/// `docs/core.md`: while a revoked device remains in the group, nothing leaves.
/// A note encrypted before the revocation is still open to that device.
#[test]
fn a_queued_note_waits_until_the_revoked_device_is_out() {
    let mut g = Grown::new();
    let Pair { log, mut chain, a, first, b, mut second } = pair(&g);
    let (dir, key, at) = (root(), AwsLc.random_array().unwrap(), chain.position());
    let mut client = Client::create(&dir, key, g.admin.id.clone(), at, a, first).unwrap();
    let note = client.queue(&people(&g).0, now(&g), b"secret plan").unwrap();
    let before = Grown::point(&g.ledger);
    let (by, target) = (By::Organisation(&g.organisation), Target::Device(g.member.id.clone()));
    let line = g.ledger.revoke(&AwsLc, &g.admin.id, by, target);
    kept(line, &g.world, &mut g.ledger, &g.admin.id);
    let detail = Detail::Revocation { statement: Grown::point(&g.ledger).number };
    post(&g, &log, &mut chain, detail, vec![]);

    let link = Link::new(&g, &g.admin.id);
    let (alice, _) = people(&g);
    client.pull(&link).unwrap();
    let removal = client.consume(|p, group, e| {
        group.revoke(p, &g.ledger, e)?;
        Ok(group.remove(p, &alice, now(&g), &g.member.id)?)
    });
    let held = client.flush_one(&link);
    assert!(matches!(held, Err(Error::Group(group::Error::Revoked))));
    let removal = removal.unwrap().unwrap();
    let (removal, _) = post(&g, &log, &mut chain, Detail::Change, removal);
    client.pull(&link).unwrap();
    client.consume(|p, group, e| Ok(group.apply_change(p, &g.ledger, e)?)).unwrap().unwrap();
    assert_eq!(refused(&mut client, &link), Code::StaleNote);
    client.withdraw(&note).unwrap();
    client.queue(&alice, now(&g), b"secret plan").unwrap();
    client.flush_one(&link).unwrap().unwrap();
    second.apply_change(&b, &g.ledger, &removal).unwrap();
    let entry = g.world.page(&g.admin.id, &log, removal.number.get()).unwrap().remove(0);
    assert!(matches!(second.read(&b, &g.ledger, &entry), Err(group::Error::Removed)));

    // The removal cites a later directory. No change may cite an older one now.
    let old = Snapshot::new(&g.ledger, before).unwrap();
    client.pull(&link).unwrap();
    let older = client.consume(|p, group, _| Ok(group.remove(p, &alice, old, &g.member.id)?));
    assert!(matches!(older, Err(Error::Group(group::Error::OlderDirectory))));
}

/// The policy in force is kept beside the group, from one operation to the next.
#[test]
fn a_new_policy_holds_after_a_restart() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.change(|policy| policy.writers = Writers::Admins);
    assert_eq!(bob.read(&link).1, ["change"]);
    bob.reopen();
    let written = bob.queue(b"no longer allowed");
    assert!(matches!(written, Err(Error::Group(group::Error::Policy))));
}

/// The group is behind the position to cite until the fetched entries are settled.
/// A note written there would cite the change and be encrypted before it.
#[test]
fn nothing_is_written_over_a_fetched_entry() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.rename();
    bob.client().pull(&link).unwrap();
    assert!(matches!(bob.queue(b"unreadable"), Err(Error::Pending)));
    assert_eq!(bob.consume().unwrap().unwrap(), "change");
    // A note that waits holds nothing back while no change came after it.
    bob.queue(b"one").unwrap();
    alice.say(b"hello");
    assert_eq!(bob.read(&link).1, ["hello"]);
    let two = bob.queue(b"two");
    assert!(two.is_ok());
    while bob.client().flush_one(&link).unwrap().is_some() {}
    alice.catch_up();
    assert_eq!(alice.heard, ["one", "two"]);
}

#[test]
fn a_relay_that_lags_or_emptied_an_entry_is_noticed() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let one = alice.say(b"one").number;
    let two = alice.say(b"two").number;
    let at = bob.client().position().unwrap();
    link.twist(move |page| page.entries[1] = Slot::Emptied(two));
    assert!(matches!(bob.client().pull(&link), Err(Error::Emptied(n)) if n == two));
    assert_eq!(bob.client().position().unwrap(), at);

    // A page tells how long the log is.
    link.twist(|page| page.entries.truncate(1));
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    assert_eq!(bob.consume().unwrap().unwrap(), "one");
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    link.twist(move |page| {
        page.entries.clear();
        page.last = one.into();
    });
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["two".to_owned()]));

    // So does an acknowledgement, after a restart too.
    bob.queue(b"three").unwrap();
    let ack = bob.client().flush_one(&link).unwrap().unwrap();
    bob.reopen();
    link.twist(move |page| {
        page.entries.clear();
        page.last = number(ack.number.get() - 1);
    });
    let lagging = bob.client().pull(&link).unwrap();
    assert_eq!(lagging, Progress::Behind);
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["echo".to_owned()]));
}

#[test]
fn a_delivered_note_cannot_be_opened_again() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let entry = alice.say(b"once");
    assert_eq!(bob.read(&link).1, ["once"]);
    bob.reopen();
    alice.say(b"next");
    bob.client().pull(&link).unwrap();
    let again = bob.client().consume(|p, group, _| Ok(group.read(p, &g.ledger, &entry)?));
    assert!(matches!(again, Err(Error::Group(group::Error::Mls(_)))));
}

#[test]
fn the_relay_version_and_the_device_are_checked() {
    struct Later;
    impl Transport for Later {
        fn request(&self, _: &str, _: &str, _: Option<&[u8]>) -> Result<(u16, Vec<u8>), Error> {
            Ok((200, br#"{"relay":["agora.relay/9"]}"#.to_vec()))
        }
    }
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let Err(Error::Version(spoken)) = bob.client().pull(&Later) else { panic!("found one") };
    assert_eq!(spoken, ["agora.relay/9"]);

    // Nothing is written as someone else, nor sent over the connection of someone else.
    let written = bob.client().queue(&people(&g).0, now(&g), b"no");
    assert!(matches!(written, Err(Error::WrongDevice)));
    bob.queue(b"mine").unwrap();
    let sent = bob.client().flush_one(&Link::new(&g, &g.admin.id));
    assert!(matches!(sent, Err(Error::WrongDevice)));
    bob.client().flush_one(&Link::new(&g, &g.member.id)).unwrap().unwrap();
    alice.catch_up();
    assert_eq!(alice.heard, ["mine"]);
}
