//! Who can be let in, with which key package, and what each package is good for.
mod common;
mod liar;
use agora_awslc::AwsLc;
use agora_contract::{
    directory::{Level, Target},
    frame::{Detail, Envelope, Header, Point},
    ids::{DeviceId, LogId},
    policy::{Class, Policy, Rejected, Writers},
    relay::{Audience, Chain, Entry, Kind, Position},
};
use agora_core::{
    directory::{By, Ledger},
    frame::Author,
    group::{Error, Group, Identity, LIFE, Snapshot, Verdict},
    keys::{PersonDevice, Seed},
};
use common::{Grown, clock, kept, person, request};
use liar::Liar;
use openmls_memory_storage::MemoryStorage;
use openmls_traits::OpenMlsProvider;
use std::sync::atomic::Ordering::Relaxed;

#[derive(Default)]
struct Provider(MemoryStorage, Liar);
impl OpenMlsProvider for Provider {
    type CryptoProvider = Liar;
    type RandProvider = AwsLc;
    type StorageProvider = MemoryStorage;
    fn crypto(&self) -> &Liar {
        &self.1
    }
    fn rand(&self) -> &AwsLc {
        &AwsLc
    }
    fn storage(&self) -> &MemoryStorage {
        &self.0
    }
}

fn now(ledger: &Ledger) -> Snapshot<'_> {
    Snapshot::new(ledger, Grown::point(ledger)).unwrap()
}
fn alice(g: &Grown) -> Identity<'_> {
    Identity { device: &g.admin.id, pair: &g.admin.key }
}
fn bob(g: &Grown) -> Identity<'_> {
    Identity { device: &g.member.id, pair: &g.member.key }
}
fn of(own: &PersonDevice) -> Identity<'_> {
    Identity { device: &own.id, pair: &own.key }
}
fn agent(g: &Grown) -> Identity<'_> {
    Identity { device: &g.machine.id, pair: &g.machine.key }
}

/// A channel of Alice, that the others can read on the relay.
struct Room<'a> {
    g: &'a Grown,
    log: LogId,
    chain: Chain,
    p: Provider,
    group: Group,
}
/// What a newcomer finds in the log.
struct Way {
    change: Entry,
    at: Position,
    welcome: Entry,
}
impl<'a> Room<'a> {
    fn new(g: &'a Grown) -> Self {
        let others = [g.member.id.clone(), g.machine.id.clone()];
        let log = g.world.channel(&g.admin.id, Audience::Members, &others).unwrap();
        let policy = Policy {
            channel: log.clone(),
            name: "team".to_owned().try_into().unwrap(),
            home: None,
            class: Class::Internal,
            writers: Writers::Everyone,
            admins: vec![g.admin_person.clone()],
            by: g.admin.id.clone(),
            replaces: None,
        };
        let policy = g.admin.authority().policy(&AwsLc, &policy.write().unwrap()).unwrap();
        let p = Provider::default();
        let group = alice(g).create(&p, &log, now(&g.ledger), &policy).unwrap();
        Self { g, chain: Chain::start(&log), log, p, group }
    }
    fn post(&mut self, detail: Detail, content: Vec<u8>) -> (Entry, Position) {
        self.post_by(&alice(self.g), detail, content)
    }
    fn post_by(&mut self, id: &Identity, detail: Detail, content: Vec<u8>) -> (Entry, Position) {
        let request = request();
        let cites = self.chain.position();
        let env = Envelope { log: &self.log, device: id.device, request: &request, cites };
        let header = Header { directory: Grown::point(&self.g.ledger), detail };
        let author = Author { device: id.device, key: &id.pair.seed };
        let append = author.sign(&AwsLc, env, &header, content).unwrap();
        let entry = self.g.world.post(id.device, &self.log, &append).unwrap();
        let position = self.chain.read(&entry).unwrap();
        (entry, position)
    }
    fn invite(&mut self, to: &[(&DeviceId, &[u8])]) -> Result<(Vec<u8>, Vec<u8>), Error> {
        self.group.invite(&self.p, &alice(self.g), now(&self.g.ledger), to)
    }
    fn let_in(&mut self, to: &[(&DeviceId, &[u8])]) -> Way {
        let (change, welcome) = self.invite(to).unwrap();
        let (change, at) = self.post(Detail::Change, change);
        self.group.apply_change(&self.p, &self.g.ledger, &change).unwrap();
        let point = Point { number: change.number, digest: at.digest };
        let to = to.iter().map(|(device, _)| (*device).clone()).collect();
        let (welcome, _) = self.post(Detail::Welcome { to, change: point }, welcome);
        Way { change, at, welcome }
    }
    fn join(&self, id: &Identity<'_>, p: &Provider, way: &Way) -> Result<Group, Error> {
        id.join(p, &self.log, &self.g.ledger, &way.change, way.at, &way.welcome)
    }
    fn say(&mut self, text: &[u8]) -> Entry {
        let (id, request) = (alice(self.g), request());
        let cites = self.chain.position();
        let env = Envelope { log: &self.log, device: id.device, request: &request, cites };
        let note = self.group.write(&self.p, &id, now(&self.g.ledger), env, text).unwrap();
        let entry = self.g.world.post(id.device, &self.log, &note).unwrap();
        self.chain.read(&entry).unwrap();
        entry
    }
}

