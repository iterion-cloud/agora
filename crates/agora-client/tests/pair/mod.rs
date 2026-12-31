//! Two people in one channel. The host has the client under test. The peer reads the
//! real log and has no store.
#![allow(dead_code, reason = "each test file takes its part")]
pub mod lie;
use crate::common::{Grown, at, clock, kept, request};
use agora_awslc::AwsLc;
use agora_client::{Client, Error, Provider, Read, Transport};
use agora_contract::{
    directory::Target,
    frame::{Detail, Envelope, Header, Point},
    ids::{DeviceId, LogId, RequestId},
    policy::{Class, Policy, Writers},
    relay::{Append, Appended, Chain, Code, Entry, Page, Position, Progress, Relay, Slot},
};
use agora_core::{
    directory::{By, Ledger, Sight},
    frame::{Author, open},
    group::{self, Group, Identity, Snapshot},
    keys::PersonDevice,
};
use openmls_traits::random::OpenMlsRand;
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

type Twist<'a> = Box<dyn FnOnce(&mut Page) + 'a>;
/// The real relay, which can fail once in each of these ways.
pub struct Link<'a> {
    g: &'a Grown,
    device: &'a DeviceId,
    /// The relay takes the next POST and its answer is lost.
    pub lose: Cell<bool>,
    /// How many requests to write reached the relay.
    pub posts: Cell<usize>,
    /// Given in place of the next answer to a POST.
    instead: Cell<Option<(u16, String)>>,
    /// The relay had that POST first.
    pub taken: Cell<bool>,
    /// Done to the next page of the log.
    twist: Cell<Option<Twist<'a>>>,
    /// How many pages come before that one.
    before: Cell<usize>,
    /// The largest payload, in place of what the relay says.
    pub entry_bytes: Cell<Option<u64>>,
    /// The retention took the entries up to this one.
    pub emptied: Cell<u64>,
}
impl<'a> Link<'a> {
    pub fn new(g: &'a Grown, device: &'a DeviceId) -> Self {
        let (lose, posts, instead) = (Cell::default(), Cell::default(), Cell::default());
        let (taken, twist, entry_bytes) = (Cell::default(), Cell::default(), Cell::default());
        let (emptied, before) = (Cell::default(), Cell::default());
        Self { g, device, lose, posts, instead, taken, twist, before, entry_bytes, emptied }
    }
    /// Nothing false is said any more.
    pub fn heal(&self) {
        self.lose.set(false);
        self.instead.set(None);
        self.twist.set(None);
    }
    pub fn answer(&self, status: u16, body: &str) {
        self.instead.set(Some((status, body.to_owned())));
    }
    /// Whether the false answer was given.
    pub fn told(&self) -> bool {
        let left = self.instead.take();
        let told = left.is_none();
        self.instead.set(left);
        told
    }
    pub fn twist(&self, how: impl FnOnce(&mut Page) + 'a) {
        self.twist_after(0, how);
    }
    pub fn twist_after(&self, pages: usize, how: impl FnOnce(&mut Page) + 'a) {
        self.before.set(pages);
        self.twist.set(Some(Box::new(how)));
    }
    /// Whether the false page was given.
    pub fn twisted(&self) -> bool {
        self.twist.take().is_none()
    }
}
impl Transport for Link<'_> {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), Error> {
        let post = method == "POST";
        if post && let Some((status, false_one)) = self.instead.take() {
            if self.taken.replace(false) {
                self.g.world.send(self.device, method, path, body).unwrap();
            }
            return Ok((status, false_one.into_bytes()));
        }
        self.posts.set(self.posts.get() + usize::from(post));
        let answer =
            self.g.world.send(self.device, method, path, body).map_err(|_| Error::Transport)?;
        if post && self.lose.replace(false) {
            return Err(Error::Transport);
        }
        if path.contains("/entries?after=") && answer.status == 200 {
            let mut page: Page = serde_json::from_slice(&answer.body).unwrap();
            let emptied = self.emptied.get();
            for slot in page.entries.iter_mut().filter(|slot| slot.number().get() <= emptied) {
                *slot = Slot::Emptied(slot.number());
            }
            match self.before.get() {
                0 => self.twist.take().into_iter().for_each(|twist| twist(&mut page)),
                pages => self.before.set(pages - 1),
            }
            return Ok((200, serde_json::to_vec(&page).unwrap()));
        }
        if let ("/v0/relay", Some(most)) = (path, self.entry_bytes.get()) {
            let mut relay: Relay = serde_json::from_slice(&answer.body).unwrap();
            relay.limits.entry_bytes = most.try_into().unwrap();
            return Ok((200, serde_json::to_vec(&relay).unwrap()));
        }
        Ok((answer.status, answer.body))
    }
}

