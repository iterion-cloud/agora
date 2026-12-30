//! Every member that reads the same log and the same directory reaches the same verdict
//! on every entry: `docs/frame.md`. First the rules one by one, then histories drawn
//! from a seed, where devices come in, leave, are revoked, and post from the outside.
#![cfg(unix)]
#[path = "../../agora-core/tests/common/mod.rs"]
mod common;
mod crowd;
mod pair;
use agora_awslc::AwsLc;
use agora_client::{Error, Provider};
use agora_contract::{
    directory::Target,
    frame::{Detail, Envelope, Header, Point},
    ids::{DeviceId, EntryNumber, LogId},
    policy::{Class, Writers},
    relay::{Append, Chain, Entry, Position, Progress, Slot},
};
use agora_core::{
    directory::{By, Ledger, Sight},
    frame::Author,
    group,
    keys::{Organisation, Pair as Keys},
};
use common::{Grown, kept, request};
use crowd::{AGENT, CAROL, Crowd, Invitation, Judged, LAPTOP, Member, NAMES};
use openmls::prelude::{
    BasicCredential, Capabilities, CredentialType, CredentialWithKey, ExtensionType, KeyPackage,
    Lifetime, MlsMessageOut,
};
use openmls_traits::{
    signatures::{Signer, SignerError},
    types::SignatureScheme,
};
use pair::{Dice, Host, Link, Pair, changed, now, pair, revoke};
use std::{collections::BTreeMap, sync::atomic::Ordering::Relaxed};

/// An hour is the margin that a key package has on the clock of its maker.
const LATE: i64 = -3700;
fn worthless(why: &str) -> Judged {
    Judged::Worthless(why.to_owned())
}
/// Alice without the client, Bob with it.
fn start(crowd: &Crowd) -> (Member<'_>, Host<'_>) {
    let Pair { log, chain, a, first, b, second } = pair(&crowd.g);
    crowd.open(&log);
    let (g, at) = (&crowd.g, chain.position());
    let host = pair::host(g, crowd.id(1), log.clone(), &chain, b, second);
    (Member::new(g, crowd.id(0), &g.ledger, &log, at, (a, first)), host)
}

/// Rule 6 of `docs/frame.md`, for the author of the change as for its readers.
#[test]
fn an_invitation_out_of_time_counts_for_nobody_and_blocks_nobody() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut carol = alice.let_in(crowd.id(CAROL));
    bob.read(&link);
    for ahead in [LATE, 85 * 24 * 3600] {
        let invited = alice.try_invite(crowd.id(AGENT)).unwrap();
        crowd.g.world.faults().ahead.store(ahead, Relaxed);
        alice.post(&alice.sign(Detail::Change, invited.change));
        crowd.g.world.faults().ahead.store(0, Relaxed);
        assert_eq!(alice.last(), worthless("Lifetime"));
        assert_eq!(carol.last(), worthless("Lifetime"));
        assert_eq!(bob.read(&link).1, ["Lifetime"]);
    }
    alice.say("everyone goes on");
    assert_eq!(bob.read(&link).1, ["everyone goes on"]);
    let mut agent = alice.let_in(crowd.id(AGENT));
    agent.say("in");
    assert_eq!(bob.read(&link).1, ["change", "welcome", "in"]);
}

/// The host stores a group whose first invitation is on its way.
#[test]
fn the_client_lets_go_of_its_own_change_when_it_counts_for_nothing() {
    let crowd = Crowd::new();
    let (mut alice, _) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.admin.id);
    let invited = alice.try_invite(crowd.id(AGENT)).unwrap();
    let invited = alice.sign(Detail::Change, invited.change);
    let mut host = pair::host(&crowd.g, alice.id, alice.log, &alice.chain, alice.p, alice.group);
    let early = host.queue(b"early");
    assert!(matches!(early, Err(Error::Group(group::Error::Pending))));
    crowd.g.world.faults().ahead.store(LATE, Relaxed);
    crowd.g.world.post(&crowd.g.admin.id, &host.log, &invited).unwrap();
    assert_eq!(host.read(&link).1, ["Lifetime"]);
    host.queue(b"goes on").unwrap();
}