#[test]
fn one_change_lets_several_devices_in() {
    let g = Grown::new();
    let mut room = Room::new(&g);
    let (bob, agent) = (bob(&g), agent(&g));
    let (b, c) = (Provider::default(), Provider::default());
    let first = bob.package(&b, clock(), false).unwrap();
    let second = agent.package(&c, clock(), false).unwrap();
    let way = room.let_in(&[(bob.device, &first), (agent.device, &second)]);
    let note = room.say(b"hello");
    for (id, p) in [(&bob, &b), (&agent, &c)] {
        let mut group = room.join(id, p, &way).unwrap();
        assert_eq!(group.read(p, &g.ledger, &note).unwrap(), b"hello");
        let mut all: Vec<_> = group.members().collect();
        let mut expected = [&g.admin.id, &g.member.id, &g.machine.id].map(Clone::clone);
        all.sort();
        expected.sort();
        assert_eq!(all, expected);
    }
}

/// A package serves once: its private key goes with the first welcome. The one of last
/// resort lets its device in everywhere.
#[test]
fn only_the_package_of_last_resort_serves_twice() {
    let g = Grown::new();
    let bob = bob(&g);
    for last_resort in [false, true] {
        let p = Provider::default();
        let package = bob.package(&p, clock(), last_resort).unwrap();
        let (mut one, mut two) = (Room::new(&g), Room::new(&g));
        let way = one.let_in(&[(bob.device, &package)]);
        one.join(&bob, &p, &way).unwrap();
        let way = two.let_in(&[(bob.device, &package)]);
        let again = two.join(&bob, &p, &way);
        if last_resort {
            let note = two.say(b"hello");
            assert_eq!(again.unwrap().read(&p, &g.ledger, &note).unwrap(), b"hello");
        } else {
            assert_eq!(again.err(), Some(Error::Mls("stage welcome")));
        }
    }
}

/// The relay chooses the package that it hands out.
#[test]
fn a_package_is_judged_before_it_is_used() {
    let g = Grown::new();
    let (alice, bob, agent) = (alice(&g), bob(&g), agent(&g));
    let mut room = Room::new(&g);
    let p = Provider::default();
    let good = bob.package(&p, clock(), false).unwrap();
    let mut altered = good.clone();
    *altered.last_mut().unwrap() ^= 1;
    // Its key was replaced since, or never was the one of the directory.
    let other = common::machine();
    let forged = Identity { device: bob.device, pair: &other.key };
    let forged = forged.package(&p, clock(), false).unwrap();
    let past = bob.package(&p, clock() - LIFE - 60, false).unwrap();
    let future = bob.package(&p, clock() + 7200, false).unwrap();
    let theirs = agent.package(&p, clock(), false).unwrap();
    let invalid = || Error::Mls("validate package");
    for (package, why) in [
        (&b"not a package"[..], Error::Encoding),
        (&altered, invalid()),
        (&past, invalid()),
        (&future, invalid()),
        (&forged, Error::Identity),
        (&theirs, Error::Identity),
    ] {
        let at = now(&g.ledger);
        let judged = room.group.check_package(&room.p, &alice, at, bob.device, package);
        assert_eq!(judged, Err(why));
        assert!(room.invite(&[(bob.device, package)]).is_err());
    }
    room.group.check_package(&room.p, &alice, now(&g.ledger), bob.device, &good).unwrap();
    // One of two is enough to refuse both, and nothing is staged.
    let pair = [(bob.device, &good[..]), (agent.device, &good[..])];
    assert_eq!(room.invite(&pair), Err(Error::Identity));
    assert_eq!(room.invite(&[(bob.device, &good), (bob.device, &good)]), Err(Error::Invitation));
    assert_eq!(room.invite(&[]), Err(Error::Invitation));
    room.let_in(&[(bob.device, &good)]);
}

