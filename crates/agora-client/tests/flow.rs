//! What leaves, what comes back, and what a false answer leaves behind.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Error, Transport};
use agora_contract::{
    Fields,
    claims::{Claims, Effect},
    frame::{Detail, Frame},
    ids::{Number, Payload},
    message::{Content, Identity, Message},
    policy::Writers,
    relay::{Chain, Code, Entry, Kind, Page, Progress, Ready, Slot},
};
use agora_core::{
    directory::Sight,
    group::{self, Snapshot},
};
use common::Grown;
use pair::{
    Host, Link, Peer, another_directory, both, changed, declined, now, only_group, people, post,
    refused, revoke, turned,
};
use std::{fs, sync::atomic::Ordering::Relaxed};

const FAR: u64 = (1 << 53) - 1;
const TOO_LARGE: &str = r#"{"error_code":"entry_too_large","error":"","setting":"entry"}"#;
fn number(n: u64) -> Number {
    n.try_into().unwrap()
}
fn entry_of(page: &mut Page) -> &mut Entry {
    let Slot::Entry(entry) = &mut page.entries[0] else { unreachable!() };
    entry
}
fn junk() -> Payload {
    vec![1].try_into().unwrap()
}

#[test]
fn stale_notes_are_withdrawn_and_written_again_in_order() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let one = bob.queue(b"one").unwrap();
    let two = bob.queue(b"two").unwrap();
    alice.rename();
    assert_eq!(refused(&mut bob, &link), Code::StaleNote);
    // The refusal alone tells that there is a change to read, not that it is there.
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    assert!(matches!(bob.client().withdraw(&one), Err(Error::NotRefused)));
    bob.reopen();
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["change".to_owned()]));
    // Nothing newer goes ahead of the notes that the change left behind.
    assert!(matches!(bob.queue(b"three"), Err(Error::Pending)));
    let posts = link.posts.get();
    for old in [&one, &two] {
        assert!(matches!(bob.flush_one(&link), Err(Error::Stale(r)) if r == *old));
        bob.client().withdraw(old).unwrap();
        assert!(matches!(bob.client().withdraw(old), Err(Error::NotWaiting)));
    }
    assert_eq!(link.posts.get(), posts);
    for text in [&b"one"[..], b"two", b"three"] {
        bob.queue(text).unwrap();
    }
    bob.flush(&link);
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

    // Two refusals that differ do not confirm each other.
    link.answer(409, r#"{"error_code":"log_closed","error":""}"#);
    assert_eq!(refused(&mut bob, &link), Code::LogClosed);
    link.answer(413, TOO_LARGE);
    assert_eq!(refused(&mut bob, &link), Code::EntryTooLarge);
    for _ in 0..2 {
        link.answer(429, r#"{"error_code":"rate_exceeded","error":"","setting":"rate"}"#);
        assert_eq!(refused(&mut bob, &link), Code::RateExceeded);
    }
    assert!(matches!(bob.client().withdraw(&note), Err(Error::NotRefused)));
    // A code comes with its own status.
    link.answer(502, TOO_LARGE);
    assert!(matches!(bob.flush_one(&link), Err(Error::Protocol)));
    link.answer(502, "<html>down for a moment</html>");
    assert!(matches!(bob.flush_one(&link), Err(Error::Transport)));
    // Every change up to there was read, and this note cites it.
    link.answer(409, &format!(r#"{{"error_code":"stale_note","error":"","last_change":{cited}}}"#));
    let same = bob.flush_one(&link);
    assert!(matches!(same, Err(Error::Protocol)));
    assert!(matches!(bob.client().withdraw(&note), Err(Error::NotRefused)));
    // A ceiling was raised since the refusal: once the store is open again, the note
    // leaves.
    assert_eq!(declined(&mut bob, &link, Some((413, TOO_LARGE))), note);
    bob.reopen();
    bob.read(&link);
    assert_eq!(bob.flush_one(&link).unwrap().unwrap().number.get(), cited + 1);
    let sent = bob.client().withdraw(&note);
    assert!(matches!(sent, Err(Error::NotRefused)));
    assert!(matches!(bob.queue(b"before the echo"), Err(Error::Pending)));
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["sent".to_owned()]));
    let large = bob.queue(&vec![7; 1 << 20]).unwrap();
    let small = bob.queue(b"small").unwrap();
    assert!(matches!(bob.client().withdraw(&large), Err(Error::NotRefused)));

    assert_eq!(refused(&mut bob, &link), Code::EntryTooLarge);
    assert!(matches!(bob.client().withdraw(&large), Err(Error::NotRefused)));
    let sure = bob.flush_one(&link);
    assert!(matches!(sure, Err(Error::Declined(r, Code::EntryTooLarge)) if r == large));
    assert!(matches!(bob.client().withdraw(&small), Err(Error::NotRefused)));
    // The log may have it.
    assert!(matches!(bob.client().withdraw(&large), Err(Error::Pending)));
    bob.read(&link);
    bob.client().withdraw(&large).unwrap();
    let path = format!("/v0/logs/{}", alice.log);
    assert_eq!(g.world.send(&g.admin.id, "DELETE", &path, None).unwrap().status, 204);
    assert_eq!(declined(&mut bob, &link, None), small);
    // The verdict does not outlive the store: the relay is asked again.
    bob.reopen();
    bob.read(&link);
    assert!(matches!(bob.client().withdraw(&small), Err(Error::NotRefused)));
    assert_eq!(declined(&mut bob, &link, None), small);
    bob.read(&link);
    bob.client().withdraw(&small).unwrap();
    assert!(bob.flush_one(&link).unwrap().is_none());
}

/// The relay took it, the answer was lost, and the ceiling went down.
#[test]
fn a_note_that_the_log_has_is_not_withdrawn() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let note = bob.queue(b"pay the invoice").unwrap();
    link.lose.set(true);
    assert!(matches!(bob.flush_one(&link), Err(Error::Transport)));
    assert_eq!(declined(&mut bob, &link, Some((413, TOO_LARGE))), note);
    assert!(matches!(bob.client().withdraw(&note), Err(Error::Pending)));
    assert_eq!(bob.read(&link).1, ["sent"]);
    assert!(matches!(bob.client().withdraw(&note), Err(Error::NotWaiting)));
    alice.catch_up();
    assert_eq!(alice.heard, ["pay the invoice"]);
}

#[test]
fn a_lost_answer_before_an_invitation_needs_no_resend() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    bob.queue(b"before").unwrap();
    link.lose.set(true);
    assert!(matches!(bob.flush_one(&link), Err(Error::Transport)));
    let change = alice.invite_agent();
    bob.reopen();
    let ready =
        Ready { logs: [(bob.log.clone(), change.number.into())].into(), ..Ready::default() };
    bob.client().observe_wait(&ready).unwrap();
    assert!(matches!(bob.flush_one(&link), Err(Error::Pending)));
    assert_eq!(bob.read(&link).1, ["sent", "change"]);
    assert!(bob.flush_one(&link).unwrap().is_none());
    assert_eq!(link.posts.get(), 1);
    assert_eq!(alice.heard, ["before"]);
}

/// The host may call `flush_one` after each page, in a channel that never rests.
#[test]
fn a_request_refused_for_good_is_not_sent_again() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let large = bob.queue(&vec![7; 1 << 20]).unwrap();
    bob.queue(b"small").unwrap();
    assert_eq!(declined(&mut bob, &link, None), large);
    let posts = link.posts.get();
    let free = (1..5).find(|_| {
        alice.say(b"meanwhile");
        bob.client().pull(&link).unwrap();
        while bob.consume().unwrap().is_some() {}
        let again = bob.flush_one(&link);
        assert!(matches!(again, Err(Error::Declined(r, Code::EntryTooLarge)) if r == large));
        bob.client().withdraw(&large).is_ok()
    });
    assert_eq!((free, link.posts.get()), (Some(2), posts));
    bob.flush(&link);
    alice.catch_up();
    assert_eq!(alice.heard, ["small"]);
}