struct Signing<'a>(&'a agora_core::keys::Pair);
impl Signer for Signing<'_> {
    fn sign(&self, data: &[u8]) -> Result<Vec<u8>, SignerError> {
        self.0.seed.sign(&AwsLc, data).map_err(|_| SignerError::SigningError)
    }
    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::MLDSA87
    }
}
/// A member that never makes a change keeps the key it came in with.
#[test]
fn an_old_member_keeps_nobody_out() {
    let crowd = Crowd::new();
    let (mut alice, _) = start(&crowd);
    // The key of the laptop is valid for a moment, and the relay takes the change in time.
    let (p, laptop) = (Provider::default(), crowd.id(LAPTOP));
    let clock = || std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    let end = clock() + 3;
    let credential = CredentialWithKey {
        credential: BasicCredential::new(laptop.device.as_str().as_bytes().to_vec()).into(),
        signature_key: laptop.pair.key.as_bytes().to_vec().into(),
    };
    let capabilities = Capabilities::builder()
        .ciphersuites(vec![group::SUITE])
        .extensions([0xfa60, 0xfa61].map(ExtensionType::Unknown).to_vec())
        .credentials(vec![CredentialType::Basic])
        .build();
    let package = KeyPackage::builder()
        .leaf_node_capabilities(capabilities)
        .key_package_lifetime(Lifetime::init(end - 3600, end))
        .build(group::SUITE, &p, &Signing(laptop.pair), credential)
        .unwrap();
    let package = MlsMessageOut::from(package.into_key_package()).to_bytes().unwrap();
    let at = now(&alice.ledger);
    let (change, _) = alice.group.invite(&alice.p, &alice.id, at, laptop.device, &package).unwrap();
    crowd.g.world.faults().ahead.store(-1800, Relaxed);
    alice.post(&alice.sign(Detail::Change, change));
    crowd.g.world.faults().ahead.store(0, Relaxed);
    assert_eq!(alice.last(), Judged::Counts(None));
    while clock() < end {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mut agent = alice.let_in(crowd.id(AGENT));
    agent.say("in");
    assert_eq!(alice.last(), Judged::Counts(Some("in".to_owned())));
}

/// Neither the time of an entry nor its place in the log is signed. One false page must
/// not leave this device alone in its group.
#[test]
fn one_false_page_changes_no_verdict() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut carol = alice.let_in(crowd.id(CAROL));
    alice.let_in(crowd.id(AGENT));
    carol.read();
    bob.read(&link);
    // An invitation comes too early for its key, and one page gives it a later time.
    let invited = alice.try_invite(crowd.id(LAPTOP)).unwrap();
    crowd.g.world.faults().ahead.store(LATE, Relaxed);
    alice.post(&alice.sign(Detail::Change, invited.change));
    crowd.g.world.faults().ahead.store(0, Relaxed);
    assert_eq!(alice.last(), worthless("Lifetime"));
    link.twist(|page| {
        let Slot::Entry(entry) = &mut page.entries[0] else { unreachable!() };
        entry.time = (entry.time.get() + 7200).try_into().unwrap();
    });
    assert_eq!(bob.read(&link).1, ["Lifetime"]);

    // Two members remove the same device. One page leaves the first removal out, or
    // puts it after the second one.
    let agent = &crowd.g.machine.id;
    revoke(&crowd.g, &mut alice.ledger, agent);
    alice.announce();
    carol.read();
    let changes = [&mut alice, &mut carol].map(|member| {
        let at = now(&member.ledger);
        let change = member.group.remove(&member.p, &member.id, at, agent).unwrap();
        member.sign(Detail::Change, change)
    });
    alice.post(&changes[0]);
    carol.post(&changes[1]);
    for swapped in [false, true] {
        link.twist(move |page| {
            let from = page.entries[0].number().get();
            // The announcement comes first.
            page.entries[1..].reverse();
            if !swapped {
                page.entries.pop();
                page.last = (page.last.get() - 1).try_into().unwrap();
            }
            for (slot, n) in page.entries.iter_mut().zip(from..) {
                let Slot::Entry(entry) = slot else { unreachable!() };
                entry.number = common::at(n);
            }
        });
        assert_eq!(bob.client().pull(&link).unwrap(), Progress::More);
    }
    assert_eq!(bob.read(&link).1, ["revocation", "change", "PastEpoch"]);
    alice.read();
    alice.say("everyone goes on");
    assert_eq!(carol.last(), Judged::Counts(Some("everyone goes on".to_owned())));
    assert_eq!(bob.read(&link).1, ["everyone goes on"]);
}