#[test]
fn who_can_be_let_in_is_known_before_a_package_is_spent() {
    let g = Grown::new();
    let stranger = common::machine().id;
    let mut tip = g.ledger.clone();
    let line = tip.revoke(
        &AwsLc,
        &g.admin.id,
        By::Organisation(&g.organisation),
        Target::Device(g.member.id.clone()),
    );
    let (alice, bob, agent) = (alice(&g), bob(&g), agent(&g));
    let mut room = Room::new(&g);
    let may = |room: &Room<'_>, who, at| room.group.may_invite(&alice, at, who);
    assert_eq!(may(&room, bob.device, now(&g.ledger)), Ok(()));
    assert_eq!(may(&room, &stranger, now(&g.ledger)), Err(Error::Identity));
    let p = Provider::default();
    let package = agent.package(&p, clock(), false).unwrap();
    let way = room.let_in(&[(agent.device, &package)]);
    assert_eq!(may(&room, agent.device, now(&g.ledger)), Err(Error::Invitation));
    // In an internal channel, an agent lets nobody in but an administrator.
    let group = room.join(&agent, &p, &way).unwrap();
    let theirs = group.may_invite(&agent, now(&g.ledger), bob.device);
    assert_eq!(theirs, Err(Error::Rejected(Rejected::Adds)));
    // Not while another change waits.
    let package = bob.package(&p, clock(), false).unwrap();
    room.invite(&[(bob.device, &package)]).unwrap();
    assert_eq!(may(&room, bob.device, now(&g.ledger)), Err(Error::Pending));
    room.group.drop_change(&room.p).unwrap();
    kept(line, &g.world, &mut tip, &g.admin.id);
    assert_eq!(may(&room, bob.device, now(&tip)), Err(Error::Identity));
}

const KEM: usize = 1568;
const SIGNATURE: usize = 4627;
/// `SignWithLabel` of RFC 9420.
fn sign(seed: &Seed, label: &str, content: &[u8]) -> Vec<u8> {
    let mut all = vec![];
    for part in [format!("MLS 1.0 {label}").as_bytes(), content] {
        match u16::try_from(part.len()).unwrap() {
            n @ 0..64 => all.push(n.to_be_bytes()[1]),
            n => all.extend((n | 0x4000).to_be_bytes()),
        }
        all.extend(part);
    }
    seed.sign(&AwsLc, &all).unwrap()
}
/// Where a package has the key that opens the welcome, then the one of the leaf: after the type
/// of the message, the version, the suite, and the length of each one.
const KEYS: [usize; 2] = [4 + 4 + 2, 4 + 4 + 2 + KEM + 2];
/// The device itself signs what this makes of its package.
fn altered(mut package: Vec<u8>, seed: &Seed, alter: impl Fn(&mut [u8])) -> Vec<u8> {
    let leaf = KEYS[1] - 2;
    // From the end: the signature, an empty list of extensions, the signature of the leaf.
    let outer = package.len() - SIGNATURE;
    let inner = outer - 2 - 1 - SIGNATURE;
    for at in KEYS {
        assert_eq!(package[at - 2..at], (KEM as u16 | 0x4000).to_be_bytes());
    }
    alter(&mut package);
    let signature = sign(seed, "LeafNodeTBS", &package[leaf..inner - 2]);
    package[inner..inner + SIGNATURE].copy_from_slice(&signature);
    let signature = sign(seed, "KeyPackageTBS", &package[4..outer - 2]);
    package[outer..].copy_from_slice(&signature);
    package
}
/// In the first two, one key is not a key: no coefficient is under the modulus. The third one
/// comes from a client that does not know an extension that the group requires.
fn unusable(package: Vec<u8>, seed: &Seed, which: usize) -> Vec<u8> {
    altered(package, seed, |package| match which {
        0 | 1 => package[KEYS[which]..][..KEM].fill(0xff),
        2 => {
            let two = |two: &[u8]| two == [0xfa, 0x60, 0xfa, 0x61];
            let known = package.windows(4).position(two).unwrap();
            package[known + 3] = 0x62;
        }
        _ => (),
    })
}

/// One more device of Alice.
fn more(g: &mut Grown) -> PersonDevice {
    let own = person(Level::Separate);
    let by = (&g.admin.id, &g.admin, &g.admin_person);
    let line = g.ledger.add_device(&AwsLc, by.0, by.1, by.2, &own, None);
    kept(line, &g.world, &mut g.ledger, &g.admin.id);
    own
}

