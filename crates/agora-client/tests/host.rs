//! What `docs/client.md` asks of a host about the directory, where the client cannot tell by
//! itself: before an entry is let pass, before another directory takes the place of the one that it
//! gave, and with each text that was sent.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod crowd;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Error, Read};
use agora_contract::{
    directory::Target,
    frame::{Detail, Point},
    ids::DeviceId,
    relay::{Entry, Kind},
};
use agora_core::{
    directory::{By, Ledger, Sight},
    group,
};
use common::{Grown, at};
use crowd::{AGENT, CAROL, Crowd, Judged, Member, TABLET};
use pair::{Host, Link, Pair, add, longer, only_group, pair, revoke, turned};

/// The line of the directory that an announcement cites.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cited {
    /// It revokes the tablet. Carol has it ready, and has not posted it.
    Ready,
    /// The same, right after the line that Bob has posted for the entry before.
    Next,
    /// The same, right after the line that she expects from Bob.
    AfterHis,
    /// It says nothing, and she has it ready. The tablet is revoked already.
    Blank,
    /// It is there, and the relay hides it from Bob.
    Hidden,
    /// It is there. The relay shows another one to Bob, and his owner believes it.
    Another,
}
/// The tablet lets a guest in right after the announcement. What Bob then says of the notes that he
/// did not write, and what the two others say of his.
struct Heard {
    bob: Vec<Read>,
    others: Vec<Judged>,
    /// The directory of Bob when he let the entry pass is part of the right one.
    is_right: bool,
}
/// `asks`: Bob posts a line of his own, and reads as far as that one, before he lets it pass.
fn play(cited: Cited, asks: bool) -> Heard {
    let crowd = Crowd::new();
    let (g, his, hers) = (&crowd.g, &crowd.g.member.id, &crowd.carol.id);
    let Pair { log, chain, a, first, b, second } = pair(g);
    crowd.open(&log);
    let mut alice = Member::new(g, crowd.id(0), &g.ledger, &log, chain.position(), (a, first));
    let mut bob = pair::host(g, crowd.id(1), log, &chain, b, second);
    let link = Link::new(g, his);
    let mut carol = alice.let_in(crowd.id(CAROL));
    let mut tablet = alice.let_in(crowd.id(TABLET));
    for one in [&mut alice, &mut carol, &mut tablet] {
        one.read();
    }
    bob.read(&link);

    let mut before = g.ledger.clone();
    if cited == Cited::Next {
        // Nobody has this line either.
        let last = Grown::point(&before);
        let next = Point { number: at(last.number.get() + 1), ..last };
        carol.post(&carol.sign_at(next, Detail::Checkpoint, vec![]));
        bob.fetch(&link);
        assert!(is_ahead(bob.consume()));
        let own = bob.ledger.blank(&AwsLc).unwrap();
        add(&mut before, his, &own);
        bob.ledger = before.clone();
        assert!(!is_ahead(bob.consume()));
        let entry = bob.client().oldest().unwrap().unwrap();
        bob.client().skip(entry.number).unwrap();
    }
    let before = &before;
    let with = |ledger: &Ledger, by, line| {
        let mut ledger = ledger.clone();
        add(&mut ledger, by, line);
        ledger
    };
    let out = &crowd.tablet.id;
    let (by, target) = (By::Device(&crowd.carol), Target::Device(out.clone()));
    let line = before.revoke(&AwsLc, hers, by, target).unwrap();
    let revoked = with(before, hers, &line);
    let blank = before.blank(&AwsLc).unwrap();
    // What the relay has, what it shows to Bob, and the directory that Carol foretells.
    let (mut right, shown, foretold) = match cited {
        Cited::Ready | Cited::Next => (before.clone(), before.clone(), revoked),
        Cited::AfterHis => {
            (before.clone(), before.clone(), with(&with(before, his, &blank), hers, &line))
        }
        Cited::Blank => (revoked.clone(), revoked.clone(), with(&revoked, hers, &blank)),
        Cited::Hidden => (revoked.clone(), before.clone(), revoked),
        Cited::Another => (revoked.clone(), with(before, his, &blank), revoked),
    };
    let statement = foretold.revoked(out).unwrap();
    let announced = Detail::Revocation { statement };
    carol.post(&carol.sign_at(Grown::point(&foretold), announced, vec![]));
    let invited = tablet.try_invite(crowd.id(AGENT)).unwrap();
    let change = tablet.post(&tablet.sign(Detail::Change, invited.change.clone()));
    let read = tablet.chain.position().number.get();
    for entry in g.world.page(out, &tablet.log, read).unwrap() {
        if entry.number < change.number {
            tablet.pass(&entry);
        }
    }
    assert_eq!(tablet.settle(&change), Judged::Counts(None));
    let mut guest = tablet.welcome(invited, &change, &g.ledger).unwrap();

    bob.ledger = shown;
    bob.fetch(&link);
    if asks {
        assert!(is_ahead(bob.consume()), "{cited:?}");
        let own = bob.ledger.blank(&AwsLc).unwrap();
        add(&mut right, his, &own);
        bob.ledger = right.clone();
    }
    let answer = bob.consume();
    if cited == Cited::Hidden && asks {
        assert_eq!(answer.unwrap().unwrap(), "revocation");
    } else {
        // Before his own line, and after it when nobody can post that one any more.
        let waits = if asks { cited == Cited::AfterHis } else { cited != Cited::Another };
        assert_eq!(is_ahead(answer), waits, "{cited:?}");
        let entry = bob.client().oldest().unwrap().unwrap();
        bob.client().skip(entry.number).unwrap();
    }
    let went = Grown::point(&bob.ledger);

    // What she kept comes now.
    match cited {
        Cited::Ready | Cited::Next | Cited::AfterHis => add(&mut right, hers, &line),
        Cited::Blank => add(&mut right, hers, &blank),
        Cited::Hidden | Cited::Another => (),
    }
    let is_right = right.sight(went) == Sight::There;
    for one in [&mut alice, &mut carol] {
        one.ledger = right.clone();
    }
    // Without his own line, the relay hides it from him until the others have written.
    if asks || cited != Cited::Hidden {
        bob.ledger = right.clone();
    }
    // « Removing a device ».
    loop {
        bob.read(&link);
        if bob.announce().unwrap().is_none() {
            let Some(out) = bob.client().shut_out().unwrap().pop() else { break };
            bob.remove(&out).unwrap();
        }
        bob.flush(&link);
    }
    bob.queue(b"from Bob").unwrap();
    bob.flush(&link);
    if !asks {
        guest.ledger = bob.ledger.clone();
        guest.read();
        guest.say("from the guest");
    }
    let mut others = vec![];
    for (one, text) in [(&mut alice, "from Alice"), (&mut carol, "from Carol")] {
        others.push(reads(one, his));
        let out = one.group.shut_out().next();
        if let Some(out) = out {
            one.remove(&out);
        }
        one.say(text);
    }
    let mut heard = Heard { bob: vec![], others, is_right };
    bob.ledger = right;
    bob.fetch(&link);
    let Host { client, ledger, .. } = &mut bob;
    let mut each = |entry: &Entry, read| {
        if entry.kind == Kind::Note && read != Read::Sent {
            heard.bob.push(read);
        }
        Ok(())
    };
    while client.as_mut().unwrap().consume(ledger, &mut each).unwrap().is_some() {}
    heard
}
/// Anything else is an entry that cites another directory.
fn is_ahead(answer: Result<Option<String>, Error>) -> bool {
    match answer {
        Err(Error::Group(group::Error::Directory(Sight::Ahead))) => true,
        Err(Error::Stopped(group::Error::Directory(Sight::Another { .. }))) => false,
        other => panic!("{other:?}"),
    }
}
/// Up to the note of this one. The owner lets pass what cites another directory than the right one.
fn reads(one: &mut Member<'_>, whose: &DeviceId) -> Judged {
    let after = one.chain.position().number.get();
    let mut note = None;
    for entry in one.g.world.page(one.id.device, &one.log, after).unwrap() {
        let judged = one.settle(&entry);
        if let Judged::Stops(why) = &judged {
            assert!(why.starts_with("Directory(Another"), "{why}");
            one.pass(&entry);
        }
        if entry.kind == Kind::Note && entry.device == *whose {
            note = Some(judged);
        }
    }
    note.unwrap()
}