/// The key of the organisation was replaced. Its new directory is in the same log, with
/// the same people, and the owners do not compare the new fingerprint on the same day.
#[test]
fn a_channel_keeps_the_directory_that_it_was_made_under() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let g = &crowd.g;
    let link = Link::new(g, &g.member.id);
    let new = Organisation(Keys::generate(&AwsLc).unwrap());
    let mut other = Ledger::new(new.0.key.fingerprint(), g.log.clone());
    for line in g.world.page(&g.admin.id, &g.log, 0).unwrap() {
        assert!(other.read(&line, &AwsLc).is_err());
    }
    let of = &g.admin.id;
    kept(other.start(&AwsLc, of, &new, vec![]), &g.world, &mut other, of);
    for (who, own, code) in [
        (&g.admin_person, &g.admin, &g.admin_code),
        (&g.member_person, &g.member, &g.member_code),
        (&crowd.carol_person, &crowd.carol, &common::code()),
    ] {
        kept(other.enrol(&AwsLc, of, &new, who, own, code), &g.world, &mut other, of);
    }
    let stops = Judged::Stops(format!("{:?}", another(&other)));

    // Whoever follows the new one neither writes nor judges with it.
    let old = std::mem::replace(&mut bob.ledger, other.clone());
    let written = bob.queue(b"no");
    assert!(matches!(written, Err(Error::Group(why)) if why == another(&other)));
    alice.directory();
    alice.say("under the old one");
    alice.post(&alice.sign(Detail::Checkpoint, vec![]));
    bob.fetch(&link);
    let read = bob.consume();
    assert!(matches!(read, Err(Error::Stopped(why)) if why == another(&other)));
    let before = std::mem::replace(&mut alice.ledger, other.clone());
    let refused = alice.try_invite(crowd.id(CAROL)).map(|_| ());
    assert_eq!(refused, Err(another(&other)));
    alice.ledger = before;
    alice.read();
    bob.ledger = old;
    bob.read_directory();
    assert_eq!(bob.read(&link).1, ["under the old one", "checkpoint"]);

    // Nor does a newcomer come in with it.
    let invited = alice.try_invite(crowd.id(CAROL)).unwrap();
    let change = alice.post(&alice.sign(Detail::Change, invited.change.clone()));
    alice.read();
    let joined = alice.welcome(invited, &change, &other).map(|_| ());
    assert_eq!(joined, Err(another(&other)));
    alice.read();
    alice.post(&alice.sign(Detail::Checkpoint, vec![]));
    alice.ledger = other;
    assert_eq!(alice.last(), stops);
}
fn another(ledger: &Ledger) -> group::Error {
    group::Error::Directory(Sight::Another { mine: ledger.position().digest })
}

/// A change cites at least the lines that the last one did, and so does whoever announces a
/// revocation.
#[test]
fn the_directory_of_the_last_change_is_the_least_that_counts() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut laptop = alice.let_in(crowd.id(LAPTOP));
    let older = Grown::point(&laptop.ledger);
    let renames = |member: &mut Member, by, name: &str| {
        let policy = changed(by, &member.group, |policy| {
            policy.name = name.to_owned().try_into().unwrap();
        });
        let Member { group, p, id, ledger, .. } = member;
        group.change_policy(p, id, now(ledger), &policy).unwrap()
    };
    // A device that is not in this channel.
    revoke(&crowd.g, &mut alice.ledger, &crowd.tablet.id);
    let change = renames(&mut alice, &crowd.g.admin, "later");
    alice.post(&alice.sign(Detail::Change, change));
    assert_eq!(alice.last(), Judged::Counts(None));
    laptop.read();
    let before = group::Snapshot::new(&laptop.ledger, older).unwrap();
    let announced = laptop.group.unannounced(&laptop.id, before);
    assert_eq!(announced, Err(group::Error::OlderDirectory));
    // It administers too, and nothing else is wrong with its change.
    let change = renames(&mut laptop, &crowd.laptop, "older");
    laptop.post(&laptop.sign_at(older, Detail::Change, change));
    assert_eq!(alice.last(), worthless("OlderDirectory"));
    assert_eq!(bob.read(&link).1.last().unwrap(), "OlderDirectory");
}