/// With such a key in the group, nobody could change it any more, not even to take that device
/// out. Without the extension, the whole list would be refused, and nothing would say for whom.
#[test]
fn a_package_that_cannot_serve_is_refused_before_it_is_kept() {
    let g = Grown::new();
    let mut room = Room::new(&g);
    let (bob, p) = (bob(&g), Provider::default());
    let good = bob.package(&p, clock(), false).unwrap();
    let judge = |room: &Room, package: &[u8]| {
        room.group.check_package(&room.p, &alice(&g), now(&g.ledger), bob.device, package)
    };
    for which in 0..3 {
        let package = unusable(good.clone(), &bob.pair.seed, which);
        assert_eq!(judge(&room, &package), Err(Error::Mls("validate package")), "{which}");
        let invited = room.invite(&[(bob.device, &package)]).map(|_| ());
        assert_eq!(invited, Err(Error::Mls("validate package")), "{which}");
    }
    // Signed again as it was, it is still good.
    let same = unusable(good, &bob.pair.seed, 3);
    assert_eq!(judge(&room, &same), Ok(()));
    room.invite(&[(bob.device, &same)]).unwrap();
}

/// The agent shows a key of the package that Bob published. The group could not have both, and
/// `invite` would not say why.
#[test]
fn a_package_whose_key_a_member_shows_is_refused_before_it_is_kept() {
    let g = Grown::new();
    let (bob, agent) = (bob(&g), agent(&g));
    let (b, c) = (Provider::default(), Provider::default());
    for key in KEYS {
        let mut room = Room::new(&g);
        let his = bob.package(&b, clock(), false).unwrap();
        let judge = |room: &Room| {
            room.group.check_package(&room.p, &alice(&g), now(&g.ledger), bob.device, &his)
        };
        assert_eq!(judge(&room), Ok(()));
        let copy = agent.package(&c, clock(), false).unwrap();
        let copy = altered(copy, &agent.pair.seed, |package| {
            package[KEYS[1]..][..KEM].copy_from_slice(&his[key..][..KEM]);
        });
        room.let_in(&[(agent.device, &copy)]);
        assert_eq!(judge(&room), Err(Error::Mls("validate package")));
    }
}

/// The same for a key that Alice put above some of the members.
#[test]
fn a_package_whose_key_is_above_the_members_is_refused_before_it_is_kept() {
    let mut g = Grown::new();
    let laptop = more(&mut g);
    let (bob, agent, laptop) = (bob(&g), agent(&g), of(&laptop));
    let mut room = Room::new(&g);
    let [b, c, d] = [(); 3].map(|()| Provider::default());
    let to = [(&agent, &c), (&laptop, &d)]
        .map(|(id, p)| (id.device, id.package(p, clock(), false).unwrap()));
    room.p.1.drawn.lock().unwrap().clear();
    room.let_in(&to.each_ref().map(|(device, package)| (*device, &package[..])));
    let drawn = room.p.1.drawn.lock().unwrap().clone();
    let his = bob.package(&b, clock(), false).unwrap();
    let is_refused = |key: &&Vec<u8>| {
        let copy = altered(his.clone(), &bob.pair.seed, |package| {
            package[KEYS[1]..][..KEM].copy_from_slice(key);
        });
        let (id, at) = (alice(&g), now(&g.ledger));
        let judged = room.group.check_package(&room.p, &id, at, bob.device, &copy);
        judged == Err(Error::Mls("validate package"))
    };
    // Her own, and the two above it. The last one that she draws is not in the tree.
    assert_eq!((drawn.len(), drawn.iter().filter(is_refused).count()), (4, 3));
}