pub fn people(g: &Grown) -> (Identity<'_>, Identity<'_>) {
    let alice = Identity { device: &g.admin.id, pair: &g.admin.key };
    (alice, Identity { device: &g.member.id, pair: &g.member.key })
}
pub fn now(ledger: &Ledger) -> Snapshot<'_> {
    Snapshot::new(ledger, Grown::point(ledger)).unwrap()
}
pub fn post(
    g: &Grown,
    ledger: &Ledger,
    id: &Identity<'_>,
    log: &LogId,
    chain: &mut Chain,
    (detail, content): (Detail, Vec<u8>),
) -> (Entry, Position) {
    let (device, request) = (id.device, request());
    let env = Envelope { log, device, request: &request, cites: chain.position() };
    let header = Header { directory: Grown::point(ledger), detail };
    let author = Author { device, key: &id.pair.seed };
    let append = author.sign(&AwsLc, env, &header, content).unwrap();
    let entry = g.world.post(device, log, &append).unwrap();
    let position = chain.read(&entry).unwrap();
    (entry, position)
}
/// The organisation revokes a device. Only this ledger has read it so far.
pub fn revoke(g: &Grown, ledger: &mut Ledger, target: &DeviceId) {
    let by = By::Organisation(&g.organisation);
    let line = ledger.revoke(&AwsLc, &g.admin.id, by, Target::Device(target.clone()));
    kept(line, &g.world, ledger, &g.admin.id);
}

/// This one came with another time on its last line.
pub fn another_directory(g: &Grown, tip: &Ledger) -> Ledger {
    let mut ledger = Ledger::new(*g.ledger.organisation(), g.log.clone());
    for mut line in g.world.page(&g.member.id, &g.log, 0).unwrap() {
        if line.number == Grown::point(tip).number {
            line.time = 1_u64.try_into().unwrap();
        }
        _ = ledger.read(&line, &AwsLc);
    }
    ledger
}
/// The next line of the directory, at a time that whoever prepared it knew.
pub fn add(ledger: &mut Ledger, by: &DeviceId, line: &Append) {
    let (number, device) = (at(ledger.position().number.get() + 1), by.clone());
    let Append { request, kind, cites, payload } = line.clone();
    let entry = Entry { number, time: 1_u8.into(), device, request, kind, cites, payload };
    _ = ledger.read(&entry, &AwsLc);
}
/// One more line, that counts for nothing: any account can post one.
pub fn longer(g: &Grown, ledger: &Ledger) -> Ledger {
    let mut ledger = ledger.clone();
    let line = ledger.blank(&AwsLc).unwrap();
    add(&mut ledger, &g.member.id, &line);
    ledger
}
pub fn only_group(error: Error) -> group::Error {
    match error {
        Error::Group(why) => why,
        other => panic!("{other:?}"),
    }
}

