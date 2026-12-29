//! Who can be let in, with which key package, and what each package is good for.
mod common;
use agora_awslc::AwsLc;
use agora_contract::{
    directory::Target,
    frame::{Detail, Envelope, Header, Point},
    ids::{DeviceId, LogId},
    policy::{Class, Policy, Rejected, Writers},
    relay::{Audience, Chain, Entry, Position},
};
use agora_core::{
    directory::{By, Ledger},
    frame::Author,
    group::{Error, Group, Identity, LIFE, Snapshot},
};
use common::{Grown, clock, kept, request};
use openmls_memory_storage::MemoryStorage;
use openmls_traits::OpenMlsProvider;

#[derive(Default)]
struct Provider(MemoryStorage);
impl OpenMlsProvider for Provider {
    type CryptoProvider = AwsLc;
    type RandProvider = AwsLc;
    type StorageProvider = MemoryStorage;
    fn crypto(&self) -> &AwsLc {
        &AwsLc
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
        let (id, request) = (alice(self.g), request());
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
