//! One device is revoked. One member announces it, or two, or its owner takes it out at once,
//! while the relay shows some of them a false directory: every order. Each host does what
//! `docs/client.md` asks, and its owner finds out in the end which directory is right. Whoever goes
//! on is then with the others, and only who went by the false one has to come back.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod crowd;
mod pair;
use agora_client::{Error, Read};
use agora_contract::{
    frame::{Detail, Frame},
    ids::DeviceId,
};
use agora_core::{
    directory::{Ledger, Sight},
    group,
};
use common::Grown;
use crowd::{Crowd, LAPTOP, Member};
use pair::{Host, Link, Pair, another_directory, changed, longer, now, pair, revoke};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Alice and Bob are the members. The laptop is hers, and is the one that is revoked.
#[derive(Clone, Copy, Debug)]
struct Order {
    /// Whom the relay fools.
    fooled: [bool; 2],
    /// Which line is false: the one that revokes the laptop, or the next one.
    line: usize,
    /// How many of these two lines the others have read.
    known: usize,
    /// Who announces it, by their place in the log. They signed before they read each other. When
    /// nobody does, Alice takes the laptop out at once: it is hers.
    announce: &'static [usize],
    /// Who is fooled reads the log before the owner finds out.
    reads: bool,
    /// The laptop changes the group right after the first of these entries.
    changes: bool,
}
/// Those that do the same as another one are left out.
fn orders() -> Vec<Order> {
    let mut all = vec![];
    for fooled in [[false, false], [true, false], [false, true], [true, true]] {
        for (line, known) in [(0, 2), (1, 1), (1, 2)] {
            for announce in [&[][..], &[0], &[1], &[0, 1], &[1, 0]] {
                // When only one of the two who are fooled has written by it.
                let is_open = fooled == [true, true] && announce.len() < 2;
                for reads in [true, false] {
                    if (fooled != [false, false] || line == 1) && (reads || is_open) {
                        let one = Order { fooled, line, known, announce, reads, changes: false };
                        all.extend([one, Order { changes: true, ..one }]);
                    }
                }
            }
        }
    }
    all
}

/// The same people and the same directories serve for every channel.
struct Stage {
    crowd: Crowd,
    /// Up to the line that revokes the laptop, then to the next one.
    right: [Ledger; 2],
    /// The first of these two lines is false, or the second.
    wrong: [Ledger; 2],
}
impl Stage {
    fn new() -> Self {
        let crowd = Crowd::new();
        let (g, mut one) = (&crowd.g, crowd.g.ledger.clone());
        revoke(g, &mut one, &crowd.laptop.id);
        let wrong = [longer(g, &another_directory(g, &one)), longer(g, &one)];
        let two = longer(g, &one);
        Self { right: [one, two], wrong, crowd }
    }
}

struct Party<'a> {
    host: Host<'a>,
    link: Link<'a>,
    right: &'a Ledger,
    /// This channel goes by another directory than the right one: the device has to come back.
    is_out: bool,
    /// Something false counted here, or was written here.
    was_fooled: bool,
    heard: Vec<String>,
}
impl<'a> Party<'a> {
    fn new(member: Member<'a>, given: &Ledger, right: &'a Ledger) -> Self {
        let Member { g, id, log, chain, p, group, .. } = member;
        let link = Link::new(g, id.device);
        let mut host = pair::host(g, id, log, &chain, p, group);
        host.ledger = given.clone();
        Self { host, link, right, is_out: false, was_fooled: false, heard: vec![] }
    }
    fn is_fooled(&self) -> bool {
        self.right.sight(Grown::point(&self.host.ledger)) != Sight::There
    }
    /// The owner reads the directory again, and compares it with someone else.
    fn mends(&mut self) {
        self.host.ledger = self.right.clone();
    }
    /// The channel does not go by the directory of this device.
    fn finds_out(&mut self) {
        self.is_out = !self.is_fooled();
        self.mends();
    }
    /// Whether there is something to send.
    fn announces(&mut self) -> bool {
        if self.is_out {
            return false;
        }
        match self.host.announce() {
            Ok(told) => {
                self.was_fooled |= told.is_some() && self.is_fooled();
                told.is_some()
            }
            Err(Error::Group(group::Error::Directory(Sight::Another { .. }))) => {
                self.finds_out();
                false
            }
            Err(other) => panic!("{other:?}"),
        }
    }
    fn removes(&mut self) -> bool {
        if self.is_out {
            return false;
        }
        let Some(out) = self.host.client().shut_out().unwrap().pop() else { return false };
        self.takes_out(&out);
        true
    }
    fn takes_out(&mut self, who: &DeviceId) {
        self.host.remove(who).unwrap();
        self.was_fooled |= self.is_fooled();
    }
    /// « Removing a device », until nothing is left to do.
    fn tends(&mut self) {
        self.reads();
        while self.announces() || self.removes() {
            self.host.flush_one(&self.link).unwrap().unwrap();
            self.reads();
        }
    }
    /// The log fits in one page.
    fn reads(&mut self) {
        if self.is_out {
            return;
        }
        self.host.fetch(&self.link);
        while let Some(refused) = self.consumes() {
            match refused {
                Error::Group(group::Error::Directory(Sight::Ahead)) => self.mends(),
                Error::Group(group::Error::Directory(Sight::Another { .. })) => self.finds_out(),
                Error::Stopped(group::Error::Directory(Sight::Another { .. })) => {
                    if self.is_fooled() {
                        self.mends();
                    } else {
                        let alone = self.host.client().oldest().unwrap().unwrap();
                        self.host.client().skip(alone.number).unwrap();
                    }
                }
                other => panic!("{other:?}"),
            }
            if self.is_out {
                return;
            }
        }
    }
    /// Up to an entry that it cannot judge, or to the last one.
    fn consumes(&mut self) -> Option<Error> {
        let Self { host, right, was_fooled, heard, .. } = self;
        let log = host.log.clone();
        loop {
            let step = host.client.as_mut().unwrap().consume(&host.ledger, |entry, read| {
                match read {
                    Read::Note(text) => heard.push(String::from_utf8(text).unwrap()),
                    Read::Control => {
                        let cited = Frame::read(&log, entry).unwrap().header.directory;
                        *was_fooled |= right.sight(cited) != Sight::There;
                    }
                    Read::Sent | Read::Worthless(_) => (),
                }
                Ok(())
            });
            match step {
                Ok(Some(())) => (),
                Ok(None) => return None,
                Err(why) => return Some(why),
            }
        }
    }
}