/// Carol comes in after the laptop was shut out, and has not read that.
#[test]
fn a_device_shut_out_writes_for_nobody_and_makes_nobody_wait() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    let mut laptop = alice.let_in(crowd.id(LAPTOP));
    laptop.read();
    let mut tip = crowd.g.ledger.clone();
    revoke(&crowd.g, &mut tip, &crowd.g.machine.id);
    laptop.ledger = tip.clone();
    let statement = Grown::point(&tip).number;
    let truth = laptop.sign(Detail::Revocation { statement }, vec![]);
    revoke(&crowd.g, &mut tip, laptop.id.device);
    let absent = || Point { number: common::at(999), ..Grown::point(&tip) };
    let nowhere = laptop.sign_at(absent(), Detail::Checkpoint, vec![]);

    // The directory that lets Carol in must show what the log announced.
    let old = alice.ledger.clone();
    alice.announce();
    // The log is enough to refuse it, even when it cites a line that nobody has.
    laptop.post(&laptop.sign_at(absent(), Detail::Checkpoint, vec![]));
    assert_eq!(alice.last(), worthless("Revoked"));
    let fresh = std::mem::replace(&mut alice.ledger, old.clone());
    alice.remove(laptop.id.device);
    let refused = alice.try_invite(crowd.id(CAROL)).map(|_| ());
    assert_eq!(refused, Err(group::Error::OlderDirectory));
    alice.ledger = fresh;
    let invited = alice.try_invite(crowd.id(CAROL)).unwrap();
    let older = alice.sign_at(Grown::point(&old), Detail::Change, invited.change);
    let older = alice.post(&older);
    assert_eq!(bob.read(&link).1.last().unwrap(), "OlderDirectory");
    alice.group.drop_change(&alice.p).unwrap();
    alice.pass(&older);

    let mut carol = alice.let_in(crowd.id(CAROL));
    bob.read(&link);
    for entry in [&truth, &nowhere] {
        laptop.post(entry);
        assert_eq!(alice.last(), worthless("Revoked"));
        assert_eq!(carol.last(), worthless("Revoked"));
        assert_eq!(bob.read(&link).1, ["Revoked"]);
    }
    carol.say("in");
    assert_eq!(bob.read(&link).1, ["in"]);
}

/// The members refuse this change. The newcomer has read enough to do so too.
#[test]
fn a_device_shut_out_lets_nobody_in() {
    let crowd = Crowd::new();
    let (mut alice, _) = start(&crowd);
    let mut laptop = alice.let_in(crowd.id(LAPTOP));
    laptop.read();
    let mut tip = crowd.g.ledger.clone();
    revoke(&crowd.g, &mut tip, laptop.id.device);
    alice.announce();
    alice.remove(laptop.id.device);
    // It keeps the group that it had, and the log goes on without it.
    let read = laptop.chain.position().number.get();
    for e in crowd.g.world.page(laptop.id.device, &laptop.log, read).unwrap() {
        laptop.pass(&e);
    }
    let invited = laptop.try_invite(crowd.id(CAROL)).unwrap();
    let change = laptop.post(&laptop.sign(Detail::Change, invited.change.clone()));
    assert_eq!(laptop.last(), Judged::Counts(None));
    assert_eq!(alice.last(), worthless("Revoked"));
    let joined = laptop.welcome(invited, &change, &tip).map(|_| ());
    assert_eq!(joined, Err(group::Error::Revoked));
    alice.read();
    let mut carol = alice.let_in(crowd.id(CAROL));
    carol.say("in");
    assert_eq!(alice.last(), Judged::Counts(Some("in".to_owned())));
}