/// A channel where Alice let Bob in, read by both up to the same entry.
pub struct Pair {
    pub log: LogId,
    pub chain: Chain,
    pub a: Provider,
    pub first: Group,
    pub b: Provider,
    pub second: Group,
}
/// A channel that Alice has just made: its log is empty.
pub fn made(g: &Grown, class: Class) -> (LogId, Chain, Provider, Group) {
    let ((log, chain), a) = (g.channel(), Provider::default());
    let bytes = Policy {
        channel: log.clone(),
        name: "team".to_owned().try_into().unwrap(),
        home: None,
        class,
        writers: Writers::Everyone,
        admins: vec![g.admin_person.clone()],
        by: g.admin.id.clone(),
        replaces: None,
    }
    .write()
    .unwrap();
    let policy = g.admin.authority().policy(&AwsLc, &bytes).unwrap();
    let first = people(g).0.create(&a, &log, now(&g.ledger), &policy).unwrap();
    (log, chain, a, first)
}
pub fn pair(g: &Grown) -> Pair {
    let (log, mut chain, a, mut first) = made(g, Class::Internal);
    let b = Provider::default();
    let (alice, bob) = people(g);
    let package = bob.package(&b, clock(), false).unwrap();
    let (change, welcome) =
        first.invite(&a, &alice, now(&g.ledger), &[(bob.device, &package)]).unwrap();
    let mut post = |what| post(g, &g.ledger, &alice, &log, &mut chain, what);
    let (change, pos) = post((Detail::Change, change));
    open(&AwsLc, &log, &change, &alice.pair.key).unwrap();
    first.apply_change(&a, &g.ledger, &change).unwrap();
    let detail = Detail::Welcome {
        to: vec![bob.device.clone()],
        change: Point { number: change.number, digest: pos.digest },
    };
    let (welcome, _) = post((detail, welcome));
    let second = bob.join(&b, &log, &g.ledger, &change, pos, &welcome).unwrap();
    Pair { log, chain, a, first, b, second }
}
/// A new directory of the build tree for one store.
pub fn root() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(request().as_str());
    fs::create_dir(&dir).unwrap();
    dir
}
pub fn refused(host: &mut Host, link: &Link) -> Code {
    match host.flush_one(link) {
        Err(Error::Refused(refusal)) => refusal.error_code,
        other => panic!("expected a refusal, got {other:?}"),
    }
}
/// The relay gives this answer twice, or its own when there is none.
pub fn declined(host: &mut Host, link: &Link, answer: Option<(u16, &str)>) -> RequestId {
    let tell = || answer.into_iter().for_each(|(status, body)| link.answer(status, body));
    tell();
    let once = refused(host, link);
    tell();
    match host.flush_one(link) {
        Err(Error::Declined(request, code)) if code == once => request,
        other => panic!("expected the same refusal, got {other:?}"),
    }
}

pub struct Peer<'a> {
    g: &'a Grown,
    pub id: Identity<'a>,
    pub ledger: Ledger,
    pub log: LogId,
    chain: Chain,
    pub p: Provider,
    pub group: Group,
    /// The notes of the host as the peer reads them, and why it refuses an entry.
    pub heard: Vec<String>,
}
impl Peer<'_> {
    pub fn catch_up(&mut self) {
        let after = self.chain.position().number.get();
        for e in self.g.world.page(self.id.device, &self.log, after).unwrap() {
            self.chain.read(&e).unwrap();
            if e.device == *self.id.device {
                continue;
            }
            match self.group.settle(&self.p, &self.ledger, &e) {
                Ok(text) => self.heard.extend(text.map(|t| String::from_utf8(t).unwrap())),
                Err(why) => self.heard.push(format!("{why:?}")),
            }
        }
    }
    pub fn say(&mut self, text: &[u8]) -> Entry {
        self.catch_up();
        let (device, request) = (self.id.device, request());
        let env =
            Envelope { log: &self.log, device, request: &request, cites: self.chain.position() };
        let note = self.group.write(&self.p, &self.id, now(&self.ledger), env, text).unwrap();
        let entry = self.g.world.post(device, &self.log, &note).unwrap();
        self.chain.read(&entry).unwrap();
        entry
    }
    /// Signs and posts anything, valid or not, and does not read it.
    pub fn post(&mut self, detail: Detail, content: Vec<u8>) -> Entry {
        self.catch_up();
        let what = (detail, content);
        post(self.g, &self.ledger, &self.id, &self.log, &mut self.chain, what).0
    }
    fn settle(&mut self, detail: Detail, content: Vec<u8>) -> Entry {
        let entry = self.post(detail, content);
        self.group.settle(&self.p, &self.ledger, &entry).unwrap();
        entry
    }
    /// A change that counts: notes encrypted before it can no longer be read.
    pub fn rename(&mut self) -> Entry {
        self.change(|policy| policy.name = "renamed".to_owned().try_into().unwrap())
    }
    pub fn change(&mut self, how: impl FnOnce(&mut Policy)) -> Entry {
        let content = self.prepare(how);
        self.settle(Detail::Change, content)
    }
    pub fn prepare(&mut self, how: impl FnOnce(&mut Policy)) -> Vec<u8> {
        self.catch_up();
        let policy = changed(&self.g.admin, &self.group, how);
        self.group.change_policy(&self.p, &self.id, now(&self.ledger), &policy).unwrap()
    }
    /// The agent never reads the log: it only has to be let out later.
    pub fn invite_agent(&mut self) -> Entry {
        let (g, p) = (self.g, Provider::default());
        let agent = Identity { device: &g.machine.id, pair: &g.machine.key };
        let (package, at) = (agent.package(&p, clock(), false).unwrap(), now(&self.ledger));
        let to = [(agent.device, &package[..])];
        let content = self.group.invite(&self.p, &self.id, at, &to).unwrap().0;
        self.settle(Detail::Change, content)
    }
    /// Announces the last line of the directory, which revokes.
    pub fn announce(&mut self) -> Entry {
        let statement = Grown::point(&self.ledger).number;
        self.settle(Detail::Revocation { statement }, vec![])
    }
    pub fn remove(&mut self, target: &DeviceId) -> Entry {
        self.catch_up();
        let at = now(&self.ledger);
        let content = self.group.remove(&self.p, &self.id, at, target).unwrap();
        self.settle(Detail::Change, content)
    }
}
/// The policy in force, changed and signed by a device of its administrator.
pub fn changed(by: &PersonDevice, group: &Group, how: impl FnOnce(&mut Policy)) -> Vec<u8> {
    let mut policy = group.policy().policy.clone();
    how(&mut policy);
    policy.by = by.id.clone();
    policy.replaces = Some(group.policy().digest);
    by.authority().policy(&AwsLc, &policy.write().unwrap()).unwrap()
}