/// Answers how many devices have to come back.
fn play(stage: &Stage, order: Order) -> usize {
    let Stage { crowd, right, wrong } = stage;
    let g = &crowd.g;
    let Pair { log, chain, a, first, b, second } = pair(g);
    crowd.open(&log);
    let member =
        |who, group| Member::new(g, crowd.id(who), &g.ledger, &log, chain.position(), group);
    let (mut alice, mut bob) = (member(0, (a, first)), member(1, (b, second)));
    let mut laptop = alice.let_in(crowd.id(LAPTOP));
    for one in [&mut alice, &mut bob, &mut laptop] {
        one.read();
    }
    let policy = changed(&crowd.laptop, &laptop.group, |policy| {
        policy.name = "by-the-laptop".to_owned().try_into().unwrap();
    });
    let at = now(&laptop.ledger);
    let change = laptop.group.change_policy(&laptop.p, &laptop.id, at, &policy).unwrap();
    let change = laptop.sign(Detail::Change, change);

    let given = order
        .fooled
        .map(|is_fooled| if is_fooled { &wrong[order.line] } else { &right[order.known - 1] });
    let mut all = [Party::new(alice, given[0], &right[1]), Party::new(bob, given[1], &right[1])];
    for who in order.announce {
        assert!(all[*who].announces());
    }
    let mut first = order.announce;
    if first.is_empty() {
        all[0].takes_out(&crowd.laptop.id);
        first = &[0];
    }
    for (i, who) in first.iter().enumerate() {
        let one = &mut all[*who];
        one.host.flush_one(&one.link).unwrap().unwrap();
        if i == 0 && order.changes {
            laptop.post(&change);
        }
    }
    for one in &mut all {
        if order.reads {
            one.reads();
        }
        one.mends();
    }
    // The first one has not read what the second one did.
    for who in [0, 1, 0] {
        all[who].tends();
    }

    let mut hears = false;
    for one in &mut all {
        // Nothing is asked of who was not fooled, and nobody goes on alone.
        assert_eq!(one.is_out, one.was_fooled, "{order:?}");
        if one.is_out {
            continue;
        }
        assert!(!one.host.client().members().unwrap().contains(&crowd.laptop.id), "{order:?}");
        if hears {
            one.reads();
            assert_eq!(one.heard, ["the last word"], "{order:?}");
        } else {
            one.host.queue(b"the last word").unwrap();
            one.host.flush_one(&one.link).unwrap().unwrap();
            hears = true;
        }
    }
    all.iter().filter(|one| one.is_out).count()
}

#[test]
fn whoever_goes_on_is_with_the_others() {
    let (all, stage) = (orders(), Stage::new());
    let (next, out) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                while let Some(order) = all.get(next.fetch_add(1, Relaxed)) {
                    out.fetch_add(play(&stage, *order), Relaxed);
                }
            });
        }
    });
    // Those who wrote by a false directory, and those who read that before their owner found out.
    assert_eq!((all.len(), out.into_inner()), (128, 120));
}