/// A note that was given up may be in the log all the same.
#[test]
fn a_note_given_up_is_not_sent_again_and_is_known_when_it_comes_back() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let taken = bob.queue(b"taken").unwrap();
    let stuck = bob.queue(b"stuck").unwrap();
    let next = bob.queue(b"next").unwrap();
    link.lose.set(true);
    assert!(matches!(bob.flush_one(&link), Err(Error::Transport)));
    link.answer(403, "<html>blocked on the way</html>");
    assert!(matches!(bob.flush_one(&link), Err(Error::Protocol)));
    for request in [&taken, &stuck] {
        bob.client().abandon(request).unwrap();
        assert!(matches!(bob.client().abandon(request), Err(Error::NotWaiting)));
    }
    bob.reopen();
    assert_eq!(bob.client().waiting().unwrap(), [next]);
    bob.fetch(&link);
    let given_up = bob.consume();
    assert!(matches!(given_up.as_ref().map(Option::as_deref), Ok(Some("sent"))));
    bob.flush(&link);
    assert_eq!(bob.read(&link).1, ["sent"]);
    assert!(bob.client().waiting().unwrap().is_empty());
    alice.catch_up();
    assert_eq!(alice.heard, ["taken", "next"]);
    // Nor does it hold back what is written after a change, whichever comes first.
    let last = bob.queue(b"last").unwrap();
    bob.client().abandon(&last).unwrap();
    let left = bob.queue(b"left behind").unwrap();
    alice.rename();
    bob.read(&link);
    bob.client().abandon(&left).unwrap();
    let after = bob.queue(b"after");
    assert!(after.is_ok());
    bob.flush(&link);
    alice.catch_up();
    assert_eq!(alice.heard, ["taken", "next", "after"]);
}

/// A member can post changes that count for nothing, one after the other.
#[test]
fn a_note_given_up_leaves_little_behind() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let text = vec![7; 64 << 10];
    let mut note = bob.queue(&text).unwrap();
    let size = |host: &Host| fs::metadata(host.dir.join("state")).unwrap().len();
    let start = size(&bob);
    for _ in 0..3 {
        alice.post(Detail::Change, b"\0\x01\0\x02 not a commit".to_vec());
        assert_eq!(bob.read(&link).1, ["Encoding"]);
        bob.client().withdraw(&note).unwrap();
        note = bob.queue(&text).unwrap();
    }
    assert!(size(&bob) < start + text.len() as u64);
}

/// The relay took it, by its word, and lost it. It leaves again after newer ones.
#[test]
fn a_note_that_comes_late_is_read_all_the_same() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let next = bob.client().position().unwrap().number.get() + 1;
    let newer: Vec<_> = (0..12).map(|n| format!("newer {n}")).collect();
    bob.queue(b"late").unwrap();
    for text in &newer {
        bob.queue(text.as_bytes()).unwrap();
    }
    link.answer(200, &format!(r#"{{"number":{next},"time":1}}"#));
    bob.flush(&link);
    bob.read(&link);
    bob.flush(&link);
    assert_eq!(bob.read(&link).1, ["sent"]);
    alice.catch_up();
    let late = alice.heard.pop();
    assert_eq!(late.unwrap(), "late");
    assert_eq!(alice.heard, newer);
}

/// Only the bytes that this device sent are its own.
#[test]
fn an_altered_note_of_this_device_is_not_taken_for_its_own() {
    for given_up in [false, true] {
        let g = Grown::new();
        let (_alice, mut bob) = both(&g);
        let link = Link::new(&g, &g.member.id);
        let mine = bob.queue(b"mine").unwrap();
        bob.flush(&link);
        if given_up {
            bob.client().abandon(&mine).unwrap();
        }
        for _ in 0..2 {
            link.twist(|page| {
                let mut bytes = entry_of(page).payload.as_bytes().to_vec();
                *bytes.last_mut().unwrap() ^= 1;
                entry_of(page).payload = bytes.try_into().unwrap();
            });
            bob.client().pull(&link).unwrap();
        }
        let altered = bob.consume();
        assert!(matches!(altered, Err(Error::Stopped(group::Error::NotRemembered))));
        // Nothing is settled: the truth still takes its place.
        bob.fetch(&link);
        assert_eq!(bob.consume().unwrap().unwrap(), "sent");
    }
}

/// The relay must refuse it. When it does not, the note counts for nobody, and its
/// author learns it as the others do.
#[test]
fn a_note_of_this_device_from_before_a_change_counts_for_nobody() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    g.world.faults().takes_stale_notes.store(true, Relaxed);
    let (one, two) = (bob.queue(b"one").unwrap(), bob.queue(b"two").unwrap());
    alice.rename();
    bob.flush_one(&link).unwrap().unwrap();
    link.lose.set(true);
    assert!(matches!(bob.flush_one(&link), Err(Error::Transport)));
    bob.client().abandon(&two).unwrap();
    // Two pages from before both.
    for _ in 0..2 {
        link.twist(|page| {
            page.entries.truncate(1);
            page.last = page.entries[0].number().into();
        });
        bob.client().pull(&link).unwrap();
    }
    assert_eq!(bob.consume().unwrap().unwrap(), "change");
    assert_eq!(bob.client().waiting().unwrap(), [one]);
    // The first is still waited for. The change made this device forget the second.
    assert_eq!(bob.read(&link).1, ["PastEpoch", "PastEpoch"]);
    alice.catch_up();
    assert_eq!(alice.heard, ["PastEpoch", "PastEpoch"]);
    bob.queue(b"goes on").unwrap();
}

/// A change that counts for nothing leaves the epoch as it was: the others read what the
/// relay takes after it, although it must refuse it.
#[test]
fn a_note_let_go_is_known_when_the_relay_took_it_too_late() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    g.world.faults().takes_stale_notes.store(true, Relaxed);
    let author = Identity::Person(g.member_person.clone());
    let message = Message {
        id: agora_core::ids::message(&agora_awslc::AwsLc).unwrap(),
        text: "one".into(),
        session: None,
        to: vec![],
        reply_to: None,
        hops: 0,
        content: Content::Note,
    };
    let text = message.write(&author).unwrap();
    let one = bob.queue(&text).unwrap();
    for _ in 0..2 {
        alice.post(Detail::Change, b"\0\x01\0\x02 not a commit".to_vec());
    }
    link.lose.set(true);
    assert!(matches!(bob.flush_one(&link), Err(Error::Transport)));
    for _ in 0..2 {
        link.twist(|page| {
            page.entries.truncate(1);
            page.last = page.entries[0].number().into();
        });
        bob.client().pull(&link).unwrap();
    }
    assert_eq!(bob.consume().unwrap().unwrap(), "Encoding");
    assert!(matches!(bob.flush_one(&link), Err(Error::Stale(r)) if r == one));
    bob.client().withdraw(&one).unwrap();
    let two = bob.queue(&text).unwrap();
    assert_ne!(one, two);
    bob.flush(&link);
    assert_eq!(bob.read(&link).1, ["Encoding", "sent", "sent"]);
    alice.catch_up();
    // Both physical entries can be opened. Only the first message counts.
    let entries = g.world.page(&g.admin.id, &alice.log, 0).unwrap();
    let notes: Vec<_> = entries.iter().filter(|e| e.kind == Kind::Note).collect();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].request, one);
    assert_eq!(notes[1].request, two);
    assert_eq!(alice.heard.len(), 2);
    let mut claims = Claims::default();
    for (i, expected) in [Effect::None, Effect::Duplicate].into_iter().enumerate() {
        let opened = Message::read(alice.heard[i].as_bytes(), &author).unwrap();
        assert_eq!(opened, message);
        assert_eq!(claims.read(&author, notes[i].time, &opened), expected);
    }
}

