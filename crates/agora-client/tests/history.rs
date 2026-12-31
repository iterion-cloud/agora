//! Histories drawn from a seed, with a host that follows `docs/client.md` and nothing
//! else. The relay lags, loses answers and tells at most one lie; the host dies. Then
//! all is honest, and the channel must work with nothing lost, doubled or out of order.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod pair;
use agora_client::{Dropped, Error, Read};
use agora_contract::{frame::Detail, ids::RequestId, relay::Progress};
use agora_core::{directory::Sight, group};
use common::Grown;
use pair::{
    Dice, Host, Link, Peer, both, changed,
    lie::{LIES, Lie, Lie::*},
    revoke, turned,
};

#[derive(PartialEq, Clone, Copy, Debug)]
enum Fate {
    Mine,
    Sent,
    /// Written down before `abandon` is called.
    Cancelled,
}
#[derive(Debug)]
struct Text {
    text: String,
    id: Option<RequestId>,
    fate: Fate,
}
/// The host, with what it keeps on its own disk.
struct Run<'a> {
    g: &'a Grown,
    host: Host<'a>,
    link: Link<'a>,
    dice: Dice,
    lie: Option<Lie>,
    /// The relay refuses twice for good, as when its ceiling is lower for a while.
    again: bool,
    administers: bool,
    mine: Vec<Text>,
    /// The notes of the peer, with their number.
    heard: Vec<(u64, String)>,
    dies: bool,
    trace: Vec<String>,
}
impl Run<'_> {
    fn note(&mut self, what: String) {
        self.trace.push(what.chars().take(100).collect());
    }
    fn dies(&mut self) -> bool {
        self.dies && self.dice.roll(8) == 0
    }
    /// An identifier that the host does not know when it comes back is the one of the
    /// call to `queue` that was interrupted.
    fn die(&mut self) {
        self.note("dies".to_owned());
        self.host.reopen();
        let waiting = self.host.client().waiting().unwrap();
        let known = |r: &RequestId| self.mine.iter().any(|m| m.id.as_ref() == Some(r));
        let lost: Vec<_> = waiting.iter().filter(|r| !known(r)).cloned().collect();
        assert!(lost.len() <= 1);
        if let Some(lost) = lost.into_iter().next() {
            let waits = |m: &Text| m.id.as_ref().is_some_and(|id| waiting.contains(id));
            let next = self.mine.iter_mut().find(|m| m.fate == Fate::Mine && !waits(m));
            next.unwrap().id = Some(lost);
        }
        for m in &self.mine {
            if m.fate == Fate::Cancelled && m.id.as_ref().is_some_and(|id| waiting.contains(id)) {
                self.host
                    .client
                    .as_mut()
                    .unwrap()
                    .abandon(m.id.as_ref().unwrap(), Dropped::Recalled)
                    .unwrap();
            }
        }
    }
    /// Queue the texts whose request neither waits nor came back, in their order.
    fn queue(&mut self) {
        let waiting = self.host.client().waiting().unwrap();
        for i in 0..self.mine.len() {
            let m = &self.mine[i];
            if m.fate != Fate::Mine || m.id.as_ref().is_some_and(|id| waiting.contains(id)) {
                continue;
            }
            match self.host.queue(m.text.as_bytes()) {
                Ok(_) if self.dies() => return self.die(),
                Ok(request) => self.mine[i].id = Some(request),
                Err(Error::Group(group::Error::Revoked)) => return self.remove(),
                Err(Error::Pending | Error::Group(group::Error::Pending)) => return,
                Err(other) => panic!("{other:?}"),
            }
            self.note(format!("queued {}", self.mine[i].text));
        }
    }
    fn remove(&mut self) {
        let Some(target) = self.host.client().shut_out().unwrap().pop() else {
            return match self.host.announce() {
                Ok(_) | Err(Error::Pending) => (),
                Err(other) => panic!("{other:?}"),
            };
        };
        match self.host.remove(&target) {
            Ok(_) if self.dies() => self.die(),
            Ok(_) => self.note("removes".to_owned()),
            Err(Error::Pending | Error::Group(group::Error::Pending)) => (),
            Err(other) => panic!("{other:?}"),
        }
    }
    fn flush(&mut self) {
        loop {
            // An administrator is told the lie about a change.
            let about = !self.administers || self.host.client().waiting_change().unwrap().is_some();
            let armed = self.lie.filter(|lie| about && !lie.is_on_a_page());
            if let Some(lie) = armed {
                let page = self.g.world.page(&self.g.admin.id, &self.host.log, 0).unwrap();
                let (status, body) = lie.answer(page.len() as u64);
                self.link.answer(status, &body);
                self.link.taken.set(lie.is_after_the_fact());
            }
            let sent = self.host.flush_one(&self.link);
            if armed.is_some() && self.link.told() {
                self.note(format!("a lie: {armed:?}"));
                self.lie = self.lie.filter(|_| std::mem::take(&mut self.again));
            }
            self.note(format!("flush: {sent:?}"));
            match sent {
                Ok(Some(_)) => (),
                Err(Error::Stale(request)) => self.host.client().withdraw(&request).unwrap(),
                Err(Error::Declined(request, _)) => {
                    // At once, or later with the rest.
                    if self.dice.roll(2) == 0 {
                        self.read();
                    }
                    match self.host.client().withdraw(&request) {
                        // The log had it, or was not read to its end, or the host died.
                        Ok(()) | Err(Error::NotWaiting | Error::Pending | Error::NotRefused) => (),
                        Err(other) => panic!("{other:?}"),
                    }
                    return;
                }
                Err(Error::Group(group::Error::Revoked)) => return self.remove(),
                Ok(None)
                | Err(Error::Refused(_) | Error::Pending | Error::Transport | Error::Protocol) => {
                    return;
                }
                Err(other) => panic!("{other:?}"),
            }
        }
    }
    fn consume(&mut self) {
        loop {
            let dies = self.dies();
            let client = self.host.client.as_mut().unwrap();
            let (mine, heard, trace) = (&mut self.mine, &mut self.heard, &mut self.trace);
            let step = client.consume(&self.host.ledger, |entry, read| {
                let n = entry.number.get();
                trace.push(format!("{n}, a {}: {read:?}", entry.kind.as_str()));
                match read {
                    Read::Note(text) => heard.push((n, String::from_utf8(text).unwrap())),
                    Read::Sent => {
                        let mut mine = mine.iter_mut();
                        let m = mine.find(|m| m.id.as_ref() == Some(&entry.request)).unwrap();
                        if m.fate == Fate::Mine {
                            m.fate = Fate::Sent;
                        }
                    }
                    Read::Control | Read::Worthless(_) => (),
                }
                if dies { Err(Error::Transport) } else { Ok(()) }
            });
            match step {
                Ok(Some(())) => (),
                Ok(None) => return,
                Err(Error::Transport) => self.die(),
                Err(Error::Group(group::Error::Directory(Sight::Ahead))) => {
                    let before = self.host.ledger.position();
                    self.host.read_directory();
                    assert_ne!(before, self.host.ledger.position());
                }
                Err(other) => panic!("{other:?}"),
            }
        }
    }
    /// Read the log to its end. False when the relay shows less than it did.
    fn read(&mut self) -> bool {
        for _ in 0..99 {
            // It comes with the first answer about an entry, or with a later one.
            let now = self.dice.roll(2) == 0;
            if let Some(lie) = self.lie.filter(|lie| now && lie.is_on_a_page()) {
                let g = self.g;
                let after = self.host.client().position().unwrap().number.get();
                if !g.world.page(&g.admin.id, &self.host.log, after).unwrap().is_empty() {
                    self.link.twist(move |page| lie.twist(g, page));
                    self.note(format!("a lie: {lie:?}"));
                    self.lie = None;
                }
            }
            let progress = self.host.client().pull(&self.link);
            self.note(format!("pull: {progress:?}"));
            self.consume();
            match progress {
                Ok(Progress::More) | Err(Error::Emptied(_)) => (),
                Ok(progress) => return progress == Progress::CaughtUp,
                Err(other) => panic!("{other:?}"),
            }
        }
        panic!("the end never comes");
    }
}