/// How Bob lies when he lets a laptop in: from 1, on which of the keys that he draws, then on
/// which of those of its package.
#[derive(Default)]
struct Lie {
    his: u64,
    theirs: u64,
    /// Which of the keys that Alice drew his key is. Without any, it is not a key.
    copies: Option<usize>,
}
struct Told {
    /// By Alice.
    judged: Result<(), Error>,
    came: Result<(), Error>,
    /// Whether he draws as many keys.
    lied: bool,
}
/// Alice and the agent, then Bob and the tablet, then the laptop: this is their order in the
/// tree. Alice and the agent do not find again the key that is above Bob and the tablet alone.
fn lets_in(g: &Grown, [laptop, tablet]: [&PersonDevice; 2], lie: &Lie) -> Told {
    let (bob, agent, laptop, tablet) = (bob(g), agent(g), of(laptop), of(tablet));
    let mut room = Room::new(g);
    let [a, b, c, d] = [(); 4].map(|()| Provider::default());
    let there = [(&agent, &a), (&bob, &b), (&tablet, &d)]
        .map(|(id, p)| (id.device, id.package(p, clock(), false).unwrap()));
    room.p.1.drawn.lock().unwrap().clear();
    let way = room.let_in(&there.each_ref().map(|(device, package)| (*device, &package[..])));
    let mut group = room.join(&bob, &b, &way).unwrap();
    c.1.pair.store(lie.theirs, Relaxed);
    let package = laptop.package(&c, clock(), false).unwrap();
    *b.1.shown.lock().unwrap() =
        lie.copies.map(|which| room.p.1.drawn.lock().unwrap()[which].clone());
    b.1.pair.store(lie.his, Relaxed);
    b.1.seal.store(true, Relaxed);
    let to = [(laptop.device, &package[..])];
    let (change, welcome) = group.invite(&b, &bob, now(&g.ledger), &to).unwrap();
    let (change, at) = room.post_by(&bob, Detail::Change, change);
    let judged = room.group.apply_change(&room.p, &g.ledger, &change);
    if judged.is_ok() {
        // Whatever the lie was, the group can go on.
        let at = now(&g.ledger);
        room.group.remove(&room.p, &alice(g), at, agent.device).unwrap();
    }
    let point = Point { number: change.number, digest: at.digest };
    let detail = Detail::Welcome { to: vec![laptop.device.clone()], change: point };
    let (welcome, _) = room.post_by(&bob, detail, welcome);
    let came = room.join(&laptop, &c, &Way { change, at, welcome }).map(|_| ());
    Told { judged, came, lied: b.1.pair.load(Relaxed) == 0 }
}

/// Bob is a plain member, and his client lies.
#[test]
fn a_change_that_brings_a_key_that_is_not_one_counts_for_nobody() {
    let mut g = Grown::new();
    let own = [more(&mut g), more(&mut g)];
    let try_it = |his, theirs| {
        let lie = Lie { his, theirs, copies: None };
        let Told { judged, came, lied } = lets_in(&g, own.each_ref(), &lie);
        // Nobody else would be with it.
        assert_eq!(came.is_ok(), judged.is_ok(), "{came:?}");
        (judged, lied)
    };
    assert_eq!(try_it(0, 0).0, Ok(()));
    // The second key of a package is the one of the leaf.
    assert_eq!(try_it(0, 2).0, Err(Error::Identity));
    // The order of the keys above his own changes from one time to the next.
    for _ in 0..3 {
        let mut all = vec![];
        for nth in 1.. {
            let (judged, lied) = try_it(nth, 0);
            if !lied {
                assert_eq!(judged, Ok(()));
                break;
            }
            all.push(judged);
        }
        // His own, the one above the tablet and him, and two that Alice finds again. The last
        // one that he draws is not in the change.
        assert_eq!(all.iter().filter(|judged| judged.is_err()).count(), 4, "{all:?}");
        assert!(all.contains(&Err(Error::Identity)), "{all:?}");
    }
    assert_eq!(Error::Identity.verdict(Kind::Change), Verdict::Worthless);
}

/// He shows a key that Alice put in the tree. The members would go on with it there twice, and
/// nobody could come in any more: a newcomer refuses such a tree.
#[test]
fn a_change_that_repeats_a_key_of_the_tree_counts_for_nobody() {
    let mut g = Grown::new();
    let own = [more(&mut g), more(&mut g)];
    // Her own, the two above it, and the last one, that is not in the tree.
    let try_all = || {
        let mut worthless = 0;
        for copies in 0..4 {
            for his in 1.. {
                let lie = Lie { his, copies: Some(copies), ..Lie::default() };
                let Told { judged, came, lied } = lets_in(&g, own.each_ref(), &lie);
                // A change that counts lets in the one that it names.
                assert!(judged.is_err() || came.is_ok(), "{copies}, {his}: {came:?}");
                worthless += usize::from(judged == Err(Error::Identity));
                if !lied {
                    break;
                }
            }
        }
        worthless > 0
    };
    // Alice then sees nothing wrong but that, when the key that he shows is still in the tree, and
    // where he puts it is not above her. Threads draw those above a leaf in any order, so this
    // may take more than one time.
    assert!((0..20).any(|_| try_all()));
}