/// The host died before it kept what `queue` answered.
#[test]
fn a_request_that_the_host_lost_is_found_again() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let one = bob.queue(b"one").unwrap();
    let two = bob.queue(b"two").unwrap();
    bob.reopen();
    assert_eq!(bob.client().waiting().unwrap(), [one, two.clone()]);
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    bob.flush_one(&link).unwrap().unwrap();
    // The relay took the first one. It waits until the log shows it.
    assert_eq!(bob.client().waiting().unwrap().len(), 2);
    assert_eq!(bob.read(&link).1, ["sent"]);
    assert_eq!(bob.client().waiting().unwrap(), [two]);
    bob.flush(&link);
    alice.catch_up();
    assert_eq!(alice.heard, ["one", "two"]);
}

#[test]
fn an_acknowledgement_is_only_the_word_of_the_relay() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let settled = bob.client().position().unwrap().number.get();
    bob.queue(b"one").unwrap();
    link.answer(200, &format!(r#"{{"number":{settled},"time":1}}"#));
    let impossible = bob.flush_one(&link);
    assert!(matches!(impossible, Err(Error::Protocol)));
    // A number that something else has.
    link.answer(200, &format!(r#"{{"number":{},"time":1}}"#, settled + 1));
    bob.flush_one(&link).unwrap().unwrap();
    assert!(bob.flush_one(&link).unwrap().is_none());
    alice.say(b"hello");
    assert_eq!(bob.read(&link).1, ["hello"]);
    let again = bob.flush_one(&link).unwrap();
    assert!(again.is_some());
    assert_eq!(bob.read(&link).1, ["sent"]);
    alice.catch_up();
    assert_eq!(alice.heard, ["one"]);
}

/// One false number, then an honest relay. The owner decides to believe it again.
#[test]
fn a_false_number_does_not_close_the_channel_for_good() {
    let g = Grown::new();
    let link = Link::new(&g, &g.member.id);
    for lie in ["change", "acknowledgement", "page"] {
        let (mut alice, mut bob) = both(&g);
        bob.queue(b"first").unwrap();
        match lie {
            "change" => {
                let body =
                    format!(r#"{{"error_code":"stale_note","error":"","last_change":{FAR}}}"#);
                link.answer(409, &body);
                assert_eq!(refused(&mut bob, &link), Code::StaleNote);
            }
            "acknowledgement" => {
                link.answer(200, &format!(r#"{{"number":{FAR},"time":1}}"#));
                bob.flush_one(&link).unwrap().unwrap();
            }
            _ => {
                alice.say(b"hello");
                link.twist(|page| page.last = number(FAR));
            }
        }
        // The number is kept in the store. Without a restart, the log was read before.
        if lie != "acknowledgement" {
            bob.reopen();
        }
        assert_eq!(bob.read(&link).0, Progress::Behind, "{lie}");
        assert_eq!(bob.read(&link).0, Progress::Behind, "{lie}");
        assert!(matches!(bob.queue(b"second"), Err(Error::Pending)));
        bob.client().forget().unwrap();
        // The log may still hold what this device has not read.
        assert!(matches!(bob.queue(b"second"), Err(Error::Pending)));
        bob.reopen();
        assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
        bob.flush(&link);
        assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["sent".to_owned()]), "{lie}");
        bob.queue(b"second").unwrap();
        bob.flush(&link);
        alice.catch_up();
        assert_eq!(alice.heard, ["first", "second"], "{lie}");
    }
}

/// An entry that was changed on the way is read again. No host sees the lie, and this
/// device cites the same log as the others.
#[test]
fn a_false_page_heals_before_it_is_settled() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    type Lie<'a> = Box<dyn Fn(&mut Entry) + 'a>;
    let lies: [Lie; 4] = [
        Box::new(|entry| entry.payload = junk()),
        Box::new(|entry| entry.device = g.member.id.clone()),
        Box::new(|entry| entry.kind = Kind::Checkpoint),
        // Nobody signs the time, and what this device cites depends on it.
        Box::new(|entry| entry.time = number(1)),
    ];
    let link = Link::new(&g, &g.member.id);
    for (i, lie) in lies.iter().enumerate() {
        // Before the truth, then after it.
        for late in [false, true] {
            alice.say(b"note");
            if late {
                bob.client().pull(&link).unwrap();
            }
            link.twist(|page| lie(entry_of(page)));
            assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["note".to_owned()]), "{i}");
        }
    }
    // Nor does a lie stay behind a truth that came twice.
    alice.say(b"note");
    assert_eq!(bob.fetch(&link), Progress::CaughtUp);
    link.twist(|page| lies[0](entry_of(page)));
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    assert_eq!(bob.consume().unwrap(), None);
    assert_eq!(bob.read(&link).1, ["note"]);
    // Another lie does not confirm the first one.
    alice.rename();
    for lie in &lies[..2] {
        link.twist(|page| lie(entry_of(page)));
        assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
        assert_eq!(bob.consume().unwrap(), None);
    }
    assert_eq!(bob.read(&link).1, ["change"]);
    let end = g.world.page(&g.member.id, &bob.log, 0).unwrap();
    let mut chain = Chain::start(&bob.log);
    end.iter().for_each(|entry| _ = chain.read(entry).unwrap());
    assert_eq!(bob.client().position().unwrap(), chain.position());
}

/// One page shows a signed entry after the last one. Nothing takes its place, since
/// nobody writes, and nobody here can.
#[test]
fn an_entry_that_the_log_does_not_have_is_forgotten() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let real = alice.say(b"hello");
    let mut more = real.clone();
    more.number = (real.number.get() + 1).try_into().unwrap();
    more.kind = Kind::Checkpoint;
    let shown = more.clone();
    link.twist(move |page| {
        page.last = more.number.into();
        page.entries.push(Slot::Entry(more));
    });
    assert_eq!(bob.read(&link), (Progress::Behind, vec!["hello".to_owned()]));
    bob.reopen();
    assert_eq!(bob.read(&link), (Progress::Behind, vec![]));
    // It was given once: there is nothing to go past.
    assert_eq!(bob.client().oldest().unwrap().as_ref(), Some(&shown));
    assert!(matches!(bob.client().skip(shown.number), Err(Error::NotWaiting)));
    bob.client().forget().unwrap();
    assert_eq!(bob.client().oldest().unwrap(), None);
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec![]));
    bob.queue(b"answer").unwrap();
    bob.flush(&link);
    alice.catch_up();
    assert_eq!(alice.heard, ["answer"]);
}

/// Even an ordinary note shown once cannot be overwritten while the relay lags.
#[test]
fn only_the_owner_can_discard_a_note_that_the_log_does_not_have() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let mut more = alice.say(b"hello");
    link.twist(move |page| {
        more.number = (more.number.get() + 1).try_into().unwrap();
        page.last = more.number.into();
        page.entries.push(Slot::Entry(more));
    });
    assert_eq!(bob.read(&link), (Progress::Behind, vec!["hello".to_owned()]));
    assert!(matches!(bob.queue(b"answer"), Err(Error::Pending)));
    bob.client().forget().unwrap();
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    bob.queue(b"answer").unwrap();
    bob.flush(&link);
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["sent".to_owned()]));
    alice.catch_up();
    assert_eq!(alice.heard, ["answer"]);
}