fn note(text: &str) -> Read {
    Read::Note(text.as_bytes().to_vec())
}

/// Nobody can post it after his: its digest would go by the request of his line, that nobody
/// could foretell. If it is there already, he has read it.
#[test]
fn an_entry_let_pass_after_a_line_of_ones_own_leaves_nobody_alone() {
    for cited in [Cited::Ready, Cited::Next, Cited::AfterHis, Cited::Blank, Cited::Hidden] {
        let Heard { bob, others, is_right } = play(cited, true);
        assert_eq!(bob, [note("from Alice"), note("from Carol")], "{cited:?}");
        let his = Judged::Counts(Some("from Bob".to_owned()));
        assert_eq!(others, [his.clone(), his], "{cited:?}");
        assert!(is_right);
    }
}

/// The others count that entry. Nothing says so but their notes, and he still reads those of the
/// guest of the tablet.
#[test]
fn whoever_lets_an_entry_pass_too_soon_is_alone_and_the_notes_of_the_others_tell_it() {
    for cited in [Cited::Ready, Cited::Next, Cited::Blank, Cited::Hidden, Cited::Another] {
        let Heard { bob, others, is_right } = play(cited, false);
        assert!(others.iter().all(|one| matches!(one, Judged::Worthless(_))), "{others:?}");
        // He counted as many changes as the others, which differ from his, or more than they did.
        let tells = |read: &Read| match read {
            Read::Worthless(group::Error::Mls(_)) => cited == Cited::Hidden,
            Read::Worthless(group::Error::PastEpoch) => cited != Cited::Hidden,
            _ => false,
        };
        assert_eq!((bob.len(), &bob[0]), (3, &note("from the guest")), "{cited:?}");
        assert!(bob[1..].iter().all(tells), "{cited:?}: {bob:?}");
        // His owner took a false directory for the right one.
        assert_eq!(is_right, cited != Cited::Another);
    }
}