pub struct Dice(u64);
impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }
    pub fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}
/// As many histories as asked, eight at a time.
pub fn histories(or: u64, tell: impl Fn(u64) + Sync) {
    let given = |name, or| std::env::var(name).map_or(or, |n| n.parse().unwrap());
    let from = given("AGORA_SEED", 1);
    let (next, end) = (AtomicU64::new(from), from + given("AGORA_HISTORIES", or));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let draw = || Some(next.fetch_add(1, Relaxed)).filter(|seed| *seed < end);
                std::iter::from_fn(draw).for_each(&tell);
            });
        }
    });
}

/// Does what `docs/client.md` asks of a host.
pub struct Host<'a> {
    g: &'a Grown,
    pub id: Identity<'a>,
    pub ledger: Ledger,
    pub log: LogId,
    pub dir: PathBuf,
    key: [u8; 32],
    pub client: Option<Client>,
}
impl Host<'_> {
    pub fn client(&mut self) -> &mut Client {
        self.client.as_mut().unwrap()
    }
    pub fn open(&mut self) -> Result<Client, Error> {
        drop(self.client.take());
        Client::open(&self.dir, self.key, self.id.device.clone(), self.log.clone())
    }
    pub fn reopen(&mut self) {
        self.client = Some(self.open().unwrap());
    }
    pub fn queue(&mut self, text: &[u8]) -> Result<RequestId, Error> {
        self.client.as_mut().unwrap().queue(&self.id, now(&self.ledger), text)
    }
    pub fn remove(&mut self, target: &DeviceId) -> Result<RequestId, Error> {
        self.client.as_mut().unwrap().remove(&self.id, now(&self.ledger), target)
    }
    pub fn change_policy(&mut self, policy: &[u8]) -> Result<RequestId, Error> {
        self.client.as_mut().unwrap().change_policy(&self.id, now(&self.ledger), policy)
    }
    pub fn announce(&mut self) -> Result<Option<RequestId>, Error> {
        self.client.as_mut().unwrap().announce(&self.id, now(&self.ledger))
    }
    pub fn flush_one(&mut self, link: &impl Transport) -> Result<Option<Appended>, Error> {
        self.client.as_mut().unwrap().flush_one(now(&self.ledger), link)
    }
    pub fn take(&mut self, link: &Link, to: &DeviceId) -> Result<(), Error> {
        self.client.as_mut().unwrap().take(link, &self.id, now(&self.ledger), to)
    }
    pub fn invite(&mut self, to: &[DeviceId]) -> Result<RequestId, Error> {
        self.client.as_mut().unwrap().invite(&self.id, now(&self.ledger), to)
    }
    pub fn asking(&mut self) -> Vec<DeviceId> {
        self.client.as_mut().unwrap().asking(&self.ledger).unwrap()
    }
    pub fn welcome(&mut self) -> Result<Option<RequestId>, Error> {
        self.client.as_mut().unwrap().welcome(&self.id, now(&self.ledger))
    }
    /// Send all that waits.
    pub fn flush(&mut self, link: &Link) {
        while self.flush_one(link).unwrap().is_some() {}
    }
    /// Read the directory to its end.
    pub fn read_directory(&mut self) {
        let after = self.ledger.position().number.get();
        for e in self.g.world.page(self.id.device, &self.g.log, after).unwrap() {
            _ = self.ledger.read(&e, &AwsLc);
        }
    }
    pub fn consume(&mut self) -> Result<Option<String>, Error> {
        self.client.as_mut().unwrap().consume(&self.ledger, |entry, read| {
            Ok(match read {
                Read::Note(text) => String::from_utf8(text).unwrap(),
                Read::Sent => "sent".to_owned(),
                Read::Control => entry.kind.as_str().to_owned(),
                Read::Worthless(why) => format!("{why:?}"),
            })
        })
    }
    /// Read one page until the relay gave it twice alike.
    pub fn fetch(&mut self, link: &Link) -> Progress {
        let mut pages = (0..9).map(|_| self.client.as_mut().unwrap().pull(link).unwrap());
        pages.find(|progress| *progress != Progress::More).expect("a page that settles")
    }
    /// Read the log to its end, one page at a time.
    pub fn read(&mut self, link: &Link) -> (Progress, Vec<String>) {
        let mut all = vec![];
        for _ in 0..99 {
            let progress = self.client().pull(link).unwrap();
            loop {
                match self.consume() {
                    Ok(Some(one)) => all.push(one),
                    Ok(None) => break,
                    Err(Error::Group(group::Error::Directory(Sight::Ahead))) => {
                        let before = self.ledger.position();
                        self.read_directory();
                        assert_ne!(before, self.ledger.position(), "no such line");
                    }
                    other => panic!("{other:?}"),
                }
            }
            if progress != Progress::More {
                return (progress, all);
            }
        }
        panic!("the end never comes");
    }
}
/// The administrator is the peer, and the other person the host.
pub fn both(g: &Grown) -> (Peer<'_>, Host<'_>) {
    let Pair { log, chain, a, first, b, second } = pair(g);
    let (alice, bob) = people(g);
    (peer(g, alice, &log, &chain, a, first), host(g, bob, log, &chain, b, second))
}
/// The reverse of `both`.
pub fn turned(g: &Grown) -> (Host<'_>, Peer<'_>) {
    let Pair { log, chain, a, first, b, second } = pair(g);
    let (alice, bob) = people(g);
    (host(g, alice, log.clone(), &chain, a, first), peer(g, bob, &log, &chain, b, second))
}
fn peer<'a>(
    g: &'a Grown,
    id: Identity<'a>,
    log: &LogId,
    chain: &Chain,
    p: Provider,
    group: Group,
) -> Peer<'a> {
    let (log, chain) = (log.clone(), Chain::resume(chain.position()));
    Peer { g, id, ledger: g.ledger.clone(), log, chain, p, group, heard: vec![] }
}
/// The same for a client that came in by itself.
pub fn guest<'a>(
    g: &'a Grown,
    (id, ledger): (Identity<'a>, Ledger),
    log: LogId,
    (dir, key): (PathBuf, [u8; 32]),
    client: Client,
) -> Host<'a> {
    Host { g, id, ledger, log, dir, key, client: Some(client) }
}
pub fn host<'a>(
    g: &'a Grown,
    id: Identity<'a>,
    log: LogId,
    chain: &Chain,
    p: Provider,
    group: Group,
) -> Host<'a> {
    let (dir, key, at) = (root(), AwsLc.random_array().unwrap(), chain.position());
    let client = Client::create(&dir, key, id.device.clone(), at, p, group).unwrap();
    Host { g, id, ledger: g.ledger.clone(), log, dir, key, client: Some(client) }
}