/// Someone writes before every page, so there is always an entry that the relay gave
/// once.
#[test]
fn a_channel_that_never_rests_can_be_written_to() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    bob.reopen();
    for n in 0..3 {
        alice.say(format!("{n}").as_bytes());
        assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
        while bob.consume().unwrap().is_some() {}
    }
    bob.queue(b"in between").unwrap();
    bob.flush_one(&link).unwrap().unwrap();
    // A note that the relay declines is let go all the same, and so it is when the
    // entries are signed ones that do not change the group.
    let note = bob.queue(b"too large");
    assert!(matches!(note, Err(Error::Pending)));
    let next = |bob: &mut Host, alice: &mut Peer| {
        alice.post(Detail::Checkpoint, vec![]);
        assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
        while bob.consume().unwrap().is_some() {}
    };
    next(&mut bob, &mut alice);
    let note = bob.queue(b"too large").unwrap();
    assert_eq!(declined(&mut bob, &link, Some((413, TOO_LARGE))), note);
    next(&mut bob, &mut alice);
    assert!(matches!(bob.client().withdraw(&note), Err(Error::Pending)));
    next(&mut bob, &mut alice);
    bob.client().withdraw(&note).unwrap();
    bob.queue(b"again").unwrap();
    bob.flush_one(&link).unwrap().unwrap();
    alice.catch_up();
    assert_eq!(alice.heard, ["in between", "again"]);
}

/// The relay shows the last signed entry a second time, twice alike, and it counts twice.
/// The log then gives the number of the second one to the next entry.
#[test]
fn a_change_put_before_what_it_cites_is_let_go() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let mark = bob.post(Detail::Checkpoint, vec![]);
    let link = Link::new(&g, &g.admin.id);
    for _ in 0..2 {
        link.twist(|page| {
            let mut more = mark.clone();
            more.number = (more.number.get() + 1).try_into().unwrap();
            page.last = more.number.into();
            page.entries.push(Slot::Entry(more));
        });
        alice.client().pull(&link).unwrap();
    }
    for _ in 0..2 {
        assert_eq!(alice.consume().unwrap().unwrap(), "checkpoint");
    }
    assert_eq!(alice.client().pull(&link).unwrap(), Progress::Behind);
    let policy = changed(&g.admin, &bob.group, |policy| policy.writers = Writers::Admins);
    assert!(matches!(alice.change_policy(&policy), Err(Error::Pending)));
    // The relay confirms the false end once more before taking the change.
    let settled = alice.client().position().unwrap().number;
    link.twist(move |page| page.last = settled);
    assert_eq!(alice.client().pull(&link).unwrap(), Progress::CaughtUp);
    let request = alice.change_policy(&policy).unwrap();
    assert!(matches!(alice.flush_one(&link), Err(Error::Protocol)));
    assert!(matches!(alice.client().withdraw(&request), Err(Error::NotRefused)));
    let misplaced = alice.flush_one(&link);
    assert!(matches!(misplaced, Err(Error::Misplaced(r)) if r == request));
    let posts = link.posts.get();
    assert!(matches!(alice.flush_one(&link), Err(Error::Misplaced(_))));
    assert_eq!(link.posts.get(), posts);
    assert!(matches!(alice.client().withdraw(&request), Err(Error::Pending)));
    assert_eq!(alice.read(&link), (Progress::CaughtUp, vec![]));
    alice.client().withdraw(&request).unwrap();
    bob.catch_up();
    assert_eq!(bob.heard, ["Frame(Frame(Position))"]);
    // Both go on from there.
    alice.change_policy(&policy).unwrap();
    alice.flush(&link);
    assert_eq!(alice.read(&link).1, ["change"]);
    alice.queue(b"goes on").unwrap();
    alice.flush(&link);
    bob.catch_up();
    assert_eq!(bob.heard[1..], ["goes on"]);
}

/// Anyone who can append may post an entry that counts for nothing.
#[test]
fn a_worthless_entry_blocks_nobody() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.post(Detail::Change, b"\0\x01\0\x02 not a commit".to_vec());
    let last = alice.post(Detail::Change, b"\0\x01\0\x02 nor this".to_vec()).number.get();
    alice.say(b"hello");
    assert_eq!(bob.read(&link).1, ["Encoding", "Encoding", "hello"]);
    // A lost change of this epoch is not one that this device misses.
    let old = alice.prepare(|policy| policy.writers = Writers::Admins);
    alice.group.drop_change(&alice.p).unwrap();
    alice.rename();
    alice.post(Detail::Change, old);
    assert_eq!(bob.read(&link).1, ["change", "PastEpoch"]);
    // The relay takes a note only after the last entry of that kind.
    assert!(bob.client().position().unwrap().number.get() > last);
    bob.queue(b"still here").unwrap();
    bob.flush(&link);
    alice.catch_up();
    assert_eq!(alice.heard, ["still here"]);
}

/// Neither a restart nor a server that lags loses it, and nothing is written meanwhile.
#[test]
fn what_was_fetched_waits_for_a_second_answer() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let first = alice.post(Detail::Change, b"\0\x01\0\x02 not a commit".to_vec()).number;
    alice.say(b"kept");
    let at = bob.client().position().unwrap();
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    assert_eq!(bob.consume().unwrap(), None);
    // A server that lags shows neither.
    link.twist(|page| {
        page.entries.clear();
        page.last = number(0);
    });
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    assert_eq!(bob.consume().unwrap(), None);
    assert_eq!(bob.client().position().unwrap(), at);
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    // The first entry passes its retention. Given once, it may be false.
    let emptied = move |page: &mut Page| page.entries[0] = Slot::Emptied(first);
    link.twist(emptied);
    assert!(matches!(bob.client().pull(&link), Err(Error::Emptied(n)) if n == first));
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    link.twist(emptied);
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["Encoding".into(), "kept".into()]));
}

/// An entry may cite a line of the directory that does not exist.
#[test]
fn an_entry_ahead_of_the_directory_waits_for_the_owner() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    revoke(&g, &mut alice.ledger, &g.machine.id);
    alice.say(b"later");
    bob.fetch(&link);
    let ahead = bob.consume();
    assert!(matches!(ahead, Err(Error::Group(group::Error::Directory(Sight::Ahead)))));
    bob.read_directory();
    assert_eq!(bob.consume().unwrap().unwrap(), "later");

    let header = format!(r#"{{"directory":{{"number":{FAR},"digest":"{}"}}}}"#, "ab".repeat(48));
    let frame = Fields::new("agora.frame/0").bytes(header.as_bytes()).bytes(b"").bytes(&[0; 4627]);
    let at = bob.client().position().unwrap();
    let forged = g.world.append(Kind::Checkpoint, at, frame.done().try_into().unwrap());
    let forged = g.world.post(&g.admin.id, &alice.log, &forged).unwrap().number;
    bob.client().pull(&link).unwrap();
    // Given once, it may not be in the log at all.
    assert!(matches!(bob.client().skip(forged), Err(Error::NotWaiting)));
    let is_nowhere = |bob: &mut Host| {
        bob.fetch(&link);
        matches!(bob.consume(), Err(Error::Group(group::Error::Directory(Sight::Ahead))))
    };
    assert!(is_nowhere(&mut bob));
    // Once a line of his own is there, nobody can post the awaited one any more.
    let own = bob.ledger.blank(&AwsLc).unwrap();
    let own = g.world.post(&g.member.id, &g.log, &own).unwrap();
    bob.read_directory();
    assert_eq!(bob.ledger.position().number, own.number.into());
    assert!(is_nowhere(&mut bob));
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    let next = (forged.get() + 1).try_into().unwrap();
    assert!(matches!(bob.client().skip(next), Err(Error::NotWaiting)));
    let oldest = bob.client().oldest().unwrap().unwrap();
    assert_eq!((oldest.number, oldest.device), (forged, g.admin.id.clone()));
    bob.client().skip(forged).unwrap();
    bob.queue(b"after").unwrap();
    bob.flush(&link);
    alice.ledger = bob.ledger.clone();
    alice.catch_up();
    assert_eq!(alice.heard, ["after"]);
}