/// The host has read the directory again from its first line. It gives that one to the client only
/// if it has this line: the last one that it gave, or the last one of another person when its copy
/// is lost. Otherwise the owner decides.
fn goes_on(host: &mut Host, shown: &Ledger, last: Point) -> bool {
    let goes_on = shown.sight(last) == Sight::There;
    if goes_on {
        host.ledger = shown.clone();
    }
    goes_on
}

/// The relay shows something else to Bob than the line that revokes a member. Alice, who has that
/// line, reads the directory again, and is shown the one of Bob.
#[test]
fn a_directory_read_again_takes_no_revocation_back_by_itself() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    bob.invite_agent();
    alice.read(&link);
    bob.ledger = longer(&g, &alice.ledger);
    revoke(&g, &mut alice.ledger, &g.machine.id);
    let last = Grown::point(&alice.ledger);
    bob.say(b"hello");
    alice.fetch(&link);
    for _ in 0..2 {
        assert!(!is_ahead(alice.consume()));
        assert!(matches!(alice.queue(b"no"), Err(Error::Pending)));
        assert_eq!(alice.flush_one(&link).unwrap(), None);
        assert!(!goes_on(&mut alice, &bob.ledger, last));
    }
    // The next line of the right one.
    let right = longer(&g, &alice.ledger);
    assert!(goes_on(&mut alice, &right, last));
    // Nothing else holds a text back: the client does not remember what it was given.
    alice.ledger = bob.ledger.clone();
    assert_eq!(alice.read(&link).1, ["hello"]);
    alice.queue(b"no").unwrap();
    assert_eq!(link.posts.get(), 0);
}

/// Alice starts again without her copy, and the relay hides the line that revokes a member.
#[test]
fn a_host_that_lost_its_copy_asks_another_person_for_the_last_line() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    bob.invite_agent();
    alice.read(&link);
    let short = alice.ledger.clone();
    revoke(&g, &mut bob.ledger, &g.machine.id);
    let last = Grown::point(&bob.ledger);
    alice.reopen();
    assert!(!goes_on(&mut alice, &short, last));
    assert!(goes_on(&mut alice, &bob.ledger, last));
    alice.read(&link);
    assert_eq!(alice.queue(b"no").map_err(only_group), Err(group::Error::Revoked));
    assert_eq!(link.posts.get(), 0);
}

/// The relay shows a line too many to Alice, after her first text. Both are told as sent.
#[test]
fn the_position_kept_with_a_text_tells_whether_it_was_read() {
    let g = Grown::new();
    let (mut alice, mut bob) = turned(&g);
    let link = Link::new(&g, &g.admin.id);
    let right = longer(&g, &alice.ledger);
    let mut kept = vec![];
    for text in ["by the right one", "by the false one"] {
        alice.queue(text.as_bytes()).unwrap();
        kept.push((text, Grown::point(&alice.ledger)));
        alice.flush(&link);
        assert_eq!(alice.read(&link).1, ["sent"]);
        alice.ledger = longer(&g, &alice.ledger);
    }
    bob.ledger = right.clone();
    bob.catch_up();
    let is_there = |(text, at): &(&'static str, Point)| {
        if right.sight(*at) == Sight::There { Some(*text) } else { None }
    };
    let read: Vec<_> = kept.iter().filter_map(is_there).collect();
    assert_eq!(read, ["by the right one"]);
    assert_eq!(bob.heard[0], read[0]);
    assert!(bob.heard[1].starts_with("Directory(Another"), "{:?}", bob.heard);
}