impl Run<'_> {
    /// The person changes their mind about the oldest text that is not known as sent.
    fn cancel(&mut self) {
        let Some(m) = self.mine.iter_mut().find(|m| m.fate == Fate::Mine) else { return };
        m.fate = Fate::Cancelled;
        let (text, id) = (m.text.clone(), m.id.clone());
        self.note(format!("cancels {text}"));
        if self.dies() {
            return self.die();
        }
        if let Some(id) = id {
            match self.host.client().abandon(&id, Dropped::Recalled) {
                Ok(()) | Err(Error::NotWaiting) => (),
                Err(other) => panic!("{other:?}"),
            }
        }
    }
    fn change_policy(&mut self, peer: &mut Peer, name: String) {
        peer.catch_up();
        let policy = changed(&self.g.admin, &peer.group, |policy| {
            policy.name = name.try_into().unwrap();
        });
        match self.host.change_policy(&policy) {
            Ok(_) if self.dies() => self.die(),
            Ok(_) => self.note("changes the policy".to_owned()),
            // The peer has read a change that the host has not.
            Err(Error::Pending | Error::Group(_)) => (),
            Err(other) => panic!("{other:?}"),
        }
    }
    /// All is honest from here on. The owner believes the relay again when it asks.
    fn finish(&mut self) {
        self.dies = false;
        self.link.heal();
        self.note("--- honest".to_owned());
        self.mine.push(Text { text: "mine, the last".to_owned(), id: None, fate: Fate::Mine });
        let mut less = 0;
        for _ in 0..20 {
            self.flush();
            if self.read() {
                if self.mine.iter().all(|m| m.fate != Fate::Mine) {
                    return assert!(self.host.client().waiting().unwrap().is_empty());
                }
            } else {
                less += 1;
                if less == 3 {
                    self.note("forgets".to_owned());
                    self.host.client().forget().unwrap();
                }
            }
            self.queue();
        }
        panic!("blocked: {:?}", self.mine.last());
    }
}