/// Going on without a change that others apply would split the group in silence.
#[test]
fn a_device_that_cannot_go_on_stops_and_keeps_its_place() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    bob.queue(b"written before").unwrap();
    bob.ledger = another_directory(&g, &g.ledger);
    alice.say(b"kept");
    bob.fetch(&link);
    let posts = link.posts.get();
    let mine = bob.ledger.position().digest;
    let another = group::Error::Directory(Sight::Another { mine });
    assert_eq!(bob.consume().map_err(only_group).as_ref(), Err(&another));
    assert_eq!(bob.flush_one(&link).map_err(only_group), Err(another));
    assert_eq!(link.posts.get(), posts);
    // The directory is mended: nothing was lost.
    bob.ledger = g.ledger.clone();
    assert_eq!(bob.consume().unwrap().unwrap(), "kept");
    bob.flush(&link);

    // A member makes a change for this epoch that does not open.
    let mut broken = alice.prepare(|policy| policy.writers = Writers::Admins);
    *broken.last_mut().unwrap() ^= 1;
    alice.post(Detail::Change, broken);
    bob.fetch(&link);
    assert_eq!(bob.consume().unwrap().unwrap(), "sent");
    let cut = bob.consume();
    assert!(matches!(cut, Err(Error::Stopped(group::Error::Mls(_)))));
}
/// The others stopped at it, and went past it.
#[test]
fn a_change_of_this_device_that_the_owner_skips_is_let_go() {
    let g = Grown::new();
    let (mut alice, bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    let policy = changed(&g.admin, &bob.group, |policy| policy.writers = Writers::Admins);
    alice.change_policy(&policy).unwrap();
    alice.flush(&link);
    alice.fetch(&link);
    let mine = alice.client().oldest().unwrap().unwrap().number;
    alice.client().skip(mine).unwrap();
    assert_eq!(alice.client().waiting_change().unwrap(), None);
    alice.queue(b"goes on").unwrap();
}

/// `docs/core.md`: while a revoked device remains in the group, nothing leaves.
/// A note encrypted before the revocation is still open to that device.
#[test]
fn a_queued_note_waits_until_the_revoked_device_is_out() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    let old = Grown::point(&alice.ledger);
    let note = alice.queue(b"secret plan").unwrap();
    revoke(&g, &mut alice.ledger, &g.member.id);
    bob.ledger = alice.ledger.clone();
    let statement = Grown::point(&alice.ledger).number;
    let mut chain = Chain::resume(alice.client().position().unwrap());
    let what = (Detail::Revocation { statement }, vec![]);
    post(&g, &alice.ledger, &alice.id, &alice.log, &mut chain, what);
    // One answer is enough to hold the note back, and not to settle anything.
    alice.client().pull(&link).unwrap();
    let unread = alice.flush_one(&link);
    assert!(matches!(unread, Err(Error::Pending)));
    assert_eq!(alice.consume().unwrap(), None);
    alice.fetch(&link);
    assert_eq!(alice.consume().unwrap().unwrap(), "revocation");
    alice.reopen();
    alice.read(&link);
    let held = alice.flush_one(&link);
    assert!(matches!(held, Err(Error::Group(group::Error::Revoked))));
    let late = alice.queue(b"no");
    assert!(matches!(late, Err(Error::Group(group::Error::Revoked))));
    assert_eq!(link.posts.get(), 0);

    // The removal is kept with its bytes, and goes ahead of the note.
    assert_eq!(alice.client().shut_out().unwrap(), std::slice::from_ref(&g.member.id));
    let removal = alice.remove(&g.member.id).unwrap();
    alice.reopen();
    assert_eq!(alice.client().waiting_change().unwrap().as_ref(), Some(&removal));
    alice.read(&link);
    assert!(matches!(alice.remove(&g.member.id), Err(Error::Group(group::Error::Pending))));
    assert!(matches!(alice.client().abandon(&removal), Err(Error::NotRefused)));
    link.lose.set(true);
    assert!(matches!(alice.flush_one(&link), Err(Error::Transport)));
    alice.flush_one(&link).unwrap().unwrap();
    assert_eq!(alice.read(&link).1, ["change"]);
    assert_eq!(alice.client().waiting_change().unwrap(), None);
    assert!(alice.client().shut_out().unwrap().is_empty());
    assert_eq!(alice.client().waiting().unwrap(), std::slice::from_ref(&note));
    let posts = link.posts.get();
    assert!(matches!(alice.flush_one(&link), Err(Error::Stale(_))));
    assert_eq!(link.posts.get(), posts);
    alice.client().withdraw(&note).unwrap();
    alice.queue(b"secret plan").unwrap();
    alice.flush(&link);
    bob.catch_up();
    assert_eq!(bob.heard, ["Removed"]);

    // The removal cites a later directory. An older one no longer tells who may read.
    alice.read(&link);
    alice.queue(b"later").unwrap();
    let client = alice.client.as_mut().unwrap();
    let old = Snapshot::new(&alice.ledger, old).unwrap();
    let removed = client.remove(&alice.id, old, &g.member.id);
    let queued = client.queue(&alice.id, old, b"no");
    let announced = client.announce(&alice.id, old).map(|_| note.clone());
    for older in [removed, queued, announced, client.flush_one(old, &link).map(|_| note)] {
        assert!(matches!(older, Err(Error::Group(group::Error::OlderDirectory))));
    }
}

/// The host reads the directory first: it knows of a revocation that the log does not have.
#[test]
fn a_member_that_the_directory_revokes_reads_nothing_more() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    assert_eq!(alice.announce().unwrap(), None);
    let note = alice.queue(b"secret plan").unwrap();
    revoke(&g, &mut alice.ledger, &g.member.id);
    let known = alice.queue(b"no");
    assert!(matches!(known, Err(Error::Group(group::Error::Revoked))));
    let told = alice.announce().unwrap().unwrap();
    alice.reopen();
    alice.read(&link);
    assert_eq!(alice.announce().unwrap().as_ref(), Some(&told));
    // Whatever went wrong with one, another one can take its place.
    alice.client().abandon(&told).unwrap();
    assert_ne!(alice.announce().unwrap().unwrap(), told);
    // It goes ahead of the note, which waits for it and for the removal.
    alice.flush_one(&link).unwrap().unwrap();
    for _ in 0..2 {
        let held = alice.flush_one(&link);
        assert!(matches!(held, Err(Error::Group(group::Error::Revoked))));
        alice.read(&link);
    }
    assert_eq!(link.posts.get(), 1);
    assert_eq!(alice.announce().unwrap(), None);
    alice.remove(&g.member.id).unwrap();
    alice.flush_one(&link).unwrap().unwrap();
    assert_eq!(alice.read(&link).1, ["change"]);
    alice.client().withdraw(&note).unwrap();
    alice.queue(b"secret plan").unwrap();
    alice.flush(&link);
    bob.ledger = alice.ledger.clone();
    bob.catch_up();
    assert_eq!(bob.heard, ["Removed"]);
    // The one that is revoked leaves that to the others.
    revoke(&g, &mut alice.ledger, &g.admin.id);
    alice.read(&link);
    let own = alice.announce();
    assert!(matches!(own, Err(Error::Group(group::Error::Identity))));
}