/// `docs/frame.md`: a request to come in serves a device that is out.
#[test]
fn a_member_does_not_ask_to_come_in() {
    let crowd = Crowd::new();
    let (mut alice, mut bob) = start(&crowd);
    let link = Link::new(&crowd.g, &crowd.g.member.id);
    for (who, judged) in [(0, worthless("Invitation")), (CAROL, Judged::Counts(None))] {
        ask(&crowd, &alice.log, who, &alice.ledger);
        assert_eq!(alice.last(), judged, "{}", NAMES[who]);
    }
    assert_eq!(bob.read(&link).1, ["Invitation", "join"]);
}
fn sign(
    crowd: &Crowd,
    log: &LogId,
    who: usize,
    ledger: &Ledger,
    (detail, cites): (Detail, Position),
) -> Entry {
    let (id, request) = (crowd.id(who), request());
    let env = Envelope { log, device: id.device, request: &request, cites };
    let author = Author { device: id.device, key: &id.pair.seed };
    let header = Header { directory: Grown::point(ledger), detail };
    let append = author.sign(&AwsLc, env, &header, vec![]).unwrap();
    crowd.g.world.post(id.device, log, &append).unwrap()
}
fn ask(crowd: &Crowd, log: &LogId, who: usize, ledger: &Ledger) {
    sign(crowd, log, who, ledger, (Detail::Join, Chain::start(log).position()));
}

