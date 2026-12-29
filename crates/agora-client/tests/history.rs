//! Histories drawn from a seed, with a host that follows `docs/client.md` and nothing
//! else. The relay is honest; its servers lag, its answers get lost, the host dies.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_client::{Error, Read};
use agora_contract::{
    frame::Detail,
    ids::RequestId,
    relay::{Code, Progress},
};
use common::Grown;
use pair::{Host, Link, both};
use std::collections::BTreeMap;

struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// What the host keeps on its own disk.
#[derive(Default)]
struct Kept {
    /// Its texts in order, each with its request until the log shows it.
    mine: Vec<(String, Option<RequestId>, bool)>,
    /// The notes of others, under their number.
    heard: BTreeMap<u64, String>,
}
impl Kept {
    /// The host dies. An identifier that it does not know when it comes back is the
    /// one of the call to `queue` that was interrupted.
    fn die(&mut self, bob: &mut Host) {
        bob.reopen();
        let waiting = bob.client().waiting().unwrap();
        let known = |r: &RequestId| self.mine.iter().any(|(_, id, _)| id.as_ref() == Some(r));
        let lost: Vec<_> = waiting.iter().filter(|r| !known(r)).cloned().collect();
        assert!(lost.len() <= 1);
        if let Some(lost) = lost.into_iter().next() {
            let waits = |id: &RequestId| waiting.contains(id);
            let gone =
                |m: &&mut (_, Option<RequestId>, bool)| !m.2 && !m.1.as_ref().is_some_and(waits);
            self.mine.iter_mut().find(gone).unwrap().1 = Some(lost);
        }
    }
    /// Queue the texts whose request neither waits nor came back, in their order.
    fn queue(&mut self, bob: &mut Host, dice: &mut Dice) {
        let waiting = bob.client().waiting().unwrap();
        for (text, id, back) in &mut self.mine {
            if *back || id.as_ref().is_some_and(|id| waiting.contains(id)) {
                continue;
            }
            match bob.queue(text.as_bytes()) {
                Ok(_) if dice.roll(8) == 0 => return self.die(bob),
                Ok(request) => *id = Some(request),
                Err(Error::Pending) => return,
                Err(other) => panic!("{other:?}"),
            }
        }
    }
    fn consume(&mut self, bob: &mut Host, link: &Link, dice: &mut Dice) {
        loop {
            let dies = dice.roll(8) == 0;
            let client = bob.client.as_mut().unwrap();
            let step = client.consume(&bob.ledger, |entry, read| {
                match read {
                    Read::Note(text) => {
                        let text = String::from_utf8(text).unwrap();
                        self.heard.insert(entry.number.get(), text);
                    }
                    Read::Sent => {
                        let mut mine = self.mine.iter_mut();
                        mine.find(|m| m.1.as_ref() == Some(&entry.request)).unwrap().2 = true;
                    }
                    Read::Control | Read::Worthless(_) => (),
                }
                if dies { Err(Error::Transport) } else { Ok(()) }
            });
            match step {
                Ok(Some(())) => (),
                Ok(None) => return,
                Err(Error::Transport) => self.die(bob),
                Err(Error::Doubtful(_)) => bob.client().refetch(link).unwrap(),
                Err(other) => panic!("{other:?}"),
            }
        }
    }
    fn flush(&mut self, bob: &mut Host, link: &Link) {
        loop {
            match bob.client().flush_one(link) {
                Ok(Some(_)) => (),
                Err(Error::Stale(request)) => bob.client().withdraw(&request).unwrap(),
                Err(Error::Refused(why)) => {
                    assert_eq!(why.error_code, Code::StaleNote);
                    return;
                }
                Ok(None) | Err(Error::Pending | Error::Transport) => return,
                Err(other) => panic!("{other:?}"),
            }
        }
    }
}

fn history(seed: u64) {
    let g = Grown::new();
    let (mut alice, mut bob) = both(&g);
    let link = Link::new(&g, &g.member.id);
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (mut kept, mut said) = (Kept::default(), vec![]);
    for step in 0..30 {
        match dice.roll(10) {
            0 => kept.flush(&mut bob, &link),
            1 | 2 => {
                if dice.roll(3) == 0 {
                    link.twist(|page| {
                        page.entries.truncate(1);
                        let shown = page.entries.first().map(|slot| slot.number().into());
                        page.last = shown.unwrap_or_default();
                    });
                }
                let progress = bob.client().pull(&link).unwrap();
                kept.consume(&mut bob, &link, &mut dice);
                if progress == Progress::CaughtUp {
                    kept.queue(&mut bob, &mut dice);
                }
            }
            3..=5 => {
                kept.mine.push((format!("bob {step}"), None, false));
                kept.queue(&mut bob, &mut dice);
            }
            6 => {
                said.push(format!("alice {step}"));
                alice.say(said.last().unwrap().as_bytes());
            }
            7 => _ = alice.change(|p| p.name = format!("team-{step}").try_into().unwrap()),
            8 => _ = alice.post(Detail::Change, b"\0\x01\0\x02 not a commit".to_vec()),
            _ => link.lose.set(true),
        }
    }
    // Then nothing fails any more.
    link.lose.set(false);
    while kept.mine.iter().any(|m| !m.2) || bob.client().pull(&link).unwrap() != Progress::CaughtUp
    {
        kept.flush(&mut bob, &link);
        bob.client().pull(&link).unwrap();
        kept.consume(&mut bob, &link, &mut dice);
        kept.queue(&mut bob, &mut dice);
    }
    kept.consume(&mut bob, &link, &mut dice);
    alice.catch_up();
    let mine: Vec<_> = kept.mine.into_iter().map(|(text, ..)| text).collect();
    assert_eq!(alice.heard, mine, "what bob wrote, seed {seed}");
    let heard: Vec<_> = kept.heard.into_values().collect();
    assert_eq!(heard, said, "what alice wrote, seed {seed}");
    assert!(bob.client().waiting().unwrap().is_empty(), "seed {seed}");
}

/// `AGORA_SEED` and `AGORA_HISTORIES` draw others.
#[test]
fn nothing_is_lost_doubled_or_out_of_order() {
    let given = |name, or| std::env::var(name).map_or(or, |n| n.parse().unwrap());
    let from: u64 = given("AGORA_SEED", 1);
    std::thread::scope(|scope| {
        for seed in from..from + given("AGORA_HISTORIES", 3) {
            scope.spawn(move || history(seed));
        }
    });
}