/// Whatever becomes of the announcement, a note that waits is still open to that device.
#[test]
fn no_note_leaves_for_a_device_that_the_directory_revokes() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    // An older line: the agent, who is not in this channel.
    revoke(&g, &mut alice.ledger, &g.machine.id);
    bob.ledger = alice.ledger.clone();
    alice.queue(b"secret plan").unwrap();
    // The directory of another organisation, as long as this one.
    let other = Grown::new();
    let mut theirs = other.ledger.clone();
    revoke(&other, &mut theirs, &other.machine.id);
    let another = group::Error::Directory(Sight::Another { mine: theirs.position().digest });
    for _ in 0..2 {
        let elsewhere = alice.client().flush_one(now(&theirs), &link);
        assert_eq!(elsewhere.map_err(only_group).as_ref(), Err(&another));
    }

    revoke(&g, &mut alice.ledger, &g.member.id);
    let is_held = |alice: &mut Host| {
        let posts = link.posts.get();
        assert_eq!(alice.flush_one(&link).map_err(only_group), Err(group::Error::Revoked));
        assert_eq!(link.posts.get(), posts);
    };
    // Nobody announced it yet.
    is_held(&mut alice);
    // The relay refuses the announcement for good.
    let refused_one = alice.announce().unwrap().unwrap();
    assert_eq!(declined(&mut alice, &link, Some((413, TOO_LARGE))), refused_one);
    // The log may have it.
    assert!(matches!(alice.client().withdraw(&refused_one), Err(Error::Pending)));
    alice.read(&link);
    alice.client().withdraw(&refused_one).unwrap();
    is_held(&mut alice);
    // Another one comes first, and says something else.
    alice.announce().unwrap().unwrap();
    bob.announce();
    assert_eq!(alice.read(&link).1, ["revocation"]);
    is_held(&mut alice);

    // An administrator need not wait for the announcement. Letting go of it leaves the
    // removal as it was.
    let refused_one = alice.announce().unwrap().unwrap();
    let removal = alice.remove(&g.member.id).unwrap();
    assert_eq!(declined(&mut alice, &link, Some((413, TOO_LARGE))), refused_one);
    alice.read(&link);
    alice.client().withdraw(&refused_one).unwrap();
    assert_eq!(alice.client().waiting_change().unwrap(), Some(removal));
    alice.flush_one(&link).unwrap().unwrap();
    assert_eq!(alice.read(&link).1, ["change"]);
    let left_behind = alice.flush_one(&link);
    assert!(matches!(left_behind, Err(Error::Stale(_))));
}
/// The host reads the directory again from its start, and sends before it is done. This device
/// signed the announcement, so it knows that a member is revoked.
#[test]
fn the_directory_only_goes_forward() {
    let g = Grown::new();
    let (mut alice, _bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    let before = alice.ledger.clone();
    alice.queue(b"secret plan").unwrap();
    revoke(&g, &mut alice.ledger, &g.member.id);
    let told = alice.announce().unwrap();
    let whole = std::mem::replace(&mut alice.ledger, before);
    alice.reopen();
    alice.read(&link);
    let older = [
        alice.flush_one(&link).map(|_| ()),
        alice.queue(b"no").map(|_| ()),
        alice.announce().map(|_| ()),
        alice.remove(&g.member.id).map(|_| ()),
    ];
    for older in older {
        assert_eq!(older.map_err(only_group), Err(group::Error::OlderDirectory));
    }
    // The relay shows another one, as long.
    let mine = another_directory(&g, &whole).position().digest;
    alice.ledger = another_directory(&g, &whole);
    let another = Err(group::Error::Directory(Sight::Another { mine }));
    assert_eq!(alice.flush_one(&link).map_err(only_group), another);
    alice.ledger = whole;
    assert_eq!(alice.queue(b"no").map_err(only_group), Err(group::Error::Revoked));
    assert_eq!(alice.announce().unwrap(), told);
}
/// The log learns of each of them, the oldest line first.
#[test]
fn every_member_that_the_directory_revokes_is_announced() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    bob.invite_agent();
    alice.read(&link);
    let lines = [&g.machine.id, &g.member.id].map(|target| {
        revoke(&g, &mut alice.ledger, target);
        Grown::point(&alice.ledger).number
    });
    for line in lines {
        alice.announce().unwrap().unwrap();
        alice.flush_one(&link).unwrap().unwrap();
        assert_eq!(alice.read(&link).1, ["revocation"]);
        let entry = g.world.page(&g.admin.id, &alice.log, 0).unwrap().pop().unwrap();
        let said = Frame::read(&alice.log, &entry).unwrap().header.detail;
        assert_eq!(said, Detail::Revocation { statement: line });
    }
    assert_eq!(alice.announce().unwrap(), None);
    assert_eq!(alice.client().shut_out().unwrap().len(), 2);
}

/// Every member may announce the same line, and one is enough. An announcement is not a
/// note: a change does not leave it behind.
#[test]
fn an_announcement_is_let_go_when_another_one_counts() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.invite_agent();
    bob.read(&link);
    // Alice has not read it yet: she still changes the group.
    let mut tip = alice.ledger.clone();
    revoke(&g, &mut tip, &g.machine.id);
    bob.read_directory();
    let mine = bob.announce().unwrap().unwrap();
    assert_eq!(declined(&mut bob, &link, Some((413, TOO_LARGE))), mine);
    bob.read(&link);
    bob.client().withdraw(&mine).unwrap();
    let mine = bob.announce().unwrap().unwrap();
    alice.rename();
    assert_eq!(bob.read(&link).1, ["change"]);
    link.lose.set(true);
    assert!(matches!(bob.flush_one(&link), Err(Error::Transport)));
    assert_eq!(bob.announce().unwrap(), Some(mine));
    assert_eq!(bob.read(&link).1, ["revocation"]);
    assert_eq!(bob.announce().unwrap(), None);

    // Elsewhere, Alice is the first one.
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.invite_agent();
    bob.read(&link);
    revoke(&g, &mut alice.ledger, &g.machine.id);
    bob.read_directory();
    bob.announce().unwrap().unwrap();
    alice.announce();
    let posts = link.posts.get();
    assert_eq!(bob.read(&link).1, ["revocation"]);
    assert!(bob.flush_one(&link).unwrap().is_none());
    assert_eq!((link.posts.get(), bob.announce().unwrap()), (posts, None));
}

/// Every member prepares the same removal. The first one in the log counts, the
/// others are worthless and stop nobody.
#[test]
fn the_change_that_lost_is_let_go_and_its_author_goes_on() {
    for place in ["first", "second", "never sent"] {
        let g = Grown::new();
        let (mut alice, mut bob) = both(&g);
        let link = Link::new(&g, &g.member.id);
        alice.invite_agent();
        bob.read(&link);
        revoke(&g, &mut alice.ledger, &g.machine.id);
        alice.announce();
        assert_eq!(bob.read(&link).1, ["revocation"]);
        bob.remove(&g.machine.id).unwrap();
        if place == "first" {
            let at = now(&alice.ledger);
            let late = alice.group.remove(&alice.p, &alice.id, at, &g.machine.id);
            // Only a note goes stale. This change is still for the epoch at hand.
            alice.post(Detail::Change, b"\0\x01\0\x02 not a commit".to_vec());
            assert_eq!(bob.read(&link).1, ["Encoding"]);
            let sent = bob.flush_one(&link);
            assert!(matches!(sent, Ok(Some(_))));
            assert_eq!(bob.read(&link).1, ["change"]);
            alice.post(Detail::Change, late.unwrap());
            assert_eq!(bob.read(&link).1, ["PastEpoch"]);
        } else {
            alice.remove(&g.machine.id);
            if place == "second" {
                bob.flush(&link);
                assert_eq!(bob.read(&link).1, ["change", "PastEpoch"]);
            }
            bob.read(&link);
        }
        let posts = link.posts.get();
        assert!(bob.flush_one(&link).unwrap().is_none(), "{place}");
        assert_eq!(link.posts.get(), posts);
        bob.queue(b"still here").unwrap();
        bob.flush(&link);
        alice.catch_up();
        assert_eq!(alice.heard.last().unwrap(), "still here", "{place}");
        // Nothing stays prepared.
        bob.read(&link);
        let again = bob.remove(&g.admin.id);
        assert!(matches!(again, Err(Error::Group(group::Error::Rejected(_)))));
    }
}