struct Held<'a> {
    author: usize,
    append: Append,
    invited: Option<(usize, Invitation<'a>)>,
}
struct Story<'a> {
    crowd: &'a Crowd,
    log: LogId,
    dice: Dice,
    members: BTreeMap<usize, Member<'a>>,
    stopped: Vec<usize>,
    held: Vec<Held<'a>>,
    /// The directory after each line, and the lines that revoke.
    past: Vec<Ledger>,
    lines: Vec<EntryNumber>,
    /// The first verdict on each entry.
    seen: BTreeMap<u64, (usize, Judged)>,
    trace: Vec<String>,
    came_in: usize,
}
impl<'a> Story<'a> {
    fn new(crowd: &'a Crowd, seed: u64) -> Self {
        let Pair { log, chain, a, first, b, second } = pair(&crowd.g);
        crowd.open(&log);
        let member = |who, p, group| {
            let (g, at) = (&crowd.g, chain.position());
            (who, Member::new(g, crowd.id(who), &g.ledger, &log, at, (p, group)))
        };
        let members = [member(0, a, first), member(1, b, second)].into();
        Self {
            crowd,
            log,
            dice: Dice::new(seed),
            members,
            stopped: vec![],
            held: vec![],
            past: vec![crowd.g.ledger.clone()],
            lines: vec![],
            seen: BTreeMap::new(),
            trace: vec![format!("seed {seed}")],
            came_in: 0,
        }
    }
    fn note(&mut self, who: usize, what: impl std::fmt::Display) {
        self.trace.push(format!("{} {what}", NAMES[who]));
    }
    /// Reads the log to its end. A device that was removed is out from there.
    fn read(&mut self, who: usize) {
        let Some(member) = self.members.get_mut(&who) else { return };
        for (n, judged) in member.read() {
            if !matches!(judged, Judged::Counts(_)) {
                self.note(who, format!("judges {n}: {judged:?}"));
            }
            if judged == Judged::Stops("Removed".to_owned()) {
                self.members.remove(&who);
                return;
            }
            if let Judged::Stops(_) = judged {
                self.stopped.push(who);
            }
            let (first, same) = self.seen.entry(n).or_insert_with(|| (who, judged.clone()));
            assert_eq!(
                same.class(),
                judged.class(),
                "entry {n}: {} says {same:?}, {} says {judged:?}\n{}",
                NAMES[*first],
                NAMES[who],
                self.trace.join("\n")
            );
        }
        assert!(self.stopped.is_empty(), "nobody lies here\n{}", self.trace.join("\n"));
    }
    fn send(&mut self, held: Held<'a>) {
        if self.dice.roll(3) == 0 {
            self.note(held.author, "waits");
            self.held.push(held);
        } else {
            self.land(held);
        }
    }
    fn land(&mut self, Held { author, append, invited }: Held<'a>) {
        let faults = self.crowd.g.world.faults();
        if invited.is_some() && self.dice.roll(4) == 0 {
            faults.ahead.store(LATE, Relaxed);
        }
        let id = self.crowd.id(author).device;
        let log = self.log.clone();
        let entry = self.crowd.g.world.post(id, &log, &append);
        faults.ahead.store(0, Relaxed);
        let Ok(entry) = entry else { return self.note(author, "comes too late") };
        self.note(author, format!("posts {}, a {}", entry.number.get(), entry.kind.as_str()));
        let Some((guest, invited)) = invited else { return };
        self.read(author);
        let counts = matches!(self.seen.get(&entry.number.get()), Some((_, Judged::Counts(_))));
        let Some(host) = self.members.get_mut(&author).filter(|_| counts) else { return };
        // The newcomer reads on when an entry cites more than it has read.
        let cited = host.ledger.position().number.get();
        let far = |ledger: &&Ledger| ledger.position().number.get() >= cited;
        let known: Vec<_> = self.past.iter().filter(far).collect();
        let ledger = known[self.dice.roll(known.len() as u64) as usize].clone();
        match host.welcome(invited, &entry, &ledger) {
            Ok(member) => {
                self.members.insert(guest, member);
                self.came_in += 1;
                self.note(guest, format!("comes in at {}", entry.number.get()));
            }
            // The directory revoked its host since. The welcome may even cite that line.
            Err(why) => {
                assert!(matches!(why, group::Error::Revoked | group::Error::Identity), "{why:?}");
                self.note(guest, "stays out");
            }
        }
    }
    fn step(&mut self) {
        let crowd = self.crowd;
        let all: Vec<_> = self.members.keys().copied().collect();
        let who = all[self.dice.roll(all.len() as u64) as usize];
        let any = self.dice.roll(6) as usize;
        let what = self.dice.roll(17);
        if (3..10).contains(&what) {
            self.read(who);
        }
        let Some(member) = self.members.get_mut(&who) else { return };
        let (at, mut invited) = (now(&member.ledger), None);
        let prepared = match what {
            0..=2 => return self.read(who),
            3 | 4 => {
                let Ok(append) = member.try_say("a note") else { return };
                return self.send(Held { author: who, append, invited });
            }
            5 | 6 => {
                if all.contains(&any) {
                    return;
                }
                let Ok(one) = member.try_invite(crowd.id(any)) else { return };
                let append = member.sign(Detail::Change, one.change.clone());
                invited = Some((any, one));
                return self.send(Held { author: who, append, invited });
            }
            7 | 8 => {
                let target = member.group.shut_out().next();
                let target = target.unwrap_or_else(|| crowd.id(any).device.clone());
                member.group.remove(&member.p, &member.id, at, &target)
            }
            9 => {
                let signer = match who {
                    0 => &crowd.g.admin,
                    LAPTOP => &crowd.laptop,
                    _ => return,
                };
                let turn = self.dice.roll(4);
                let policy = changed(signer, &member.group, |policy| match turn {
                    0 => policy.writers = Writers::Everyone,
                    1 => policy.writers = Writers::People,
                    2 => policy.class = Class::Restricted,
                    _ => policy.class = Class::Internal,
                });
                member.group.change_policy(&member.p, &member.id, at, &policy)
            }
            10 => return self.revoke(any),
            11 | 12 => return self.outsider(),
            13 => return member.directory(),
            // Whoever learns of a revocation posts it.
            14 | 15 => {
                let told = member.ledger.position().number.get();
                let Some(line) = self.lines.iter().rfind(|line| line.get() <= told) else { return };
                let append = member.sign(Detail::Revocation { statement: *line }, vec![]);
                return self.send(Held { author: who, append, invited });
            }
            _ if self.held.is_empty() => return,
            _ => {
                let i = self.dice.roll(self.held.len() as u64) as usize;
                let held = self.held.remove(i);
                return self.land(held);
            }
        };
        let Ok(change) = prepared else { return };
        let append = member.sign(Detail::Change, change);
        self.send(Held { author: who, append, invited });
    }
    fn revoke(&mut self, any: usize) {
        let g = &self.crowd.g;
        let target = match self.dice.roll(8) {
            0 => Target::Person(self.crowd.carol_person.clone()),
            1 => Target::Agent(g.agent.clone()),
            // Someone stays to go on.
            _ if any == 0 => return,
            _ => Target::Device(self.crowd.id(any).device.clone()),
        };
        let mut tip = self.past.last().unwrap().clone();
        let line = tip.revoke(&AwsLc, &g.admin.id, By::Organisation(&g.organisation), target);
        if line.is_ok() {
            kept(line, &g.world, &mut tip, &g.admin.id);
            self.lines.push(Grown::point(&tip).number);
            self.trace.push(format!("line {} revokes", tip.position().number.get()));
            self.past.push(tip);
        }
    }
    /// Any device signs, from any directory that it may have read: often one that was
    /// revoked since.
    fn outsider(&mut self) {
        let active = |ledger: &Ledger, id: &DeviceId| {
            ledger.device(id, Grown::point(ledger).number).is_some()
        };
        let (tip, any) = (self.past.last().unwrap(), self.dice.roll(6) as usize);
        let gone: Vec<_> = (0..6).filter(|who| !active(tip, self.crowd.id(*who).device)).collect();
        let who = if gone.is_empty() { any } else { gone[any % gone.len()] };
        let known = self.past.iter().rposition(|l| active(l, self.crowd.id(who).device)).unwrap();
        let ledger = self.past[self.dice.roll(known as u64 + 1) as usize].clone();
        let log = self.log.clone();
        let mut end = Chain::start(&log);
        for e in self.crowd.g.world.page(self.crowd.id(0).device, &log, 0).unwrap() {
            end.read(&e).unwrap();
        }
        let told = |line: &&EntryNumber| line.get() <= ledger.position().number.get();
        let what = match (self.dice.roll(4), self.lines.iter().rfind(told)) {
            (0, _) => (Detail::Join, Chain::start(&log).position()),
            (1, _) | (_, None) => (Detail::Checkpoint, end.position()),
            (_, Some(line)) => (Detail::Revocation { statement: *line }, end.position()),
        };
        let entry = sign(self.crowd, &log, who, &ledger, what);
        self.note(who, format!("signs {}, a {}", entry.number.get(), entry.kind.as_str()));
    }
    /// Whoever can still write is read by all the others.
    fn end(mut self) -> usize {
        for held in std::mem::take(&mut self.held) {
            self.land(held);
        }
        let all: Vec<_> = self.members.keys().copied().collect();
        all.iter().for_each(|who| self.read(*who));
        for who in self.members.keys().copied().collect::<Vec<_>>() {
            // It may learn from the note of another one that it was removed.
            let Some(member) = self.members.get_mut(&who) else { continue };
            let note = match member.try_say(NAMES[who]) {
                Ok(note) => note,
                // It is out, or may not write, or waits for a removal or for its change.
                Err(why) => {
                    use group::Error::{Identity, Pending, Policy, Removed, Revoked};
                    let known = matches!(why, Identity | Pending | Policy | Removed | Revoked);
                    assert!(known, "{why:?}\n{}", self.trace.join("\n"));
                    continue;
                }
            };
            let n = member.post(&note).number.get();
            for reader in self.members.keys().copied().collect::<Vec<_>>() {
                self.read(reader);
            }
            assert!(matches!(self.seen[&n].1, Judged::Counts(_)), "{}", self.trace.join("\n"));
        }
        self.came_in
    }
}

/// `AGORA_SEED` and `AGORA_HISTORIES` draw others.
#[test]
fn every_member_reaches_the_same_verdict() {
    pair::histories(4, |seed| {
        let crowd = Crowd::new();
        // The relay breaks its own rule on the notes from before a change.
        crowd.g.world.faults().takes_stale_notes.store(seed % 2 == 0, Relaxed);
        let mut story = Story::new(&crowd, seed);
        for _ in 0..60 {
            story.step();
        }
        story.end();
    });
}