const STEPS: u64 = 40;
fn history(seed: u64) {
    let g = Grown::new();
    let mut dice = Dice::new(seed);
    let administers = dice.roll(2) == 0;
    let (mut peer, host): (Peer, Host) = if administers {
        let (host, peer) = turned(&g);
        (peer, host)
    } else {
        both(&g)
    };
    // Every fourth history has an honest relay. A late lie has nobody to write after it.
    let (told, honest) = (LIES[seed as usize % LIES.len()], dice.roll(4) == 0);
    let when = if dice.roll(2) == 0 { STEPS - 1 } else { dice.roll(STEPS) };
    let link = Link::new(&g, host.id.device);
    let (mine, heard, trace) = (vec![], vec![], vec![]);
    let (lie, dies) = (None, true);
    let again = matches!(told, TooLarge | Closed | TakenTooLarge | TakenClosed);
    let again = again && dice.roll(2) == 0;
    let mut run =
        Run { g: &g, host, link, dice, lie, again, administers, mine, heard, dies, trace };
    run.note(format!("seed {seed}, {told:?}, administers {administers}"));
    let (mut said, mut agent) = (vec![], 0);
    let all = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for step in 0..STEPS {
            if step == when && !honest {
                run.lie = Some(told);
                if told == Acknowledged {
                    // Enough newer notes to leave this one far behind.
                    for n in 0..7 {
                        let text = format!("mine {step}.{n}");
                        run.mine.push(Text { text, id: None, fate: Fate::Mine });
                    }
                    run.queue();
                }
            }
            peer.catch_up();
            let whole = peer.group.shut_out().next().is_none();
            match run.dice.roll(14) {
                0 | 1 => run.flush(),
                2 | 3 => {
                    if run.dice.roll(4) == 0 {
                        run.link.twist(|page| {
                            page.entries.truncate(1);
                            let shown = page.entries.first().map(|slot| slot.number().into());
                            page.last = shown.unwrap_or_default();
                        });
                    }
                    if run.read() {
                        run.queue();
                    }
                }
                4..=6 => {
                    let text = format!("mine {step}");
                    run.mine.push(Text { text, id: None, fate: Fate::Mine });
                    run.queue();
                }
                7 if whole => {
                    said.push(format!("peer {step}"));
                    peer.say(said.last().unwrap().as_bytes());
                }
                8 => _ = peer.post(Detail::Change, b"\0\x01\0\x02 not a commit".to_vec()),
                9 => run.link.lose.set(true),
                10 => run.cancel(),
                _ if administers => run.change_policy(&mut peer, format!("name-{step}")),
                11 if whole => {
                    peer.change(|policy| policy.name = format!("name-{step}").try_into().unwrap());
                }
                12 | 13 => {
                    match agent {
                        0 => _ = peer.invite_agent(),
                        1 => {
                            revoke(&g, &mut peer.ledger, &g.machine.id);
                            peer.announce();
                        }
                        // The host does it too, and the first one counts.
                        2 if !whole => _ = peer.remove(&g.machine.id),
                        _ => continue,
                    }
                    agent += 1;
                }
                _ => (),
            }
        }
        run.finish();
    }));
    let trace = || run.trace.join("\n");
    if let Err(why) = all {
        println!("{}", trace());
        std::panic::resume_unwind(why);
    }
    peer.catch_up();
    let heard = |fate| {
        let of = run.mine.iter().filter(move |m| m.fate == fate).map(|m| m.text.clone());
        of.collect::<Vec<_>>()
    };
    let (sent, cancelled) = (heard(Fate::Sent), heard(Fate::Cancelled));
    let mut read = std::mem::take(&mut peer.heard);
    assert!(!read.iter().any(|one| one.starts_with("Mls")), "{read:?}\n{}", trace());
    for text in cancelled {
        let at = read.iter().position(|one| *one == text);
        at.map(|at| read.remove(at));
    }
    read.retain(|one| one.starts_with("mine"));
    if matches!(told, Acknowledged | TooLarge | Closed) {
        // The relay said that it took this note, or never would: it leaves again after
        // newer ones.
        read.sort_by_key(|one| sent.iter().position(|text| text == one));
    }
    assert_eq!(read, sent, "what the peer reads\n{}", trace());
    run.heard.dedup();
    let numbers = run.heard.iter().map(|(n, _)| *n);
    assert!(numbers.is_sorted_by(|a, b| a < b), "{}", trace());
    let heard: Vec<_> = run.heard.iter().map(|(_, text)| text.clone()).collect();
    assert_eq!(heard, said, "what the host reads\n{}", trace());
}

/// `AGORA_SEED` and `AGORA_HISTORIES` draw others.
#[test]
fn nothing_is_lost_doubled_or_out_of_order() {
    pair::histories(8, history);
}