/// The policy in force is kept beside the group, from one operation to the next.
#[test]
fn a_new_policy_holds_after_a_restart() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    let policy = changed(&g.admin, &bob.group, |policy| policy.writers = Writers::Admins);
    // A change that the relay refuses for good leaves room for another one.
    let refused_one = alice.change_policy(&policy).unwrap();
    assert!(matches!(alice.client().withdraw(&refused_one), Err(Error::NotRefused)));
    let too_large = Some((413, TOO_LARGE));
    assert_eq!(declined(&mut alice, &link, too_large), refused_one);
    // The log may have it: the relay checks what it likes first.
    assert!(matches!(alice.client().withdraw(&refused_one), Err(Error::Pending)));
    alice.read(&link);
    alice.client().withdraw(&refused_one).unwrap();
    let taken = alice.change_policy(&policy).unwrap();
    link.lose.set(true);
    assert!(matches!(alice.flush_one(&link), Err(Error::Transport)));
    assert_eq!(declined(&mut alice, &link, too_large), taken);
    assert!(matches!(alice.client().withdraw(&taken), Err(Error::Pending)));
    alice.fetch(&link);
    assert!(matches!(alice.client().withdraw(&taken), Err(Error::Pending)));
    assert_eq!(alice.consume().unwrap().unwrap(), "change");
    assert!(matches!(alice.client().withdraw(&taken), Err(Error::NotWaiting)));
    alice.reopen();
    alice.read(&link);
    // The policy it replaces is no longer in force.
    let again = alice.change_policy(&policy);
    assert!(matches!(again, Err(Error::Group(group::Error::Rejected(_)))));
    alice.queue(b"allowed").unwrap();
    alice.flush(&link);
    bob.catch_up();
    assert_eq!(bob.heard, ["allowed"]);
    assert_eq!(bob.group.policy().policy.writers, Writers::Admins);
}

/// The group is behind the position to cite until the fetched entries are settled.
/// A note written there would cite the change and be encrypted before it.
#[test]
fn nothing_is_written_over_a_fetched_entry() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.rename();
    // One answer is enough to hold this back, and two are needed to read.
    bob.client().pull(&link).unwrap();
    assert!(matches!(bob.queue(b"unreadable"), Err(Error::Pending)));
    bob.fetch(&link);
    assert!(matches!(bob.queue(b"unreadable"), Err(Error::Pending)));
    assert_eq!(bob.consume().unwrap().unwrap(), "change");
    // A note that waits holds nothing back while no change came after it.
    bob.queue(b"one").unwrap();
    alice.say(b"hello");
    assert_eq!(bob.read(&link).1, ["hello"]);
    let two = bob.queue(b"two");
    assert!(two.is_ok());
    bob.flush(&link);
    alice.catch_up();
    assert_eq!(alice.heard, ["one", "two"]);
}

#[test]
fn a_relay_that_lags_or_emptied_an_entry_is_noticed() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let one = alice.say(b"one").number;
    let two = alice.say(b"two").number;
    let link = Link::new(&g, &g.member.id);
    // What comes before the emptied one is read first.
    let emptied = |page: &mut Page| *page.entries.last_mut().unwrap() = Slot::Emptied(two);
    for _ in 0..2 {
        link.twist(emptied);
        assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    }
    assert_eq!(bob.consume().unwrap().unwrap(), "one");
    assert_eq!(bob.consume().unwrap(), None);
    link.twist(emptied);
    assert!(matches!(bob.client().pull(&link), Err(Error::Emptied(n)) if n == two));
    assert_eq!(bob.client().position().unwrap().number.get(), one.get());

    // A page tells how long the log is.
    alice.say(b"three");
    for _ in 0..2 {
        link.twist(|page| page.entries.truncate(1));
        assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    }
    assert_eq!(bob.consume().unwrap().unwrap(), "two");
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    link.twist(move |page| {
        page.entries.clear();
        page.last = two.into();
    });
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["three".to_owned()]));

    // So does an acknowledgement, after a restart too.
    bob.queue(b"four").unwrap();
    let ack = bob.flush_one(&link).unwrap().unwrap();
    bob.reopen();
    link.twist(move |page| {
        page.entries.clear();
        page.last = number(ack.number.get() - 1);
    });
    let lagging = bob.client().pull(&link).unwrap();
    assert_eq!(lagging, Progress::Behind);
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["sent".to_owned()]));
}

#[test]
fn a_wait_only_raises_the_head_of_its_own_channel() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let at = bob.client().position().unwrap();
    let mut ready = Ready { logs: [(g.log.clone(), number(FAR))].into(), ..Ready::default() };
    bob.client().observe_wait(&ready).unwrap();
    let held = bob.queue(b"held").unwrap();
    let (one, two) = (alice.say(b"one"), alice.say(b"two"));
    ready.logs.insert(bob.log.clone(), two.number.into());
    bob.client().observe_wait(&ready).unwrap();
    assert_eq!(bob.client().position().unwrap(), at);
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    assert!(matches!(bob.flush_one(&link), Err(Error::Pending)));
    // Both are ordinary notes. Even so, seeing each once does not settle them.
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    assert!(matches!(bob.flush_one(&link), Err(Error::Pending)));
    ready.logs.insert(bob.log.clone(), one.number.into());
    bob.client().observe_wait(&ready).unwrap();
    bob.reopen();
    link.twist(move |page| {
        page.entries.truncate(1);
        page.last = one.number.into();
    });
    assert_eq!(bob.read(&link), (Progress::Behind, vec!["one".into()]));
    assert!(matches!(bob.flush_one(&link), Err(Error::Pending)));
    assert_eq!(link.posts.get(), 0);
    assert_eq!(bob.client().waiting().unwrap(), [held]);
    assert_eq!(bob.read(&link), (Progress::CaughtUp, vec!["two".into()]));
    bob.flush(&link);
    assert_eq!(bob.read(&link).1, ["sent"]);
}

#[test]
fn a_wait_below_the_settled_position_holds_the_outbox_across_open_and_forget() {
    let g = Grown::new();
    let (_, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let at = bob.client().position().unwrap();
    let lower = number(at.number.get() - 1);
    let held = bob.queue(b"held").unwrap();
    let ready = Ready { logs: [(bob.log.clone(), lower)].into(), ..Ready::default() };
    bob.client().observe_wait(&ready).unwrap();
    let blocked = |bob: &mut Host| {
        assert!(matches!(bob.flush_one(&link), Err(Error::Pending)));
        assert_eq!(link.posts.get(), 0);
        assert_eq!(bob.client().position().unwrap(), at);
        assert_eq!(bob.client().waiting().unwrap(), std::slice::from_ref(&held));
    };
    blocked(&mut bob);
    bob.reopen();
    blocked(&mut bob);
    link.twist(move |page| page.last = lower);
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    blocked(&mut bob);
    bob.client().forget().unwrap();
    blocked(&mut bob);
    link.twist(move |page| page.last = lower);
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    blocked(&mut bob);
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    bob.flush(&link);
    assert_eq!(link.posts.get(), 1);
}

#[test]
fn forgetting_a_wait_never_rewinds_a_settled_position() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    alice.say(b"one");
    bob.read(&link);
    let at = bob.client().position().unwrap();
    let mark = bob.client().directory().unwrap();
    let mut ready = Ready { logs: [(bob.log.clone(), number(FAR))].into(), ..Ready::default() };
    bob.client().observe_wait(&ready).unwrap();
    ready.logs.insert(bob.log.clone(), number(0));
    bob.client().observe_wait(&ready).unwrap();
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    bob.client().forget().unwrap();
    bob.reopen();
    link.twist(|page| page.last = number(0));
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    assert!(matches!(bob.queue(b"early"), Err(Error::Pending)));
    assert_eq!(bob.client().position().unwrap(), at);
    assert_eq!(bob.client().directory().unwrap(), mark);
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::CaughtUp);
    bob.queue(b"after").unwrap();
}

/// The relay gives the same bytes under two numbers.
#[test]
fn a_delivered_note_cannot_be_opened_again() {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let mut old = alice.say(b"once");
    assert_eq!(bob.read(&link).1, ["once"]);
    bob.reopen();
    old.number = alice.say(b"next").number;
    for _ in 0..2 {
        let old = old.clone();
        link.twist(move |page| *entry_of(page) = old);
        bob.client().pull(&link).unwrap();
    }
    let again = bob.consume().unwrap();
    assert_eq!(again.unwrap(), "Mls(\"authenticate note\")");
}

#[test]
fn the_relay_version_and_the_device_are_checked() {
    struct Later;
    impl Transport for Later {
        fn request(
            &self,
            method: &str,
            path: &str,
            body: Option<&[u8]>,
        ) -> Result<(u16, Vec<u8>), Error> {
            assert_eq!((method, path), ("GET", "/versions"));
            assert!(body.is_none());
            Ok((200, br#"{"relay":["agora.relay/9"]}"#.to_vec()))
        }
    }
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let Err(Error::Version(spoken)) = bob.client().pull(&Later) else { panic!("found one") };
    assert_eq!(spoken, ["agora.relay/9"]);

    // Nothing is written as someone else, nor sent over the connection of someone else.
    let written = bob.client().queue(&people(&g).0, now(&g.ledger), b"no");
    assert!(matches!(written, Err(Error::WrongDevice)));
    let queued = bob.queue(b"mine").unwrap();
    let sent = bob.client().flush_one(now(&g.ledger), &Later);
    assert!(matches!(sent, Err(Error::Version(_))));
    assert_eq!(bob.client().waiting().unwrap(), [queued]);
    let sent = bob.flush_one(&Link::new(&g, &g.admin.id));
    assert!(matches!(sent, Err(Error::WrongDevice)));
    bob.flush_one(&Link::new(&g, &g.member.id)).unwrap().unwrap();
    alice.catch_up();
    assert_eq!(alice.heard, ["mine"]);
}

#[test]
fn scheduler_owner_forget_survives_reopen() {
    use agora_client::daemon::{Inbox, Origin, Scheduler, Scope};
    use agora_contract::ids::LogId;
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let channel = bob.log.clone();
    let scope = Scope {
        device: g.member.id.clone(),
        profile: [1; 48].into(),
        admission: [2; 48].into(),
        organisation: "trial".into(),
        directory: LogId::try_from("1".repeat(32)).unwrap(),
        home: LogId::try_from("2".repeat(32)).unwrap(),
    };
    let path = pair::root();
    let mut s = Scheduler::create(&path, [7; 32], scope.clone()).unwrap();
    s.watch([(channel.clone(), Origin::Local)]).unwrap();
    let mut outdated = Inbox::create(&pair::root(), [8; 32], &scope, bob.client(), 0u32).unwrap();
    alice.say(b"retain");
    bob.read(&link);
    let at = bob.client().position().unwrap();
    let mut inbox = Inbox::create(&pair::root(), [9; 32], &scope, bob.client(), at.number).unwrap();
    let progress = bob.client().pull(&link).unwrap();
    s.observe_client(bob.client(), progress).unwrap();
    let ticket = s.next_wait().unwrap().unwrap();
    let ready = Ready { logs: [(channel.clone(), number(FAR))].into(), ..Ready::default() };
    s.observe_wait(ticket, &ready).unwrap();
    s.inform(bob.client()).unwrap();
    let progress = bob.client().pull(&link).unwrap();
    assert_eq!(s.observe_client(bob.client(), progress).unwrap(), Progress::Behind);
    // A crash after only the client committed keeps the old hold.
    assert_eq!(inbox.read(bob.client()).unwrap(), at.number);
    bob.client().forget().unwrap();
    drop(s);
    bob.reopen();
    let mut s = Scheduler::open(&path, [7; 32], scope.clone()).unwrap();
    s.inform(bob.client()).unwrap();
    assert_eq!(bob.client().pull(&link).unwrap(), Progress::Behind);
    let stale = s.next_wait().unwrap().unwrap();
    let other = Scope { admission: [3; 48].into(), ..scope.clone() };
    let mut foreign =
        Inbox::create(&pair::root(), [10; 32], &other, bob.client(), at.number).unwrap();
    assert!(matches!(
        s.forget_unsettled(bob.client(), &mut foreign, number(FAR)),
        Err(Error::WrongDevice)
    ));
    assert!(matches!(
        s.forget_unsettled(bob.client(), &mut outdated, number(FAR)),
        Err(Error::Protocol)
    ));
    assert!(matches!(
        s.forget_unsettled(bob.client(), &mut inbox, number(FAR - 1)),
        Err(Error::Pending)
    ));
    assert_eq!(s.required(&channel).unwrap(), number(FAR));
    s.forget_unsettled(bob.client(), &mut inbox, number(FAR)).unwrap();
    assert_eq!(inbox.read(bob.client()).unwrap(), at.number);
    assert!(matches!(s.observe_wait(stale, &Ready::default()), Err(Error::Protocol)));
    drop(s);
    bob.reopen();
    let mut s = Scheduler::open(&path, [7; 32], scope).unwrap();
    assert!(s.is_behind(&channel).unwrap());
    assert!(!s.can_work(&channel).unwrap());
    assert_eq!(s.required(&channel).unwrap(), at.number);
    s.inform(bob.client()).unwrap();
    let progress = bob.client().pull(&link).unwrap();
    assert_eq!(progress, Progress::CaughtUp);
    assert_eq!(s.observe_client(bob.client(), progress).unwrap(), Progress::CaughtUp);
    assert!(!s.is_behind(&channel).unwrap());
    assert_eq!(bob.client().position().unwrap(), at);
    drop(s);
    fs::remove_dir_all(path).unwrap();
}

#[test]
fn scheduler_shared_route_never_uses_local_wait() {
    use agora_client::daemon::{Origin, Scheduler, Scope};
    use agora_contract::ids::LogId;
    let g = Grown::new();
    let scope = Scope {
        device: g.member.id.clone(),
        profile: [1; 48].into(),
        admission: [2; 48].into(),
        organisation: "trial".into(),
        directory: LogId::try_from("1".repeat(32)).unwrap(),
        home: LogId::try_from("2".repeat(32)).unwrap(),
    };
    let id = LogId::try_from("3".repeat(32)).unwrap();
    let path = pair::root();
    let mut s = Scheduler::create(&path, [7; 32], scope.clone()).unwrap();
    s.watch([(id.clone(), Origin::Local)]).unwrap();
    let pending = s.next_wait().unwrap().unwrap();
    s.watch_shared(&id).unwrap();
    let reply = Ready { unavailable: vec![id.clone()], ..Ready::default() };
    assert!(matches!(s.observe_wait(pending, &reply), Err(Error::Protocol)));
    drop(s);
    let mut s = Scheduler::open(&path, [7; 32], scope).unwrap();
    assert!(!s.next_wait().unwrap().unwrap().request().after.contains_key(&id));
    assert!(s.pages(1).unwrap().contains(&id));
    assert!(s.is_shared(&id).unwrap());
    s.observe_shared_head(&id, 5.into()).unwrap();
    assert_eq!(s.observe_page(&id, 4.into(), 4.into()).unwrap(), Progress::Behind);
    assert_eq!(s.observe_page(&id, 5.into(), 5.into()).unwrap(), Progress::CaughtUp);
    drop(s);
    fs::remove_dir_all(path).unwrap();
}
